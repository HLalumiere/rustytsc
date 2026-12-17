//! A session shown in a tab (PLAN.md "The app" §5.2 and §5.3): a GtkGLArea showing the
//! frames a hosted `rustytsc-session` draws into shared buffers, and sending it the
//! tab's size, keyboard, pointer, buttons and wheel.
//!
//! The picture lives in one GL texture; each frame uploads only its damaged rectangles
//! from the buffer it came in (GTK 4.14 can't update part of a memory texture), then the
//! buffer goes back to the session. A frame that arrives before the last was drawn sends
//! that one's buffer back at once and adds its damage: the newer buffer holds the whole
//! picture.

use std::cell::{Cell, RefCell};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::net::UnixStream;
use std::rc::Rc;

use glow::HasContext;
use gtk::prelude::*;
use gtk::{gdk, glib};
use hostproto::{shm, Channel, Rect, ToApp, ToSession};

const VERTEX: &str = "#version 300 es
out vec2 uv;
void main() {
    vec2 p = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1));
    uv = p;
    gl_Position = vec4(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
}";

// The buffers hold BGRX bytes, uploaded as RGBA: swap red and blue back here.
const FRAGMENT: &str = "#version 300 es
precision mediump float;
in vec2 uv;
uniform sampler2D tex;
out vec4 color;
void main() {
    color = vec4(texture(tex, uv).bgr, 1.0);
}";

/// After the last size change, wait this long before telling the session (dragging the
/// window's edge sends one size, not one per step).
const SETTLE_MS: u64 = 150;

type Egl = khronos_egl::DynamicInstance<khronos_egl::EGL1_4>;

/// Called with the session's title.
type TitleFn = Box<dyn Fn(&str)>;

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

struct Gl {
    gl: glow::Context,
    program: glow::Program,
    vao: glow::VertexArray,
    texture: glow::Texture,
    /// The texture's size, once it has one.
    size: (u32, u32),
}

/// One buffer of the session's pool, mapped.
struct Buf {
    map: shm::Mapping,
    size: (u32, u32),
    stride: usize,
}

struct Inner {
    area: gtk::GLArea,
    chan: RefCell<Channel>,
    pool: Cell<u32>,
    bufs: RefCell<Vec<Buf>>,
    /// The newest frame not yet drawn: its buffer, and what changed since the drawn one.
    pending: RefCell<Option<(u8, Vec<Rect>)>>,
    /// When it came.
    pending_at: Cell<Option<std::time::Instant>>,
    perf: Cell<TabPerf>,
    gl: RefCell<Option<Gl>>,
    /// The area in device pixels, and its scale.
    size: Cell<(u32, u32, f64)>,
    sent_size: Cell<(u32, u32)>,
    size_timer: RefCell<Option<glib::SourceId>>,
    /// The last frame drawn (for tests and statistics).
    frames: Cell<u64>,
    closed: Cell<bool>,
    /// The session moved to a window of its own.
    detached: Cell<bool>,
    on_title: RefCell<Option<TitleFn>>,
    on_closed: RefCell<Option<Box<dyn Fn()>>>,
    on_detached: RefCell<Option<Box<dyn Fn()>>>,
    on_want_tab: RefCell<Option<Box<dyn Fn()>>>,
}

/// A hosted session's picture and input.
#[derive(Clone)]
pub struct Viewport {
    inner: Rc<Inner>,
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
        let fd = sock.as_raw_fd();
        let inner = Rc::new(Inner {
            area: area.clone(),
            chan: RefCell::new(Channel::new(sock)),
            pool: Cell::new(0),
            bufs: RefCell::new(Vec::new()),
            pending: RefCell::new(None),
            pending_at: Cell::new(None),
            perf: Cell::new(TabPerf::default()),
            gl: RefCell::new(None),
            size: Cell::new((0, 0, 1.0)),
            sent_size: Cell::new((0, 0)),
            size_timer: RefCell::new(None),
            frames: Cell::new(0),
            closed: Cell::new(false),
            detached: Cell::new(false),
            on_title: RefCell::new(None),
            on_closed: RefCell::new(None),
            on_detached: RefCell::new(None),
            on_want_tab: RefCell::new(None),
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
        // Messages from the session, read as they come.
        let weak = Rc::downgrade(&v.inner);
        glib::unix_fd_add_local(fd, glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR, move |_, _| {
            let Some(inner) = weak.upgrade() else { return glib::ControlFlow::Break };
            if (Viewport { inner }).readable() {
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
        v
    }

    pub fn widget(&self) -> &gtk::GLArea {
        &self.inner.area
    }

    /// Called with the session's title for the tab.
    pub fn on_title(&self, f: impl Fn(&str) + 'static) {
        *self.inner.on_title.borrow_mut() = Some(Box::new(f));
    }

    /// Called once the session closed its end (it ended).
    pub fn on_closed(&self, f: impl Fn() + 'static) {
        *self.inner.on_closed.borrow_mut() = Some(Box::new(f));
    }

    /// Called once the session has moved to a window of its own.
    pub fn on_detached(&self, f: impl Fn() + 'static) {
        *self.inner.on_detached.borrow_mut() = Some(Box::new(f));
    }

    /// Called when the session, in its own window, asks to be shown in a tab again.
    pub fn on_want_tab(&self, f: impl Fn() + 'static) {
        *self.inner.on_want_tab.borrow_mut() = Some(Box::new(f));
    }

    /// The session shows itself in its own window (this viewport is in no tab).
    pub fn is_detached(&self) -> bool {
        self.inner.detached.get()
    }

    /// Bring the session back from its own window (the viewport is in a tab again).
    pub fn attach(&self) {
        self.send(&ToSession::Attach);
    }

    /// Ask the session to end (its tab closes); not once it moved to its own window.
    pub fn disconnect(&self) {
        if !self.inner.detached.get() {
            self.send(&ToSession::Disconnect);
        }
    }

    /// Ask the session to move to a window of its own.
    pub fn detach_to_window(&self) {
        self.send(&ToSession::Detach(hostproto::Detach::Window));
    }

    fn send(&self, m: &ToSession) {
        if self.inner.closed.get() {
            return;
        }
        if let Err(e) = self.inner.chan.borrow().send(m) {
            eprintln!("tab: {e}");
        }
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
            if let Some(f) = self.inner.on_closed.borrow().as_ref() {
                f();
            }
        }
        false
    }

    fn message(&self, m: ToApp) {
        let inner = &self.inner;
        match m {
            ToApp::Hello { version, .. } if version != hostproto::VERSION => {
                eprintln!("tab: the session speaks host protocol {version}, not {}", hostproto::VERSION);
                self.closed();
            }
            ToApp::Hello { .. } => {
                // It may have missed a size sent before it listened: send it again.
                inner.sent_size.set((0, 0));
                self.send_size();
            }
            ToApp::Buffers { serial, buffers, fds, .. } => {
                let mut bufs = Vec::new();
                for (b, fd) in buffers.iter().zip(&fds) {
                    let len = b.stride as usize * b.height as usize;
                    match shm::Mapping::new(fd.as_fd(), len, false) {
                        Ok(map) => bufs.push(Buf { map, size: (b.width, b.height), stride: b.stride as usize }),
                        Err(e) => {
                            eprintln!("tab: a shared buffer: {e}");
                            return;
                        }
                    }
                }
                inner.pool.set(serial);
                *inner.bufs.borrow_mut() = bufs;
                inner.pending.borrow_mut().take();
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
                    if b != buffer {
                        self.send(&ToSession::Release { pool, buffer: b });
                    }
                    all.extend(d);
                }
                *inner.pending.borrow_mut() = Some((buffer, all));
                inner.area.queue_render();
            }
            ToApp::Cursor { width, height, hot_x, hot_y, pixels } => {
                let bytes = glib::Bytes::from_owned(pixels);
                let tex = gdk::MemoryTexture::new(width as i32, height as i32, gdk::MemoryFormat::B8g8r8a8Premultiplied, &bytes, width as usize * 4);
                inner.area.set_cursor(Some(&gdk::Cursor::from_texture(&tex, hot_x as i32, hot_y as i32, None)));
            }
            ToApp::CursorNamed(name) => inner.area.set_cursor_from_name(Some(&name)),
            ToApp::CursorHidden => inner.area.set_cursor_from_name(Some("none")),
            ToApp::Attached => {
                inner.detached.set(false);
                // A new pool comes once the session knows the tab's size.
                inner.sent_size.set((0, 0));
                self.send_size();
            }
            ToApp::WantTab => {
                if let Some(f) = inner.on_want_tab.borrow().as_ref() {
                    f();
                }
            }
            ToApp::Detached => {
                inner.detached.set(true);
                if let Some(f) = inner.on_detached.borrow().as_ref() {
                    f();
                }
            }
            ToApp::Title(t) => {
                if let Some(f) = inner.on_title.borrow().as_ref() {
                    f(&t);
                }
            }
            other => eprintln!("tab: not handled yet: {other:?}"),
        }
    }

    /// Tell the session the area's size, unless it already knows.
    fn send_size(&self) {
        let (w, h, scale) = self.inner.size.get();
        // An even width, as the desktop needs one (the picture then fills the area to
        // within a pixel).
        let want = ((w & !1).max(2), h.max(1));
        if w == 0 || h == 0 || want == self.inner.sent_size.get() {
            return;
        }
        self.inner.sent_size.set(want);
        self.send(&ToSession::Size { width: want.0, height: want.1, scale: scale.clamp(0.25, 8.0) });
    }

    fn connect_gl(&self) {
        let area = &self.inner.area;
        let weak = Rc::downgrade(&self.inner);
        area.connect_realize(move |a| {
            a.make_current();
            if let Some(e) = a.error() {
                eprintln!("tab: no OpenGL ES for the tab: {e}");
                return;
            }
            let Some(inner) = weak.upgrade() else { return };
            match unsafe { setup() } {
                Ok(gl) => *inner.gl.borrow_mut() = Some(gl),
                Err(e) => eprintln!("tab: {e}"),
            }
        });
        let weak = Rc::downgrade(&self.inner);
        area.connect_unrealize(move |a| {
            a.make_current();
            if let Some(inner) = weak.upgrade() {
                if let Some(g) = inner.gl.borrow_mut().take() {
                    unsafe {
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
            let scale = a.native().and_then(|n| n.surface()).map_or(a.scale_factor() as f64, |s| s.scale());
            inner.size.set((w.max(0) as u32, h.max(0) as u32, scale));
            if let Some(t) = inner.size_timer.borrow_mut().take() {
                t.remove();
            }
            let weak = Rc::downgrade(&inner);
            let t = glib::timeout_add_local_once(std::time::Duration::from_millis(SETTLE_MS), move || {
                if let Some(inner) = weak.upgrade() {
                    inner.size_timer.borrow_mut().take();
                    Viewport { inner }.send_size();
                }
            });
            *inner.size_timer.borrow_mut() = Some(t);
        });
    }

    /// Upload what the newest frame changed, give its buffer back, and draw.
    fn render(&self, area: &gtk::GLArea) {
        let inner = &self.inner;
        let mut gl_ref = inner.gl.borrow_mut();
        let Some(g) = gl_ref.as_mut() else { return };
        let pending = inner.pending.borrow_mut().take();
        if let Some((buffer, damage)) = pending {
            if let Some(b) = inner.bufs.borrow().get(buffer as usize) {
                let started = std::time::Instant::now();
                unsafe { upload(g, b, &damage) };
                inner.frames.set(inner.frames.get() + 1);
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
            self.send(&ToSession::Release { pool: inner.pool.get(), buffer });
        }
        let (w, h) = {
            let s = area.scale_factor().max(1);
            (area.width() * s, area.height() * s)
        };
        let (aw, ah, _) = inner.size.get();
        let (vw, vh) = if aw > 0 && ah > 0 { (aw as i32, ah as i32) } else { (w, h) };
        unsafe {
            let gl = &g.gl;
            gl.viewport(0, 0, vw, vh);
            gl.clear_color(0.0, 0.0, 0.0, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
            if g.size != (0, 0) {
                gl.use_program(Some(g.program));
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, Some(g.texture));
                gl.bind_vertex_array(Some(g.vao));
                gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
            }
        }
    }

    fn connect_input(&self) {
        let area = &self.inner.area;
        let keys = gtk::EventControllerKey::new();
        let me = self.clone();
        keys.connect_key_pressed(move |_, _, code, _| {
            if let Some(evdev) = code.checked_sub(8) {
                me.send(&ToSession::Key { code: evdev, pressed: true });
            }
            glib::Propagation::Stop
        });
        let me = self.clone();
        keys.connect_key_released(move |_, _, code, _| {
            if let Some(evdev) = code.checked_sub(8) {
                me.send(&ToSession::Key { code: evdev, pressed: false });
            }
        });
        area.add_controller(keys);

        let focus = gtk::EventControllerFocus::new();
        let me = self.clone();
        focus.connect_enter(move |_| me.send(&ToSession::Focus { focused: true, keys: Vec::new() }));
        let me = self.clone();
        focus.connect_leave(move |_| me.send(&ToSession::Focus { focused: false, keys: Vec::new() }));
        area.add_controller(focus);

        let motion = gtk::EventControllerMotion::new();
        let me = self.clone();
        motion.connect_motion(move |_, x, y| me.pointer(x, y));
        let me = self.clone();
        motion.connect_enter(move |_, x, y| me.pointer(x, y));
        area.add_controller(motion);

        let click = gtk::GestureClick::new();
        click.set_button(0);
        let me = self.clone();
        click.connect_pressed(move |g, _, x, y| {
            me.inner.area.grab_focus();
            me.pointer(x, y);
            if let Some(b) = evdev_button(g.current_button()) {
                me.send(&ToSession::Button { button: b, pressed: true });
            }
        });
        let me = self.clone();
        click.connect_released(move |g, _, x, y| {
            me.pointer(x, y);
            if let Some(b) = evdev_button(g.current_button()) {
                me.send(&ToSession::Button { button: b, pressed: false });
            }
        });
        area.add_controller(click);

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        let me = self.clone();
        scroll.connect_scroll(move |c, dx, dy| {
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

    /// The pointer at `x`, `y` (logical pixels in the area): to device pixels.
    fn pointer(&self, x: f64, y: f64) {
        let (_, _, scale) = self.inner.size.get();
        self.send(&ToSession::Pointer { x: x * scale, y: y * scale });
    }
}

/// The evdev code of a GDK button (1 left, 2 middle, 3 right, 8 back, 9 forward).
fn evdev_button(b: u32) -> Option<u32> {
    Some(match b {
        1 => 0x110,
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
    Ok(Gl { gl, program, vao, texture, size: (0, 0) })
}

/// Copy `damage` of buffer `b` into the texture (all of it when the size changed).
unsafe fn upload(g: &mut Gl, b: &Buf, damage: &[Rect]) {
    let gl = &g.gl;
    let data = b.map.as_slice();
    gl.bind_texture(glow::TEXTURE_2D, Some(g.texture));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
    gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, (b.stride / 4) as i32);
    if g.size != b.size {
        gl.pixel_store_i32(glow::UNPACK_SKIP_PIXELS, 0);
        gl.pixel_store_i32(glow::UNPACK_SKIP_ROWS, 0);
        gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, b.size.0 as i32, b.size.1 as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, Some(data));
        g.size = b.size;
    } else {
        for r in damage {
            let (x, y) = (r.x.min(b.size.0), r.y.min(b.size.1));
            let (w, h) = (r.width.min(b.size.0 - x), r.height.min(b.size.1 - y));
            if w == 0 || h == 0 {
                continue;
            }
            gl.pixel_store_i32(glow::UNPACK_SKIP_PIXELS, x as i32);
            gl.pixel_store_i32(glow::UNPACK_SKIP_ROWS, y as i32);
            gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, x as i32, y as i32, w as i32, h as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(data));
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
    fn gdk_buttons_become_evdev() {
        assert_eq!(evdev_button(1), Some(0x110));
        assert_eq!(evdev_button(3), Some(0x111));
        assert_eq!(evdev_button(2), Some(0x112));
        assert_eq!(evdev_button(9), Some(0x114));
        assert_eq!(evdev_button(4), None);
    }

    #[test]
    fn scrolling_in_120ths() {
        assert_eq!(value120(1.0, true), 120);
        assert_eq!(value120(-0.5, true), -60);
        assert_eq!(value120(15.0, false), 120);
        assert_eq!(value120(1e9, true), 32767);
    }
}
