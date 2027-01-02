//! A session shown in a tab (PLAN.md "The app" §5.2 and §5.3): a GtkGLArea showing the
//! frames a hosted `rustytsc-session` draws into shared buffers, and sending it the
//! tab's size, keyboard, pointer, buttons and wheel.
//!
//! The buffers are the GPU's (dmabufs, [`dmabuf`](crate::dmabuf)) where both sides can:
//! the area draws from them as they are. Else they are shared memory: the picture lives
//! in one GL texture, and each frame uploads only its damaged rectangles from the buffer
//! it came in (GTK 4.14 can't update part of a memory texture). A buffer goes back to the
//! session once another one is on screen. A frame that arrives before the last was drawn sends
//! that one's buffer back at once and adds its damage: the newer buffer holds the whole
//! picture.

use std::cell::{Cell, RefCell};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::rc::{Rc, Weak};

use glow::HasContext;
use gtk::prelude::*;
use gtk::{gdk, glib};
use hostproto::{shm, BufferInfo, BufferKind, Capabilities, Channel, Hold, Locks, Rect, Scaling, ToApp, ToSession};

use crate::dmabuf;

const VERTEX: &str = "#version 300 es
out vec2 uv;
void main() {
    vec2 p = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1));
    uv = p;
    gl_Position = vec4(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
}";

// Shared memory holds BGRX bytes, uploaded as RGBA: swap red and blue back here. A dmabuf
// (`direct`) says its own format. The statistics panel (`panel`) keeps its alpha,
// premultiplied. Sampled at highp: mediump
// may be 16-bit floats, too coarse for a texture wider than 2048 pixels.
const FRAGMENT: &str = "#version 300 es
precision highp float;
in vec2 uv;
uniform sampler2D tex;
uniform bool panel;
uniform bool direct;
out vec4 color;
void main() {
    vec4 c = texture(tex, uv);
    if (!direct) { c = c.bgra; }
    color = panel ? c : vec4(c.rgb, 1.0);
}";

/// The Enter key's X keycode (evdev 28 + 8).
const ENTER_KEYCODE: u32 = 36;

/// After the last size change, wait this long before telling the session (dragging the
/// window's edge sends one size, not one per step).
const SETTLE_MS: u64 = 150;

/// The longest wait for the GPU to be done with the picture before, in nanoseconds: one
/// that takes this long is stuck, and the app must not be.
const DRAWN_WAIT_NS: i32 = 100_000_000;

pub type Egl = khronos_egl::DynamicInstance<khronos_egl::EGL1_4>;

/// Called with whether the session shows itself and whether it is in full screen.
type HelloFn = Box<dyn Fn(bool, bool)>;
/// Called with the remote monitor shown and how many (see [`Viewport::monitor`]).
type MonitorFn = Box<dyn Fn(u32, u32)>;
/// Called with whether the statistics are shown.
type StatsFn = Box<dyn Fn(bool)>;
/// Called with how the desktop fits the view.
type ScalingFn = Box<dyn Fn(Scaling)>;
type CapabilitiesFn = Box<dyn Fn(Capabilities)>;
type RefusedFn = Box<dyn Fn()>;

/// `RUSTYTSC_TAB_STATS=1`: a `tab perf:` line every this often (to compare a tab with the
/// session's own window; scripts/compare-tab.sh).
const PERF_EVERY_S: u32 = 5;

/// What showing frames costs, since the last `tab perf:` line.
#[derive(Default, Clone, Copy)]
struct TabPerf {
    received: u64,
    /// Frames replaced by a newer one before they were drawn.
    merged: u64,
    drawn: u64,
    upload_ns: u64,
    upload_max_ns: u64,
    /// From a frame's arrival to its drawing.
    wait_ns: u64,
    wait_max_ns: u64,
}

thread_local! {
    /// libEGL, to look GL functions up (GTK draws with EGL on Wayland).
    static EGL: Option<Rc<Egl>> = unsafe { Egl::load_required() }.ok().map(Rc::new);
}

/// The words over the picture while the session `name` reconnects, as its own window has.
fn reconnecting_text(name: &str, (attempt, max): (u32, u32), in_window: bool) -> String {
    let place = if in_window { "window" } else { "tab" };
    format!("Reconnecting to {name}…\nAttempt {attempt} of {max}. The connection to the remote computer was lost.\nClose the {place} to stop.")
}

struct Gl {
    gl: glow::Context,
    program: glow::Program,
    vao: glow::VertexArray,
    texture: glow::Texture,
    /// The texture's size, once it has one.
    size: (u32, u32),
    /// The largest side a texture can have here.
    max_side: u32,
    panel_loc: Option<glow::UniformLocation>,
    direct_loc: Option<glow::UniformLocation>,
    /// What draws from the GPU's buffers here, if this context can.
    import: Option<dmabuf::Import>,
    /// The GPU's buffers imported so far, by pool and buffer; `size` is theirs while one
    /// is on screen.
    direct: Vec<((u32, u8), dmabuf::Texture)>,
    /// The one on screen (none: `texture` is).
    showing: Option<(u32, u8)>,
    /// Signalled once the GPU has drawn the area last (from `showing`).
    drawn: Option<glow::Fence>,
    /// The statistics panel's texture and size, once one came.
    panel: Option<(glow::Texture, (u32, u32))>,
    /// The live test runner's panel's, likewise.
    test_panel: Option<(glow::Texture, (u32, u32))>,
}

/// The statistics panel the session sent: where (device pixels) and its pixels.
struct Panel {
    at: (u32, u32),
    size: (u32, u32),
    pixels: Vec<u8>,
    /// Not yet in the texture.
    fresh: bool,
}

/// One buffer of the session's pool.
struct Buf {
    data: Data,
    size: (u32, u32),
}

/// Where a buffer's pixels are.
enum Data {
    /// Mapped shared memory, and its bytes a row.
    Memory(shm::Mapping, usize),
    /// The GPU's memory: what to import it from, again for each GL context.
    Gpu(BufferInfo, OwnedFd),
}

/// A paste of the remote clipboard waiting for the session's data.
struct ClipWait {
    /// Its number, which the answer names.
    paste: u32,
    /// What came so far; `None`: too much, and the rest is dropped.
    data: Option<Vec<u8>>,
    done: async_channel::Sender<Option<Vec<u8>>>,
}

impl ClipWait {
    /// The most taken for one paste. The session takes [`MAX_DATA`](crate::clipboard::MAX_DATA)
    /// from the server, and text can double as it becomes UTF-8.
    const MAX: usize = 2 * crate::clipboard::MAX_DATA;

    /// The next part of the answer (`None`: it failed), with `more` to come. True once
    /// it is whole. One that is too large still waits for its last part.
    fn part(&mut self, data: Option<Vec<u8>>, more: bool, max: usize) -> bool {
        let Some(part) = data else {
            self.data = None;
            return true;
        };
        match &mut self.data {
            Some(d) if d.len() + part.len() <= max => d.extend_from_slice(&part),
            d => *d = None,
        }
        !more
    }
}

struct Inner {
    /// What a tab or window holds: the area, and over it the word of a broken connection.
    /// (The area alone has the input: the overlay takes neither focus nor pointer.)
    frame: gtk::Overlay,
    area: gtk::GLArea,
    /// What puts the area on the screen's pixels.
    pixels: crate::pixels::Pixels,
    /// "Reconnecting…", while the session tries to bring its connection back.
    notice: gtk::Label,
    /// The remote pointer's image, while it has one of its own.
    cursor: RefCell<Option<crate::cursor::Image>>,
    /// The attempt it is at, of how many.
    reconnecting: Cell<Option<(u32, u32)>>,
    chan: RefCell<Channel>,
    pool: Cell<u32>,
    bufs: RefCell<Vec<Buf>>,
    /// The newest frame not yet drawn: its buffer, and what changed since the drawn one.
    pending: RefCell<Option<(u8, Vec<Rect>)>>,
    /// When it came.
    pending_at: Cell<Option<std::time::Instant>>,
    perf: Cell<TabPerf>,
    gl: RefCell<Option<Gl>>,
    /// The area in device pixels, and its scale: what the screen shows of it, which the
    /// session draws for.
    size: Cell<(u32, u32, f64)>,
    /// GTK's framebuffer for the area, in its own pixels: the size times the window's
    /// integer scale, larger than `size` at a fractional one (2 at 125 %). What shows is
    /// `size` of it, from the top left (`pixels`).
    fb: Cell<(i32, i32)>,
    /// The scale `size` was measured at; a change re-measures it (125 % to 150 % keeps
    /// the framebuffer, so no resize comes).
    scale_watch: RefCell<Option<(gdk::Surface, glib::SignalHandlerId)>>,
    /// The size and the scale the session was last told.
    sent_size: Cell<(u32, u32, f64)>,
    size_timer: RefCell<Option<glib::SourceId>>,
    /// The last frame drawn (for tests and statistics).
    frames: Cell<u64>,
    closed: Cell<bool>,
    /// A watch writes the rest of the send queue (see [`Viewport::send`]).
    writing: Cell<bool>,
    /// The session shows itself in windows of its own (no frames come).
    detached: Cell<bool>,
    /// The buffer on screen, kept until the next one is drawn (to draw it again if the
    /// widget moves to another window and its texture is made anew).
    held: Cell<Option<u8>>,
    /// Being moved between a tab and a window: its place closing doesn't end it.
    moving: Cell<bool>,
    /// The connection's name, for the tab or window title.
    name: RefCell<String>,
    /// A finger holds the left button down.
    touching: Cell<bool>,
    /// Ctrl+Alt+Enter went to us, not the session: its release too.
    swallowed_enter: Cell<bool>,
    on_closed: RefCell<Option<Box<dyn Fn()>>>,
    on_program: RefCell<Option<OnProgram>>,
    on_hello: RefCell<Option<HelloFn>>,
    on_refused: RefCell<Option<RefusedFn>>,
    on_fullscreen: RefCell<Option<Box<dyn Fn()>>>,
    on_picture: RefCell<Option<Box<dyn Fn()>>>,
    on_want_attach: RefCell<Option<Box<dyn Fn()>>>,
    panel: RefCell<Option<Panel>>,
    /// The live test runner's panel (only while the runner drives the session).
    test_panel: RefCell<Option<Panel>>,
    on_stats: RefCell<Option<StatsFn>>,
    /// The remote monitor shown, of how many, and its size (desktop pixels).
    monitor: Cell<Option<(u32, u32, u32, u32)>>,
    on_monitor: RefCell<Option<MonitorFn>>,
    marks: Cell<hostproto::Marks>,
    scaling: Cell<Scaling>,
    on_scaling: RefCell<Option<ScalingFn>>,
    /// What the connection can do, as the session last said (everything until it says).
    capabilities: Cell<Capabilities>,
    on_capabilities: RefCell<Option<CapabilitiesFn>>,
    /// Pastes of the remote clipboard waiting for the session's data.
    clip_waits: RefCell<Vec<ClipWait>>,
    /// The number of the last of them.
    last_paste: Cell<u32>,
    /// The compositor's shortcuts go to the session while we have focus (`keyboardhook:i:1`).
    capture: Cell<bool>,
    /// The area has keyboard focus.
    focused: Cell<bool>,
    /// The window whose shortcuts we hold, to give them back.
    inhibited: RefCell<Option<gdk::Toplevel>>,
    /// The session's picture can't be shown here (see [`Viewport::cannot_draw`]): it is
    /// asked to show itself in a window of its own instead.
    gl_failed: Cell<bool>,
    /// The session can share the GPU's buffers.
    exports: Cell<bool>,
    /// It was told we can draw them; and drawing one failed, so it was told no.
    shares: Cell<bool>,
    share_failed: Cell<bool>,
    /// The pointer held in the view for the session (relative mouse), or asked to be;
    /// and how it is.
    pointer_lock: RefCell<Option<crate::ptrlock::Lock>>,
    pointer_held: Cell<Hold>,
    /// When it was last asked for.
    lock_asked: Cell<Option<std::time::Instant>>,
    /// The keyboard whose lock keys the session follows, and our watches on them.
    lock_watch: RefCell<Option<(gdk::Device, Vec<glib::SignalHandlerId>)>>,
}

impl Drop for Inner {
    /// The shortcuts held for this session go back to the compositor, and the window it
    /// was in and the keyboard, which outlive it, no longer call it.
    fn drop(&mut self) {
        if let Some((s, id)) = self.scale_watch.get_mut().take() {
            s.disconnect(id);
        }
        if let Some(t) = self.inhibited.get_mut().take() {
            t.restore_system_shortcuts();
        }
        if let Some((d, ids)) = self.lock_watch.get_mut().take() {
            for id in ids {
                d.disconnect(id);
            }
        }
    }
}

/// A hosted session's picture and input.
#[derive(Clone)]
pub struct Viewport {
    inner: Rc<Inner>,
}

/// A viewport that may be gone.
#[derive(Clone)]
pub struct WeakViewport(Weak<Inner>);

impl WeakViewport {
    pub fn upgrade(&self) -> Option<Viewport> {
        self.0.upgrade().map(|inner| Viewport { inner })
    }
}

/// Who hears it.
type OnProgram = Box<dyn Fn(ProgramNews)>;

/// What a session says of one of its programs, by its number there.
pub enum ProgramNews {
    /// It started, or why it didn't.
    Started(u32, Option<String>),
    Over(u32),
    /// The session has no window left, and waits for another program; or has one again.
    Unused(bool),
}

/// Alt and a letter go to the session that has the keyboard in `win`: GTK gives them to a
/// button of ours with that letter underlined first, wherever in the window the keyboard
/// is. Alt and a digit stay the tab bar's, which goes to that tab.
pub fn keep_alt_letters(win: &adw::ApplicationWindow) {
    let keys = gtk::EventControllerKey::new();
    // On the window on the way down, and added after GTK's own there, so asked before it.
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let view = |keys: &gtk::EventControllerKey| {
        let win = keys.widget().and_downcast::<gtk::Window>()?;
        gtk::prelude::GtkWindowExt::focus(&win).filter(|f| f.is::<gtk::GLArea>())
    };
    // Those passed on and still down: their releases come here too, and nowhere else.
    let down = Rc::new(RefCell::new(std::collections::HashSet::new()));
    let passed = down.clone();
    keys.connect_key_pressed(move |keys, key, code, state| {
        if !state.contains(gdk::ModifierType::ALT_MASK) || key.to_unicode().is_some_and(|c| c.is_ascii_digit()) {
            return glib::Propagation::Proceed;
        }
        match view(keys) {
            Some(area) if keys.forward(&area) => {
                passed.borrow_mut().insert(code);
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    });
    keys.connect_key_released(move |keys, _, code, _| {
        let was = down.borrow_mut().remove(&code);
        if let Some(area) = view(keys).filter(|_| was) {
            keys.forward(&area);
        }
    });
    win.add_controller(keys);
}

impl Viewport {
    /// A viewport for the session at the other end of `sock` (its `--host-fd`).
    pub fn new(sock: UnixStream) -> Viewport {
        let area = gtk::GLArea::new();
        area.set_allowed_apis(gdk::GLAPI::GLES);
        area.set_required_version(3, 0);
        area.set_auto_render(false);
        area.set_has_depth_buffer(false);
        area.set_hexpand(true);
        area.set_vexpand(true);
        area.set_focusable(true);
        area.set_can_focus(true);
        let notice = gtk::Label::builder().halign(gtk::Align::Center).valign(gtk::Align::Center).justify(gtk::Justification::Center).wrap(true).can_target(false).visible(false).build();
        notice.add_css_class("osd");
        notice.add_css_class("reconnecting");
        crate::window::style_once(&notice.display(), "label.reconnecting { padding: 18px 24px; border-radius: 12px; }");
        let frame = gtk::Overlay::new();
        let pixels = crate::pixels::Pixels::new(&area);
        frame.set_child(Some(&pixels));
        frame.add_overlay(&notice);
        let fd = sock.as_raw_fd();
        let inner = Rc::new(Inner {
            frame,
            area: area.clone(),
            pixels,
            notice,
            cursor: RefCell::new(None),
            reconnecting: Cell::new(None),
            chan: RefCell::new(Channel::new(sock)),
            pool: Cell::new(0),
            bufs: RefCell::new(Vec::new()),
            pending: RefCell::new(None),
            pending_at: Cell::new(None),
            perf: Cell::new(TabPerf::default()),
            gl: RefCell::new(None),
            size: Cell::new((0, 0, 1.0)),
            fb: Cell::new((0, 0)),
            scale_watch: RefCell::new(None),
            sent_size: Cell::new((0, 0, 0.0)),
            size_timer: RefCell::new(None),
            frames: Cell::new(0),
            closed: Cell::new(false),
            writing: Cell::new(false),
            detached: Cell::new(false),
            held: Cell::new(None),
            moving: Cell::new(false),
            name: RefCell::new(String::new()),
            touching: Cell::new(false),
            swallowed_enter: Cell::new(false),
            on_closed: RefCell::new(None),
            on_program: RefCell::new(None),
            on_hello: RefCell::new(None),
            on_refused: RefCell::new(None),
            on_fullscreen: RefCell::new(None),
            on_picture: RefCell::new(None),
            on_want_attach: RefCell::new(None),
            panel: RefCell::new(None),
            test_panel: RefCell::new(None),
            on_stats: RefCell::new(None),
            monitor: Cell::new(None),
            on_monitor: RefCell::new(None),
            marks: Cell::new(hostproto::Marks::default()),
            scaling: Cell::new(Scaling::Resize),
            on_scaling: RefCell::new(None),
            capabilities: Cell::new(Capabilities::ALL),
            on_capabilities: RefCell::new(None),
            clip_waits: RefCell::new(Vec::new()),
            last_paste: Cell::new(0),
            capture: Cell::new(false),
            focused: Cell::new(false),
            inhibited: RefCell::new(None),
            gl_failed: Cell::new(false),
            exports: Cell::new(false),
            shares: Cell::new(false),
            // `RUSTYTSC_TAB_SHARE=0`: through shared memory, to compare or to get round a
            // driver that shares wrongly.
            share_failed: Cell::new(std::env::var_os("RUSTYTSC_TAB_SHARE").is_some_and(|s| s == "0")),
            pointer_lock: RefCell::new(None),
            pointer_held: Cell::new(Hold::Free),
            lock_asked: Cell::new(None),
            lock_watch: RefCell::new(None),
        });
        let v = Viewport { inner };
        if std::env::var_os("RUSTYTSC_TAB_STATS").is_some_and(|s| s == "1") {
            let weak = Rc::downgrade(&v.inner);
            glib::timeout_add_seconds_local(PERF_EVERY_S, move || {
                let Some(inner) = weak.upgrade() else { return glib::ControlFlow::Break };
                let p = inner.perf.replace(TabPerf::default());
                let secs = f64::from(PERF_EVERY_S);
                let avg = |ns: u64, n: u64| if n > 0 { ns as f64 / n as f64 / 1e6 } else { 0.0 };
                eprintln!(
                    "tab perf: received {:.1}/s, drawn {:.1}/s, {} replaced before drawn, upload {:.2} ms avg {:.2} ms max, arrival to drawing {:.2} ms avg {:.2} ms max",
                    p.received as f64 / secs,
                    p.drawn as f64 / secs,
                    p.merged,
                    avg(p.upload_ns, p.drawn),
                    p.upload_max_ns as f64 / 1e6,
                    avg(p.wait_ns, p.drawn),
                    p.wait_max_ns as f64 / 1e6
                );
                glib::ControlFlow::Continue
            });
        }
        v.connect_gl();
        v.connect_input();
        // Moved between a tab and a window, it says how to stop it there.
        let weak = v.downgrade();
        v.inner.frame.connect_map(move |_| {
            if let Some(v) = weak.upgrade() {
                v.show_reconnecting();
            }
        });
        crate::clipboard::watch(&v);
        // Messages from the session, read as they come.
        let weak = Rc::downgrade(&v.inner);
        glib_unix::unix_fd_add_local(fd, glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR, move |_, _| {
            let Some(inner) = weak.upgrade() else { return glib::ControlFlow::Break };
            if (Viewport { inner }).readable() {
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
        v
    }

    /// What goes in a tab or window. It takes no focus itself: [`grab_focus`](Self::grab_focus).
    pub fn widget(&self) -> &gtk::Overlay {
        &self.inner.frame
    }

    /// Give the picture the keyboard.
    pub fn grab_focus(&self) {
        self.inner.area.grab_focus();
    }

    /// Say over the picture that the session is reconnecting, or no longer.
    fn show_reconnecting(&self) {
        let inner = &self.inner;
        if let Some(attempt) = inner.reconnecting.get() {
            let in_window = crate::session_window::window_of(inner.frame.upcast_ref()).is_some();
            inner.notice.set_text(&reconnecting_text(&self.name(), attempt, in_window));
        }
        inner.notice.set_visible(inner.reconnecting.get().is_some());
    }

    /// Called once the session closed its end (it ended).
    pub fn on_closed(&self, f: impl Fn() + 'static) {
        *self.inner.on_closed.borrow_mut() = Some(Box::new(f));
    }

    /// Called when the session says what became of one of its RemoteApp programs.
    pub fn on_program(&self, f: impl Fn(ProgramNews) + 'static) {
        *self.inner.on_program.borrow_mut() = Some(Box::new(f));
    }

    fn program(&self, news: ProgramNews) {
        if let Some(f) = self.inner.on_program.borrow().as_ref() {
            f(news);
        }
    }

    /// Called with the session's first message: whether it shows itself in windows of
    /// its own (several monitors, RemoteApp) rather than here, and whether it asks for
    /// full screen. Called again with `true` once the session has moved to a window of
    /// its own because this view can't draw (no OpenGL ES 3): its place can go.
    pub fn on_hello(&self, f: impl Fn(bool, bool) + 'static) {
        *self.inner.on_hello.borrow_mut() = Some(Box::new(f));
    }

    /// Called with what to tell the user when the session can't be shown here at all: it
    /// is of another version, and goes on in a window of its own.
    pub fn on_refused(&self, f: impl Fn() + 'static) {
        *self.inner.on_refused.borrow_mut() = Some(Box::new(f));
    }

    /// Called on Ctrl+Alt+Enter (full screen and back, as in the session's own window).
    pub fn on_fullscreen(&self, f: impl Fn() + 'static) {
        *self.inner.on_fullscreen.borrow_mut() = Some(Box::new(f));
    }

    /// Called once the first picture is drawn.
    pub fn on_picture(&self, f: impl Fn() + 'static) {
        *self.inner.on_picture.borrow_mut() = Some(Box::new(f));
    }

    /// A picture has been drawn.
    pub fn has_picture(&self) -> bool {
        self.inner.frames.get() > 0
    }

    /// The connection's name (for its tab or window).
    pub fn name(&self) -> String {
        self.inner.name.borrow().clone()
    }

    pub fn set_name(&self, name: &str) {
        *self.inner.name.borrow_mut() = name.to_string();
    }

    /// Mark the viewport as moving to another tab or window (`true`), so its place
    /// closing doesn't end the session; [`take_moving`](Self::take_moving) reads it once.
    pub fn set_moving(&self) {
        self.inner.moving.set(true);
    }

    pub fn take_moving(&self) -> bool {
        self.inner.moving.replace(false)
    }

    /// Called when the session, in its own full screen, was asked to leave it: the app
    /// shows it again and [`attach`](Self::attach)es it.
    pub fn on_want_attach(&self, f: impl Fn() + 'static) {
        *self.inner.on_want_attach.borrow_mut() = Some(Box::new(f));
    }

    /// The session goes to its own full-screen window (as before the app showed it).
    pub fn detach_fullscreen(&self) {
        self.send(&ToSession::Detach(hostproto::Detach::Fullscreen { monitors: Vec::new() }));
    }

    /// The session comes back from its own windows to this viewport.
    pub fn attach(&self) {
        self.send(&ToSession::Attach);
    }

    /// Show the session's statistics over its picture, or hide them.
    pub fn set_stats(&self, on: bool) {
        self.send(&ToSession::Stats(on));
    }

    /// The statistics are shown.
    pub fn stats_shown(&self) -> bool {
        self.inner.panel.borrow().is_some()
    }

    /// Called when the statistics come or go (also by the session's Ctrl+Alt+Shift+F12).
    pub fn on_stats(&self, f: impl Fn(bool) + 'static) {
        *self.inner.on_stats.borrow_mut() = Some(Box::new(f));
    }

    /// How the desktop fits the view, as the session last said.
    pub fn scaling(&self) -> Scaling {
        self.inner.scaling.get()
    }

    /// Fit the desktop to the view so: resize it, or smart sizing (with its shape kept).
    pub fn set_scaling(&self, s: Scaling) {
        self.send(&ToSession::Scaling(s));
    }

    /// Called when the scaling changes.
    pub fn on_scaling(&self, f: impl Fn(Scaling) + 'static) {
        *self.inner.on_scaling.borrow_mut() = Some(Box::new(f));
    }

    /// What the session says of itself (it only looks, it isn't encrypted): a window's
    /// title and a tab say it too. A change comes as [`Viewport::on_monitor`]'s does: it
    /// is the title's.
    pub fn marks(&self) -> hostproto::Marks {
        self.inner.marks.get()
    }

    /// What the connection can do, as the session last said: menus hide what it can't.
    pub fn capabilities(&self) -> Capabilities {
        self.inner.capabilities.get()
    }

    /// Called when what the connection can do changes.
    pub fn on_capabilities(&self, f: impl Fn(Capabilities) + 'static) {
        *self.inner.on_capabilities.borrow_mut() = Some(Box::new(f));
    }

    /// Show the next (`true`) or previous remote monitor.
    pub fn switch_monitor(&self, next: bool) {
        self.send(&ToSession::Monitor { next });
    }

    /// With several remote monitors shown one at a time: the one shown (from 0), how
    /// many, and its size in desktop pixels.
    pub fn monitor(&self) -> Option<(u32, u32, u32, u32)> {
        self.inner.monitor.get()
    }

    /// Called with the monitor shown and how many, when that changes.
    pub fn on_monitor(&self, f: impl Fn(u32, u32) + 'static) {
        *self.inner.on_monitor.borrow_mut() = Some(Box::new(f));
    }

    /// Back to the desktop's own cursor, before the view leaves its place: GTK keeps the
    /// cursor a removed widget set until the pointer moves onto another (seen live: no
    /// cursor after closing a tab; likely the remote one, hidden as the session ended).
    pub fn reset_cursor(&self) {
        self.inner.cursor.take();
        self.inner.area.set_cursor(None);
    }

    /// The remote pointer's image on the view, for the scale of the screen it is on.
    fn show_cursor(&self) {
        let inner = &self.inner;
        if let Some(image) = inner.cursor.borrow().as_ref() {
            inner.area.set_cursor(Some(&image.cursor(inner.size.get().2)));
        }
    }

    /// Ask the session to end.
    pub fn disconnect(&self) {
        self.send(&ToSession::Disconnect);
    }

    /// Send Ctrl+Alt+Del to the remote computer.
    pub fn ctrl_alt_del(&self) {
        self.send(&ToSession::SendKeys(hostproto::Keys::CtrlAltDel));
    }

    pub fn downgrade(&self) -> WeakViewport {
        WeakViewport(Rc::downgrade(&self.inner))
    }

    /// The same viewport.
    pub fn same(&self, other: &Viewport) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }

    /// Its session has ended.
    pub fn is_closed(&self) -> bool {
        self.inner.closed.get()
    }

    /// Ask the session for its remote clipboard as `mime`: the data comes on the channel
    /// (`None`, or the channel closed: it failed).
    pub fn request_clip(&self, mime: &str) -> async_channel::Receiver<Option<Vec<u8>>> {
        let (done, rx) = async_channel::bounded(1);
        if !self.is_closed() {
            let paste = self.inner.last_paste.get().wrapping_add(1);
            self.inner.last_paste.set(paste);
            self.inner.clip_waits.borrow_mut().push(ClipWait { paste, data: Some(Vec::new()), done });
            self.send(&ToSession::ClipRequest { paste, mime: mime.to_string() });
        }
        rx
    }

    /// Remote clipboard data for the paste of that number (`None`: failed).
    fn clip_data(&self, paste: u32, data: Option<Vec<u8>>, more: bool) {
        let mut waits = self.inner.clip_waits.borrow_mut();
        let Some(i) = waits.iter().position(|w| w.paste == paste) else { return };
        if waits[i].part(data, more, ClipWait::MAX) {
            let w = waits.remove(i);
            let _ = w.done.try_send(w.data);
        }
    }

    /// Send `m` without ever blocking the main loop: what the socket can't take now is
    /// written once it can (a session that stops reading mustn't freeze the app, #13).
    pub fn send<M: hostproto::Encode + ?Sized>(&self, m: &M) {
        if self.inner.closed.get() {
            return;
        }
        let sent = self.inner.chan.borrow().queue(m);
        match sent {
            Ok(true) => {}
            Ok(false) => self.write_later(),
            Err(e) => {
                eprintln!("tab: {e}");
                self.closed();
            }
        }
    }

    /// Write the rest of the queue as the socket takes it (one watch at a time).
    fn write_later(&self) {
        if self.inner.writing.replace(true) {
            return;
        }
        let started = std::time::Instant::now();
        eprintln!("tab: the session isn't reading; {} bytes wait", self.inner.chan.borrow().queued());
        let fd = self.inner.chan.borrow().socket().as_raw_fd();
        let weak = Rc::downgrade(&self.inner);
        glib_unix::unix_fd_add_local(fd, glib::IOCondition::OUT | glib::IOCondition::HUP | glib::IOCondition::ERR, move |_, _| {
            let Some(inner) = weak.upgrade() else { return glib::ControlFlow::Break };
            let v = Viewport { inner };
            let flushed = if v.inner.closed.get() { Ok(None) } else { v.inner.chan.borrow().flush().map(Some) };
            match flushed {
                Ok(Some(false)) => return glib::ControlFlow::Continue,
                Ok(Some(true)) => eprintln!("tab: the session read again after {} ms", started.elapsed().as_millis()),
                Ok(None) => {}
                Err(e) => {
                    eprintln!("tab: {e}");
                    v.closed();
                }
            }
            v.inner.writing.set(false);
            glib::ControlFlow::Break
        });
    }

    /// The socket has something: read and act on every whole message. False once closed.
    fn readable(&self) -> bool {
        let open = match self.inner.chan.borrow_mut().fill() {
            Ok(open) => open,
            Err(e) => {
                eprintln!("tab: {e}");
                false
            }
        };
        loop {
            // Nothing more is read once the tab is closed, by a message or before: what a
            // session of another version sends after its Hello would be read with this
            // version's layouts, and obeyed.
            if self.inner.closed.get() {
                return false;
            }
            let next = self.inner.chan.borrow_mut().try_next::<ToApp>();
            match next {
                Ok(Some(m)) => self.message(m),
                Ok(None) => break,
                Err(e) => {
                    eprintln!("tab: {e}");
                    return self.closed();
                }
            }
        }
        open || self.closed()
    }

    fn closed(&self) -> bool {
        if !self.inner.closed.replace(true) {
            // The session may still run (it was given up on here): at the end of its
            // socket it moves to a window of its own, instead of going on unseen.
            let _ = self.inner.chan.borrow().socket().shutdown(std::net::Shutdown::Both);
            // Pastes waiting for it get nothing, and its remote copy leaves the clipboard.
            self.inner.clip_waits.borrow_mut().clear();
            crate::clipboard::session_closed(self);
            // Its tab or window goes next: not with the remote cursor (often hidden as
            // the session ends) left on the pointer.
            self.reset_cursor();
            // Called from the main loop, not from here: this may run inside a handler
            // (render, with the GL state borrowed, sends a Release), and the tab or
            // window going now would unrealize the area under it, whose handler then
            // can't borrow that state (a panic across GTK's C frames ends the app).
            let me = self.clone();
            glib::idle_add_local_once(move || {
                if let Some(f) = me.inner.on_closed.borrow().as_ref() {
                    f();
                }
            });
        }
        false
    }

    fn message(&self, m: ToApp) {
        let inner = &self.inner;
        match m {
            ToApp::Hello { version, .. } if version != hostproto::VERSION => {
                eprintln!("tab: the session speaks host protocol {version}, not {}", hostproto::VERSION);
                self.closed();
                if let Some(f) = inner.on_refused.borrow().as_ref() {
                    f();
                }
            }
            ToApp::Hello { own_window, fullscreen, dmabuf, .. } => {
                inner.detached.set(own_window);
                // Before the size: its first pool is then the right one.
                inner.exports.set(dmabuf);
                self.offer_sharing();
                // An answer in any case, at once: the session knows by it that we took its
                // version, however long the tab then takes to be laid out.
                if !inner.shares.get() {
                    self.send(&ToSession::Dmabuf(false));
                }
                // It may have missed a size sent before it listened: send it again.
                inner.sent_size.set((0, 0, 0.0));
                self.send_size();
                crate::clipboard::offer_to(self);
                if let Some(f) = inner.on_hello.borrow().as_ref() {
                    f(own_window, fullscreen);
                }
            }
            ToApp::Buffers { serial, kind: BufferKind::Dmabuf, buffers, fds } => {
                // Imported as each is first drawn, with the area's context.
                let bufs = buffers.into_iter().zip(fds).map(|(b, fd)| Buf { size: (b.width, b.height), data: Data::Gpu(b, fd) }).collect();
                self.set_pool(serial, bufs);
            }
            ToApp::Buffers { serial, kind: BufferKind::Shm, buffers, fds } => {
                let mut bufs = Vec::new();
                for (b, fd) in buffers.iter().zip(&fds) {
                    let len = b.stride as usize * b.height as usize;
                    match shm::Mapping::new(fd.as_fd(), len, false) {
                        Ok(map) => bufs.push(Buf { data: Data::Memory(map, b.stride as usize), size: (b.width, b.height) }),
                        Err(e) => {
                            self.set_pool(serial, Vec::new());
                            return self.cannot_draw(&format!("a shared buffer: {e}"));
                        }
                    }
                }
                self.set_pool(serial, bufs);
            }
            ToApp::Frame { pool, buffer, damage } => {
                if pool != inner.pool.get() || buffer as usize >= inner.bufs.borrow().len() {
                    self.send(&ToSession::Release { pool, buffer });
                    return;
                }
                let older = inner.pending.borrow_mut().take();
                let mut all = damage;
                let mut p = inner.perf.get();
                p.received += 1;
                p.merged += u64::from(older.is_some());
                inner.perf.set(p);
                inner.pending_at.set(Some(std::time::Instant::now()));
                if let Some((b, d)) = older {
                    // The one on screen goes back once a newer one is drawn, not here.
                    if b != buffer && Some(b) != inner.held.get() {
                        self.send(&ToSession::Release { pool, buffer: b });
                    }
                    all.extend(d);
                    cap_damage(&mut all);
                }
                *inner.pending.borrow_mut() = Some((buffer, all));
                inner.area.queue_render();
            }
            ToApp::Cursor { width, height, hot_x, hot_y, scale, pixels } => {
                *inner.cursor.borrow_mut() = Some(crate::cursor::Image { width, height, hotspot: (hot_x, hot_y), pixels: pixels.into(), scale });
                self.show_cursor();
            }
            ToApp::HoldPointer(Hold::Free) => {
                inner.pointer_held.set(Hold::Free);
                inner.pointer_lock.take();
            }
            ToApp::HoldPointer(how) => self.hold_pointer(how),
            ToApp::CursorNamed(name) => {
                inner.cursor.take();
                inner.area.set_cursor_from_name(Some(&name));
            }
            // A single transparent pixel, not GTK's "none" (no cursor), which WSLg
            // ignores: the last one stayed. The same on every compositor.
            ToApp::CursorHidden => {
                inner.cursor.take();
                let tex = gdk::MemoryTexture::new(1, 1, gdk::MemoryFormat::B8g8r8a8Premultiplied, &glib::Bytes::from_static(&[0; 4]), 4);
                inner.area.set_cursor(Some(&gdk::Cursor::from_texture(&tex, 0, 0, None)));
            }
            ToApp::Attached => {
                inner.detached.set(false);
                // Back from its own full screen to a view that can't draw (made for it only
                // now): to a window of its own.
                if inner.gl_failed.get() {
                    return self.send(&ToSession::Detach(hostproto::Detach::Window));
                }
                self.update_shortcuts();
                // It ignored our focus while in its own windows: it has the keyboard here
                // again, with the lock keys as they are now.
                if inner.focused.get() {
                    self.send(&ToSession::Focus { focused: true, keys: Vec::new(), locks: self.locks() });
                }
                // A new pool comes once the session knows the tab's size.
                inner.sent_size.set((0, 0, 0.0));
                self.send_size();
            }
            ToApp::Detached => {
                inner.detached.set(true);
                // Its own window says it from now on.
                inner.reconnecting.set(None);
                self.show_reconnecting();
                self.update_shortcuts();
                // The statistics and the test panel stay with the session's own window.
                inner.test_panel.borrow_mut().take();
                if inner.panel.borrow_mut().take().is_some() {
                    if let Some(f) = inner.on_stats.borrow().as_ref() {
                        f(false);
                    }
                }
                // Moved because we can't draw it: its blank tab or window goes, the link
                // stays (as for a session that shows itself from the start).
                if inner.gl_failed.get() {
                    if let Some(f) = inner.on_hello.borrow().as_ref() {
                        f(true, false);
                    }
                    if let Some(w) = crate::session_window::window_of(inner.area.upcast_ref::<gtk::Widget>()) {
                        w.destroy();
                    }
                }
            }
            ToApp::WantAttach => {
                if let Some(f) = inner.on_want_attach.borrow().as_ref() {
                    f();
                }
            }
            ToApp::Title(_) => {}
            ToApp::ProgramStarted { id, error } => self.program(ProgramNews::Started(id, error)),
            ToApp::ProgramEnded { id } => self.program(ProgramNews::Over(id)),
            ToApp::Unused(on) => self.program(ProgramNews::Unused(on)),
            ToApp::Overlay { x, y, width, height, pixels } => {
                let was = inner.panel.borrow().is_some();
                let now = width > 0 && height > 0;
                *inner.panel.borrow_mut() = now.then_some(Panel { at: (x, y), size: (width, height), pixels, fresh: true });
                inner.area.queue_render();
                if was != now {
                    if let Some(f) = inner.on_stats.borrow().as_ref() {
                        f(now);
                    }
                }
            }
            ToApp::TestPanel { x, y, width, height, pixels } => {
                *inner.test_panel.borrow_mut() = (width > 0 && height > 0).then_some(Panel { at: (x, y), size: (width, height), pixels, fresh: true });
                inner.area.queue_render();
            }
            ToApp::Scaling(s) => {
                inner.scaling.set(s);
                if let Some(f) = inner.on_scaling.borrow().as_ref() {
                    f(s);
                }
            }
            ToApp::Monitor { index, count, width, height } => {
                inner.monitor.set((count > 1).then_some((index, count, width, height)));
                if let Some(f) = inner.on_monitor.borrow().as_ref() {
                    f(index, count);
                }
            }
            ToApp::Marks(m) => {
                if inner.marks.replace(m) != m {
                    let (index, count) = inner.monitor.get().map_or((0, 1), |(index, count, ..)| (index, count));
                    if let Some(f) = inner.on_monitor.borrow().as_ref() {
                        f(index, count);
                    }
                }
            }
            ToApp::Reconnecting { attempt, max } => {
                inner.reconnecting.set((attempt > 0).then_some((attempt, max)));
                self.show_reconnecting();
            }
            ToApp::Capabilities(c) => {
                if inner.capabilities.replace(c) != c {
                    if let Some(f) = inner.on_capabilities.borrow().as_ref() {
                        f(c);
                    }
                }
            }
            ToApp::Shortcuts(on) => {
                inner.capture.set(on);
                self.update_shortcuts();
            }
            ToApp::ClipOffer { mimes } => crate::clipboard::remote_offer(self, mimes),
            ToApp::ClipRequest { mime } => crate::clipboard::read_for(self, mime),
            ToApp::ClipData { paste, data, more } => self.clip_data(paste, Some(data), more),
            ToApp::ClipFailed { paste } => self.clip_data(paste, None, false),
        }
    }

    /// Tell the session the area's size, unless it already knows.
    fn send_size(&self) {
        let (w, h, scale) = self.inner.size.get();
        // An even width, as the desktop needs one: in an odd-width area the picture is
        // drawn 1:1 with a black column at the right (`picture_size`).
        let want = ((w & !1).max(2), h.max(1), scale.clamp(0.25, 8.0));
        if w == 0 || h == 0 || want == self.inner.sent_size.get() {
            return;
        }
        self.inner.sent_size.set(want);
        self.send(&ToSession::Size { width: want.0, height: want.1, scale: want.2 });
    }

    fn connect_gl(&self) {
        let area = &self.inner.area;
        let weak = Rc::downgrade(&self.inner);
        area.connect_realize(move |a| {
            a.make_current();
            let Some(inner) = weak.upgrade() else { return };
            let failed = match a.error() {
                Some(e) => Some(format!("no OpenGL ES 3 for the tab: {e}")),
                None => match unsafe { setup() } {
                    Ok(gl) => {
                        *inner.gl.borrow_mut() = Some(gl);
                        inner.gl_failed.set(false);
                        None
                    }
                    Err(e) => Some(e),
                },
            };
            if let Some(e) = failed {
                Viewport { inner }.cannot_draw(&e);
                return;
            }
            Viewport { inner: inner.clone() }.offer_sharing();
            // A new texture (the widget moved to another window): draw the picture on
            // screen again, whole, unless a newer one waits.
            let waiting = inner.pending.borrow().is_some();
            if let (Some(b), false) = (inner.held.get(), waiting) {
                *inner.pending.borrow_mut() = Some((b, Vec::new()));
                a.queue_render();
            }
        });
        let weak = Rc::downgrade(&self.inner);
        area.connect_unrealize(move |a| {
            a.make_current();
            if let Some(inner) = weak.upgrade() {
                // The lock is on the window it leaves.
                Viewport { inner: inner.clone() }.let_pointer_go();
                if let Some(g) = inner.gl.borrow_mut().take() {
                    // The panels go up again into the next texture.
                    for p in [&inner.panel, &inner.test_panel] {
                        if let Some(p) = p.borrow_mut().as_mut() {
                            p.fresh = true;
                        }
                    }
                    unsafe {
                        for (t, _) in [g.panel, g.test_panel].into_iter().flatten() {
                            g.gl.delete_texture(t);
                        }
                        for (_, t) in g.direct {
                            t.delete(&g.gl);
                        }
                        if let Some(f) = g.drawn {
                            g.gl.delete_sync(f);
                        }
                        g.gl.delete_texture(g.texture);
                        g.gl.delete_vertex_array(g.vao);
                        g.gl.delete_program(g.program);
                    }
                }
            }
        });
        let weak = Rc::downgrade(&self.inner);
        area.connect_render(move |a, _| {
            if let Some(inner) = weak.upgrade() {
                Viewport { inner }.render(a);
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(&self.inner);
        area.connect_resize(move |a, w, h| {
            let Some(inner) = weak.upgrade() else { return };
            inner.fb.set((w.max(0), h.max(0)));
            Viewport { inner }.measure(a);
        });
    }

    /// The session's picture can't be shown here, for `why`: the session shows itself in a
    /// window of its own, which falls back to shared memory by itself, and this place goes
    /// once it has.
    fn cannot_draw(&self, why: &str) {
        eprintln!("tab: {why}; the session moves to a window of its own");
        self.inner.gl_failed.set(true);
        if !self.inner.detached.get() {
            self.send(&ToSession::Detach(hostproto::Detach::Window));
        }
    }

    /// Tell the session that its pool can be the GPU's buffers, once both sides are known
    /// to share them.
    fn offer_sharing(&self) {
        let inner = &self.inner;
        let can = inner.exports.get() && !inner.share_failed.get() && inner.gl.borrow().as_ref().is_some_and(|g| g.import.is_some());
        if can && !inner.shares.replace(true) {
            self.send(&ToSession::Dmabuf(true));
        }
    }

    /// Drawing one of the GPU's buffers failed: the session goes back to shared memory for
    /// good, and the picture on screen stays until its next one.
    fn cannot_share(&self, why: &str) {
        let inner = &self.inner;
        eprintln!("tab: {why}; the session's pictures come through shared memory");
        self.set_pool(inner.pool.get(), Vec::new());
        inner.share_failed.set(true);
        inner.shares.set(false);
        self.send(&ToSession::Dmabuf(false));
    }

    /// The session's pool is `serial` with buffers `bufs` (none: its frames go back unshown).
    fn set_pool(&self, serial: u32, bufs: Vec<Buf>) {
        self.inner.pool.set(serial);
        *self.inner.bufs.borrow_mut() = bufs;
        self.inner.pending.borrow_mut().take();
        self.inner.held.set(None);
    }

    /// The area's size in device pixels at its surface's scale, which may be fractional,
    /// and a size for the session once the resizing stops.
    fn measure(&self, a: &gtk::GLArea) {
        let inner = &self.inner;
        let surface = a.native().and_then(|n| n.surface());
        let scale = surface.as_ref().map_or(a.scale_factor() as f64, |s| s.scale());
        let (w, h) = device_size((a.width(), a.height()), scale);
        if inner.size.replace((w, h, scale)).2 != scale {
            self.show_cursor();
        }
        // Follow the surface's scale (the window may move to another monitor).
        let watched = inner.scale_watch.borrow().as_ref().map(|(s, _)| s.clone());
        if surface != watched {
            if let Some((s, id)) = inner.scale_watch.borrow_mut().take() {
                s.disconnect(id);
            }
            if let Some(s) = surface {
                let weak = Rc::downgrade(inner);
                let id = s.connect_scale_notify(move |_| {
                    if let Some(inner) = weak.upgrade() {
                        let area = inner.area.clone();
                        Viewport { inner }.measure(&area);
                    }
                });
                *inner.scale_watch.borrow_mut() = Some((s, id));
            }
        }
        // The picture we have, stretched to the new size, until the session's comes
        // (it gets the size once the resizing stops).
        a.queue_render();
        // The pointer kept in the picture is kept in where that is now (once GTK is done
        // placing it).
        if inner.pointer_lock.borrow().is_some() {
            let me = self.downgrade();
            glib::idle_add_local_once(move || {
                let Some(me) = me.upgrade() else { return };
                let Some(place) = me.place() else { return };
                let mut lock = me.inner.pointer_lock.borrow_mut();
                if let Some(lock) = lock.as_mut() {
                    lock.keep_inside(place);
                    me.inner.area.queue_render();
                }
            });
        }
        if let Some(t) = inner.size_timer.borrow_mut().take() {
            t.remove();
        }
        let weak = Rc::downgrade(inner);
        let t = glib::timeout_add_local_once(std::time::Duration::from_millis(SETTLE_MS), move || {
            if let Some(inner) = weak.upgrade() {
                inner.size_timer.borrow_mut().take();
                Viewport { inner }.send_size();
            }
        });
        *inner.size_timer.borrow_mut() = Some(t);
    }

    /// Upload what the newest frame changed, give its buffer back, and draw.
    fn render(&self, area: &gtk::GLArea) {
        let inner = &self.inner;
        let mut gl_ref = inner.gl.borrow_mut();
        let Some(g) = gl_ref.as_mut() else { return };
        let pending = inner.pending.borrow_mut().take();
        let too_large = pending.as_ref().and_then(|(b, _)| inner.bufs.borrow().get(*b as usize).map(|b| b.size)).filter(|&s| !fits(s, g.max_side));
        if let Some((w, h)) = too_large {
            // GL would refuse the texture without a word, and the area stay black.
            self.set_pool(inner.pool.get(), Vec::new());
            return self.cannot_draw(&format!("a {w}x{h} picture is over the {} pixels a side OpenGL has here", g.max_side));
        }
        if let Some((buffer, damage)) = pending {
            let started = std::time::Instant::now();
            let taken = inner.bufs.borrow().get(buffer as usize).map(|b| match &b.data {
                Data::Memory(map, stride) => {
                    unsafe { upload(g, map.as_slice(), *stride, b.size, &damage) };
                    Ok(())
                }
                Data::Gpu(info, fd) => unsafe { show(g, (inner.pool.get(), buffer), info, fd) },
            });
            if let Some(Err(e)) = &taken {
                self.cannot_share(e);
            }
            let taken = matches!(taken, Some(Ok(())));
            if taken {
                inner.frames.update(|n| n + 1);
                if inner.frames.get() == 1 {
                    if let Some(f) = inner.on_picture.borrow().as_ref() {
                        f();
                    }
                }
                let mut p = inner.perf.get();
                let up = started.elapsed().as_nanos() as u64;
                let wait = inner.pending_at.take().map_or(0, |t| t.elapsed().as_nanos() as u64);
                p.drawn += 1;
                p.upload_ns += up;
                p.upload_max_ns = p.upload_max_ns.max(up);
                p.wait_ns += wait;
                p.wait_max_ns = p.wait_max_ns.max(wait);
                inner.perf.set(p);
            }
            // This one stays on screen; the one before goes back, once the GPU has drawn
            // the last frame from it (long done, as a rule).
            if taken {
                if let Some(old) = inner.held.replace(Some(buffer)).filter(|&old| old != buffer) {
                    if let Some(f) = g.drawn.take() {
                        unsafe {
                            g.gl.client_wait_sync(f, glow::SYNC_FLUSH_COMMANDS_BIT, DRAWN_WAIT_NS);
                            g.gl.delete_sync(f);
                        }
                    }
                    self.send(&ToSession::Release { pool: inner.pool.get(), buffer: old });
                }
            }
        }
        // The session's picture is on screen (a tab not shown isn't drawn: the session
        // then has the server slow down or stop until it is).
        if let Some(buffer) = inner.held.get() {
            self.send(&ToSession::Drawn { pool: inner.pool.get(), buffer });
        }
        let (w, h) = {
            let s = area.scale_factor().max(1);
            (area.width() * s, area.height() * s)
        };
        let (fw, fh) = inner.fb.get();
        let (vw, vh) = if fw > 0 && fh > 0 { (fw, fh) } else { (w, h) };
        // A framebuffer pixel is one of the screen's (`pixels`), and so one of the session's,
        // in which the panels come too.
        let k = 1.0;
        // The picture's part of the framebuffer, at the top left: what shows of it, unless
        // the desktop is a column narrower than the area (see `picture_size`).
        let (dw, dh, _) = inner.size.get();
        let (pw, ph) = match picture_size(g.size, (dw, dh)) {
            (0, _) | (_, 0) => (vw, vh),
            (w, h) => (w as i32, h as i32),
        };
        unsafe {
            let gl = &g.gl;
            gl.viewport(0, 0, vw, vh);
            gl.clear_color(0.0, 0.0, 0.0, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
            if g.size != (0, 0) {
                // GL counts rows from the bottom; what is left of the area stays black.
                gl.viewport(0, vh - ph, pw, ph);
                gl.use_program(Some(g.program));
                let direct = g.showing.and_then(|s| g.direct.iter().find(|(id, _)| *id == s)).map(|(_, t)| t.texture);
                gl.uniform_1_i32(g.panel_loc.as_ref(), 0);
                gl.uniform_1_i32(g.direct_loc.as_ref(), direct.is_some() as i32);
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, Some(direct.unwrap_or(g.texture)));
                gl.bind_vertex_array(Some(g.vao));
                gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
                gl.viewport(0, 0, vw, vh);
            }
            if let Some(p) = inner.panel.borrow_mut().as_mut() {
                draw_panel(g, false, p, (vw, vh), k);
            }
            if let Some(p) = inner.test_panel.borrow_mut().as_mut() {
                draw_panel(g, true, p, (vw, vh), k);
            }
            // Nothing orders two programs' use of the same memory but this (see `dmabuf`).
            if let Some(f) = g.drawn.take() {
                g.gl.delete_sync(f);
            }
            if g.showing.is_some() {
                g.drawn = g.gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0).ok();
            }
        }
    }

    /// Hold the compositor's shortcuts for the session while the area has keyboard focus
    /// and the session asked for them ([`ToApp::Shortcuts`]); give them back otherwise.
    /// The compositor may refuse, or let the user take them back.
    fn update_shortcuts(&self) {
        let inner = &self.inner;
        let want = inner.capture.get() && !inner.detached.get() && inner.focused.get();
        let toplevel = want.then(|| inner.area.native().and_then(|n| n.surface())).flatten().and_then(|s| s.downcast::<gdk::Toplevel>().ok());
        let held = inner.inhibited.borrow().clone();
        if held == toplevel {
            return;
        }
        if let Some(t) = held {
            t.restore_system_shortcuts();
            eprintln!("tab: shortcuts given back");
        }
        if let Some(t) = &toplevel {
            t.inhibit_system_shortcuts(None::<&gdk::Event>);
            eprintln!("tab: shortcuts asked for the remote computer (held now: {})", t.is_shortcuts_inhibited());
        }
        *inner.inhibited.borrow_mut() = toplevel;
    }

    /// Input goes to the session. The handlers hold the viewport weakly: its area owns
    /// them, and a strong hold would keep a closed tab's viewport (and its shared
    /// buffers) alive for good.
    fn connect_input(&self) {
        let area = &self.inner.area;
        let keys = gtk::EventControllerKey::new();
        let me = self.downgrade();
        keys.connect_key_pressed(move |_, key, code, state| {
            let Some(me) = me.upgrade() else { return glib::Propagation::Proceed };
            // Ctrl+Alt+Enter: full screen and back, here rather than on the remote.
            let ctrl_alt = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK;
            if code == ENTER_KEYCODE && state.contains(ctrl_alt) {
                if let Some(f) = me.inner.on_fullscreen.borrow().as_ref() {
                    me.inner.swallowed_enter.set(true);
                    f();
                    return glib::Propagation::Stop;
                }
            }
            if code == ENTER_KEYCODE {
                // This one goes to the session, and so must its release: the one swallowed
                // before may have gone elsewhere (its window hid, or lost the keyboard).
                me.inner.swallowed_enter.set(false);
            }
            if let Some(evdev) = code.checked_sub(8) {
                // What the key types in our layout, as its X keysym (GDK's values are those).
                me.send(&ToSession::Key { code: evdev, pressed: true, keysym: glib::translate::IntoGlib::into_glib(key) });
            }
            glib::Propagation::Stop
        });
        let me = self.downgrade();
        keys.connect_key_released(move |_, _, code, _| {
            let Some(me) = me.upgrade() else { return };
            if code == ENTER_KEYCODE && me.inner.swallowed_enter.replace(false) {
                return;
            }
            if let Some(evdev) = code.checked_sub(8) {
                me.send(&ToSession::Key { code: evdev, pressed: false, keysym: 0 });
            }
        });
        area.add_controller(keys);

        let focus = gtk::EventControllerFocus::new();
        let me = self.downgrade();
        focus.connect_enter(move |_| {
            if let Some(me) = me.upgrade() {
                // The remote computer's Num, Caps and Scroll Lock follow ours.
                me.watch_locks();
                me.send(&ToSession::Focus { focused: true, keys: Vec::new(), locks: me.locks() });
                me.inner.focused.set(true);
                me.update_shortcuts();
            }
        });
        let me = self.downgrade();
        focus.connect_leave(move |_| {
            if let Some(me) = me.upgrade() {
                me.send(&ToSession::Focus { focused: false, keys: Vec::new(), locks: me.locks() });
                me.inner.focused.set(false);
                me.let_pointer_go();
                // An Enter still held is let go elsewhere.
                me.inner.swallowed_enter.set(false);
                me.update_shortcuts();
            }
        });
        area.add_controller(focus);

        let motion = gtk::EventControllerMotion::new();
        let me = self.downgrade();
        motion.connect_motion(move |_, x, y| {
            if let Some(me) = me.upgrade() {
                me.pointer(x, y);
            }
        });
        let me = self.downgrade();
        motion.connect_enter(move |_, x, y| {
            if let Some(me) = me.upgrade() {
                me.pointer(x, y);
            }
        });
        area.add_controller(motion);

        // Mouse buttons each on their own: a GestureClick follows one button at a time, and
        // a second press while one is held cancels it, so neither reaches the session right.
        let buttons = gtk::EventControllerLegacy::new();
        let me = self.downgrade();
        buttons.connect_event(move |c, ev| {
            use gdk::EventType as E;
            let pressed = match ev.event_type() {
                E::ButtonPress => true,
                E::ButtonRelease => false,
                _ => return glib::Propagation::Proceed,
            };
            let (Some(me), Some(b)) = (me.upgrade(), ev.downcast_ref::<gdk::ButtonEvent>()) else { return glib::Propagation::Proceed };
            if pressed {
                me.inner.area.grab_focus();
            }
            if let Some((x, y)) = c.widget().and_then(|w| widget_point(&w, ev)) {
                me.pointer(x, y);
            }
            if let Some(code) = evdev_button(b.button()) {
                me.send(&ToSession::Button { button: code, pressed });
            }
            glib::Propagation::Stop
        });
        area.add_controller(buttons);

        // A finger on a touchscreen: the left button, held while it moves.
        let click = gtk::GestureClick::new();
        click.set_button(0);
        click.set_touch_only(true);
        let me = self.downgrade();
        click.connect_pressed(move |_, _, x, y| {
            let Some(me) = me.upgrade() else { return };
            me.inner.area.grab_focus();
            me.pointer(x, y);
            me.touch(true);
        });
        let me = self.downgrade();
        click.connect_update(move |g, seq| {
            let Some(me) = me.upgrade().filter(|me| me.inner.touching.get()) else { return };
            if let Some((x, y)) = g.point(seq) {
                me.pointer(x, y);
            }
        });
        let me = self.downgrade();
        click.connect_released(move |_, _, x, y| {
            let Some(me) = me.upgrade() else { return };
            me.pointer(x, y);
            me.touch(false);
        });
        // Taken away (the compositor's own gesture, a palm): no release comes.
        let me = self.downgrade();
        click.connect_cancel(move |_, _| {
            if let Some(me) = me.upgrade() {
                me.touch(false);
            }
        });
        area.add_controller(click);

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        let me = self.downgrade();
        scroll.connect_scroll(move |c, dx, dy| {
            let Some(me) = me.upgrade() else { return glib::Propagation::Proceed };
            let wheel = c.unit() == gdk::ScrollUnit::Wheel;
            for (horizontal, d) in [(false, dy), (true, dx)] {
                let v = value120(d, wheel);
                if v != 0 {
                    me.send(&ToSession::Axis { horizontal, value120: v });
                }
            }
            glib::Propagation::Stop
        });
        area.add_controller(scroll);
    }

    /// The view's place in its window's surface, whose units are GTK's: with the shadow
    /// around the window counted.
    fn place(&self) -> Option<crate::ptrlock::Rect> {
        let area = &self.inner.area;
        let native = area.native()?;
        let b = area.compute_bounds(&native)?;
        let (sx, sy) = native.surface_transform();
        let (x, y) = ((b.x() as f64 + sx).ceil(), (b.y() as f64 + sy).ceil());
        let (right, bottom) = ((b.x() + b.width()) as f64 + sx, (b.y() + b.height()) as f64 + sy);
        Some((x as i32, y as i32, (right.floor() - x) as i32, (bottom.floor() - y) as i32)).filter(|r| r.2 > 0 && r.3 > 0)
    }

    /// The session wants the pointer held in the view (Ctrl+Alt+M): locked, its motion sent
    /// as the mouse's, or kept inside. It hears once it is, or that it can't be.
    fn hold_pointer(&self, how: Hold) {
        let inner = &self.inner;
        inner.pointer_held.set(Hold::Free);
        // The one before goes first: the compositor ends a client that asks for two.
        inner.pointer_lock.take();
        let inside = if how == Hold::Inside { self.place() } else { None };
        let surface = inner.area.native().and_then(|n| n.surface());
        let asked = match surface {
            Some(_) if how == Hold::Inside && inside.is_none() => Err("the picture has no place yet".into()),
            Some(s) if inner.focused.get() && inner.area.state_flags().contains(gtk::StateFlags::PRELIGHT) => {
                let me = self.downgrade();
                crate::ptrlock::Lock::new(&s, inside, move |e| {
                    let Some(me) = me.upgrade() else { return };
                    match e {
                        crate::ptrlock::Event::Held => {
                            me.inner.pointer_held.set(how);
                            me.send(&ToSession::PointerHeld(how));
                        }
                        crate::ptrlock::Event::Freed => {
                            me.let_pointer_go();
                        }
                        crate::ptrlock::Event::Moved(dx, dy) if me.inner.pointer_held.get() == Hold::Locked => me.send(&ToSession::Relative { dx, dy }),
                        crate::ptrlock::Event::Moved(..) => {}
                    }
                })
            }
            _ => Err("move the pointer onto the picture first".into()),
        };
        match asked {
            Ok(lock) => {
                *inner.pointer_lock.borrow_mut() = Some(lock);
                let now = std::time::Instant::now();
                inner.lock_asked.set(Some(now));
                // A compositor may take the request and never do it (WSLg): give up then.
                let me = self.downgrade();
                glib::timeout_add_local_once(std::time::Duration::from_secs(1), move || {
                    let Some(me) = me.upgrade().filter(|me| me.inner.pointer_held.get() == Hold::Free && me.inner.lock_asked.get() == Some(now)) else { return };
                    if me.let_pointer_go() {
                        eprintln!("tab: relative mouse: the compositor didn't lock the pointer");
                    }
                });
            }
            Err(why) => {
                eprintln!("tab: relative mouse: {why}");
                self.send(&ToSession::PointerHeld(Hold::Free));
            }
        }
    }

    /// The pointer is free again, not because the session asked: it is told. False if it
    /// was free already.
    fn let_pointer_go(&self) -> bool {
        self.inner.pointer_held.set(Hold::Free);
        let had = self.inner.pointer_lock.take().is_some();
        if had {
            self.send(&ToSession::PointerHeld(Hold::Free));
        }
        had
    }

    /// A finger came down on the picture, or left it: the left button.
    fn touch(&self, down: bool) {
        if self.inner.touching.replace(down) != down {
            self.send(&ToSession::Button { button: BTN_LEFT, pressed: down });
        }
    }

    /// The seat's keyboard, whose lock keys the session follows.
    fn keyboard(&self) -> Option<gdk::Device> {
        self.inner.area.display().default_seat()?.keyboard()
    }

    /// The lock keys of the seat's keyboard now (all off if there is none).
    fn locks(&self) -> Locks {
        let d = self.inner.lock_watch.borrow().as_ref().map(|(d, _)| d.clone()).or_else(|| self.keyboard());
        d.map_or_else(Locks::default, |d| Locks { caps: d.is_caps_locked(), num: d.is_num_locked(), scroll: d.is_scroll_locked() })
    }

    /// Tell the session when a lock key changes while we have the keyboard (once set
    /// up, it follows that keyboard for good).
    ///
    /// The change is told after the key that made it. GDK's Wayland backend notifies a
    /// lock change while it reads the compositor's events, but only queues the key
    /// press that came just before it, to be handed out after that read (gdkseat-wayland.c
    /// `keyboard_handle_modifiers`, `deliver_key_event`; gdkeventsource.c). Told at
    /// once, the session would set the server's lock before the key reached it, and the
    /// key would then turn it back off: in a tab, a lock key could never turn a lock on.
    /// An idle callback runs after the queued key, whose event source has a higher
    /// priority, so the session hears the key and then the lock, as in its own window.
    fn watch_locks(&self) {
        let Some(d) = self.keyboard() else { return };
        if self.inner.lock_watch.borrow().as_ref().is_some_and(|(w, _)| *w == d) {
            return;
        }
        let ids = ["caps-lock-state", "num-lock-state", "scroll-lock-state"]
            .into_iter()
            .map(|name| {
                let me = self.downgrade();
                d.connect_notify_local(Some(name), move |_, _| {
                    let me = me.clone();
                    glib::idle_add_local_once(move || {
                        if let Some(me) = me.upgrade().filter(|me| me.inner.focused.get()) {
                            me.send(&ToSession::Locks(me.locks()));
                        }
                    });
                })
            })
            .collect();
        if let Some((old, ids)) = self.inner.lock_watch.replace(Some((d, ids))) {
            for id in ids {
                old.disconnect(id);
            }
        }
    }

    /// The pointer at `x`, `y` (logical pixels in the area): to device pixels, then to the
    /// pixels of the session's picture where it is drawn (see `render`), which is what
    /// the session places on the desktop.
    fn pointer(&self, x: f64, y: f64) {
        // Locked, it stays where it was; its buttons say so too.
        if self.inner.pointer_held.get() == Hold::Locked {
            return;
        }
        let (dw, dh, scale) = self.inner.size.get();
        let tex = self.inner.gl.borrow().as_ref().map_or((0, 0), |g| g.size);
        let (sx, sy) = self.inner.pixels.shift();
        let (x, y) = to_picture((x * scale - sx, y * scale - sy), tex, picture_size(tex, (dw, dh)));
        self.send(&ToSession::Pointer { x, y });
    }
}

/// Where `ev` happened, in `w`'s coordinates (events carry their surface's).
fn widget_point(w: &gtk::Widget, ev: &gdk::Event) -> Option<(f64, f64)> {
    let (x, y) = ev.position()?;
    let native = w.native()?;
    let (dx, dy) = native.surface_transform();
    let p = native.upcast_ref::<gtk::Widget>().compute_point(w, &gtk::graphene::Point::new((x - dx) as f32, (y - dy) as f32))?;
    Some((f64::from(p.x()), f64::from(p.y())))
}

/// The left button's evdev code.
const BTN_LEFT: u32 = 0x110;

/// The evdev code of a GDK button (1 left, 2 middle, 3 right, 8 back, 9 forward).
fn evdev_button(b: u32) -> Option<u32> {
    Some(match b {
        1 => BTN_LEFT,
        2 => 0x112,
        3 => 0x111,
        8 => 0x113,
        9 => 0x114,
        _ => return None,
    })
}

/// Scrolling in 120ths of a wheel step: whole steps from a wheel, and from a touchpad
/// one step per 15 pixels (as the session's own window).
fn value120(d: f64, wheel: bool) -> i32 {
    let v = if wheel { d * 120.0 } else { d * 8.0 };
    v.round().clamp(-32768.0, 32767.0) as i32
}

/// The program, vertex array and texture, on the area's (current) context.
unsafe fn setup() -> Result<Gl, String> {
    let egl = EGL.with(|e| e.clone()).ok_or("libEGL couldn't be loaded")?;
    let gl = glow::Context::from_loader_function(|name| egl.get_proc_address(name).map_or(std::ptr::null(), |p| p as *const std::ffi::c_void));
    let program = gl.create_program()?;
    for (kind, src) in [(glow::VERTEX_SHADER, VERTEX), (glow::FRAGMENT_SHADER, FRAGMENT)] {
        let s = gl.create_shader(kind)?;
        gl.shader_source(s, src);
        gl.compile_shader(s);
        if !gl.get_shader_compile_status(s) {
            return Err(format!("shader: {}", gl.get_shader_info_log(s)));
        }
        gl.attach_shader(program, s);
        gl.delete_shader(s);
    }
    gl.link_program(program);
    if !gl.get_program_link_status(program) {
        return Err(format!("link: {}", gl.get_program_info_log(program)));
    }
    gl.use_program(Some(program));
    if let Some(loc) = gl.get_uniform_location(program, "tex") {
        gl.uniform_1_i32(Some(&loc), 0);
    }
    let panel_loc = gl.get_uniform_location(program, "panel");
    let direct_loc = gl.get_uniform_location(program, "direct");
    let import = dmabuf::Import::load(&egl, &gl);
    let vao = gl.create_vertex_array()?;
    let texture = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_2D, Some(texture));
    for (p, v) in [
        (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
        (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
        (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
        (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
    ] {
        gl.tex_parameter_i32(glow::TEXTURE_2D, p, v as i32);
    }
    let max_side = u32::try_from(gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE)).unwrap_or(0);
    Ok(Gl { gl, program, vao, texture, size: (0, 0), max_side, panel_loc, direct_loc, import, direct: Vec::new(), showing: None, drawn: None, panel: None, test_panel: None })
}

/// Draw the statistics panel (or `test`: the test runner's) 1:1 over the picture
/// (`view` device pixels), uploading it first if new.
unsafe fn draw_panel(g: &mut Gl, test: bool, p: &mut Panel, view: (i32, i32), k: f64) {
    let Gl { gl, program, vao, panel_loc, direct_loc, panel, test_panel, .. } = g;
    let slot = if test { test_panel } else { panel };
    if slot.is_none() {
        match gl.create_texture() {
            Ok(t) => {
                gl.bind_texture(glow::TEXTURE_2D, Some(t));
                for (k, v) in [
                    (glow::TEXTURE_MIN_FILTER, glow::NEAREST),
                    (glow::TEXTURE_MAG_FILTER, glow::NEAREST),
                    (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                    (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
                ] {
                    gl.tex_parameter_i32(glow::TEXTURE_2D, k, v as i32);
                }
                *slot = Some((t, (0, 0)));
            }
            Err(e) => {
                eprintln!("tab: a panel's texture: {e}");
                return;
            }
        }
    }
    let Some((tex, size)) = slot.as_mut() else { return };
    gl.active_texture(glow::TEXTURE0);
    gl.bind_texture(glow::TEXTURE_2D, Some(*tex));
    if p.fresh {
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
        gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, p.size.0 as i32, p.size.1 as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(&p.pixels)));
        *size = p.size;
        p.fresh = false;
    }
    let (x, y, w, h) = panel_rect(p.at, p.size, k);
    // GL counts rows from the bottom.
    gl.viewport(x, view.1 - y - h, w, h);
    gl.use_program(Some(*program));
    gl.uniform_1_i32(panel_loc.as_ref(), 1);
    gl.uniform_1_i32(direct_loc.as_ref(), 0);
    gl.bind_vertex_array(Some(*vao));
    gl.enable(glow::BLEND);
    gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
    gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
    gl.disable(glow::BLEND);
    gl.viewport(0, 0, view.0, view.1);
}

/// The device pixels, from the top left, that the session's picture (`tex` pixels) is
/// drawn over in an area of `area` device pixels. The session is asked for the area's
/// width rounded down to even (`send_size`: the desktop needs one), so in an odd-width
/// area a picture of that width is drawn 1:1, its last column left black, rather than
/// stretched by one pixel and blurred (#28). Any other difference (a resize the session
/// hasn't followed yet, a desktop too small or too large for the area) scales it over
/// the whole area. The height is asked for as it is.
fn picture_size(tex: (u32, u32), area: (u32, u32)) -> (u32, u32) {
    let w = if area.0 % 2 == 1 && tex.0 > 0 && tex.0 == area.0 - 1 { tex.0 } else { area.0 };
    (w, area.1)
}

/// A point `p` in the area's device pixels as one of the session's picture (`tex`
/// pixels), drawn over `pic` device pixels from the top left.
fn to_picture(p: (f64, f64), tex: (u32, u32), pic: (u32, u32)) -> (f64, f64) {
    let along = |v: f64, t: u32, d: u32| if t == 0 || d == 0 || t == d { v } else { v * f64::from(t) / f64::from(d) };
    (along(p.0, tex.0, pic.0), along(p.1, tex.1, pic.1))
}

/// A size in logical pixels as device pixels at `scale`.
fn device_size((w, h): (i32, i32), scale: f64) -> (u32, u32) {
    let px = |v: i32| (v.max(0) as f64 * scale).round() as u32;
    (px(w), px(h))
}

/// A panel at `at`, `size` in the session's pixels, in framebuffer pixels (`k` of them
/// per session pixel).
fn panel_rect(at: (u32, u32), size: (u32, u32), k: f64) -> (i32, i32, i32, i32) {
    let px = |v: u32| (v as f64 * k).round() as i32;
    (px(at.0), px(at.1), px(size.0), px(size.1))
}

/// Most rectangles kept for one draw. Frames that arrive while the tab isn't drawn
/// (a background tab never is) add theirs up; past this many, one rectangle around all
/// of them uploads the same picture at a bounded cost.
const MAX_DAMAGE: usize = 16;

/// Keep merged damage cheap to upload: a rectangle inside another goes (the same one,
/// frame after frame, is the usual case), and the box around them all replaces them
/// once they are more than [`MAX_DAMAGE`] or cover at least its area together. Every
/// pixel listed before is still covered.
fn cap_damage(all: &mut Vec<Rect>) {
    let inside = |a: &Rect, b: &Rect| {
        let (ax1, ay1) = (u64::from(a.x) + u64::from(a.width), u64::from(a.y) + u64::from(a.height));
        let (bx1, by1) = (u64::from(b.x) + u64::from(b.width), u64::from(b.y) + u64::from(b.height));
        b.x <= a.x && b.y <= a.y && ax1 <= bx1 && ay1 <= by1
    };
    let mut kept: Vec<Rect> = Vec::with_capacity(all.len());
    for r in all.drain(..) {
        if r.width == 0 || r.height == 0 || kept.iter().any(|k| inside(&r, k)) {
            continue;
        }
        kept.retain(|k| !inside(k, &r));
        kept.push(r);
    }
    *all = kept;
    let area: u64 = all.iter().map(|r| u64::from(r.width) * u64::from(r.height)).sum();
    let x = all.iter().map(|r| r.x).min().unwrap_or(0);
    let y = all.iter().map(|r| r.y).min().unwrap_or(0);
    let right = all.iter().map(|r| r.x.saturating_add(r.width)).max().unwrap_or(0);
    let bottom = all.iter().map(|r| r.y.saturating_add(r.height)).max().unwrap_or(0);
    let boxed = Rect { x, y, width: right - x, height: bottom - y };
    if all.len() > MAX_DAMAGE || (all.len() > 1 && area >= u64::from(boxed.width) * u64::from(boxed.height)) {
        *all = vec![boxed];
    }
}

/// Whether a texture can hold `size`, with sides of at most `max` pixels (0: not known).
fn fits(size: (u32, u32), max: u32) -> bool {
    max == 0 || size.0.max(size.1) <= max
}

/// Show buffer `id` (pool and buffer), one of the GPU's, from now on: imported the first
/// time. What the pools before left goes then, no longer on screen.
unsafe fn show(g: &mut Gl, id: (u32, u8), info: &BufferInfo, fd: &OwnedFd) -> Result<(), String> {
    if !g.direct.iter().any(|(i, _)| *i == id) {
        let import = g.import.as_ref().ok_or("the session shared a GPU buffer, and none can be drawn here")?;
        let t = import.texture(&g.gl, info, fd)?;
        g.direct.push((id, t));
    }
    forget(g, |(pool, _)| pool != id.0);
    g.showing = Some(id);
    g.size = (info.width, info.height);
    Ok(())
}

/// Free the imported buffers that `gone` says.
unsafe fn forget(g: &mut Gl, gone: impl Fn((u32, u8)) -> bool) {
    for i in (0..g.direct.len()).rev() {
        if gone(g.direct[i].0) {
            g.direct.swap_remove(i).1.delete(&g.gl);
        }
    }
}

/// Copy `damage` of a `size` buffer (`data`, `stride` bytes a row) into the texture, all of
/// it when the size changed or one of the GPU's was on screen.
unsafe fn upload(g: &mut Gl, data: &[u8], stride: usize, size: (u32, u32), damage: &[Rect]) {
    if g.showing.take().is_some() {
        forget(g, |_| true);
        g.size = (0, 0);
    }
    let gl = &g.gl;
    gl.bind_texture(glow::TEXTURE_2D, Some(g.texture));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
    gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, (stride / 4) as i32);
    if g.size != size {
        gl.pixel_store_i32(glow::UNPACK_SKIP_PIXELS, 0);
        gl.pixel_store_i32(glow::UNPACK_SKIP_ROWS, 0);
        gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, size.0 as i32, size.1 as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(data)));
        g.size = size;
    } else {
        for r in damage {
            let (x, y) = (r.x.min(size.0), r.y.min(size.1));
            let (w, h) = (r.width.min(size.0 - x), r.height.min(size.1 - y));
            if w == 0 || h == 0 {
                continue;
            }
            gl.pixel_store_i32(glow::UNPACK_SKIP_PIXELS, x as i32);
            gl.pixel_store_i32(glow::UNPACK_SKIP_ROWS, y as i32);
            gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, x as i32, y as i32, w as i32, h as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(data)));
        }
    }
    gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
    gl.pixel_store_i32(glow::UNPACK_SKIP_PIXELS, 0);
    gl.pixel_store_i32(glow::UNPACK_SKIP_ROWS, 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_connection_says_how_to_stop_it() {
        let tab = reconnecting_text("Work", (2, 20), false);
        assert_eq!(tab.lines().collect::<Vec<_>>(), ["Reconnecting to Work…", "Attempt 2 of 20. The connection to the remote computer was lost.", "Close the tab to stop."]);
        assert!(reconnecting_text("Work", (2, 20), true).ends_with("Close the window to stop."));
    }

    #[test]
    fn device_pixels_at_fractional_scales() {
        // The headless sway at 125 %: a 959x673 area, where GTK's framebuffer is 1918x1346.
        assert_eq!(device_size((959, 673), 1.25), (1199, 841));
        assert_eq!(device_size((800, 600), 1.0), (800, 600));
        assert_eq!(device_size((800, 600), 2.0), (1600, 1200));
        assert_eq!(device_size((-3, 0), 1.5), (0, 0));
    }

    #[test]
    fn panels_follow_the_framebuffer() {
        // 1918 framebuffer pixels over 1199 device ones.
        let k = 1918.0 / 1199.0;
        assert_eq!(panel_rect((10, 20), (160, 48), k), (16, 32, 256, 77));
        assert_eq!(panel_rect((10, 20), (160, 48), 1.0), (10, 20, 160, 48));
    }

    #[test]
    fn damage_stays_bounded() {
        let r = |x, y, width, height| Rect { x, y, width, height };
        let mut all: Vec<Rect> = (0..MAX_DAMAGE as u32).map(|i| r(2 * i, 0, 1, 1)).collect();
        cap_damage(&mut all);
        assert_eq!(all.len(), MAX_DAMAGE);
        all.push(r(100, 50, 20, 10));
        cap_damage(&mut all);
        assert_eq!(all, vec![r(0, 0, 120, 60)]);
        // Thousands of frames stay a couple of rectangles: the same one each time.
        for _ in 0..10_000 {
            all.extend([r(5, 5, 1280, 720); 4]);
            cap_damage(&mut all);
            assert!(all.len() <= MAX_DAMAGE);
        }
        assert_eq!(all, vec![r(0, 0, 120, 60), r(5, 5, 1280, 720)]);
        let mut big: Vec<Rect> = (0..=MAX_DAMAGE as u32).map(|i| r(u32::MAX - 1 - i, 0, 10, 1)).collect();
        cap_damage(&mut big);
        assert_eq!(big, vec![r(u32::MAX - 1 - MAX_DAMAGE as u32, 0, MAX_DAMAGE as u32 + 1, 1)]);
    }

    #[test]
    fn merged_damage_lists_each_area_once() {
        let r = |x, y, width, height| Rect { x, y, width, height };
        // A scaled tab in the background: the whole view, frame after frame.
        let mut all = vec![r(0, 0, 3840, 2160); 16];
        cap_damage(&mut all);
        assert_eq!(all, vec![r(0, 0, 3840, 2160)]);
        // Inside another: gone, whichever came first.
        let mut all = vec![r(10, 10, 5, 5), r(0, 0, 100, 100), r(20, 20, 1, 1), r(500, 500, 10, 10)];
        cap_damage(&mut all);
        assert_eq!(all, vec![r(0, 0, 100, 100), r(500, 500, 10, 10)]);
        // Overlapping halves that cover their box together: the box.
        let mut all = vec![r(0, 0, 60, 100), r(40, 0, 60, 100)];
        cap_damage(&mut all);
        assert_eq!(all, vec![r(0, 0, 100, 100)]);
        // Empty ones carry nothing.
        let mut all = vec![r(5, 5, 0, 10), r(1, 1, 2, 2)];
        cap_damage(&mut all);
        assert_eq!(all, vec![r(1, 1, 2, 2)]);
    }

    #[test]
    fn an_odd_width_shows_the_even_desktop_one_to_one() {
        // U14: a 1279-px tab, the desktop asked for at 1278.
        assert_eq!(picture_size((1278, 873), (1279, 873)), (1278, 873));
        assert_eq!(picture_size((1280, 873), (1280, 873)), (1280, 873));
        // Any other difference scales over the whole area: a resize not followed yet,
        // a desktop wider than the area, an even area with an odd-width picture.
        assert_eq!(picture_size((1000, 700), (1279, 873)), (1279, 873));
        assert_eq!(picture_size((1280, 873), (1279, 873)), (1279, 873));
        assert_eq!(picture_size((1279, 873), (1280, 873)), (1280, 873));
        // The height is asked for as it is: a picture a row shorter is scaled.
        assert_eq!(picture_size((1278, 872), (1279, 873)), (1278, 873));
        assert_eq!(picture_size((0, 0), (1, 1)), (1, 1));
        assert_eq!(picture_size((0, 0), (0, 0)), (0, 0));
    }

    #[test]
    fn the_pointer_follows_the_picture() {
        // Drawn 1:1: the same pixel, the black column past the desktop's last.
        let pic = picture_size((1278, 873), (1279, 873));
        assert_eq!(to_picture((100.0, 50.0), (1278, 873), pic), (100.0, 50.0));
        assert_eq!(to_picture((1278.5, 872.5), (1278, 873), pic), (1278.5, 872.5));
        // Scaled: the same place on the picture.
        let pic = picture_size((640, 400), (1280, 800));
        assert_eq!(to_picture((1000.0, 600.0), (640, 400), pic), (500.0, 300.0));
        // No picture yet: as it is.
        assert_eq!(to_picture((7.0, 9.0), (0, 0), (1280, 800)), (7.0, 9.0));
    }

    #[test]
    fn gdk_buttons_become_evdev() {
        assert_eq!(evdev_button(1), Some(0x110));
        assert_eq!(evdev_button(3), Some(0x111));
        assert_eq!(evdev_button(2), Some(0x112));
        assert_eq!(evdev_button(9), Some(0x114));
        assert_eq!(evdev_button(4), None);
    }

    #[test]
    fn a_paste_that_is_too_large_leaves_nothing_for_the_next() {
        // Review 2026-12-24 R35: the paste went at the part that was one too many, and the
        // parts after it were taken for the next paste.
        let wait = || {
            let (done, _) = async_channel::bounded(1);
            ClipWait { paste: 1, data: Some(Vec::new()), done }
        };
        let mut w = wait();
        assert!(!w.part(Some(vec![1; 6]), true, 10));
        assert!(!w.part(Some(vec![2; 6]), true, 10), "too much, but its parts still come");
        assert!(!w.part(Some(vec![3; 1]), true, 10));
        assert!(w.part(Some(vec![4; 1]), false, 10));
        assert_eq!(w.data, None);
        let mut w = wait();
        assert!(!w.part(Some(vec![1; 5]), true, 10));
        assert!(w.part(Some(vec![2; 5]), false, 10));
        assert_eq!(w.data, Some([[1; 5], [2; 5]].concat()));
        // An empty copy, and one that failed on the way.
        let mut w = wait();
        assert!(w.part(Some(Vec::new()), false, 10));
        assert_eq!(w.data, Some(Vec::new()));
        let mut w = wait();
        assert!(!w.part(Some(vec![1; 5]), true, 10));
        assert!(w.part(None, false, 10));
        assert_eq!(w.data, None);
    }

    #[test]
    fn a_picture_over_the_texture_limit_is_noticed() {
        assert!(fits((8192, 4320), 8192));
        assert!(!fits((8193, 1), 8192));
        assert!(!fits((1, 8193), 8192));
        assert!(fits((16384, 16384), 0), "a limit GL doesn't give stops nothing");
    }

    #[test]
    fn scrolling_in_120ths() {
        assert_eq!(value120(1.0, true), 120);
        assert_eq!(value120(-0.5, true), -60);
        assert_eq!(value120(15.0, false), 120);
        assert_eq!(value120(1e9, true), 32767);
    }
}

