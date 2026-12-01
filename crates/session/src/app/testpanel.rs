//! The live test runner's panel (`crates/livetest`, `docs/LIVE-TEST-GROUPS.md`): the
//! current case's steps and pass criteria, its automatic checks, and the buttons that
//! answer the runner, on a subsurface in a corner of the main window. That way the case
//! can be followed and judged without leaving a fullscreen session.
//!
//! Only active under `RUSTYTSC_TEST_FD=<in>,<out>` (set by the runner): a thread reads
//! [`ToSession`] lines from `in` and passes them to the loop as [`Event::Test`]; clicks
//! write [`ToRunner`] lines to `out`. Ctrl+Alt+F11 moves the panel between the top-right
//! and bottom-right corners, or hides it.

use std::io::{BufRead, Write};

use panelproto::{ToRunner, ToSession};
use smithay_client_toolkit::seat::pointer::{CursorIcon, PointerEvent, PointerEventKind};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::slot::Buffer;
use wayland_client::protocol::{wl_shm, wl_subsurface::WlSubsurface, wl_surface::WlSurface};

use super::{App, BTN_LEFT};
use crate::bridge::Event;
use crate::ui::{self, PanelButton, PanelLook};

/// Gap between the panel and the window's edges, logical pixels.
const MARGIN: i32 = 12;

/// Where the panel sits (Ctrl+Alt+F11 cycles).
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
    steps: String,
    pass: String,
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
}

impl Drop for Surface {
    /// Destroy the subsurface before its surface, as the protocol asks.
    fn drop(&mut self) {
        self.sub.destroy();
        self.surface.destroy();
    }
}

/// The panel's state. Inert (nothing shown, no replies) unless the runner started us.
#[derive(Default)]
pub struct TestPanel {
    out: Option<std::fs::File>,
    content: Option<Content>,
    surface: Option<Surface>,
    corner: Corner,
    buttons: Vec<ui::PanelRect>,
    hover: Option<PanelButton>,
    pressed: Option<PanelButton>,
}

impl TestPanel {
    /// Under `RUSTYTSC_TEST_FD=<in>,<out>`, start reading the runner's messages (passed to
    /// the loop through `tx`) and keep `out` for replies. Inert otherwise.
    pub fn start(tx: &smithay_client_toolkit::reexports::calloop::channel::Sender<Event>) -> Self {
        use std::os::fd::FromRawFd;
        let Some((inp, out)) = std::env::var(panelproto::ENV).ok().and_then(|v| {
            let (a, b) = v.split_once(',')?;
            Some((a.trim().parse::<i32>().ok().filter(|&fd| fd > 2)?, b.trim().parse::<i32>().ok().filter(|&fd| fd > 2)?))
        }) else {
            return Self::default();
        };
        // Safety: the runner opened both descriptors for us; each is owned once, here.
        let (inp, out) = unsafe { (std::fs::File::from_raw_fd(inp), std::fs::File::from_raw_fd(out)) };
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
            ToSession::Case { id, title, steps, pass, progress, button } => {
                let heading = [id, title, progress].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                let clean = |s: &str| crate::prompt::clean(s, false);
                self.test.content = Some(Content {
                    heading: clean(&heading),
                    steps: clean(&steps),
                    pass: clean(&pass),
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
                    None => self.ended = Some(freerdp::DisconnectReason::Local),
                }
            }
        }
        self.test.hover = None;
        self.test.pressed = None;
        self.update_test_panel();
    }

    /// Ctrl+Alt+F11: the next corner, or hidden.
    pub(super) fn cycle_test_panel(&mut self) {
        self.test.corner = self.test.corner.next();
        self.update_test_panel();
    }

    /// The window is going away: its panel surface goes first.
    pub(super) fn drop_test_panel(&mut self) {
        self.test.surface = None;
    }

    /// Show, move or remove the panel to match its content, corner and the main window.
    /// Called on every runner message and window configure.
    pub(super) fn update_test_panel(&mut self) {
        let want = self.test.content.is_some() && self.test.corner != Corner::Hidden;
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
            self.test.surface = Some(Surface { sub, surface, parent, buffer: None });
        }
        self.draw_test_panel();
    }

    /// Draw the panel and put it in its corner.
    fn draw_test_panel(&mut self) {
        let Some(win) = self.win.as_ref() else { return };
        let (scale, size) = (win.scale, win.size);
        let Some(c) = self.test.content.as_ref() else { return };
        let look = PanelLook {
            heading: &c.heading,
            steps: &c.steps,
            pass: &c.pass,
            button: &c.button,
            checks: c.checks.as_deref(),
            waiting: c.waiting,
            hover: self.test.hover,
        };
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
        surf.sub.set_position(x, y);
        // The position is parent state: it applies with the parent's next commit.
        if let Some(win) = win.as_ref() {
            win.window.commit();
        }
    }

    /// True if `e` is for the panel's surface; the panel then handles it.
    pub(super) fn test_pointer(&mut self, e: &PointerEvent) -> bool {
        let Some(surf) = self.test.surface.as_ref() else { return false };
        if e.surface != surf.surface {
            return false;
        }
        let waiting = self.test.content.as_ref().is_none_or(|c| c.waiting);
        let hit = if waiting { None } else { ui::panel_hit(&self.test.buttons, e.position.0, e.position.1) };
        let mut redraw = false;
        let mut action = None;
        match e.kind {
            PointerEventKind::Enter { .. } => {
                if let Some(p) = &self.pointer {
                    let _ = p.set_cursor(&self.conn, CursorIcon::Default);
                }
                redraw = self.test.hover != hit;
                self.test.hover = hit;
            }
            PointerEventKind::Leave { .. } => {
                redraw = self.test.hover.is_some();
                self.test.hover = None;
                self.test.pressed = None;
            }
            PointerEventKind::Motion { .. } => {
                redraw = self.test.hover != hit;
                self.test.hover = hit;
            }
            PointerEventKind::Press { button: BTN_LEFT, .. } => self.test.pressed = hit,
            PointerEventKind::Release { button: BTN_LEFT, .. } => {
                if self.test.pressed.is_some() && self.test.pressed == hit {
                    action = hit;
                }
                self.test.pressed = None;
            }
            _ => {}
        }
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
        if redraw {
            self.draw_test_panel();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Right-aligned with a margin; top or bottom; never off the left or top edge.
    #[test]
    fn panel_placement() {
        assert_eq!(place(Corner::TopRight, (1600, 900), (460, 200)), (1128, 12));
        assert_eq!(place(Corner::BottomRight, (1600, 900), (460, 200)), (1128, 688));
        assert_eq!(place(Corner::BottomRight, (300, 100), (460, 200)), (0, 0));
        assert_eq!(Corner::TopRight.next().next().next(), Corner::TopRight);
        assert_eq!(Corner::BottomRight.next(), Corner::Hidden);
    }
}
