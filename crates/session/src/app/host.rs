//! Hosted mode (`--host-fd`, PLAN.md "The app" §5): the rustytsc app shows this session
//! in a tab. No window of our own: each change is drawn into a pool of shared buffers at
//! the tab's size and the app is told which part changed; the tab's keyboard and mouse
//! come back over the same socket and go the same way as a window's.
//!
//! The buffers are GPU memory (dmabufs, [`Gpu::share`](crate::render::Gpu::share)) where
//! both sides can: drawn into and drawn from, never copied. Every tab starts with shared
//! memory, which always works, and goes over once the app says it can draw them
//! ([`ToSession::Dmabuf`]); it goes back if either side fails at it.
//!
//! Pacing: a buffer is drawn into only once the app has released it (it is shown), so
//! frames follow the tab's real presentation; the app is told of a picture once the GPU
//! is done with it, and graphics frames are acknowledged once it has been sent.

use std::cell::Cell;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use remote::{InputEvent, MouseButton, Rect};
use hostproto::{fourcc, shm, BufferInfo, BufferKind, Channel, Scaling, ToApp, ToSession};
use smithay_client_toolkit::reexports::calloop::generic::Generic;
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::{Interest, Mode, PostAction};

use super::{App, BTN_EXTRA, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, BTN_SIDE};
use smithay_client_toolkit::seat::keyboard::Keysym;

use crate::cursor::CursorShape;
use crate::render::ReadInto;
use crate::desktop::add_damage;

/// Buffers in a pool: one on screen in the app, one waiting to be shown, and two being
/// read back into (see `render::READS`).
const POOL: usize = 4;

/// The app's side of things, while it hosts us.
pub struct Hosted {
    chan: Channel,
    /// The tab, in device pixels, once the app has said, and its scale.
    size: Option<(u32, u32)>,
    scale: f64,
    /// The current pool's serial and buffers.
    pool: u32,
    bufs: Vec<Buf>,
    /// Changed since the last frame sent (the app's damage), in the tab's pixels.
    unsent: Vec<Rect>,
    /// What the tab was last drawn from and how (see [`Shown`]).
    drawn_as: Option<Shown>,
    /// The pointer's last place on the desktop (buttons go there).
    at: (i32, i32),
    /// Modifier keys held in the app (evdev code, [`modifier_bit`]): our shortcuts read Ctrl and Alt
    /// from the Wayland keyboard, which the app's keys don't go through.
    held_mods: Vec<(u32, u8)>,
    /// Keys held in the app (evdev codes): a press of one already held is GTK's
    /// auto-repeat, which the protocol doesn't mark.
    held_keys: Vec<u32>,
    /// How the desktop fits the app's view.
    scaling: Scaling,
    /// How it was asked to (the file, then the app's menu): `scaling` is that as far as
    /// the connection can do it, which may change while the session runs.
    wanted: Scaling,
    /// The cursor last sent (the server repeats the same one often), and its scale (see
    /// [`cursor_scale`]).
    cursor: Option<(CursorShape, f64)>,
    /// Moved to a window of our own: no more frames to the app, and its going away no
    /// longer ends the session.
    detached: bool,
    /// In our own full screen for the app (on one monitor): leaving it goes back to the
    /// app ([`ToApp::WantAttach`]) rather than to a window of our own.
    returns: bool,
    /// Asked to take us back ([`ToApp::WantAttach`]), and it hasn't yet.
    asked_back: Cell<bool>,
    /// Whether it reads what it is sent.
    attention: Attention,
    /// The app asked to disconnect: its end closing is then expected.
    bye: bool,
    /// The app can draw dmabufs, and neither side has failed at it.
    shares: bool,
    /// The current pool is dmabufs (the GPU's shared pictures, in the same order).
    shared: bool,
    /// Pictures the GPU is drawing (or reading back) for the app, oldest first.
    reading: std::collections::VecDeque<Reading>,
    /// A timer checks on those reads.
    polling: bool,
    /// How many of them wake us by a descriptor instead ([`App::host_wait_read`]).
    fences: usize,
    /// Messages the socket hasn't taken yet go once it does (a source waits for that).
    flushing: std::cell::Cell<bool>,
    /// For `--debug=stats`: what drawing for the tab costs.
    pub(super) perf: HostPerf,
    /// Since when the pictures sent haven't been drawn ([`ToSession::Drawn`]): the app
    /// isn't showing the tab. None once it draws one.
    undrawn_since: Option<Instant>,
    /// The app's lock keys (RDP toggle flags) while its view has the keyboard.
    locks: Option<u16>,
    /// The lock keys last set on the server from the app's, and whether a focus-in
    /// waits to go (it goes once there is a session to take it).
    locks_sent: Option<u16>,
    focus_in: bool,
    /// The app has reported Scroll Lock on: its keymap has a Scroll Lock LED, so its
    /// Scroll Lock is right and our count follows it (see [`tab_locks`]).
    scroll_led: bool,
}

/// Whether the app reads what it is sent. One of 1.6.2 or before that refuses our version
/// reads our Hello, keeps the socket open and never reads again: it won't show us. One that
/// hasn't read even the Hello is only slow, and will.
struct Attention {
    stage: Cell<Stage>,
    /// What it had left to read, as last seen ([`Channel::unread`]).
    left: Cell<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Stage {
    /// Our Hello is on its way.
    Hello,
    /// It has read the Hello: what it is sent from now on tells.
    Told,
    /// Sent something since, at this time.
    Asked(Instant),
    /// It read that too: it took our version.
    Reads,
}

/// How long an app that has read our Hello has for what comes after it, and how often that
/// is looked at.
const ATTENTION: Duration = Duration::from_secs(3);
const ATTENTION_POLL: Duration = Duration::from_millis(100);

impl Attention {
    fn new() -> Self {
        Attention { stage: Cell::new(Stage::Hello), left: Cell::new(0) }
    }

    /// It has `left` to read, nothing having been sent since [`sent`](Self::sent): less
    /// than before, and it has read the oldest of it.
    fn look(&self, left: usize) {
        if left == 0 || left < self.left.replace(left) {
            self.has_read();
        }
    }

    fn has_read(&self) {
        self.stage.set(match self.stage.get() {
            Stage::Hello => Stage::Told,
            Stage::Asked(_) => Stage::Reads,
            s => s,
        });
    }

    /// Something was sent, and it has `left` to read now.
    fn sent(&self, left: usize) {
        self.left.set(left);
    }

    /// It read our Hello, and nothing after it in all the time it had.
    fn refused(&self, now: Instant) -> bool {
        matches!(self.stage.get(), Stage::Asked(at) if now.saturating_duration_since(at) >= ATTENTION)
    }

    fn reads(&self) -> bool {
        self.stage.get() == Stage::Reads
    }
}

/// Send `m` over `chan` as [`Channel::queue`] does, watching meanwhile whether the app
/// reads, until that is known.
fn queue_watched<M: hostproto::Encode + ?Sized>(chan: &Channel, attention: &Attention, m: &M) -> Result<bool, hostproto::Error> {
    if attention.reads() {
        return chan.queue(m);
    }
    let before = chan.unread();
    attention.look(before);
    let sent = chan.queue(m);
    let left = chan.unread();
    // It read while this was written.
    if matches!(sent, Ok(true)) && left <= before {
        attention.has_read();
    }
    attention.sent(left);
    sent
}

/// Look whether the app reads, sending it something to read once it has read the Hello
/// (its Title again, which changes nothing). False once it is known to have refused us.
fn still_reads(chan: &Channel, attention: &Attention, now: Instant) -> bool {
    if attention.reads() {
        return true;
    }
    attention.look(chan.unread());
    if attention.stage.get() == Stage::Told {
        // (A socket that failed is seen as the app's end closed.)
        let _ = queue_watched(chan, attention, &ToApp::Title(String::new()));
        attention.stage.set(Stage::Asked(now));
    }
    !attention.refused(now)
}

/// A picture being made for the app: into buffer `buffer` of pool `pool`, the
/// rectangles `rects`; then the app is told `damage` changed.
struct Reading {
    pool: u32,
    buffer: usize,
    rects: Vec<Rect>,
    damage: Vec<Rect>,
    started: Instant,
    /// Time the session spent on it so far (not the GPU's).
    spent_ns: u64,
}

/// How the tab shows the desktop: its part `view`, scaled into `place` of the tab, by the
/// GPU or the CPU. With another of these all of the tab is drawn anew.
#[derive(Clone, Copy, PartialEq)]
struct Shown {
    view: Rect,
    place: Rect,
    gpu: bool,
}

/// How often a read-back in flight is checked on, where the driver gives nothing to wait on.
const READ_POLL: Duration = Duration::from_millis(2);

/// Counters of the tab's drawing, for `--debug=stats`.
#[derive(Default, Clone, Copy)]
pub(super) struct HostPerf {
    /// Frames sent to the app.
    pub sent: u64,
    /// Time spent drawing them into the shared buffers (read-back or CPU copy).
    pub draw_ns: u64,
    pub draw_max_ns: u64,
    /// Times a change waited because the app held every buffer.
    pub no_buffer: u64,
    /// From starting a read-back to sending its frame.
    pub ready_ns: u64,
    pub ready_max_ns: u64,
}

/// The tab's pixels for one of the pointer's, `side` its longer side: the pointer is
/// scaled as the desktop is, as in our own window. It grows to no more than 1024 pixels.
fn cursor_scale(shown: Shown, side: u32) -> f64 {
    if shown.view.width <= 0 || shown.place.width <= 0 {
        return 1.0;
    }
    let most = (1024.0 / f64::from(side.max(1))).clamp(1.0, hostproto::CURSOR_SCALE_MAX);
    (f64::from(shown.place.width) / f64::from(shown.view.width)).clamp(hostproto::CURSOR_SCALE_MIN, most)
}

/// Whether two cursor shapes look the same.
fn same_cursor(a: &CursorShape, b: &CursorShape) -> bool {
    match (a, b) {
        (CursorShape::Default, CursorShape::Default) | (CursorShape::Hidden, CursorShape::Hidden) => true,
        (CursorShape::Image(a), CursorShape::Image(b)) => std::sync::Arc::ptr_eq(a, b) || a == b,
        _ => false,
    }
}

/// One shared buffer: its mapping (none: it is the GPU's), whether the app holds it, and
/// what it lacks.
struct Buf {
    map: Option<shm::Mapping>,
    busy: bool,
    stale: Vec<Rect>,
}

impl Hosted {
    /// Moved to a window of our own.
    pub(super) fn detached(&self) -> bool {
        self.detached
    }

    /// Whether the pictures sent have gone undrawn for `after` or more: the tab isn't
    /// shown (another tab is, or the app is minimized).
    pub(super) fn stalled(&self, now: Instant, after: std::time::Duration) -> bool {
        self.undrawn_since.is_some_and(|t| now.saturating_duration_since(t) >= after)
    }

    /// Whether a picture sent waits for the app to draw it.
    pub(super) fn waiting(&self) -> bool {
        self.undrawn_since.is_some()
    }

    /// The tab's rectangle, the whole buffer.
    fn full(&self) -> Option<Rect> {
        self.size.map(|(w, h)| Rect { x: 0, y: 0, width: w as i32, height: h as i32 })
    }

    /// Every buffer lacks the whole picture.
    fn damage_all(&mut self) {
        let Some(full) = self.full() else { return };
        add_damage(&mut self.unsent, full);
        for b in &mut self.bufs {
            add_damage(&mut b.stale, full);
        }
    }

    /// `damage` (desktop pixels) changed, the tab showing the desktop's `view`: every
    /// buffer lacks it. Shown scaled, that is the pixels sampled from it, or with the GPU
    /// (whose filter reaches further) the whole tab.
    fn add(&mut self, damage: &[Rect], shown: Shown) {
        let view = shown.view;
        if self.detached {
            return;
        }
        let Some(full) = self.full() else { return };
        let inside: Vec<Rect> = damage.iter().filter_map(|r| intersect(*r, view)).collect();
        let one_to_one = self.size == Some((view.width.max(0) as u32, view.height.max(0) as u32));
        let rects: Vec<Rect> = if one_to_one {
            inside.iter().map(|r| Rect { x: r.x - view.x, y: r.y - view.y, ..*r }).collect()
        } else if inside.is_empty() {
            Vec::new()
        } else if shown.gpu {
            vec![full]
        } else {
            inside.iter().filter_map(|r| sampled(*r, view, shown.place)).collect()
        };
        for r in rects {
            add_damage(&mut self.unsent, r);
            for b in &mut self.bufs {
                add_damage(&mut b.stale, r);
            }
        }
    }
}

/// The bit for a modifier key pressed in the app: Ctrl, Alt (not AltGr), Shift, Win, left
/// and right apart. By what the layout makes of it (`keysym`), as for our own windows: the
/// right Alt is an Alt on some and AltGr on others, and the right Ctrl a level key on a few.
/// Where nobody knows (0), by its place (evdev `code`).
fn modifier_bit(code: u32, keysym: u32) -> Option<u8> {
    if keysym != 0 {
        return Some(match Keysym::new(keysym) {
            Keysym::Control_L => 1,
            Keysym::Control_R => 2,
            Keysym::Alt_L | Keysym::Meta_L => 4,
            Keysym::Alt_R | Keysym::Meta_R => 128,
            Keysym::Shift_L => 8,
            Keysym::Shift_R => 16,
            Keysym::Super_L => 32,
            Keysym::Super_R => 64,
            _ => return None,
        });
    }
    Some(match code {
        29 => 1,    // left Ctrl
        97 => 2,    // right Ctrl
        56 => 4,    // left Alt
        42 => 8,    // left Shift
        54 => 16,   // right Shift
        125 => 32,  // left Win
        126 => 64,  // right Win
        _ => return None,
    })
}

/// Ctrl, Alt, Shift and Win from the modifier keys `held`.
fn modifiers(held: u8) -> (bool, bool, bool, bool) {
    (held & 3 != 0, held & 132 != 0, held & 24 != 0, held & 96 != 0)
}

/// Where two rectangles overlap, if they do.
fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let (x0, y0) = (a.x.max(b.x), a.y.max(b.y));
    let (x1, y1) = ((a.x + a.width).min(b.x + b.width), (a.y + a.height).min(b.y + b.height));
    (x1 > x0 && y1 > y0).then_some(Rect { x: x0, y: y0, width: x1 - x0, height: y1 - y0 })
}

/// Where a `view` big picture goes in `out`: all of it, or (`keep`: its shape kept) as
/// large as fits, centred.
fn fit(view: (u32, u32), out: (u32, u32), keep: bool) -> Rect {
    let full = Rect { x: 0, y: 0, width: out.0 as i32, height: out.1 as i32 };
    if !keep || view.0 == 0 || view.1 == 0 || out.0 == 0 || out.1 == 0 {
        return full;
    }
    let k = (f64::from(out.0) / f64::from(view.0)).min(f64::from(out.1) / f64::from(view.1));
    let w = ((f64::from(view.0) * k).round() as i32).clamp(1, out.0 as i32);
    let h = ((f64::from(view.1) * k).round() as i32).clamp(1, out.1 as i32);
    Rect { x: (out.0 as i32 - w) / 2, y: (out.1 as i32 - h) / 2, width: w, height: h }
}

/// The pixels of `place`, showing `view` scaled by the nearest pixel (as [`copy_scaled`]
/// does), that come from `r` inside `view`; None if it falls between them all.
fn sampled(r: Rect, view: Rect, place: Rect) -> Option<Rect> {
    // Pixel `t` of `to` shows pixel floor(t * from / to), at least `v` from ceil(v * to / from) on.
    let first = |v: i32, from: i32, to: i32| (v as u64 * to as u64).div_ceil(from as u64) as i32;
    let (x0, x1) = (first(r.x - view.x, view.width, place.width), first(r.x + r.width - view.x, view.width, place.width));
    let (y0, y1) = (first(r.y - view.y, view.height, place.height), first(r.y + r.height - view.y, view.height, place.height));
    (x1 > x0 && y1 > y0).then_some(Rect { x: place.x + x0, y: place.y + y0, width: x1 - x0, height: y1 - y0 })
}

/// A desktop point for a point in the tab (device pixels), the tab showing the
/// desktop's `view` scaled into `place` (outside it: the nearest edge).
fn to_desktop(p: (f64, f64), place: Rect, view: Rect) -> (i32, i32) {
    let (pw, ph) = (place.width.max(1) as f64, place.height.max(1) as f64);
    let (vw, vh) = (view.width.max(1) as f64, view.height.max(1) as f64);
    let x = ((p.0 - place.x as f64) * vw / pw).floor().clamp(0.0, vw - 1.0);
    let y = ((p.1 - place.y as f64) * vh / ph).floor().clamp(0.0, vh - 1.0);
    (view.x + x as i32, view.y + y as i32)
}

/// The RDP button for an evdev one.
fn button(code: u32) -> Option<MouseButton> {
    Some(match code {
        BTN_LEFT => MouseButton::Left,
        BTN_RIGHT => MouseButton::Right,
        BTN_MIDDLE => MouseButton::Middle,
        BTN_SIDE => MouseButton::X1,
        BTN_EXTRA => MouseButton::X2,
        _ => return None,
    })
}

/// Copy the desktop's `view` (the desktop BGRX, `desk` big) into `place` of `dst`
/// (`out` big, `stride` a row), black around it, the nearest pixel where it is scaled
/// (without a GPU): the `rects` of `dst` only.
#[allow(clippy::too_many_arguments)]
fn copy_scaled(src: &[u8], desk: (u32, u32), view: Rect, dst: &mut [u8], out: (u32, u32), stride: usize, place: Rect, rects: &[Rect]) {
    let (dw, dh) = (desk.0 as usize, desk.1 as usize);
    let (ow, oh) = (out.0 as usize, out.1 as usize);
    let view = crate::render::clip_rect(view, desk.0, desk.1);
    let (vx, vy, vw, vh) = (view.x as usize, view.y as usize, view.width.max(0) as usize, view.height.max(0) as usize);
    if dw == 0 || dh == 0 || vw == 0 || vh == 0 || src.len() < dw * dh * 4 {
        return;
    }
    let full = Rect { x: 0, y: 0, width: out.0 as i32, height: out.1 as i32 };
    if (vw, vh) == (ow, oh) && place == full {
        for r in rects {
            let r = crate::render::clip_rect(*r, out.0, out.1);
            let row = r.width as usize * 4;
            for y in r.y as usize..(r.y + r.height) as usize {
                let s = ((vy + y) * dw + vx + r.x as usize) * 4;
                let d = y * stride + r.x as usize * 4;
                dst[d..d + row].copy_from_slice(&src[s..s + row]);
            }
        }
        return;
    }
    let place = crate::render::clip_rect(place, out.0, out.1);
    let (px, py, pw, ph) = (place.x as usize, place.y as usize, place.width.max(1) as usize, place.height.max(1) as usize);
    // Each placed column's source column, worked out once rather than per pixel.
    let (x0, x1) = (px.min(ow), (px + pw).min(ow));
    let columns: Vec<usize> = (x0..x1).map(|x| vx + ((x - px) * vw / pw).min(vw - 1)).collect();
    for r in rects {
        let r = crate::render::clip_rect(*r, out.0, out.1);
        let (left, right) = (r.x as usize, (r.x + r.width) as usize);
        // The columns of it with the picture, and black at both sides of them.
        let from = x0.clamp(left, right);
        let to = x1.clamp(from, right);
        let columns = if to > from { &columns[from - x0..to - x0] } else { &[] };
        for y in r.y as usize..(r.y + r.height) as usize {
            let row = &mut dst[y * stride + left * 4..y * stride + right * 4];
            if y < py || y >= py + ph {
                row.fill(0);
                continue;
            }
            let sy = vy + ((y - py) * vh / ph).min(vh - 1);
            let line = src[sy * dw * 4..(sy + 1) * dw * 4].as_chunks::<4>().0;
            row[..(from - left) * 4].fill(0);
            row[(to - left) * 4..].fill(0);
            for (px, &sx) in row[(from - left) * 4..(to - left) * 4].as_chunks_mut().0.iter_mut().zip(columns) {
                *px = line[sx];
            }
        }
    }
}

impl App {
    /// Shown by the app over `sock`: say hello, and listen.
    /// `own_window`: the connection needs windows of its own (full screen, several
    /// monitors, RemoteApp); the app is told so and keeps the link, and no frames go to
    /// it. `fullscreen`: that is full screen on one monitor, which comes back to the app
    /// when left.
    pub fn attach_host(&mut self, sock: UnixStream, own_window: bool, fullscreen: bool) -> Result<(), String> {
        let watch = sock.try_clone().map_err(|e| format!("host socket: {e}"))?;
        let chan = Channel::new(sock);
        let dmabuf = self.gpu.as_ref().is_some_and(|g| g.can_share());
        // In one write: an app that reads the one alone, just as the other is written,
        // would look as if it had read neither ([`Attention`]).
        let (mut first, _) = hostproto::frame(&ToApp::Hello { version: hostproto::VERSION, dmabuf, own_window, fullscreen }).map_err(|e| e.to_string())?;
        if let Ok((title, _)) = hostproto::frame(&ToApp::Title(self.title.clone())) {
            first.extend(title);
        }
        chan.socket().write_all(&first).map_err(|e| format!("host socket: {e}"))?;
        let attention = Attention::new();
        attention.sent(chan.unread());
        self.loop_handle
            .insert_source(Generic::new(watch, Interest::READ, Mode::Level), |_, _, app: &mut App| {
                Ok(if app.host_readable() { PostAction::Continue } else { PostAction::Remove })
            })
            .map_err(|e| format!("event loop: {e}"))?;
        self.hosted = Some(Hosted { chan, size: None, scale: 1.0, pool: 0, bufs: Vec::new(), unsent: Vec::new(), drawn_as: None, at: (0, 0), held_mods: Vec::new(), held_keys: Vec::new(), scaling: Scaling::Resize, wanted: Scaling::Resize, cursor: None, detached: own_window, returns: own_window && fullscreen, asked_back: Cell::new(false), attention, bye: false, shares: false, shared: false, reading: Default::default(), polling: false, fences: 0, flushing: Default::default(), perf: HostPerf::default(), undrawn_since: None, locks: None, locks_sent: None, focus_in: false, scroll_led: false });
        // One that keeps its socket open without reading it is found out meanwhile, so
        // that nothing waits for it to show us.
        self.loop_handle
            .insert_source(Timer::from_duration(ATTENTION_POLL), |_, _, app: &mut App| if app.host_attentive() { TimeoutAction::Drop } else { TimeoutAction::ToDuration(ATTENTION_POLL) })
            .map_err(|e| format!("event loop: {e}"))?;
        if own_window {
            eprintln!("host: this connection shows in windows of its own");
            return Ok(());
        }
        // The tab's size comes first: the desktop starts at it. Wait for it a little.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while self.host_size().is_none() {
            let left = until.saturating_duration_since(std::time::Instant::now());
            let Some(h) = self.hosted.as_ref() else { return Err("the app closed the tab's connection".into()) };
            let mut p = libc::pollfd { fd: std::os::fd::AsRawFd::as_raw_fd(h.chan.socket()), events: libc::POLLIN, revents: 0 };
            // SAFETY: one valid pollfd.
            if left.is_zero() || unsafe { libc::poll(&mut p, 1, left.min(ATTENTION_POLL).as_millis() as i32) } <= 0 {
                self.host_attentive();
                if self.hosted.is_none() {
                    return Ok(());
                }
                // Slow, or its tab isn't laid out yet: the tab is still ours, and its size
                // comes when it comes.
                if left.is_zero() {
                    eprintln!("host: no tab size from the app; starting at the usual size");
                    break;
                }
                continue;
            }
            // Refused (another version's app) or gone: we go on in a window of our own,
            // made once we are connected.
            if !self.host_readable() || self.ended.is_some() {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Look whether the app reads what it is sent, and go on without it if it has refused
    /// us. True once there is nothing left to find out.
    fn host_attentive(&mut self) -> bool {
        let Some(h) = self.hosted.as_ref() else { return true };
        if still_reads(&h.chan, &h.attention, Instant::now()) {
            return h.attention.reads();
        }
        eprintln!("host: the app doesn't read what it is sent");
        let _ = h.chan.socket().shutdown(std::net::Shutdown::Both);
        self.host_gone();
        true
    }

    /// In our own full screen for the app, leaving it: ask the app to take us back.
    /// False if that isn't the case (then full screen is left as usual).
    pub(super) fn host_want_attach(&mut self) -> bool {
        if !self.hosted.as_ref().is_some_and(|h| h.detached && h.returns) {
            return false;
        }
        // Its size first, for the window the app opens.
        self.host_send_monitor();
        if !self.host_send(ToApp::WantAttach) {
            return false;
        }
        if let Some(h) = self.hosted.as_ref() {
            h.asked_back.set(true);
        }
        eprintln!("host: leaving full screen, back to the app");
        true
    }

    /// Shown in windows of our own for now, the app takes us back when asked (full
    /// screen, several monitors): a windowed start goes to the app's window.
    pub fn host_returns(&self) -> bool {
        self.hosted.as_ref().is_some_and(|h| h.detached && h.returns)
    }

    /// The tab's pictures are the GPU's own buffers, not copies in shared memory.
    pub(super) fn host_zero_copy(&self) -> bool {
        self.hosted.as_ref().is_some_and(|h| h.shared && !h.detached)
    }

    /// The app's view size and scale, and frames sent so far, when it shows us.
    pub(super) fn host_shown(&self) -> Option<((u32, u32), f64, u64)> {
        let h = self.hosted.as_ref().filter(|h| !h.detached)?;
        Some((h.size?, h.scale, h.perf.sent))
    }

    /// Send the statistics overlay to the app (`None` hides it).
    pub(super) fn host_overlay(&self, img: Option<&crate::ui::Image>, margin: u32) {
        let Some(h) = self.hosted.as_ref().filter(|h| !h.detached) else { return };
        // The app is behind with its reading: the next figures will do.
        if img.is_some() && h.chan.queued() > 0 {
            return;
        }
        let m = match img {
            Some(i) => ToApp::Overlay { x: margin, y: margin, width: i.width, height: i.height, pixels: i.pixels.clone() },
            None => ToApp::Overlay { x: 0, y: 0, width: 0, height: 0, pixels: Vec::new() },
        };
        self.host_send(m);
    }

    /// Send the test runner's panel to the app at `at` (device pixels; `None` hides it).
    /// True if it goes.
    pub(super) fn host_test_panel(&self, img: Option<(&crate::ui::Image, (u32, u32))>) -> bool {
        if !self.shown_by_app() {
            return false;
        }
        let m = match img {
            Some((i, (x, y))) => ToApp::TestPanel { x, y, width: i.width, height: i.height, pixels: i.pixels.clone() },
            None => ToApp::TestPanel { x: 0, y: 0, width: 0, height: 0, pixels: Vec::new() },
        };
        self.host_send(m)
    }

    /// The plain arrow over our own controls in the app's view (the test panel); the
    /// remote's cursor comes back with [`App::host_cursor`].
    pub(super) fn host_cursor_default(&mut self) {
        let Some(h) = self.hosted.as_mut().filter(|h| !h.detached) else { return };
        h.cursor = Some((CursorShape::Default, 1.0));
        self.host_send(ToApp::CursorNamed("default".into()));
    }

    /// The app shows our desktop (we have no window of our own for it).
    pub fn shown_by_app(&self) -> bool {
        self.hosted.as_ref().is_some_and(|h| !h.detached)
    }

    /// The tab's size in device pixels, when the app shows us and has said.
    pub fn host_size(&self) -> Option<(u32, u32)> {
        self.hosted.as_ref().and_then(|h| h.size)
    }

    /// The scale of the app's view, while it shows us (or will) and has said.
    pub(super) fn host_scale(&self) -> Option<f64> {
        self.hosted.as_ref().filter(|h| !h.detached && h.size.is_some()).map(|h| h.scale)
    }

    /// The host socket has something: read it, act on each message. False once it is
    /// gone (then the session ends: detaching into a window of our own comes later).
    fn host_readable(&mut self) -> bool {
        let Some(h) = self.hosted.as_mut() else { return false };
        let open = match h.chan.fill() {
            Ok(open) => open,
            Err(e) => {
                eprintln!("host: {e}");
                false
            }
        };
        loop {
            let Some(h) = self.hosted.as_mut() else { return false };
            match h.chan.try_next::<ToSession>() {
                Ok(Some(m)) => self.host_message(m),
                Ok(None) => break,
                Err(e) => {
                    eprintln!("host: {e}");
                    return self.host_gone();
                }
            }
        }
        // A focus-in that came before there was a session goes now.
        self.host_sync_locks();
        open || self.host_gone()
    }

    /// The app's end closed (or misbehaved). After a Disconnect the session is ending
    /// anyway; in its own window it carries on. Otherwise the app went away (it crashed,
    /// or quit without ending its sessions): the session moves to a window of its own
    /// and keeps running (PLAN.md "The app" §1).
    fn host_gone(&mut self) -> bool {
        let shown = self.hosted.as_ref().is_some_and(|h| !h.detached && !h.bye);
        // Asked to take us back, it never will.
        let asked_back = self.hosted.as_ref().is_some_and(|h| h.detached && h.asked_back.get() && !h.bye);
        if shown {
            // The app's keys and buttons end here, as when it is moved to a window.
            self.host_keys_left();
            self.release_buttons();
        }
        self.hosted = None;
        if let Some(g) = self.gpu.as_mut() {
            g.drop_host();
        }
        if asked_back {
            eprintln!("host: the app went away; the session stays in a window of its own");
            if self.win.is_some() {
                self.leave_fullscreen();
            } else if self.shared.desktop().width > 0 {
                let qh = self.qh();
                self.create_window(&qh);
            }
        }
        if !shown {
            return false;
        }
        eprintln!("host: the app went away; the session moves to a window of its own");
        // The statistics come along, and sizes and scaling are the settings' again.
        let stats = self.overlay.is_some();
        if stats {
            self.toggle_overlay();
        }
        self.test_panel_detached();
        self.settle_resizing();
        self.relayout();
        // Not connected yet: the window comes when it connects, as without a tab.
        if self.shared.desktop().width > 0 {
            let qh = self.qh();
            self.create_window(&qh);
        }
        if stats {
            self.toggle_overlay();
        }
        false
    }

    /// Back into the tab: our window goes, and frames go to the app again once it sends
    /// the tab's size (a new pool).
    fn host_attach(&mut self) {
        // The statistics shown in our window come along (leaving full screen would close them).
        let stats = self.overlay.is_some();
        let Some(h) = self.hosted.as_mut().filter(|h| h.detached) else { return };
        h.detached = false;
        h.returns = false;
        h.asked_back.set(false);
        self.start_fullscreen = false;
        h.size = None;
        h.bufs.clear();
        h.unsent.clear();
        h.undrawn_since = None;
        h.cursor = None;
        let scaling = h.scaling;
        self.host_send(ToApp::Attached);
        self.host_send_monitor();
        self.host_send(ToApp::Scaling(scaling));
        self.host_send_reconnecting();
        eprintln!("host: back in the app");
        if self.win.as_ref().is_some_and(|w| w.fullscreen) {
            self.leave_fullscreen();
        }
        if self.overlay.is_some() {
            self.toggle_overlay();
        }
        self.update_bar();
        // Our window's keyboard set the modifiers until now; from here the app's keys do,
        // starting with none held (Ctrl and Alt of Ctrl+Alt+Enter may have been let go
        // where neither saw it). The lock keys too start over: our window set them; the
        // view's next focus-in does.
        self.release_held_on_leave();
        self.host_keys_left();
        self.shortcuts.release();
        if self.rel.active() {
            self.release_pointer();
        }
        self.rel.focus = None;
        self.shortcuts.focus = None;
        self.drop_test_panel();
        self.test_panel_detached();
        self.drop_notice();
        self.extras.clear();
        // The surface under the pointer goes: no leave or release will come from it.
        self.release_buttons();
        self.win = None;
        self.pointer_serial = None;
        if stats {
            self.toggle_overlay();
        }
        // The app's clipboard counts from now on.
        self.offer_local();
    }

    /// Move from the tab into a window of our own (it maps on its first configure and
    /// shows the desktop from then on); the app is told, and its tab goes.
    fn host_detach_to_window(&mut self, fullscreen: bool) {
        // The statistics shown in the app go with it, to our window.
        let stats = self.shown_by_app() && self.overlay.is_some();
        if stats {
            self.toggle_overlay();
        }
        if !self.shown_by_app() {
            return;
        }
        // The app's keys and buttons end here: it isn't heard when they are let go (Ctrl
        // and Alt of Ctrl+Alt+Enter, most often).
        self.host_keys_left();
        self.release_buttons();
        if self.rel.active() {
            self.release_pointer();
        }
        let Some(h) = self.hosted.as_mut() else { return };
        h.detached = true;
        h.returns = fullscreen;
        h.bufs.clear();
        h.unsent.clear();
        // The app draws none of the pictures sent any more.
        h.undrawn_since = None;
        // Full screen comes back to the tab when it ends: the tab's drawing stays for it.
        // Otherwise the reads in flight go with it, and so do their Readings (their
        // buffers went above): the two lists start again empty together.
        if !fullscreen {
            if let Some(g) = self.gpu.as_mut() {
                g.drop_host();
            }
            h.reading.clear();
        }
        self.host_send(ToApp::Detached);
        eprintln!("host: moved to a {} of its own", if fullscreen { "full screen" } else { "window" });
        // The monitors' own sizes again (one followed the app's view).
        self.relayout();
        self.start_fullscreen = fullscreen;
        // Not connected yet (the app's view can't draw and sent us off at once): the
        // window comes when it connects, as without a tab.
        if self.shared.desktop().width > 0 {
            let qh = self.qh();
            self.create_window(&qh);
        }
        if stats {
            self.toggle_overlay();
        }
    }

    /// The app's keys count no longer (its view lost the keyboard, or the session moves
    /// to a window of its own or back): the keys down on the server go up there, and the
    /// lock keys wait for the next focus-in.
    fn host_keys_left(&mut self) {
        let held = std::mem::take(&mut self.pressed);
        self.let_go_all(held);
        self.swallowed.clear();
        self.compose.reset();
        self.host_modifiers(None);
        if let Some(h) = self.hosted.as_mut() {
            h.held_keys.clear();
            h.locks = None;
            h.locks_sent = None;
            h.focus_in = false;
        }
    }

    fn host_message(&mut self, m: ToSession) {
        if crate::flags::debug("host") {
            if let Some(line) = debug_line(&m) {
                eprintln!("host: {line}");
            }
        }
        // In its own window: the tab's input and size no longer apply.
        // The clipboard still goes through the app (a paste there of a remote copy).
        if self.hosted.as_ref().is_some_and(|h| h.detached)
            && !matches!(m, ToSession::Attach | ToSession::Dmabuf(_) | ToSession::Disconnect | ToSession::StartProgram { .. } | ToSession::MakeWay | ToSession::Release { .. } | ToSession::ClipOffer { .. } | ToSession::ClipRequest { .. } | ToSession::ClipData { .. } | ToSession::ClipFailed { .. })
        {
            return;
        }
        match m {
            ToSession::StartProgram { id, program, arguments } => self.start_program(id, program, arguments),
            ToSession::MakeWay => self.rail_make_way(),
            ToSession::Size { width, height, scale } => {
                if let Some(h) = self.hosted.as_mut() {
                    h.scale = scale;
                }
                self.host_resize((width, height));
                self.update_test_panel();
                // With several monitors, the one shown follows the view.
                if self.plan.is_some() {
                    self.follow_view_size();
                } else if self.dynamic_resolution && self.host_resizes() {
                    // The app settled the size already.
                    self.follow_size_after(super::resize::even((width, height)), Duration::ZERO);
                }
                self.host_present();
            }
            ToSession::Focus { focused: false, .. } => {
                self.host_keys_left();
                // As in our own window: Ctrl+Alt+M, which ends it, needs the keyboard.
                if self.rel.active() {
                    self.release_pointer();
                }
            }
            ToSession::PointerHeld(hold) => self.host_pointer_held(hold),
            ToSession::Relative { dx, dy } => self.relative_motion((dx, dy)),
            ToSession::Focus { focused: true, locks, .. } => {
                // Our shortcuts read the modifiers the app's keys left held (our own
                // window's keyboard may have set others meanwhile).
                self.host_apply_modifiers();
                // The server's lock keys follow the app's, also on later reconnects;
                // Scroll Lock is our count, shared with our own window (tab_locks).
                if let Some(h) = self.hosted.as_mut() {
                    h.locks = Some(tab_locks(locks, &mut h.scroll_led, &mut self.scroll_lock));
                    h.focus_in = true;
                }
                self.host_sync_locks();
            }
            ToSession::Locks(locks) => {
                if let Some(h) = self.hosted.as_mut() {
                    h.locks = Some(tab_locks(locks, &mut h.scroll_led, &mut self.scroll_lock));
                }
                self.host_sync_locks();
            }
            ToSession::Key { code, pressed, keysym } => {
                self.host_modifiers(Some((code, pressed, keysym)));
                // A repeat is passed as one, so shortcuts held down act once.
                let repeat = self.hosted.as_mut().is_some_and(|h| is_repeat(&mut h.held_keys, code, pressed));
                self.key(code, keysym, None, pressed, repeat);
            }
            ToSession::Pointer { x, y } => {
                if self.test_app_pointer(x, y) {
                    return;
                }
                let Some(tab) = self.hosted.as_ref().and_then(|h| h.size) else { return };
                let view = self.host_view();
                let place = fit((view.width.max(0) as u32, view.height.max(0) as u32), tab, self.host_scaling() == Some(Scaling::Fit));
                let (x, y) = to_desktop((x, y), place, view);
                if let Some(h) = self.hosted.as_mut() {
                    h.at = (x, y);
                }
                self.pointer_at = (x, y);
                self.send(InputEvent::MouseMove { x, y });
            }
            ToSession::Button { button: code, pressed } => {
                if self.test_app_button(code, pressed) {
                    return;
                }
                let (Some(b), Some(h)) = (button(code), self.hosted.as_ref()) else { return };
                let (x, y) = h.at;
                super::note_button(&mut self.buttons_down, b, pressed, self.rel.locked());
                if self.rel.locked() {
                    self.relative_button(b, pressed);
                    return;
                }
                self.pointer_at = (x, y);
                self.send(InputEvent::MouseButton { button: b, down: pressed, x, y });
            }
            ToSession::Axis { horizontal, value120 } => {
                // Ours: positive is down or right. RDP: up or right.
                let v = if horizontal { value120 } else { -value120 };
                self.send(InputEvent::Wheel { delta: v.clamp(-32768, 32767) as i16, horizontal });
            }
            ToSession::Release { pool, buffer } => {
                if let Some(b) = self.hosted.as_mut().filter(|h| h.pool == pool).and_then(|h| h.bufs.get_mut(buffer as usize)) {
                    b.busy = false;
                }
                self.host_present();
            }
            ToSession::Drawn { pool, .. } => {
                if let Some(h) = self.hosted.as_mut().filter(|h| h.pool == pool) {
                    h.undrawn_since = None;
                }
                // On screen (again): everything run so far is acknowledged.
                if !self.pending_acks.is_empty() {
                    self.flush_acks();
                }
                self.check_shown();
            }
            ToSession::SendKeys(hostproto::Keys::CtrlAltDel) => self.send_ctrl_alt_del(),
            ToSession::Disconnect => {
                if let Some(h) = self.hosted.as_mut() {
                    h.bye = true;
                }
                // (Closed before there is a connection: none is made.)
                self.end_session();
            }
            ToSession::Detach(hostproto::Detach::Window) => self.host_detach_to_window(false),
            ToSession::Detach(hostproto::Detach::Fullscreen { .. }) => self.host_detach_to_window(true),
            ToSession::Dmabuf(on) => {
                // Only an app that took our Hello says so.
                if let Some(h) = self.hosted.as_ref() {
                    h.attention.stage.set(Stage::Reads);
                }
                self.host_shares(on);
            }
            ToSession::Attach => self.host_attach(),
            m @ (ToSession::ClipOffer { .. } | ToSession::ClipRequest { .. } | ToSession::ClipData { .. } | ToSession::ClipFailed { .. }) => self.clip_from_app(m),
            ToSession::Stats(on) => {
                if on != self.overlay.is_some() {
                    self.toggle_overlay();
                }
            }
            ToSession::Scaling(s) => self.set_host_scaling(s),
            ToSession::Monitor { next } => {
                self.host_switch_monitor(if next { 1 } else { -1 });
            }
            other => {
                if crate::flags::debug("host") {
                    eprintln!("host: not handled yet: {other:?}");
                }
            }
        }
    }

    /// The tab is `size` now: a new pool at that size, all of it to draw.
    fn host_resize(&mut self, size: (u32, u32)) {
        if self.hosted.as_ref().is_some_and(|h| h.size != Some(size) || h.bufs.is_empty()) {
            self.host_new_pool(size);
        }
    }

    /// The app can draw dmabufs from now on, or couldn't (then shared memory again): a new
    /// pool, if the tab has one.
    fn host_shares(&mut self, on: bool) {
        let can = on && self.gpu.as_ref().is_some_and(|g| g.can_share());
        let Some(h) = self.hosted.as_mut() else { return };
        if std::mem::replace(&mut h.shares, can) == can {
            return;
        }
        if !on {
            eprintln!("host: the app can't draw from our buffers; the tab's pictures go through shared memory");
        }
        if let Some(size) = h.size.filter(|_| !h.detached && !h.bufs.is_empty()) {
            self.host_new_pool(size);
            self.host_present();
        }
    }

    /// A new pool of `size` buffers for the app, all of them to draw: the GPU's, if both
    /// sides can share those, else shared memory.
    fn host_new_pool(&mut self, size: (u32, u32)) {
        let Self { hosted, gpu, .. } = self;
        let Some(h) = hosted.as_mut() else { return };
        if h.shares && !h.detached {
            if let Some(g) = gpu.as_mut() {
                match g.share(size, POOL) {
                    Ok(made) => {
                        let (infos, fds): (Vec<_>, Vec<_>) = made.into_iter().unzip();
                        if !h.shared {
                            eprintln!("host: the app draws from our own buffers, nothing is copied");
                        }
                        h.shared = true;
                        let bufs = infos.iter().map(|_| Buf { map: None, busy: false, stale: Vec::new() }).collect();
                        self.host_use_pool(size, bufs, BufferKind::Dmabuf, infos, fds);
                        return;
                    }
                    Err(e) => {
                        eprintln!("host: {e}; the tab's pictures go through shared memory");
                        h.shares = false;
                    }
                }
            }
        }
        h.shared = false;
        if let Some(g) = gpu.as_mut() {
            g.unshare();
        }
        let stride = size.0 as usize * 4;
        let len = stride * size.1 as usize;
        let mut bufs = Vec::new();
        let mut fds = Vec::new();
        for i in 0..POOL {
            let made = shm::create(&format!("rustytsc-tab-{i}"), len).and_then(|fd| {
                let map = shm::Mapping::new(std::os::fd::AsFd::as_fd(&fd), len, true)?;
                Ok((fd, map))
            });
            match made {
                Ok((fd, map)) => {
                    fds.push(fd);
                    bufs.push(Buf { map: Some(map), busy: false, stale: Vec::new() });
                }
                Err(e) => {
                    eprintln!("host: a {}x{} buffer: {e}", size.0, size.1);
                    return;
                }
            }
        }
        let info = BufferInfo { width: size.0, height: size.1, stride: stride as u32, format: fourcc::XRGB8888, offset: 0, modifier: 0 };
        self.host_use_pool(size, bufs, BufferKind::Shm, vec![info; POOL], fds);
    }

    /// Give the app the pool `bufs` (`infos` and `fds` say what each is), nothing drawn yet.
    fn host_use_pool(&mut self, size: (u32, u32), bufs: Vec<Buf>, kind: BufferKind, buffers: Vec<BufferInfo>, fds: Vec<std::os::fd::OwnedFd>) {
        let Some(h) = self.hosted.as_mut() else { return };
        h.pool += 1;
        h.size = Some(size);
        h.bufs = bufs;
        h.unsent.clear();
        // What the app says of the old pool's pictures no longer counts.
        h.undrawn_since = None;
        let full = Rect { x: 0, y: 0, width: size.0 as i32, height: size.1 as i32 };
        for b in &mut h.bufs {
            b.stale.push(full);
        }
        h.unsent.push(full);
        // Its descriptors can't be queued: this waits for the app, which has just sent
        // the size.
        if let Err(e) = h.chan.send(&ToApp::Buffers { serial: h.pool, kind, buffers, fds }) {
            eprintln!("host: {e}");
        }
    }

    /// The desktop changed (`damage`, desktop pixels): note it for the tab.
    pub(super) fn host_damage(&mut self, damage: &[Rect]) {
        let shown = self.host_shows();
        if let Some(h) = self.hosted.as_mut() {
            h.add(damage, shown);
        }
    }

    /// How the tab shows the desktop now.
    fn host_shows(&self) -> Shown {
        let view = self.host_view();
        // Several monitors keep their sizes: one shown keeps its shape, black around.
        let keep = self.host_scaling() == Some(Scaling::Fit);
        let place = fit((view.width.max(0) as u32, view.height.max(0) as u32), self.host_size().unwrap_or_default(), keep);
        Shown { view, place, gpu: self.gpu.is_some() }
    }

    /// The tab shows another part of the desktop from now on: all of it is drawn again.
    pub(super) fn host_damage_all(&mut self) {
        if let Some(h) = self.hosted.as_mut() {
            h.damage_all();
        }
    }

    /// What the app shows of the desktop: one remote monitor of a multi-monitor desktop
    /// (as a windowed session of our own does), else all of it.
    fn host_view(&self) -> Rect {
        let whole = {
            let d = self.shared.desktop();
            Rect { x: 0, y: 0, width: d.width as i32, height: d.height as i32 }
        };
        self.plan.as_ref().and_then(|p| p.windowed_view(self.shown_monitor)).map_or(whole, |v| crate::render::clip_rect(v, whole.width.max(0) as u32, whole.height.max(0) as u32))
    }

    /// The remote monitors one can switch between in the app: the shown one's index
    /// and size, and how many (none with one monitor or spanning).
    fn host_monitors(&self) -> Option<(u32, u32, u32, u32)> {
        let plan = self.plan.as_ref().filter(|p| p.layout.outputs.len() > 1 && !p.is_span())?;
        let ids: Vec<u32> = plan.layout.outputs.iter().map(|p| p.output_id).collect();
        let current = self.shown_monitor.unwrap_or(plan.primary);
        let index = ids.iter().position(|&id| id == current).unwrap_or(0) as u32;
        let r = plan.rect(current)?;
        Some((index, ids.len() as u32, r.width.max(0) as u32, r.height.max(0) as u32))
    }

    /// Note modifier key `key` (evdev code, pressed, keysym) from the app, or none held (`None`:
    /// the view lost the keyboard), for our shortcuts (Ctrl+Alt+PgDn, F12, ...).
    fn host_modifiers(&mut self, key: Option<(u32, bool, u32)>) {
        let Some(h) = self.hosted.as_mut() else { return };
        match key {
            None => h.held_mods.clear(),
            Some((code, true, keysym)) => {
                let Some(bit) = modifier_bit(code, keysym) else { return };
                h.held_mods.retain(|(c, _)| *c != code);
                h.held_mods.push((code, bit));
            }
            // What it was as it was pressed: a release names no keysym, or another level's.
            Some((code, false, _)) => h.held_mods.retain(|(c, _)| *c != code),
        }
        self.host_apply_modifiers();
    }

    /// Our shortcuts' modifiers from those held in the app.
    fn host_apply_modifiers(&mut self) {
        let Some(h) = self.hosted.as_ref() else { return };
        let (ctrl, alt, shift, logo) = modifiers(h.held_mods.iter().fold(0, |all, (_, bit)| all | bit));
        self.mods.ctrl = ctrl;
        self.mods.alt = alt;
        self.mods.shift = shift;
        self.mods.logo = logo;
    }

    /// Set the server's lock keys to the app's, if they changed (a focus-in after the
    /// view got the keyboard). Waits while there is no session yet.
    fn host_sync_locks(&mut self) {
        if self.session.is_none() {
            return;
        }
        let Some(h) = self.hosted.as_mut().filter(|h| !h.detached) else { return };
        let Some(locks) = h.locks else { return };
        let events = host_lock_events(std::mem::take(&mut h.focus_in), locks, h.locks_sent, &self.pressed);
        if !events.is_empty() {
            h.locks_sent = Some(locks);
            self.alt_alone = self.alt_down();
        }
        for ev in events {
            self.send(ev);
        }
    }

    /// A Scroll Lock press from the app's view went to the server, toggling its Scroll
    /// Lock: count it as our own window does, unless the app's keymap reports Scroll
    /// Lock (then its Locks message follows with the new state). The session loop is
    /// told too, so it keeps the state when the server asks for it again.
    pub(super) fn host_scroll_lock_pressed(&mut self) {
        let Some(h) = self.hosted.as_mut().filter(|h| !h.detached && !h.scroll_led) else { return };
        self.scroll_lock = !self.scroll_lock;
        if let Some(locks) = h.locks.as_mut() {
            *locks = *locks & !1 | u16::from(self.scroll_lock);
        }
        self.host_sync_locks();
    }

    /// How the desktop fits the app's view, when the app shows us or may again.
    pub(super) fn host_scaling(&self) -> Option<Scaling> {
        self.hosted.as_ref().map(|h| h.scaling)
    }

    /// The desktop (or the monitor shown) follows the app's view.
    pub(super) fn host_resizes(&self) -> bool {
        self.host_scaling() == Some(Scaling::Resize)
    }

    /// Fit the desktop to the app's view as `s` says, and tell the app. Resize: the
    /// desktop (or the monitor shown) takes the view's size; the smart sizings keep it
    /// (several monitors: their own sizes) and scale the picture.
    pub fn set_host_scaling(&mut self, s: Scaling) {
        let Some(h) = self.hosted.as_mut() else { return };
        h.wanted = s;
        self.apply_host_scaling();
    }

    /// The scaling asked for ([`set_host_scaling`](Self::set_host_scaling)) as far as
    /// the connection can do it now, told to the app.
    fn apply_host_scaling(&mut self) {
        let caps = self.caps;
        let Some(h) = self.hosted.as_mut() else { return };
        let s = allowed_scaling(h.wanted, caps);
        let changed = h.scaling != s;
        h.scaling = s;
        h.damage_all();
        let size = h.size;
        if changed {
            eprintln!("host: scaling {s:?}");
        }
        self.host_send(ToApp::Scaling(s));
        if self.plan.is_some() {
            self.relayout();
        } else {
            self.dynamic_resolution = s == Scaling::Resize;
            if let (true, Some(size)) = (self.dynamic_resolution && self.shown_by_app(), size) {
                self.follow_size_after(super::resize::even(size), Duration::ZERO);
            }
        }
        self.host_present();
    }

    /// What the connection can do, as its module says (at the start, and again if its
    /// server decides otherwise): kept for the session's own choices and told to the app,
    /// whose menus hide what it can't do. A desktop that can't be resized is scaled to
    /// its view instead; one that can from now on follows its window or tab again, where
    /// the settings ask for that.
    pub fn set_capabilities(&mut self, caps: remote::Capabilities) {
        let before = self.caps;
        self.caps = caps;
        self.host_send(ToApp::Capabilities(caps));
        // Several monitors first: a layout asked for fixes each one's size.
        if caps.monitors && !before.monitors {
            self.layout_begins();
        } else if !caps.monitors && before.monitors {
            self.layout_ends();
        }
        self.settle_resizing();
        if caps.resize && !before.resize {
            self.resize_begins();
        }
    }

    /// Whether the desktop follows its window or tab, as the settings ask and as far as
    /// the connection can now.
    pub(super) fn settle_resizing(&mut self) {
        let caps = self.caps;
        match self.hosted.as_ref().map(|h| (h.wanted, h.scaling)) {
            // The app's: the scaling asked for, as far as the connection can now.
            Some((wanted, now)) => {
                if allowed_scaling(wanted, caps) != now {
                    self.apply_host_scaling();
                }
            }
            // Ours. (Several monitors: the layout fixes each one's size.)
            None => self.dynamic_resolution = self.resize_wanted && caps.resize && self.plan.is_none() && !self.layout_asked.waits(),
        }
    }

    /// Tell the app, if there is one, what our own windows' titles would say of the
    /// session: its windows and tabs say it in their way.
    pub fn host_send_marks(&self) {
        self.host_send(ToApp::Marks(hostproto::Marks { view_only: self.view_only, unencrypted: self.unencrypted }));
    }

    /// While the app shows us, tell it which attempt to reconnect runs, or none.
    pub(super) fn host_send_reconnecting(&self) {
        if self.shown_by_app() {
            let (attempt, max) = self.reconnecting.unwrap_or_default();
            self.host_send(ToApp::Reconnecting { attempt, max });
        }
    }

    /// Send `m` to the app, if there is one. True if it goes.
    pub(super) fn host_send(&self, m: ToApp) -> bool {
        self.host_send_any(&m)
    }

    /// [`host_send`](Self::host_send) for any message, a borrowed clipboard chunk
    /// (`ToApp::clip_chunk`) among them. Never waits for the app: what its socket doesn't
    /// take now goes once it does, and an app that has stopped reading for good counts as
    /// gone.
    pub(super) fn host_send_any<M: hostproto::Encode + ?Sized>(&self, m: &M) -> bool {
        let Some(h) = self.hosted.as_ref() else { return false };
        match queue_watched(&h.chan, &h.attention, m) {
            Ok(true) => true,
            Ok(false) => {
                self.host_flush_later();
                true
            }
            Err(e) => {
                eprintln!("host: {e}");
                if matches!(e, hostproto::Error::Stalled(_)) {
                    // Read as the app's end closed (see `host_readable`).
                    let _ = h.chan.socket().shutdown(std::net::Shutdown::Both);
                }
                false
            }
        }
    }

    /// How much of what was sent to the app waits for it to read.
    pub(super) fn host_queued(&self) -> usize {
        self.hosted.as_ref().map_or(0, |h| h.chan.queued())
    }

    /// Write the rest of what was sent to the app as its socket takes it.
    fn host_flush_later(&self) {
        let Some(h) = self.hosted.as_ref().filter(|h| !h.flushing.get()) else { return };
        let watch = match h.chan.socket().try_clone() {
            Ok(s) => s,
            // The next message tries again.
            Err(e) => return eprintln!("host socket: {e}"),
        };
        let added = self.loop_handle.insert_source(Generic::new(watch, Interest::WRITE, Mode::Level), |_, _, app: &mut App| {
            let Some(h) = app.hosted.as_ref() else { return Ok(PostAction::Remove) };
            let left = h.chan.flush();
            if let Ok(false) = left {
                return Ok(PostAction::Continue);
            }
            if let Err(e) = left {
                eprintln!("host: {e}");
            }
            h.flushing.set(false);
            Ok(PostAction::Remove)
        });
        match added {
            Ok(_) => h.flushing.set(true),
            Err(e) => eprintln!("event loop: {e}"),
        }
    }

    /// Tell the app which remote monitor it shows, if there is a choice.
    pub(super) fn host_send_monitor(&mut self) {
        let Some((index, count, width, height)) = self.host_monitors() else { return };
        self.host_send(ToApp::Monitor { index, count, width, height });
    }

    /// Show the next (`step` 1) or previous (-1) remote monitor in the app. False when
    /// the app doesn't show us or there is no choice.
    pub(super) fn host_switch_monitor(&mut self, step: i32) -> bool {
        if !self.shown_by_app() {
            return false;
        }
        let Some(plan) = self.plan.as_ref().filter(|p| p.layout.outputs.len() > 1 && !p.is_span()) else { return false };
        let ids: Vec<u32> = plan.layout.outputs.iter().map(|p| p.output_id).collect();
        let current = self.shown_monitor.unwrap_or(plan.primary);
        let at = ids.iter().position(|&id| id == current).unwrap_or(0) as i32;
        self.shown_monitor = Some(ids[(at + step).rem_euclid(ids.len() as i32) as usize]);
        // It takes the view's size, the one before its own again.
        self.relayout();
        self.host_damage_all();
        self.host_send_monitor();
        self.host_present();
        true
    }

    /// Draw what changed into a free buffer and tell the app; nothing while the app
    /// holds every buffer (the next release draws). With the GPU the picture is read
    /// back without waiting: the frame goes once the GPU is done (see
    /// [`host_finish_read`](Self::host_finish_read)).
    pub(super) fn host_present(&mut self) {
        // The GPU was lost, and the pool with it.
        if self.gpu.is_none() {
            if let Some(size) = self.hosted.as_ref().filter(|h| h.shared && !h.detached && !h.bufs.is_empty()).and_then(|h| h.size) {
                self.host_new_pool(size);
            }
        }
        if !self.host_finish_read(false) {
            return;
        }
        // The app shows the last picture it got (a tab that a session came back to from a
        // window of its own, too), or says that we are connecting.
        if self.picture_held() {
            return;
        }
        let shown = self.host_shows();
        let Shown { view, place, .. } = shown;
        // Scaled otherwise, or back in the app: so is the pointer.
        if self.host_size().is_some() && self.hosted.as_ref().is_some_and(|h| h.cursor.is_none() || h.drawn_as != Some(shown)) {
            self.host_cursor();
        }
        let Self { hosted, gpu, shared, .. } = self;
        let Some(h) = hosted.as_mut().filter(|h| !h.detached) else { return };
        let Some(size) = h.size else { return };
        if h.drawn_as.replace(shown) != Some(shown) {
            h.damage_all();
        }
        if h.unsent.is_empty() {
            return;
        }
        let Some(i) = h.bufs.iter().position(|b| !b.busy) else {
            h.perf.no_buffer += 1;
            return;
        };
        let stride = size.0 as usize * 4;
        let started = Instant::now();
        let rects = std::mem::take(&mut h.bufs[i].stale);
        let desk = shared.desktop();
        let (dw, dh) = (desk.width, desk.height);
        if dw == 0 || dh == 0 {
            h.bufs[i].stale = rects;
            return;
        }
        let src = view;
        let damage = std::mem::take(&mut h.unsent);
        h.bufs[i].busy = true;
        if let Some(g) = gpu.as_mut() {
            drop(desk);
            // A Reading only for a read that started, so that each GPU read stays paired
            // with its own buffer and damage (host_finish_one takes the oldest of each).
            let into = if h.shared { ReadInto::Shared(i) } else { ReadInto::Memory };
            let started_read = g.start_read(src, size, place, &rects, into);
            if let Ok(true) = started_read {
                h.reading.push_back(Reading { pool: h.pool, buffer: i, rects, damage, started, spent_ns: started.elapsed().as_nanos() as u64 });
                let fence = g.take_read_fence();
                self.host_wait_read(fence);
                return;
            }
            // Nothing in flight (no desktop texture yet, or a failure): the buffer and
            // what it lacks stay as they were, for the next present.
            h.bufs[i].busy = false;
            h.bufs[i].stale = rects;
            h.unsent = damage;
            if let Err(e) = started_read {
                // A failure would come back with every change (a tab larger than the
                // GPU's textures, no memory for its buffers): the CPU copy draws the
                // tab from now on, as shm does for a window (once the graphics
                // pipeline has the desktop, the session ends instead).
                self.lose_gpu(&format!("host: drawing the tab: {e}"));
                if self.gpu.is_none() {
                    self.host_present();
                }
            }
            return;
        }
        if !desk.has_pixels() {
            h.bufs[i].busy = false;
            h.bufs[i].stale = rects;
            return;
        }
        let Some(map) = h.bufs[i].map.as_mut() else { return };
        let dst = map.as_mut_slice();
        copy_scaled(&desk.pixels, (dw, dh), src, dst, size, stride, place, &rects);
        drop(desk);
        let took = started.elapsed().as_nanos() as u64;
        h.perf.draw_ns += took;
        h.perf.draw_max_ns = h.perf.draw_max_ns.max(took);
        self.host_send_frame(i, damage);
    }

    /// Tell the app buffer `i` holds a new picture (`damage` changed).
    fn host_send_frame(&mut self, i: usize, damage: Vec<Rect>) {
        let Some(h) = self.hosted.as_mut() else { return };
        h.perf.sent += 1;
        h.undrawn_since.get_or_insert_with(Instant::now);
        let damage = damage.into_iter().map(|r| hostproto::Rect { x: r.x.max(0) as u32, y: r.y.max(0) as u32, width: r.width.max(0) as u32, height: r.height.max(0) as u32 }).collect();
        let frame = ToApp::Frame { pool: h.pool, buffer: i as u8, damage };
        self.host_send(frame);
        self.shown_once = true;
        // Sent is as good as shown, unless the app has stopped drawing them (the tab
        // isn't shown): then the timer acknowledges them one at a time (HIDDEN_AFTER).
        if !self.pending_acks.is_empty() && !self.not_shown(Instant::now()) {
            self.flush_acks();
        }
        self.check_shown();
    }

    /// Finish the read-backs in flight that the GPU is done with, oldest first (`wait`:
    /// wait for them): their frames go to the app in order. True if another read can
    /// start.
    fn host_finish_read(&mut self, wait: bool) -> bool {
        while self.gpu.as_ref().is_some_and(|g| g.reading()) && self.host_finish_one(wait) {}
        // Readings left with no read in flight (the GPU was lost, and its reads with it):
        // their buffers are free again and lack what those reads were to bring.
        if self.gpu.as_ref().is_none_or(|g| !g.reading()) {
            if let Some(h) = self.hosted.as_mut() {
                for r in std::mem::take(&mut h.reading) {
                    if r.pool != h.pool {
                        continue;
                    }
                    if let Some(b) = h.bufs.get_mut(r.buffer) {
                        b.busy = false;
                        for x in r.rects {
                            add_damage(&mut b.stale, x);
                        }
                    }
                    for x in r.damage {
                        add_damage(&mut h.unsent, x);
                    }
                }
            }
        }
        self.gpu.as_ref().is_none_or(|g| g.can_start_read())
    }

    /// Finish the oldest read-back in flight, if the GPU is done with it (`wait`: wait
    /// for it): its frame goes to the app (or nowhere, if the pool changed or the app is
    /// gone). False if the GPU isn't done yet.
    fn host_finish_one(&mut self, wait: bool) -> bool {
        let Self { hosted, gpu, .. } = self;
        let Some(g) = gpu.as_mut().filter(|g| g.reading()) else { return true };
        // Each GPU read has its Reading, in the same order.
        debug_assert_eq!(hosted.as_ref().map_or(0, |h| h.reading.len()), g.reads(), "the tab's Readings and the GPU's reads out of step");
        let started = Instant::now();
        let target = hosted.as_mut().and_then(|h| {
            let r = h.reading.front()?;
            if h.detached || r.pool != h.pool {
                return None;
            }
            let stride = h.size?.0 as usize * 4;
            Some((h.bufs.get_mut(r.buffer)?.map.as_mut()?.as_mut_slice(), stride))
        });
        let stride = target.as_ref().map_or(0, |t| t.1);
        let done = g.finish_read(target.map(|t| t.0), stride, wait);
        if matches!(done, Ok(false)) {
            return false;
        }
        if let Err(e) = done {
            // The GPU failed (lost context, no memory): the CPU copy draws the tab from
            // now on. The read is gone (finish_read drops it on an error); its Reading
            // and the others are given back by host_finish_read once no read is left.
            self.lose_gpu(&format!("host: reading the tab's picture: {e}"));
            return true;
        }
        let Some(h) = hosted.as_mut() else { return true };
        let Some(r) = h.reading.pop_front() else { return true };
        if h.detached || r.pool != h.pool {
            return true;
        }
        let spent = r.spent_ns + started.elapsed().as_nanos() as u64;
        let ready = r.started.elapsed().as_nanos() as u64;
        h.perf.draw_ns += spent;
        h.perf.draw_max_ns = h.perf.draw_max_ns.max(spent);
        h.perf.ready_ns += ready;
        h.perf.ready_max_ns = h.perf.ready_max_ns.max(ready);
        self.host_send_frame(r.buffer, r.damage);
        true
    }

    /// Send the picture just started once the GPU is done with it, and the next one if
    /// there is more to show: when `fence` says so, else by looking every little while.
    fn host_wait_read(&mut self, fence: Option<std::os::fd::OwnedFd>) {
        let waits = fence.is_some_and(|fd| {
            self.loop_handle
                .insert_source(Generic::new(fd, Interest::READ, Mode::Level), |_, _, app: &mut App| {
                    if let Some(h) = app.hosted.as_mut() {
                        h.fences = h.fences.saturating_sub(1);
                    }
                    if app.host_finish_read(false) {
                        app.host_present();
                    }
                    // Not seen as done yet, and nothing else would look again.
                    if app.gpu.as_ref().is_some_and(|g| g.reading()) && app.hosted.as_ref().is_some_and(|h| h.fences == 0) {
                        app.host_poll_soon();
                    }
                    Ok(PostAction::Remove)
                })
                .is_ok()
        });
        match self.hosted.as_mut() {
            Some(h) if waits => h.fences += 1,
            _ => self.host_poll_soon(),
        }
    }

    /// Check the read-back in flight every little while until it is done, then send
    /// the next frame if there is more to show.
    fn host_poll_soon(&mut self) {
        let Some(h) = self.hosted.as_mut() else { return };
        if h.polling {
            return;
        }
        h.polling = true;
        let _ = self.loop_handle.insert_source(Timer::from_duration(READ_POLL), |_, _, app: &mut App| {
            if app.host_finish_read(false) {
                app.host_present();
            }
            if app.gpu.as_ref().is_some_and(|g| g.reading()) {
                return TimeoutAction::ToDuration(READ_POLL);
            }
            if let Some(h) = app.hosted.as_mut() {
                h.polling = false;
            }
            TimeoutAction::Drop
        });
    }

    /// The remote pointer shape changed: tell the app.
    pub(super) fn host_cursor(&mut self) {
        // Over the test panel, the arrow stays.
        if self.test_over() {
            return;
        }
        let Some(h) = self.hosted.as_ref().filter(|h| !h.detached) else { return };
        // Relative mouse mode hides the local cursor while the pointer is locked.
        let shape = if self.rel.locked() { CursorShape::Hidden } else { self.cursor.clone() };
        let scale = match &shape {
            CursorShape::Image(img) => cursor_scale(self.host_shows(), img.width.max(img.height)),
            _ => 1.0,
        };
        if h.cursor.as_ref().is_some_and(|(c, s)| same_cursor(c, &shape) && *s == scale) {
            return;
        }
        let m = match &shape {
            CursorShape::Default => ToApp::CursorNamed("default".into()),
            CursorShape::Hidden => ToApp::CursorHidden,
            CursorShape::Image(img) if img.is_invisible() => ToApp::CursorHidden,
            // Too large for a message: an arrow is better than the shape before it.
            CursorShape::Image(img) if !hostproto::image_fits(img.width, img.height) => ToApp::CursorNamed("default".into()),
            CursorShape::Image(img) => ToApp::Cursor { width: img.width, height: img.height, hot_x: img.hotspot_x.min(img.width.saturating_sub(1)), hot_y: img.hotspot_y.min(img.height.saturating_sub(1)), scale, pixels: img.argb.clone() },
        };
        if self.host_send(m) {
            if let Some(h) = self.hosted.as_mut() {
                h.cursor = Some((shape, scale));
            }
        }
    }
}

/// What `draw` makes at `scale`, or lower by `step` at a time (to 1) until its image, of
/// `size`, goes in one message to the app; and the scale that was.
pub(super) fn drawn_to_fit<T>(scale: f64, step: f64, draw: impl Fn(f64) -> Option<T>, size: impl Fn(&T) -> (u32, u32)) -> Option<(T, f64)> {
    let mut s = scale.max(1.0);
    loop {
        let drawn = draw(s)?;
        let (w, h) = size(&drawn);
        if hostproto::image_fits(w, h) {
            return Some((drawn, s));
        }
        if s <= 1.0 {
            return None;
        }
        s = (s - step).max(1.0);
    }
}

/// The scaling asked for, as far as the connection can do it: a desktop that can't be
/// resized is stretched to its view (mstsc's smart sizing) instead.
fn allowed_scaling(s: Scaling, caps: remote::Capabilities) -> Scaling {
    match s {
        Scaling::Resize if !caps.resize => Scaling::Stretch,
        s => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_desktop_that_cant_be_resized_is_scaled_instead() {
        use remote::Capabilities as C;
        let fixed = C { resize: false, ..C::ALL };
        for s in [Scaling::Resize, Scaling::Stretch, Scaling::Fit] {
            assert_eq!(allowed_scaling(s, C::ALL), s);
        }
        assert_eq!(allowed_scaling(Scaling::Resize, fixed), Scaling::Stretch);
        assert_eq!(allowed_scaling(Scaling::Stretch, fixed), Scaling::Stretch);
        assert_eq!(allowed_scaling(Scaling::Fit, fixed), Scaling::Fit);
    }

    /// An app of 1.6.2 or before that refuses us reads our Hello and nothing more, its
    /// socket open: told from one that reads, and from one that is only slow, which keeps
    /// its tab however long it takes (review 2026-12-26 #2).
    #[test]
    fn an_app_that_refused_us_is_told_from_a_slow_one() {
        let (mut app, sock) = Channel::pair().unwrap();
        let session = Channel::new(sock);
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let mut read = |n: usize| (0..n).for_each(|_| drop(app.recv::<ToApp>().unwrap()));
        let hello = || {
            let a = Attention::new();
            session.queue(&ToApp::Hello { version: hostproto::VERSION, dmabuf: false, own_window: true, fullscreen: false }).unwrap();
            a.sent(session.unread());
            queue_watched(&session, &a, &ToApp::Title("t".into())).unwrap();
            a
        };
        // Slow: nothing read at all, whatever else it is sent, and it isn't given up on.
        let a = hello();
        for s in [0, 1, 10, 100] {
            queue_watched(&session, &a, &ToApp::Scaling(Scaling::Resize)).unwrap();
            assert!(still_reads(&session, &a, at(s)) && !a.reads());
        }
        // Then it reads all of it, and what it is sent next.
        read(6);
        assert!(still_reads(&session, &a, at(101)) && !a.reads());
        read(1);
        assert!(still_reads(&session, &a, at(200)) && a.reads());
        // Refused: the Hello read (with what came by then), more sent, and not a word of
        // that read.
        let b = hello();
        read(2);
        queue_watched(&session, &b, &ToApp::Scaling(Scaling::Resize)).unwrap();
        assert!(still_reads(&session, &b, at(1)));
        queue_watched(&session, &b, &ToApp::WantAttach).unwrap();
        assert!(still_reads(&session, &b, at(3)));
        assert!(!still_reads(&session, &b, at(4)) && !b.reads());
    }

    #[test]
    fn a_panel_too_large_for_a_message_is_drawn_smaller() {
        // The statistics' panel, about 713x200 at scale 1.
        let draw = |s: f64| Some(((713.0 * s) as u32, (200.0 * s) as u32));
        let at = |scale: f64| drawn_to_fit(scale, 0.5, draw, |&d| d).unwrap();
        assert_eq!(at(1.0), ((713, 200), 1.0));
        assert_eq!(at(2.0), ((1426, 400), 2.0));
        assert!(!hostproto::image_fits(2139, 600));
        assert_eq!(at(3.0), ((1782, 500), 2.5));
        // One that never fits isn't sent, and nothing drawn is nothing.
        assert!(drawn_to_fit(2.0, 0.5, |_| Some(()), |_| (5000, 5000)).is_none());
        assert!(drawn_to_fit(2.0, 0.5, |_| None::<()>, |_| (1, 1)).is_none());
    }

    #[test]
    fn fits_keep_the_shape() {
        let r = |x, y, width, height| Rect { x, y, width, height };
        assert_eq!(fit((1920, 1080), (1000, 1000), false), r(0, 0, 1000, 1000));
        assert_eq!(fit((1920, 1080), (1000, 1000), true), r(0, 218, 1000, 563));
        assert_eq!(fit((1920, 1080), (960, 540), true), r(0, 0, 960, 540));
        assert_eq!(fit((2560, 1440), (3000, 900), true), r(700, 0, 1600, 900));
        // Bars are black in the copy without a GPU.
        let src = vec![9u8; 2 * 2 * 4];
        let mut dst = vec![1u8; 4 * 2 * 4];
        let all = r(0, 0, 2, 2);
        copy_scaled(&src, (2, 2), all, &mut dst, (4, 2), 16, fit((2, 2), (4, 2), true), &[r(0, 0, 4, 2)]);
        assert_eq!(&dst[..4], &[0, 0, 0, 0]);
        assert_eq!(&dst[4..8], &[9, 9, 9, 9]);
        assert_eq!(&dst[12..16], &[0, 0, 0, 0]);
    }

    #[test]
    fn modifiers_from_the_apps_keys() {
        let mut held = 0;
        for code in [29, 56] {
            held |= modifier_bit(code, 0).unwrap();
        }
        assert_eq!(modifiers(held), (true, true, false, false));
        held &= !modifier_bit(29, 0).unwrap();
        assert_eq!(modifiers(held), (false, true, false, false));
        assert_eq!(modifiers(modifier_bit(97, 0).unwrap() | modifier_bit(54, 0).unwrap() | modifier_bit(126, 0).unwrap()), (true, false, true, true));
        // AltGr and letters are no modifiers here.
        assert_eq!(modifier_bit(100, 0), None);
        assert_eq!(modifier_bit(30, 0), None);
        // The layout's word first: the right Alt as an Alt or as AltGr, the right Ctrl as a
        // level key.
        assert_eq!(modifiers(modifier_bit(100, Keysym::Alt_R.raw()).unwrap()), (false, true, false, false));
        assert_eq!(modifier_bit(100, Keysym::ISO_Level3_Shift.raw()), None);
        assert_eq!(modifier_bit(97, Keysym::ISO_Level5_Shift.raw()), None);
    }

    #[test]
    fn tab_points_map_onto_the_desktop() {
        let r = |x, y, width, height| Rect { x, y, width, height };
        assert_eq!(to_desktop((0.0, 0.0), r(0, 0, 800, 600), r(0, 0, 1600, 1200)), (0, 0));
        assert_eq!(to_desktop((400.0, 300.0), r(0, 0, 800, 600), r(0, 0, 1600, 1200)), (800, 600));
        assert_eq!(to_desktop((799.9, 599.9), r(0, 0, 800, 600), r(0, 0, 1600, 1200)), (1599, 1199));
        assert_eq!(to_desktop((5000.0, -3.0), r(0, 0, 800, 600), r(0, 0, 800, 600)), (799, 0));
        // The second of two 1920x1080 monitors, shown at half size.
        assert_eq!(to_desktop((0.0, 0.0), r(0, 0, 960, 540), r(1920, 0, 1920, 1080)), (1920, 0));
        assert_eq!(to_desktop((959.9, 539.9), r(0, 0, 960, 540), r(1920, 0, 1920, 1080)), (3839, 1079));
        // In a 1000x540 tab, bars of 20 at the sides: their pixels go to the nearest edge.
        let place = fit((1920, 1080), (1000, 540), true);
        assert_eq!(place, r(20, 0, 960, 540));
        assert_eq!(to_desktop((20.0, 0.0), place, r(1920, 0, 1920, 1080)), (1920, 0));
        assert_eq!(to_desktop((5.0, 100.0), place, r(1920, 0, 1920, 1080)), (1920, 200));
        assert_eq!(to_desktop((990.0, 539.9), place, r(1920, 0, 1920, 1080)), (3839, 1079));
    }

    #[test]
    fn the_cpu_copy_takes_damage_at_one_to_one_and_scales_otherwise() {
        // A 2x2 desktop: pixel values 1, 2, 3, 4.
        let src: Vec<u8> = [1u8, 2, 3, 4].iter().flat_map(|v| [*v; 4]).collect();
        let mut dst = vec![0u8; 16];
        let all = Rect { x: 0, y: 0, width: 2, height: 2 };
        copy_scaled(&src, (2, 2), all, &mut dst, (2, 2), 8, all, &[Rect { x: 1, y: 1, width: 1, height: 1 }]);
        assert_eq!(dst[12..16], [4; 4]);
        assert_eq!(dst[..12], [0; 12], "only the damage");
        let mut big = vec![0u8; 4 * 4 * 4];
        let whole = Rect { x: 0, y: 0, width: 4, height: 4 };
        copy_scaled(&src, (2, 2), all, &mut big, (4, 4), 16, whole, &[whole]);
        assert_eq!(big[0], 1);
        assert_eq!(big[3 * 4], 2);
        assert_eq!(big[3 * 16 + 3 * 4], 4);
    }

    /// Drawing only what a change touches leaves the tab as drawing all of it does.
    #[test]
    fn a_change_shown_scaled_redraws_the_pixels_it_shows_in() {
        let r = |x, y, width, height| Rect { x, y, width, height };
        let desk = (23u32, 17u32);
        let mut seed = 7u32;
        let mut next = |n: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) % n
        };
        let views = [r(0, 0, 23, 17), r(4, 3, 12, 9)];
        // Smaller, larger, and stretched unevenly; all of the tab, or with bars.
        for (view, out, keep) in views.iter().flat_map(|&v| [(9, 7), (50, 41), (31, 8), (12, 40)].into_iter().flat_map(move |o| [(v, o, false), (v, o, true)])) {
            let place = fit((view.width as u32, view.height as u32), out, keep);
            let stride = out.0 as usize * 4;
            let whole = r(0, 0, out.0 as i32, out.1 as i32);
            let mut src = vec![0u8; (desk.0 * desk.1 * 4) as usize];
            let mut part = vec![0u8; stride * out.1 as usize];
            for _ in 0..60 {
                let (x, y) = (next(desk.0), next(desk.1));
                let damage = r(x as i32, y as i32, 1 + next(desk.0 - x) as i32, 1 + next(desk.1 - y) as i32);
                for y in damage.y..damage.y + damage.height {
                    for x in damage.x..damage.x + damage.width {
                        src[((y * desk.0 as i32 + x) * 4) as usize..][..4].fill(next(256) as u8);
                    }
                }
                let rects: Vec<Rect> = intersect(damage, view).and_then(|d| sampled(d, view, place)).into_iter().collect();
                copy_scaled(&src, desk, view, &mut part, out, stride, place, &rects);
                let mut all = vec![1u8; part.len()];
                copy_scaled(&src, desk, view, &mut all, out, stride, place, &[whole]);
                assert!(part == all, "{damage:?} of {view:?} in {place:?} of {out:?}");
            }
        }
        // A rectangle over a bar and the picture is black in the bar.
        let (src, place) = (vec![9u8; 2 * 2 * 4], r(2, 0, 2, 2));
        let mut dst = vec![1u8; 6 * 2 * 4];
        copy_scaled(&src, (2, 2), r(0, 0, 2, 2), &mut dst, (6, 2), 24, place, &[r(1, 0, 2, 1), r(5, 1, 1, 1), r(0, 1, 1, 1)]);
        let px: Vec<u8> = dst.as_chunks::<4>().0.iter().map(|p| p[0]).collect();
        assert_eq!(px, [1, 0, 9, 1, 1, 1, 0, 1, 1, 1, 1, 0]);
    }

    #[test]
    fn the_scaled_copy_samples_as_the_per_pixel_formula_did() {
        // A 7x5 desktop of distinct pixels, a 5x4 view of it from (1, 1), shown in a
        // 9x8 output with margins on every side (placed at 2,1, 6x5), and a row stride
        // wider than the output.
        let (dw, dh) = (7usize, 5usize);
        let src: Vec<u8> = (0..dw * dh).flat_map(|i| [i as u8, (i * 3) as u8, (i * 7) as u8, 0xFF]).collect();
        let view = Rect { x: 1, y: 1, width: 5, height: 4 };
        let place = Rect { x: 2, y: 1, width: 6, height: 5 };
        let (ow, oh, stride) = (9usize, 8usize, 9 * 4 + 8);
        let mut dst = vec![0xAA; stride * oh];
        copy_scaled(&src, (dw as u32, dh as u32), view, &mut dst, (ow as u32, oh as u32), stride, place, &[Rect { x: 0, y: 0, width: ow as i32, height: oh as i32 }]);
        let (vx, vy, vw, vh, px, py, pw, ph) = (1, 1, 5, 4, 2, 1, 6, 5);
        for y in 0..oh {
            for x in 0..ow {
                let got = &dst[y * stride + x * 4..][..4];
                if y < py || y >= py + ph || x < px || x >= px + pw {
                    assert_eq!(got, [0; 4], "margin at {x},{y}");
                } else {
                    let sy = vy + ((y - py) * vh / ph).min(vh - 1);
                    let sx = vx + ((x - px) * vw / pw).min(vw - 1);
                    assert_eq!(got, &src[(sy * dw + sx) * 4..][..4], "pixel {x},{y}");
                }
            }
            assert_eq!(dst[y * stride + ow * 4..(y + 1) * stride], [0xAA; 8], "past the row, untouched");
        }
    }

    /// The pointer is scaled with the desktop (review 2026-12-26 #42).
    #[test]
    fn the_pointer_is_scaled_as_the_desktop() {
        let shown = |from: i32, to: i32| Shown { view: Rect { x: 0, y: 0, width: from, height: 100 }, place: Rect { x: 0, y: 0, width: to, height: 100 }, gpu: true };
        assert_eq!(cursor_scale(shown(1920, 1920), 32), 1.0);
        assert_eq!(cursor_scale(shown(1920, 960), 32), 0.5);
        assert_eq!(cursor_scale(shown(800, 1600), 32), 2.0);
        assert_eq!(cursor_scale(shown(0, 1600), 32), 1.0);
        assert_eq!(cursor_scale(shown(800, 1600), 2000), 1.0);
        assert_eq!(cursor_scale(shown(8000, 2), 32), hostproto::CURSOR_SCALE_MIN);
    }

    #[test]
    fn repeated_cursors_are_the_same() {
        use crate::cursor::CursorImage;
        let img = |v| std::sync::Arc::new(CursorImage { width: 1, height: 1, hotspot_x: 0, hotspot_y: 0, argb: vec![v; 4] });
        assert!(same_cursor(&CursorShape::Image(img(1)), &CursorShape::Image(img(1))));
        assert!(!same_cursor(&CursorShape::Image(img(1)), &CursorShape::Image(img(2))));
        assert!(!same_cursor(&CursorShape::Default, &CursorShape::Hidden));
    }

    #[test]
    fn evdev_buttons_map() {
        assert!(matches!(button(BTN_LEFT), Some(MouseButton::Left)));
        assert!(matches!(button(BTN_EXTRA), Some(MouseButton::X2)));
        assert!(button(0x200).is_none());
    }
}

/// What sets the server's lock keys to the app's `locks` (RDP toggle flags): a focus-in
/// when the view just got the keyboard, a synchronize when they differ from those
/// `sent`, else nothing. Both carry a Synchronize, which sets every key up on the server,
/// so the modifiers still `pressed` (scancodes) follow as key-downs, as in our window.
fn host_lock_events(focus_in: bool, locks: u16, sent: Option<u16>, pressed: &std::collections::HashSet<u32>) -> Vec<InputEvent> {
    let sync = if focus_in {
        InputEvent::FocusIn { toggle_states: locks }
    } else if sent != Some(locks) {
        InputEvent::SyncLocks { toggle_states: locks }
    } else {
        return Vec::new();
    };
    let mut held: Vec<u32> = pressed.iter().copied().filter(|&sc| crate::keymap::is_modifier(sc)).collect();
    held.sort_unstable();
    let mut events = vec![sync];
    events.extend(held.into_iter().map(|scancode| InputEvent::Key { scancode, down: true, repeat: false, keysym: 0 }));
    events
}

/// The server's lock keys (RDP toggle flags) for the app's `locks`: Num and Caps Lock as
/// the app has them, Scroll Lock as our count `scroll` has it. The app reads Scroll Lock
/// from its keymap's LED, which many keymaps don't have (it then stays off whatever the
/// key did), so the count is what holds, as in our own window. Once the app reports it
/// on, its keymap has the LED (`led`): from then on the app's Scroll Lock is right, and
/// the count takes it.
fn tab_locks(locks: hostproto::Locks, led: &mut bool, scroll: &mut bool) -> u16 {
    *led |= locks.scroll;
    if *led {
        *scroll = locks.scroll;
    }
    u16::from(hostproto::Locks { scroll: *scroll, ..locks }.toggle_flags())
}

/// Whether the app's key event is an auto-repeat (a press of a key already held),
/// keeping `held` up to date.
fn is_repeat(held: &mut Vec<u32>, code: u32, pressed: bool) -> bool {
    if !pressed {
        held.retain(|&c| c != code);
        return false;
    }
    if held.contains(&code) {
        return true;
    }
    held.push(code);
    false
}

/// A message from the app as `--debug=host` prints it: None for the frequent ones
/// (pointer motion, the clipboard's data). Keys show no key code and no keysym, only that
/// one went down or up: a typed password would otherwise be in the log.
fn debug_line(m: &ToSession) -> Option<String> {
    match m {
        ToSession::Pointer { .. } | ToSession::Release { .. } | ToSession::ClipData { .. } => None,
        ToSession::Key { pressed, .. } => Some(format!("Key {{ pressed: {pressed} }}")),
        ToSession::Focus { focused, keys, locks } => Some(format!("Focus {{ focused: {focused}, keys held: {}, locks: {locks:?} }}", keys.len())),
        // Arguments may name a document.
        ToSession::StartProgram { id, program, .. } => Some(format!("StartProgram {{ id: {id}, program: {program:?} }}")),
        m => Some(format!("{m:?}")),
    }
}

#[cfg(test)]
mod debug_tests {
    use super::*;

    #[test]
    fn a_key_held_in_the_app_repeats_only_after_its_first_press() {
        let mut held = Vec::new();
        assert!(!is_repeat(&mut held, 50, true));
        assert!(is_repeat(&mut held, 50, true));
        assert!(!is_repeat(&mut held, 29, true));
        assert!(!is_repeat(&mut held, 50, false));
        assert!(!is_repeat(&mut held, 50, true), "pressed again after its release");
        assert_eq!(held, [29, 50]);
    }

    #[test]
    fn the_host_debug_log_shows_no_key_codes() {
        assert_eq!(debug_line(&ToSession::Key { code: 30, pressed: true, keysym: 0x61 }).unwrap(), "Key { pressed: true }");
        let focus = debug_line(&ToSession::Focus { focused: true, keys: vec![29, 56], locks: Default::default() }).unwrap();
        assert!(!focus.contains("29") && !focus.contains("56"), "{focus}");
        assert_eq!(debug_line(&ToSession::Attach).unwrap(), "Attach");
        let start = ToSession::StartProgram { id: 1, program: "||word".into(), arguments: "secret.docx".into() };
        assert_eq!(debug_line(&start).unwrap(), "StartProgram { id: 1, program: \"||word\" }");
    }

    #[test]
    fn the_servers_lock_keys_follow_the_apps() {
        use std::collections::HashSet;
        let none = HashSet::new();
        let num = u16::from(hostproto::Locks { num: true, ..Default::default() }.toggle_flags());
        assert_eq!(num, 0x2);
        // The view gets the keyboard: a focus-in with the app's locks, whatever was sent.
        assert_eq!(host_lock_events(true, num, None, &none), [InputEvent::FocusIn { toggle_states: num }]);
        assert_eq!(host_lock_events(true, num, Some(num), &none), [InputEvent::FocusIn { toggle_states: num }]);
        // A change while it has it: a synchronize, held modifiers pressed again after.
        let ctrl: HashSet<u32> = [0x1d, 0x1e].into();
        assert_eq!(host_lock_events(false, 0x6, Some(num), &ctrl), [InputEvent::SyncLocks { toggle_states: 0x6 }, InputEvent::Key { scancode: 0x1d, down: true, repeat: false, keysym: 0 }]);
        // No change: nothing.
        assert!(host_lock_events(false, num, Some(num), &ctrl).is_empty());
    }

    /// Scroll Lock in a tab is our count while the app's keymap has no Scroll Lock LED
    /// (its Scroll Lock always off): a focus-in or a Num Lock change keeps it on.
    #[test]
    fn the_tabs_scroll_lock_is_counted() {
        use hostproto::Locks;
        let (mut led, mut scroll) = (false, false);
        assert_eq!(tab_locks(Locks { num: true, ..Default::default() }, &mut led, &mut scroll), 0x2);
        // A press counted (host_scroll_lock_pressed), then the app's next focus-in and
        // Num Lock change, both with its Scroll Lock off.
        scroll = true;
        assert_eq!(tab_locks(Locks { num: true, ..Default::default() }, &mut led, &mut scroll), 0x3);
        assert_eq!(tab_locks(Locks::default(), &mut led, &mut scroll), 0x1);
        assert!(scroll && !led, "the count holds, for our own window too");
    }

    /// Once the app reports Scroll Lock on, its keymap has the LED: its Scroll Lock is
    /// taken from then on, off included, and the count follows it.
    #[test]
    fn the_apps_scroll_lock_holds_once_it_reports_one() {
        use hostproto::Locks;
        let (mut led, mut scroll) = (false, false);
        assert_eq!(tab_locks(Locks { scroll: true, ..Default::default() }, &mut led, &mut scroll), 0x1);
        assert!(led && scroll);
        assert_eq!(tab_locks(Locks { caps: true, ..Default::default() }, &mut led, &mut scroll), 0x4);
        assert!(!scroll, "our window starts from the app's Scroll Lock");
    }
}
