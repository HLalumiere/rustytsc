//! The window strip: a row of buttons above a windowed session's desktop (switch the
//! remote monitor shown, move back to a tab of the manager, Ctrl+Alt+Del, statistics,
//! full screen). It is part of our own content, on a subsurface at the top of the
//! window, so it looks and works the same whoever draws the title bar; the desktop is
//! drawn below it and sized to the rest of the window.
//!
//! Shown in a windowed (not fullscreen) main window that has a viewport (the desktop
//! is drawn shifted down by the strip's height, which needs one); never for RemoteApp.

use smithay_client_toolkit::compositor::Region;
use smithay_client_toolkit::seat::pointer::{CursorIcon, PointerEvent, PointerEventKind};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::slot::Buffer;
use wayland_client::protocol::{wl_shm, wl_subsurface::WlSubsurface, wl_surface::WlSurface};

use super::{App, BTN_LEFT};
use crate::ui::{self, StripButton, StripLook, StripRect};

pub struct Strip {
    sub: WlSubsurface,
    surface: WlSurface,
    /// The buffer on screen; replaced on each redraw.
    buffer: Option<Buffer>,
    /// Where the buttons were last drawn.
    rects: Vec<StripRect>,
    hover: Option<StripButton>,
    /// The button the left button went down on; it acts if released on the same one.
    pressed: Option<StripButton>,
}

impl Drop for Strip {
    /// Destroy the subsurface before its surface, as the protocol asks.
    fn drop(&mut self) {
        self.sub.destroy();
        self.surface.destroy();
    }
}

/// Rows of black a software-drawn buffer gets above the desktop so that, scaled to the
/// window by its viewport, the desktop starts below a `strip` logical pixels high in a
/// window `height` logical pixels high showing `desk_h` desktop rows.
pub(super) fn pad_rows(strip: u32, height: u32, desk_h: u32) -> u32 {
    let area = height.saturating_sub(strip);
    if strip == 0 || area == 0 {
        return 0;
    }
    ((f64::from(strip) * f64::from(desk_h) / f64::from(area)).round() as u32).max(1)
}

impl App {
    /// Whether the main window, `fullscreen` or not, gets the strip.
    pub(super) fn strip_wanted(&self, fullscreen: bool) -> bool {
        !fullscreen && self.rail.is_none() && self.subcompositor.is_some() && self.win.as_ref().is_some_and(|w| w.viewport.is_some())
    }

    /// Create, resize or remove the strip to match the main window (its `strip` height,
    /// set on configure). Called after every configure.
    pub(super) fn update_strip(&mut self) {
        let want = self.win.as_ref().is_some_and(|w| w.configured && w.strip > 0);
        if !want {
            if self.strip.take().is_some() {
                if let Some(win) = &self.win {
                    win.window.commit();
                }
            }
            return;
        }
        let (Some(sc), Some(win)) = (&self.subcompositor, &self.win) else { return };
        if self.strip.is_none() {
            let (sub, surface) = sc.create_subsurface(win.window.wl_surface().clone(), &self.qh);
            sub.set_desync();
            sub.set_position(0, 0);
            self.strip = Some(Strip { sub, surface, buffer: None, rects: Vec::new(), hover: None, pressed: None });
            // The position is parent state: it applies with the parent's next commit.
            win.window.commit();
        }
        self.draw_strip();
    }

    /// Draw the strip as it is now (after a change to what it shows).
    pub(super) fn draw_strip(&mut self) {
        let Some(win) = self.win.as_ref() else { return };
        let (width, scale) = (win.size.0, win.scale);
        let monitor = self.monitor_label();
        let to_tab = self.can_go_to_tab();
        let stats_on = self.overlay.is_some();
        let Self { pool, strip, compositor, .. } = self;
        let Some(strip) = strip.as_mut() else { return };
        let look = StripLook { monitor: monitor.as_deref(), to_tab, stats_on, hover: strip.hover, pressed: strip.pressed };
        let Some((img, rects)) = ui::strip_panel(width, &look, scale) else { return };
        strip.rects = rects;
        let (w, h) = (img.width as i32, img.height as i32);
        let Ok((buffer, canvas)) = pool.create_buffer(w, h, w * 4, wl_shm::Format::Argb8888) else { return };
        canvas[..img.pixels.len()].copy_from_slice(&img.pixels);
        if let Ok(region) = Region::new(&**compositor) {
            region.add(0, 0, width as i32, ui::STRIP_HEIGHT as i32);
            strip.surface.set_input_region(Some(region.wl_region()));
        }
        strip.surface.set_buffer_scale((img.width / width.max(1)).max(1) as i32);
        if buffer.attach_to(&strip.surface).is_err() {
            return;
        }
        strip.surface.damage_buffer(0, 0, w, h);
        strip.surface.commit();
        strip.buffer = Some(buffer);
    }

    /// True if `e` is for the strip's surface; the strip then handles it.
    pub(super) fn strip_pointer(&mut self, e: &PointerEvent) -> bool {
        let Some(strip) = self.strip.as_mut() else { return false };
        if e.surface != strip.surface {
            return false;
        }
        let hit = ui::strip_hit(&strip.rects, e.position.0);
        let before = (strip.hover, strip.pressed);
        let mut action = None;
        match e.kind {
            PointerEventKind::Enter { .. } => {
                strip.hover = hit;
                // The cursor still shows the desktop's.
                if let Some(p) = &self.pointer {
                    let _ = p.set_cursor(&self.conn, CursorIcon::Default);
                }
            }
            PointerEventKind::Leave { .. } => {
                strip.hover = None;
                strip.pressed = None;
            }
            PointerEventKind::Motion { .. } => strip.hover = hit,
            PointerEventKind::Press { button: BTN_LEFT, .. } => strip.pressed = hit,
            PointerEventKind::Release { button: BTN_LEFT, .. } => {
                if strip.pressed.is_some() && strip.pressed == hit {
                    action = hit;
                }
                strip.pressed = None;
            }
            _ => {}
        }
        if (strip.hover, strip.pressed) != before {
            self.draw_strip();
        }
        if let Some(a) = action {
            self.strip_action(a);
        }
        true
    }

    fn strip_action(&mut self, button: StripButton) {
        let qh = self.qh();
        match button {
            StripButton::PrevMonitor => self.switch_monitor(-1, &qh),
            StripButton::NextMonitor => self.switch_monitor(1, &qh),
            StripButton::ToTab => self.host_want_tab(),
            StripButton::CtrlAltDel => self.send_ctrl_alt_del(),
            StripButton::Stats => self.toggle_overlay(),
            StripButton::Fullscreen => self.toggle_fullscreen(),
        }
        self.draw_strip();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padding_above_the_desktop() {
        // 1:1: the strip's height in rows (times the scale).
        assert_eq!(pad_rows(34, 734, 700), 34);
        assert_eq!(pad_rows(34, 734, 1400), 68);
        // Scaled down by half: half the rows.
        assert_eq!(pad_rows(34, 734, 350), 17);
        assert_eq!(pad_rows(0, 700, 700), 0);
        assert_eq!(pad_rows(34, 34, 700), 0);
    }
}
