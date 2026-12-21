//! Window decorations when the compositor doesn't draw them (GNOME, Weston/WSLg).
//!
//! Compositors that implement xdg-decoration (KDE, sway, ...) draw server-side
//! decorations when asked, and the configure says so. Otherwise the window draws its
//! own: an Adwaita-style title bar with the title, minimize, maximize and close buttons,
//! resize borders and a shadow, from sctk-adwaita (the frame winit uses). The frame is
//! hidden in fullscreen.

use std::num::NonZeroU32;
use std::time::Duration;

use sctk_adwaita::{AdwaitaFrame, FrameConfig};
use smithay_client_toolkit::reexports::csd_frame::{DecorationsFrame, FrameAction, FrameClick, ResizeEdge, WindowState};
use smithay_client_toolkit::seat::pointer::{PointerData, PointerEvent, PointerEventKind};
use smithay_client_toolkit::shell::xdg::window::{DecorationMode, WindowConfigure};
use smithay_client_toolkit::shell::xdg::XdgSurface;
use smithay_client_toolkit::shell::WaylandSurface;
use wayland_client::Proxy;
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge as XdgEdge;

use super::{App, BTN_LEFT, BTN_RIGHT};

/// The client-side decorations frame.
pub type Frame = AdwaitaFrame<App>;

impl App {
    /// First part of a configure: show or hide our frame, and turn the compositor's
    /// suggested window size (which includes the frame) into a content size. Returns
    /// the content size, if the compositor suggested one.
    pub(super) fn frame_configure(&mut self, c: &WindowConfigure) -> Option<(u32, u32)> {
        let suggested = match c.new_size {
            (Some(w), Some(h)) => Some((w, h)),
            _ => None,
        };
        let client_side = c.decoration_mode == DecorationMode::Client && !c.is_fullscreen();
        let (Some(win), Some(sc)) = (self.win.as_mut(), &self.subcompositor) else {
            return suggested.map(|(w, h)| (w.get(), h.get()));
        };
        if !client_side {
            if let Some(f) = win.frame.as_mut() {
                f.set_hidden(true);
            }
            return suggested.map(|(w, h)| (w.get(), h.get()));
        }
        if win.frame.is_none() && win.frame_failed {
            return suggested.map(|(w, h)| (w.get(), h.get()));
        }
        if win.frame.is_none() {
            match AdwaitaFrame::new(&win.window, &self.shm, self.compositor.clone(), sc.clone(), self.qh.clone(), FrameConfig::auto()) {
                Ok(mut f) => {
                    f.set_title(win.title.clone());
                    win.frame = Some(f);
                }
                Err(e) => {
                    eprintln!("window decorations unavailable: {e}");
                    win.frame_failed = true;
                    return suggested.map(|(w, h)| (w.get(), h.get()));
                }
            }
        }
        let f = win.frame.as_mut()?;
        // Maximized, the frame hides its borders by attaching no buffer to them, and
        // WSLg's compositor then keeps their last image on screen: the old window's
        // outline stayed over the maximized desktop (live test B3). Fresh border
        // surfaces never had an image, so on the way into maximized the frame's surfaces
        // are replaced first (hiding the frame destroys them; fullscreen does the same
        // and leaves nothing behind).
        let maximized = c.state.contains(WindowState::MAXIMIZED);
        if maximized && !win.frame_maximized {
            f.set_hidden(true);
        }
        win.frame_maximized = maximized;
        f.set_hidden(false);
        // State and capabilities before any resizing, as the frame requires.
        f.update_state(c.state);
        f.update_wm_capabilities(c.capabilities);
        let (w, h) = suggested?;
        match f.subtract_borders(w, h) {
            (Some(w), Some(h)) => Some((w.get(), h.get())),
            _ => Some((1, 1)),
        }
    }

    /// Second part of a configure, once the content size is known: size the frame around
    /// it, set the window geometry (content plus frame, or just content), and draw the
    /// frame. The caller commits the window afterwards.
    pub(super) fn frame_place(&mut self) {
        let Some(win) = self.win.as_mut() else { return };
        let (w, h) = (win.size.0.max(1), win.size.1.max(1));
        match win.frame.as_mut().filter(|f| !f.is_hidden()) {
            Some(f) => {
                f.set_scaling_factor(win.scale);
                f.resize(NonZeroU32::new(w).unwrap_or(NonZeroU32::MIN), NonZeroU32::new(h).unwrap_or(NonZeroU32::MIN));
                let (x, y) = f.location();
                let (ow, oh) = f.add_borders(w, h);
                win.window.xdg_surface().set_window_geometry(x, y, ow as i32, oh as i32);
                if f.is_dirty() {
                    f.draw();
                }
            }
            None => win.window.xdg_surface().set_window_geometry(0, 0, w as i32, h as i32),
        }
    }

    /// Redraw the frame if hovering changed it, and commit so it shows.
    fn frame_redraw(&mut self) {
        let Some(win) = self.win.as_mut() else { return };
        if let Some(f) = win.frame.as_mut().filter(|f| !f.is_hidden() && f.is_dirty()) {
            f.draw();
            win.window.commit();
        }
    }

    /// True if `e` is on one of the frame's surfaces (anything but our windows' own
    /// content surfaces and the bar, while the frame is shown); the frame then handles
    /// it: hover feedback and cursors, button clicks, moving and resizing.
    pub(super) fn frame_pointer(&mut self, e: &PointerEvent) -> bool {
        // The other monitors' windows (multi-monitor fullscreen) are content too; the
        // main window keeps its hidden frame there, which must not take their input.
        if self.extras.iter().any(|w| w.window.wl_surface() == &e.surface) {
            return false;
        }
        let Some(win) = self.win.as_mut() else { return false };
        if &e.surface == win.window.wl_surface() {
            return false;
        }
        let Some(f) = win.frame.as_mut().filter(|f| !f.is_hidden()) else { return false };
        let (x, y) = e.position;
        let mut cursor = None;
        let mut action = None;
        match e.kind {
            PointerEventKind::Enter { .. } => cursor = f.click_point_moved(Duration::ZERO, &e.surface.id(), x, y),
            PointerEventKind::Motion { time } => {
                cursor = f.click_point_moved(Duration::from_millis(time.into()), &e.surface.id(), x, y);
            }
            PointerEventKind::Leave { .. } => f.click_point_left(),
            PointerEventKind::Press { button, serial, time } | PointerEventKind::Release { button, serial, time } => {
                let pressed = matches!(e.kind, PointerEventKind::Press { .. });
                let click = match button {
                    BTN_LEFT => Some(FrameClick::Normal),
                    BTN_RIGHT => Some(FrameClick::Alternate),
                    _ => None,
                };
                if let Some(click) = click {
                    action = f.on_click(Duration::from_millis(time.into()), click, pressed).map(|a| (a, serial));
                }
            }
            PointerEventKind::Axis { .. } => {}
        }
        if let (Some(icon), Some(p)) = (cursor, &self.pointer) {
            let _ = p.set_cursor(&self.conn, icon);
            self.cursor_shown = None;
        }
        if let Some((a, serial)) = action {
            self.frame_action(a, serial);
        }
        self.frame_redraw();
        true
    }

    /// Carry out what a click on the frame asked for.
    fn frame_action(&mut self, action: FrameAction, serial: u32) {
        let seat = self.pointer.as_ref().and_then(|p| p.pointer().data::<PointerData>()).map(|d| d.seat().clone());
        let Some(win) = &self.win else { return };
        match action {
            FrameAction::Close => match &self.session {
                Some(s) => s.disconnect(),
                None => self.ended = Some(freerdp::DisconnectReason::Local),
            },
            FrameAction::Minimize => win.window.set_minimized(),
            FrameAction::Maximize => win.window.set_maximized(),
            FrameAction::UnMaximize => win.window.unset_maximized(),
            FrameAction::ShowMenu(x, y) => {
                if let Some(seat) = &seat {
                    win.window.show_window_menu(seat, serial, (x, y));
                }
            }
            FrameAction::Move => {
                if let Some(seat) = &seat {
                    win.window.move_(seat, serial);
                }
            }
            FrameAction::Resize(edge) => {
                let edge = match edge {
                    ResizeEdge::Top => XdgEdge::Top,
                    ResizeEdge::Bottom => XdgEdge::Bottom,
                    ResizeEdge::Left => XdgEdge::Left,
                    ResizeEdge::TopLeft => XdgEdge::TopLeft,
                    ResizeEdge::BottomLeft => XdgEdge::BottomLeft,
                    ResizeEdge::Right => XdgEdge::Right,
                    ResizeEdge::TopRight => XdgEdge::TopRight,
                    ResizeEdge::BottomRight => XdgEdge::BottomRight,
                    _ => return,
                };
                if let Some(seat) = &seat {
                    win.window.resize(seat, serial, edge);
                }
            }
            _ => {}
        }
    }
}
