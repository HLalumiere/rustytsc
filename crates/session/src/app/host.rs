//! Hosted mode (`--host-fd`, PLAN.md "The app" §5): the rustytsc app shows this session
//! in a tab. No window of our own: each change is drawn into a pool of shared-memory
//! buffers at the tab's size and the app is told which part changed; the tab's
//! keyboard and mouse come back over the same socket and go the same way as a window's.
//!
//! Pacing: a buffer is drawn into only once the app has released it (it is shown), so
//! frames follow the tab's real presentation; graphics frames are acknowledged once
//! their picture has been sent.

use std::os::unix::net::UnixStream;

use freerdp::{InputEvent, MouseButton, Rect};
use hostproto::{fourcc, shm, BufferInfo, BufferKind, Channel, ToApp, ToSession};
use smithay_client_toolkit::reexports::calloop::generic::Generic;
use smithay_client_toolkit::reexports::calloop::{Interest, Mode, PostAction};

use super::{App, BTN_EXTRA, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, BTN_SIDE};
use crate::cursor::CursorShape;
use crate::desktop::add_damage;

/// Buffers in a pool: one shown while the next is drawn.
const POOL: usize = 2;

/// The app's side of things, while it hosts us.
pub struct Hosted {
    chan: Channel,
    /// The tab, in device pixels, once the app has said.
    size: Option<(u32, u32)>,
    /// The current pool's serial and buffers.
    pool: u32,
    bufs: Vec<Buf>,
    /// Changed since the last frame sent (the app's damage), in the tab's pixels.
    unsent: Vec<Rect>,
    /// The pointer's last place on the desktop (buttons go there).
    at: (i32, i32),
    /// The cursor last sent (the server repeats the same one often).
    cursor: Option<CursorShape>,
    /// Moved to a window of our own: no more frames to the app, and its going away no
    /// longer ends the session.
    detached: bool,
    /// For `--debug=stats`: what drawing for the tab costs.
    pub(super) perf: HostPerf,
}

/// Counters of the tab's drawing, for `--debug=stats`.
#[derive(Default, Clone, Copy)]
pub(super) struct HostPerf {
    /// Frames sent to the app.
    pub sent: u64,
    /// Time spent drawing them into the shared buffers (read-back or CPU copy).
    pub draw_ns: u64,
    pub draw_max_ns: u64,
    /// Times a change waited because the app held both buffers.
    pub no_buffer: u64,
}

/// Whether two cursor shapes look the same.
fn same_cursor(a: &CursorShape, b: &CursorShape) -> bool {
    match (a, b) {
        (CursorShape::Default, CursorShape::Default) | (CursorShape::Hidden, CursorShape::Hidden) => true,
        (CursorShape::Image(a), CursorShape::Image(b)) => std::sync::Arc::ptr_eq(a, b) || a == b,
        _ => false,
    }
}

/// One shared buffer: its mapping, whether the app holds it, and what it lacks.
struct Buf {
    map: shm::Mapping,
    busy: bool,
    stale: Vec<Rect>,
}

impl Hosted {
    /// The tab's rectangle, the whole buffer.
    fn full(&self) -> Option<Rect> {
        self.size.map(|(w, h)| Rect { x: 0, y: 0, width: w as i32, height: h as i32 })
    }

    /// `damage` (desktop pixels, the desktop `desk` big) changed: every buffer lacks it.
    /// Shown scaled, any change redraws the whole tab.
    fn add(&mut self, damage: &[Rect], desk: (u32, u32)) {
        if self.detached {
            return;
        }
        let Some(full) = self.full() else { return };
        let one_to_one = self.size == Some(desk);
        let rects: Vec<Rect> = if one_to_one { damage.to_vec() } else if damage.is_empty() { Vec::new() } else { vec![full] };
        for r in rects {
            add_damage(&mut self.unsent, r);
            for b in &mut self.bufs {
                add_damage(&mut b.stale, r);
            }
        }
    }
}

/// A desktop point for a point in the tab (device pixels), the tab showing the whole
/// desktop scaled to it.
fn to_desktop(p: (f64, f64), tab: (u32, u32), desk: (u32, u32)) -> (i32, i32) {
    let (tw, th) = (tab.0.max(1) as f64, tab.1.max(1) as f64);
    let (dw, dh) = (desk.0 as f64, desk.1 as f64);
    let x = (p.0 * dw / tw).floor().clamp(0.0, (dw - 1.0).max(0.0));
    let y = (p.1 * dh / th).floor().clamp(0.0, (dh - 1.0).max(0.0));
    (x as i32, y as i32)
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

/// Copy the desktop (BGRX, `desk` big) into `dst` (`out` big, `stride` a row): the
/// `rects` only at 1:1, else all of it, nearest pixel (without a GPU).
fn copy_scaled(src: &[u8], desk: (u32, u32), dst: &mut [u8], out: (u32, u32), stride: usize, rects: &[Rect]) {
    let (dw, dh) = (desk.0 as usize, desk.1 as usize);
    let (ow, oh) = (out.0 as usize, out.1 as usize);
    if dw == 0 || dh == 0 || src.len() < dw * dh * 4 {
        return;
    }
    if (dw, dh) == (ow, oh) {
        for r in rects {
            let r = crate::render::clip_rect(*r, out.0, out.1);
            let row = r.width as usize * 4;
            for y in r.y as usize..(r.y + r.height) as usize {
                let s = (y * dw + r.x as usize) * 4;
                let d = y * stride + r.x as usize * 4;
                dst[d..d + row].copy_from_slice(&src[s..s + row]);
            }
        }
        return;
    }
    for y in 0..oh {
        let sy = (y * dh / oh).min(dh - 1);
        for x in 0..ow {
            let sx = (x * dw / ow).min(dw - 1);
            let s = (sy * dw + sx) * 4;
            let d = y * stride + x * 4;
            dst[d..d + 4].copy_from_slice(&src[s..s + 4]);
        }
    }
}

impl App {
    /// Shown by the app over `sock`: say hello, and listen.
    pub fn attach_host(&mut self, sock: UnixStream) -> Result<(), String> {
        let watch = sock.try_clone().map_err(|e| format!("host socket: {e}"))?;
        let chan = Channel::new(sock);
        chan.send(&ToApp::Hello { version: hostproto::VERSION, dmabuf: false }).map_err(|e| e.to_string())?;
        chan.send(&ToApp::Title(self.title.clone())).map_err(|e| e.to_string())?;
        self.loop_handle
            .insert_source(Generic::new(watch, Interest::READ, Mode::Level), |_, _, app: &mut App| {
                Ok(if app.host_readable() { PostAction::Continue } else { PostAction::Remove })
            })
            .map_err(|e| format!("event loop: {e}"))?;
        self.hosted = Some(Hosted { chan, size: None, pool: 0, bufs: Vec::new(), unsent: Vec::new(), at: (0, 0), cursor: None, detached: false, perf: HostPerf::default() });
        // The tab's size comes first: the desktop starts at it. Wait for it a little.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while self.host_size().is_none() {
            let left = until.saturating_duration_since(std::time::Instant::now());
            let Some(h) = self.hosted.as_ref() else { return Err("the app closed the tab's connection".into()) };
            let mut p = libc::pollfd { fd: std::os::fd::AsRawFd::as_raw_fd(h.chan.socket()), events: libc::POLLIN, revents: 0 };
            // SAFETY: one valid pollfd.
            if left.is_zero() || unsafe { libc::poll(&mut p, 1, left.as_millis() as i32) } <= 0 {
                eprintln!("host: no tab size from the app; starting at the usual size");
                break;
            }
            if !self.host_readable() {
                return Err("the app closed the tab's connection".into());
            }
        }
        Ok(())
    }

    /// The tab's size in device pixels, when the app shows us and has said.
    pub fn host_size(&self) -> Option<(u32, u32)> {
        self.hosted.as_ref().and_then(|h| h.size)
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
        open || self.host_gone()
    }

    /// The app went away or misbehaved: end the session.
    fn host_gone(&mut self) -> bool {
        let detached = self.hosted.take().is_some_and(|h| h.detached);
        if detached {
            eprintln!("host: the app let go of the tab; the session stays in its window");
            self.draw_strip(); // no more Move to Tab
        } else {
            eprintln!("host: the app closed the tab's connection; disconnecting");
            if let Some(s) = &self.session {
                s.disconnect();
            }
        }
        false
    }

    /// The session moved out of a tab and the app still holds its end, so it can show
    /// it in a tab again.
    pub(super) fn can_go_to_tab(&self) -> bool {
        self.hosted.as_ref().is_some_and(|h| h.detached)
    }

    /// Ask the app for a tab (the strip's Move to Tab); it answers with Attach.
    pub(super) fn host_want_tab(&mut self) {
        let Some(h) = self.hosted.as_ref().filter(|h| h.detached) else { return };
        if let Err(e) = h.chan.send(&ToApp::WantTab) {
            eprintln!("host: {e}");
        }
    }

    /// Back into the tab: our window goes, and frames go to the app again once it sends
    /// the tab's size (a new pool).
    fn host_attach(&mut self) {
        let Some(h) = self.hosted.as_mut().filter(|h| h.detached) else { return };
        h.detached = false;
        h.size = None;
        h.bufs.clear();
        h.unsent.clear();
        h.cursor = None;
        if let Err(e) = h.chan.send(&ToApp::Attached) {
            eprintln!("host: {e}");
        }
        eprintln!("host: back in a tab");
        if self.win.as_ref().is_some_and(|w| w.fullscreen) {
            self.leave_fullscreen();
        }
        if self.overlay.is_some() {
            self.toggle_overlay();
        }
        self.strip = None;
        self.update_bar();
        self.shortcuts.release();
        if self.rel.active() {
            self.release_pointer();
        }
        self.rel.focus = None;
        self.shortcuts.focus = None;
        self.drop_test_panel();
        self.drop_notice();
        self.win = None;
        self.pointer_serial = None;
    }

    /// Move from the tab into a window of our own (it maps on its first configure and
    /// shows the desktop from then on); the app is told, and its tab goes.
    fn host_detach_to_window(&mut self) {
        let Some(h) = self.hosted.as_mut().filter(|h| !h.detached) else { return };
        h.detached = true;
        h.bufs.clear();
        h.unsent.clear();
        if let Err(e) = h.chan.send(&ToApp::Detached) {
            eprintln!("host: {e}");
        }
        eprintln!("host: moved to a window of its own");
        let qh = self.qh();
        self.create_window(&qh);
    }

    fn host_message(&mut self, m: ToSession) {
        if crate::flags::debug("host") && !matches!(m, ToSession::Pointer { .. } | ToSession::Release { .. }) {
            eprintln!("host: {m:?}");
        }
        let desk = {
            let d = self.shared.desktop();
            (d.width, d.height)
        };
        // In its own window: the tab's input and size no longer apply.
        if self.can_go_to_tab() && !matches!(m, ToSession::Attach | ToSession::Disconnect | ToSession::Release { .. }) {
            return;
        }
        match m {
            ToSession::Size { width, height, .. } => {
                self.host_resize((width, height));
                if self.dynamic_resolution {
                    self.follow_size(super::resize::even((width, height)));
                }
                self.host_present();
            }
            ToSession::Focus { focused: false, .. } => {
                for sc in std::mem::take(&mut self.pressed) {
                    self.send(InputEvent::Key { scancode: sc, down: false, repeat: false });
                }
                self.swallowed.clear();
            }
            ToSession::Focus { focused: true, .. } => {}
            ToSession::Key { code, pressed } => self.key(code, None, pressed, false),
            ToSession::Pointer { x, y } => {
                let Some(tab) = self.hosted.as_ref().and_then(|h| h.size) else { return };
                let (x, y) = to_desktop((x, y), tab, desk);
                if let Some(h) = self.hosted.as_mut() {
                    h.at = (x, y);
                }
                self.send(InputEvent::MouseMove { x, y });
            }
            ToSession::Button { button: code, pressed } => {
                let (Some(b), Some(h)) = (button(code), self.hosted.as_ref()) else { return };
                let (x, y) = h.at;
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
            ToSession::SendKeys(hostproto::Keys::CtrlAltDel) => self.send_ctrl_alt_del(),
            ToSession::Disconnect => {
                if let Some(s) = &self.session {
                    s.disconnect();
                }
            }
            ToSession::Detach(hostproto::Detach::Window) => self.host_detach_to_window(),
            ToSession::Attach => self.host_attach(),
            // Later steps of P5 and P6: clipboard, touch and pen, relative mouse,
            // detaching, smart sizing and statistics in a tab.
            other => {
                if crate::flags::debug("host") {
                    eprintln!("host: not handled yet: {other:?}");
                }
            }
        }
    }

    /// The tab is `size` now: a new pool at that size, all of it to draw.
    fn host_resize(&mut self, size: (u32, u32)) {
        let Some(h) = self.hosted.as_mut() else { return };
        if h.size == Some(size) && !h.bufs.is_empty() {
            return;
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
                    bufs.push(Buf { map, busy: false, stale: Vec::new() });
                }
                Err(e) => {
                    eprintln!("host: a {}x{} buffer: {e}", size.0, size.1);
                    return;
                }
            }
        }
        let info = BufferInfo { width: size.0, height: size.1, stride: stride as u32, format: fourcc::XRGB8888, offset: 0, modifier: 0 };
        h.pool += 1;
        h.size = Some(size);
        h.bufs = bufs;
        h.unsent.clear();
        let full = Rect { x: 0, y: 0, width: size.0 as i32, height: size.1 as i32 };
        for b in &mut h.bufs {
            b.stale.push(full);
        }
        h.unsent.push(full);
        if let Err(e) = h.chan.send(&ToApp::Buffers { serial: h.pool, kind: BufferKind::Shm, buffers: vec![info; POOL], fds }) {
            eprintln!("host: {e}");
        }
    }

    /// The desktop changed (`damage`, desktop pixels): note it for the tab.
    pub(super) fn host_damage(&mut self, damage: &[Rect]) {
        let desk = {
            let d = self.shared.desktop();
            (d.width, d.height)
        };
        if let Some(h) = self.hosted.as_mut() {
            h.add(damage, desk);
        }
    }

    /// Draw what changed into a free buffer and tell the app; nothing while both
    /// buffers are held (the next release draws).
    pub(super) fn host_present(&mut self) {
        let Self { hosted, gpu, shared, .. } = self;
        let Some(h) = hosted.as_mut().filter(|h| !h.detached) else { return };
        let Some(size) = h.size else { return };
        if h.unsent.is_empty() {
            return;
        }
        let Some(i) = h.bufs.iter().position(|b| !b.busy) else {
            h.perf.no_buffer += 1;
            return;
        };
        let stride = size.0 as usize * 4;
        let started = std::time::Instant::now();
        let rects = std::mem::take(&mut h.bufs[i].stale);
        let desk = shared.desktop();
        let (dw, dh) = (desk.width, desk.height);
        if dw == 0 || dh == 0 {
            h.bufs[i].stale = rects;
            return;
        }
        let src = Rect { x: 0, y: 0, width: dw as i32, height: dh as i32 };
        let dst = h.bufs[i].map.as_mut_slice();
        let drawn = match gpu.as_mut() {
            Some(g) => {
                drop(desk);
                g.read_frame(src, size, &rects, dst, stride)
            }
            None => {
                copy_scaled(&desk.pixels, (dw, dh), dst, size, stride, &rects);
                drop(desk);
                Ok(())
            }
        };
        if let Err(e) = drawn {
            eprintln!("host: drawing the tab: {e}");
            return;
        }
        let took = started.elapsed().as_nanos() as u64;
        h.perf.sent += 1;
        h.perf.draw_ns += took;
        h.perf.draw_max_ns = h.perf.draw_max_ns.max(took);
        let damage = std::mem::take(&mut h.unsent).into_iter().map(|r| hostproto::Rect { x: r.x.max(0) as u32, y: r.y.max(0) as u32, width: r.width.max(0) as u32, height: r.height.max(0) as u32 }).collect();
        h.bufs[i].busy = true;
        if let Err(e) = h.chan.send(&ToApp::Frame { pool: h.pool, buffer: i as u8, damage }) {
            eprintln!("host: {e}");
        }
        self.shown_once = true;
        if !self.pending_acks.is_empty() {
            self.flush_acks();
        }
    }

    /// The remote pointer shape changed: tell the app.
    pub(super) fn host_cursor(&mut self) {
        let Some(h) = self.hosted.as_mut().filter(|h| !h.detached) else { return };
        if h.cursor.as_ref().is_some_and(|c| same_cursor(c, &self.cursor)) {
            return;
        }
        h.cursor = Some(self.cursor.clone());
        let m = match &self.cursor {
            CursorShape::Default => ToApp::CursorNamed("default".into()),
            CursorShape::Hidden => ToApp::CursorHidden,
            CursorShape::Image(img) if img.is_invisible() => ToApp::CursorHidden,
            CursorShape::Image(img) => ToApp::Cursor { width: img.width, height: img.height, hot_x: img.hotspot_x.min(img.width.saturating_sub(1)), hot_y: img.hotspot_y.min(img.height.saturating_sub(1)), pixels: img.argb.clone() },
        };
        if let Err(e) = h.chan.send(&m) {
            eprintln!("host: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_points_map_onto_the_desktop() {
        assert_eq!(to_desktop((0.0, 0.0), (800, 600), (1600, 1200)), (0, 0));
        assert_eq!(to_desktop((400.0, 300.0), (800, 600), (1600, 1200)), (800, 600));
        assert_eq!(to_desktop((799.9, 599.9), (800, 600), (1600, 1200)), (1599, 1199));
        assert_eq!(to_desktop((5000.0, -3.0), (800, 600), (800, 600)), (799, 0));
    }

    #[test]
    fn the_cpu_copy_takes_damage_at_one_to_one_and_scales_otherwise() {
        // A 2x2 desktop: pixel values 1, 2, 3, 4.
        let src: Vec<u8> = [1u8, 2, 3, 4].iter().flat_map(|v| [*v; 4]).collect();
        let mut dst = vec![0u8; 16];
        copy_scaled(&src, (2, 2), &mut dst, (2, 2), 8, &[Rect { x: 1, y: 1, width: 1, height: 1 }]);
        assert_eq!(dst[12..16], [4; 4]);
        assert_eq!(dst[..12], [0; 12], "only the damage");
        let mut big = vec![0u8; 4 * 4 * 4];
        copy_scaled(&src, (2, 2), &mut big, (4, 4), 16, &[]);
        assert_eq!(big[0], 1);
        assert_eq!(big[3 * 4], 2);
        assert_eq!(big[3 * 16 + 3 * 4], 4);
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
