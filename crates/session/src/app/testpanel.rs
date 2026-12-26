//! The live test runner's panel (`crates/livetest`, `docs/LIVE-TEST-GROUPS.md`): the
//! current case's steps and checks, its automatic checks, and the buttons that
//! answer the runner, on a subsurface in a corner of the main window. That way the case
//! can be followed and judged without leaving a fullscreen session.
//!
//! Only active under `--test-fd=<in>,<out>` (set by the runner): a thread reads
//! [`ToSession`] lines from `in` and passes them to the loop as [`Event::Test`]; clicks
//! write [`ToRunner`] lines to `out`. Ctrl+Alt+Shift+F11 moves the panel between the top-right
//! and bottom-right corners, or hides it.

use std::io::{BufRead, Write};

use panelproto::{ToRunner, ToSession};
use smithay_client_toolkit::seat::pointer::{CursorIcon, PointerEvent, PointerEventKind};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::slot::Buffer;
use wayland_client::protocol::{wl_shm, wl_subsurface::WlSubsurface, wl_surface::WlSurface};

use super::{App, BTN_LEFT};
use crate::events::Event;
use crate::ui::{self, PanelButton, PanelLook};

/// Gap between the panel and the window's edges, logical pixels.
const MARGIN: i32 = 12;

/// Where the panel sits (Ctrl+Alt+Shift+F11 cycles).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Corner {
    #[default]
    TopRight,
    BottomRight,
    Hidden,
}

impl Corner {
    fn next(self) -> Self {
        match self {
            Corner::TopRight => Corner::BottomRight,
            Corner::BottomRight => Corner::Hidden,
            Corner::Hidden => Corner::TopRight,
        }
    }
}

/// Top-left corner of a `panel`-sized panel in a `window`-sized window at `corner`
/// (logical pixels), kept inside the window where it fits.
fn place(corner: Corner, window: (u32, u32), panel: (u32, u32)) -> (i32, i32) {
    let x = (window.0 as i32 - panel.0 as i32 - MARGIN).max(0);
    let y = match corner {
        Corner::BottomRight => (window.1 as i32 - panel.1 as i32 - MARGIN).max(0),
        _ => MARGIN,
    };
    (x, y)
}

/// The case being shown.
struct Content {
    heading: String,
    expect: Vec<Vec<(bool, String)>>,
    button: String,
    checks: Option<Vec<(bool, String)>>,
    /// Clicked; waiting for the runner's next message.
    waiting: bool,
}

/// The panel's surface on the current main window.
struct Surface {
    sub: WlSubsurface,
    surface: WlSurface,
    /// The window it hangs off (a new window, after leaving fullscreen, needs a new one).
    parent: WlSurface,
    buffer: Option<Buffer>,
    /// The window's scale it was drawn for, and its size in logical pixels.
    drawn: Option<(f64, (u32, u32))>,
}

impl Drop for Surface {
    /// Destroy the subsurface before its surface, as the protocol asks.
    fn drop(&mut self) {
        self.sub.destroy();
        self.surface.destroy();
    }
}

/// Where the app shows the panel for us: device pixels of its view, and the image's
/// scale (device pixels per logical one).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Shown {
    at: (u32, u32),
    size: (u32, u32),
    scale: u32,
}

impl Shown {
    fn contains(&self, x: f64, y: f64) -> bool {
        let (l, t) = (f64::from(self.at.0), f64::from(self.at.1));
        x >= l && y >= t && x < l + f64::from(self.size.0) && y < t + f64::from(self.size.1)
    }
}

/// The panel's state. Inert (nothing shown, no replies) unless the runner started us.
#[derive(Default)]
pub struct TestPanel {
    out: Option<std::fs::File>,
    content: Option<Content>,
    surface: Option<Surface>,
    /// Shown by the app (no window of our own for the desktop).
    shown: Option<Shown>,
    /// The app's pointer is over the panel.
    inside: bool,
    /// A click began on the panel (shown by the app): its release comes here too.
    captured: bool,
    /// The buttons pressed over the panel in the app's view and not let go yet: the
    /// remote hears nothing of them.
    taken: Vec<u32>,
    corner: Corner,
    buttons: Vec<ui::PanelRect>,
    hover: Option<PanelButton>,
    pressed: Option<PanelButton>,
}

impl TestPanel {
    /// Under `--test-fd=<in>,<out>`, start reading the runner's messages (passed to
    /// the loop through `tx`) and keep `out` for replies. Inert otherwise.
    pub fn start(tx: &smithay_client_toolkit::reexports::calloop::channel::Sender<Event>) -> Self {
        // Claimed at start-up (see `pipe::claim_inherited`).
        let Some((inp, out)) = crate::pipe::take_test_pipes() else {
            return Self::default();
        };
        let tx = tx.clone();
        let _ = std::thread::Builder::new().name("test-panel".into()).spawn(move || {
            for line in std::io::BufReader::new(inp).lines() {
                let Ok(line) = line else { break };
                if let Some(m) = ToSession::decode(&line) {
                    if tx.send(Event::Test(m)).is_err() {
                        break;
                    }
                }
            }
        });
        Self { out: Some(out), ..Self::default() }
    }

    /// The runner is driving this session.
    pub fn active(&self) -> bool {
        self.out.is_some()
    }

    fn reply(&mut self, m: ToRunner) {
        if let Some(out) = self.out.as_mut() {
            let _ = out.write_all(m.encode().as_bytes());
            let _ = out.flush();
        }
    }
}

impl App {
    /// A message from the runner.
    pub(super) fn test_message(&mut self, m: ToSession) {
        match m {
            ToSession::Case { id, title, progress, button, expect } => {
                let heading = [id, title, progress].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                let clean = |s: &str| crate::prompt::clean(s, false);
                self.test.content = Some(Content {
                    heading: clean(&heading),
                    expect: expect.iter().map(|c| c.iter().map(|(see, text)| (*see, clean(text))).collect()).collect(),
                    button: clean(&button),
                    checks: None,
                    waiting: false,
                });
            }
            ToSession::Checks { checks } => {
                if let Some(c) = self.test.content.as_mut() {
                    c.checks = Some(checks.into_iter().map(|(ok, t)| (ok, crate::prompt::clean(&t, false))).collect());
                    c.waiting = false;
                }
            }
            ToSession::Hide => self.test.content = None,
            ToSession::Close => {
                self.test.content = None;
                match &self.session {
                    Some(s) => s.disconnect(),
                    None => self.ended = Some(remote::EndReason::Local),
                }
            }
        }
        self.test.hover = None;
        self.test.pressed = None;
        self.update_test_panel();
    }

    /// Ctrl+Alt+Shift+F11: the next corner, or hidden.
    pub(super) fn cycle_test_panel(&mut self) {
        self.test.corner = self.test.corner.next();
        self.update_test_panel();
    }

    /// The window is going away: its panel surface goes first.
    pub(super) fn drop_test_panel(&mut self) {
        self.test.surface = None;
    }

    /// The app's pointer is over the panel.
    pub(super) fn test_over(&self) -> bool {
        self.test.inside
    }

    /// The session moves to a window of its own: the app drops the panel it showed.
    pub(super) fn test_panel_detached(&mut self) {
        self.test.shown = None;
        self.test_left_app();
    }

    /// Show, move or remove the panel to match its content, corner and the main window
    /// (or the app's view, when the app shows us). Called on every runner message,
    /// window configure and view size.
    pub(super) fn update_test_panel(&mut self) {
        let want = self.test.content.is_some() && self.test.corner != Corner::Hidden;
        if self.shown_by_app() {
            self.test.surface = None;
            if want {
                self.draw_test_panel();
            } else if self.test.shown.take().is_some() {
                self.host_test_panel(None);
                self.test_left_app();
            }
            return;
        }
        self.test.shown = None;
        let Some(win) = self.win.as_ref().filter(|w| w.configured) else {
            self.test.surface = None;
            return;
        };
        if !want {
            if self.test.surface.take().is_some() {
                win.window.commit();
            }
            return;
        }
        let parent = win.window.wl_surface().clone();
        if self.test.surface.as_ref().is_some_and(|s| s.parent != parent) {
            self.test.surface = None;
        }
        if self.test.surface.is_none() {
            let Some(sc) = &self.subcompositor else { return };
            let (sub, surface) = sc.create_subsurface(parent.clone(), &self.qh);
            sub.set_desync();
            self.test.surface = Some(Surface { sub, surface, parent, buffer: None, drawn: None });
        }
        self.draw_test_panel();
    }

    /// Draw the panel and put it in its corner: on our subsurface, or sent to the app.
    /// The window has another size: the panel keeps to its corner. Its text is drawn again
    /// only where it must be (none yet, another scale or window): it takes longer than
    /// the rest of a resize.
    pub(super) fn move_test_panel(&mut self) {
        if let (Some(win), Some(surf)) = (self.win.as_ref(), self.test.surface.as_ref()) {
            if let Some((scale, size)) = surf.drawn.filter(|_| surf.parent == *win.window.wl_surface()) {
                if scale == win.scale && self.test.content.is_some() && self.test.corner != Corner::Hidden {
                    let (x, y) = place(self.test.corner, win.size, size);
                    surf.sub.set_position(x, y);
                    win.window.commit();
                    return;
                }
            }
        }
        self.update_test_panel();
    }

    fn draw_test_panel(&mut self) {
        if self.shown_by_app() {
            self.draw_test_panel_for_app();
            return;
        }
        let Some(win) = self.win.as_ref() else { return };
        let (scale, size) = (win.scale, win.size);
        let Some(look) = look(&self.test) else { return };
        let Some((img, rects)) = ui::test_panel(&look, scale) else { return };
        self.test.buttons = rects;
        let s = (img.width / ui::PANEL_WIDTH).max(1);
        let logical = (ui::PANEL_WIDTH, img.height / s);
        let (x, y) = place(self.test.corner, size, logical);
        let Self { pool, test, win, .. } = self;
        let Some(surf) = test.surface.as_mut() else { return };
        let (w, h) = (img.width as i32, img.height as i32);
        let Ok((buffer, canvas)) = pool.create_buffer(w, h, w * 4, wl_shm::Format::Argb8888) else { return };
        canvas[..img.pixels.len()].copy_from_slice(&img.pixels);
        surf.surface.set_buffer_scale(s as i32);
        if buffer.attach_to(&surf.surface).is_err() {
            return;
        }
        surf.surface.damage_buffer(0, 0, w, h);
        surf.surface.commit();
        surf.buffer = Some(buffer);
        surf.drawn = Some((scale, logical));
        surf.sub.set_position(x, y);
        // The position is parent state: it applies with the parent's next commit.
        if let Some(win) = win.as_ref() {
            win.window.commit();
        }
    }

    /// The app shows us: the panel goes to it, drawn at the view's scale (whole
    /// multiples, as on our own surface) and placed in the view's corner.
    fn draw_test_panel_for_app(&mut self) {
        let Some(((vw, vh), scale, _)) = self.host_shown() else { return };
        let Some(look) = look(&self.test) else { return };
        let drawn = super::host::drawn_to_fit(scale.ceil(), 1.0, |s| ui::test_panel(&look, s), |(i, _)| (i.width, i.height));
        let Some(((img, rects), _)) = drawn else { return };
        self.test.buttons = rects;
        let s = (img.width / ui::PANEL_WIDTH).max(1);
        let (x, y) = place(self.test.corner, (vw / s, vh / s), (ui::PANEL_WIDTH, img.height / s));
        let at = (x.max(0) as u32 * s, y.max(0) as u32 * s);
        // One the app doesn't get takes no clicks.
        if self.host_test_panel(Some((&img, at))) {
            self.test.shown = Some(Shown { at, size: (img.width, img.height), scale: s });
        }
    }

    /// True if `e` is for the panel's surface; the panel then handles it.
    pub(super) fn test_pointer(&mut self, e: &PointerEvent) -> bool {
        let Some(surf) = self.test.surface.as_ref() else { return false };
        if e.surface != surf.surface {
            return false;
        }
        let (x, y) = e.position;
        match e.kind {
            PointerEventKind::Enter { .. } => {
                if let Some(p) = &self.pointer {
                    let _ = p.set_cursor(&self.conn, CursorIcon::Default);
                }
                self.cursor_shown = None;
                self.test_input(Input::Move(x, y));
            }
            PointerEventKind::Leave { .. } => self.test_input(Input::Leave),
            PointerEventKind::Motion { .. } => self.test_input(Input::Move(x, y)),
            PointerEventKind::Press { button: BTN_LEFT, .. } => {
                self.test_input(Input::Move(x, y));
                self.test_input(Input::Press);
            }
            PointerEventKind::Release { button: BTN_LEFT, .. } => {
                self.test_input(Input::Move(x, y));
                self.test_input(Input::Release);
            }
            _ => {}
        }
        true
    }

    /// The pointer at `x`, `y` of the app's view (device pixels): true if the panel
    /// takes it (over it, or a click on it not yet released), else it goes to the remote.
    pub(super) fn test_app_pointer(&mut self, x: f64, y: f64) -> bool {
        let Some(s) = self.test.shown else { return false };
        let over = s.contains(x, y);
        let was = std::mem::replace(&mut self.test.inside, over);
        if over && !was {
            self.host_cursor_default();
        }
        if over || self.test.captured {
            let k = f64::from(s.scale);
            self.test_input(Input::Move((x - f64::from(s.at.0)) / k, (y - f64::from(s.at.1)) / k));
            if !over && was {
                self.host_cursor();
            }
            return true;
        }
        if was {
            self.test_input(Input::Leave);
            self.host_cursor();
        }
        false
    }

    /// A button from the app's view: true if the panel takes it. Presses over the panel
    /// stay here; a release goes where its press went.
    pub(super) fn test_app_button(&mut self, code: u32, pressed: bool) -> bool {
        const LEFT: u32 = 0x110;
        if !takes_button(&mut self.test.taken, code, pressed, self.test.inside) {
            return false;
        }
        if code != LEFT {
            return true;
        }
        if pressed {
            self.test.captured = true;
            self.test_input(Input::Press);
        } else if self.test.captured {
            self.test.captured = false;
            self.test_input(Input::Release);
            if !self.test.inside {
                self.test_input(Input::Leave);
            }
        }
        true
    }

    /// The pointer is at our window or the app's view no longer (leaving it for our own
    /// window, or the panel hidden): forget hover and clicks.
    pub(super) fn test_left_app(&mut self) {
        let was = std::mem::take(&mut self.test.inside);
        self.test.captured = false;
        self.test.hover = None;
        self.test.pressed = None;
        if was {
            self.host_cursor();
        }
    }

    /// Hover, press and release on the panel, at panel coordinates (logical pixels);
    /// a release on the button pressed answers the runner.
    fn test_input(&mut self, i: Input) {
        let waiting = self.test.content.as_ref().is_none_or(|c| c.waiting);
        let mut redraw = false;
        match i {
            Input::Move(x, y) => {
                let hit = if waiting { None } else { ui::panel_hit(&self.test.buttons, x, y) };
                redraw = self.test.hover != hit;
                self.test.hover = hit;
            }
            Input::Leave => {
                redraw = self.test.hover.is_some();
                self.test.hover = None;
                self.test.pressed = None;
            }
            Input::Press => self.test.pressed = self.test.hover,
            Input::Release => {
                let action = self.test.pressed.take().filter(|p| Some(*p) == self.test.hover);
                if let Some(b) = action {
                    let m = match b {
                        PanelButton::Done => ToRunner::Done,
                        PanelButton::Pass => ToRunner::Verdict('p'),
                        PanelButton::Fail => ToRunner::Verdict('f'),
                        PanelButton::Skip => ToRunner::Verdict('s'),
                        PanelButton::Retry => ToRunner::Verdict('r'),
                    };
                    self.test.reply(m);
                    if let Some(c) = self.test.content.as_mut() {
                        c.waiting = true;
                    }
                    self.test.hover = None;
                    redraw = true;
                }
            }
        }
        if redraw {
            self.draw_test_panel();
        }
    }
}

/// What the panel shows, if it has a case.
fn look(t: &TestPanel) -> Option<PanelLook<'_>> {
    let c = t.content.as_ref()?;
    Some(PanelLook {
        heading: &c.heading,
        expect: &c.expect,
        button: &c.button,
        checks: c.checks.as_deref(),
        waiting: c.waiting,
        hover: t.hover,
    })
}

/// Pointer input for the panel, from our surface or the app's view.
enum Input {
    Move(f64, f64),
    Leave,
    Press,
    Release,
}

/// Whether a button is the panel's: one pressed `inside` it, until its release (`taken`
/// holds those), wherever that is.
fn takes_button(taken: &mut Vec<u32>, code: u32, pressed: bool, inside: bool) -> bool {
    let was = taken.iter().position(|&c| c == code).map(|i| taken.swap_remove(i)).is_some();
    if pressed && inside {
        taken.push(code);
    }
    if pressed { inside } else { was }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_goes_where_its_press_went() {
        const RIGHT: u32 = 0x111;
        let mut taken = Vec::new();
        // Pressed over the panel, let go outside it: the remote hears neither.
        assert!(takes_button(&mut taken, RIGHT, true, true));
        assert!(takes_button(&mut taken, RIGHT, false, false));
        // Pressed on the desktop, let go over the panel: the remote hears both.
        assert!(!takes_button(&mut taken, RIGHT, true, false));
        assert!(!takes_button(&mut taken, RIGHT, false, true));
        // A release that never came doesn't take the next click's.
        assert!(takes_button(&mut taken, RIGHT, true, true));
        assert!(!takes_button(&mut taken, RIGHT, true, false));
        assert!(!takes_button(&mut taken, RIGHT, false, false));
    }


    /// Right-aligned with a margin; top or bottom; never off the left or top edge.
    #[test]
    fn panel_placement() {
        assert_eq!(place(Corner::TopRight, (1600, 900), (460, 200)), (1128, 12));
        assert_eq!(place(Corner::BottomRight, (1600, 900), (460, 200)), (1128, 688));
        assert_eq!(place(Corner::BottomRight, (300, 100), (460, 200)), (0, 0));
        assert_eq!(Corner::TopRight.next().next().next(), Corner::TopRight);
        assert_eq!(Corner::BottomRight.next(), Corner::Hidden);
    }

    /// The panel shown by the app covers its own rectangle, edges in, far edges out.
    #[test]
    fn shown_panel_hits() {
        let s = Shown { at: (100, 20), size: (920, 400), scale: 2 };
        assert!(s.contains(100.0, 20.0));
        assert!(s.contains(1019.5, 419.0));
        assert!(!s.contains(1020.0, 100.0));
        assert!(!s.contains(99.9, 100.0));
        assert!(!s.contains(500.0, 420.0));
    }
}
