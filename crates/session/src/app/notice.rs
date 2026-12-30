//! A notice centred on the main window while auto-reconnect tries to bring the session
//! back: "Reconnecting…, attempt 2 of 20", as mstsc shows. It takes no input (empty
//! input region); closing the window stops reconnecting. Shown by the app, it is told
//! instead, and says so over its picture.

use smithay_client_toolkit::compositor::Region;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::slot::Buffer;
use wayland_client::protocol::{wl_shm, wl_subsurface::WlSubsurface, wl_surface::WlSurface};

use super::App;
use crate::ui;

/// The notice's surface on the current main window.
pub struct Notice {
    sub: WlSubsurface,
    surface: WlSurface,
    /// The window it hangs off (a window made anew needs a new one).
    parent: WlSurface,
    _buffer: Option<Buffer>,
}

impl Drop for Notice {
    /// Destroy the subsurface before its surface, as the protocol asks.
    fn drop(&mut self) {
        self.sub.destroy();
        self.surface.destroy();
    }
}

/// The notice's lines.
pub(super) fn lines(host: &str, attempt: u32, max: u32) -> Vec<String> {
    vec![
        format!("Reconnecting to {host}…"),
        format!("Attempt {attempt} of {max}. The connection to the remote computer was lost."),
        "Close the window to stop.".into(),
    ]
}

/// Top-left corner that centres `inner` in `outer` (logical pixels), never off the top
/// or left edge.
pub(super) fn centred(outer: (i32, i32), inner: (i32, i32)) -> (i32, i32) {
    (((outer.0 - inner.0) / 2).max(0), ((outer.1 - inner.1) / 2).max(0))
}

impl App {
    /// The window is going away: its notice surface goes first.
    pub(super) fn drop_notice(&mut self) {
        self.notice = None;
    }

    /// Show, redraw or remove the notice to match `self.reconnecting`. Called when an
    /// attempt starts or the session is back, and on every window configure.
    pub(super) fn update_notice(&mut self) {
        self.host_send_reconnecting();
        let Some(win) = self.win.as_ref().filter(|w| w.configured) else {
            self.notice = None;
            return;
        };
        // (The launcher shows a restart in a window of its own, which full screen may hide.)
        let restarting = self.restarting.filter(|_| win.fullscreen || !crate::launcher::present()).map(|step| {
            let mut l: Vec<String> = step.text(&self.host).lines().filter(|l| !l.is_empty()).map(str::to_string).collect();
            l.push("Close the window to stop.".into());
            l
        });
        let Some(lines) = restarting.or_else(|| self.reconnecting.map(|(attempt, max)| lines(&self.host, attempt, max))) else {
            if self.notice.take().is_some() {
                win.window.commit();
            }
            return;
        };
        let parent = win.window.wl_surface().clone();
        if self.notice.as_ref().is_some_and(|n| n.parent != parent) {
            self.notice = None;
        }
        let scale = win.scale;
        let size = (win.size.0 as i32, win.size.1 as i32);
        let bscale = ui::buffer_scale(scale);
        let Some(img) = ui::text_panel(&lines, bscale) else { return };
        if self.notice.is_none() {
            let Some(sc) = &self.subcompositor else { return };
            let (sub, surface) = sc.create_subsurface(parent.clone(), &self.qh);
            sub.set_desync();
            if let Ok(region) = Region::new(&*self.compositor) {
                surface.set_input_region(Some(region.wl_region()));
            }
            self.notice = Some(Notice { sub, surface, parent, _buffer: None });
        }
        let (w, h) = (img.width as i32, img.height as i32);
        let (x, y) = centred(size, (w / bscale as i32, h / bscale as i32));
        let Self { pool, notice, win, .. } = self;
        let (Some(n), Some(win)) = (notice.as_mut(), win.as_ref()) else { return };
        let Ok((buffer, canvas)) = pool.create_buffer(w, h, w * 4, wl_shm::Format::Argb8888) else { return };
        canvas[..img.pixels.len()].copy_from_slice(&img.pixels);
        n.surface.set_buffer_scale(bscale as i32);
        if buffer.attach_to(&n.surface).is_err() {
            return;
        }
        n.surface.damage_buffer(0, 0, w, h);
        n.surface.commit();
        n._buffer = Some(buffer);
        n.sub.set_position(x, y);
        // The position is parent state: it applies with the parent's next commit.
        win.window.commit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notice_text_and_place() {
        let l = lines("pc1", 2, 20);
        assert_eq!(l[0], "Reconnecting to pc1…");
        assert!(l[1].starts_with("Attempt 2 of 20."));
        assert_eq!(centred((1000, 800), (400, 100)), (300, 350));
        assert_eq!(centred((300, 50), (400, 100)), (0, 0));
    }
}
