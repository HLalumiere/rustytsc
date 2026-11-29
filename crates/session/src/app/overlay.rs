//! Statistics overlay: a panel in the window's top-left corner, on a subsurface of the
//! session window, toggled with Ctrl+Alt+F12 and redrawn once a second while shown.
//!
//! It takes no input (empty input region), so clicks and pointer motion pass through to
//! the desktop below. Shows what the client knows today; codec, bitrate and round-trip
//! figures join it as the session starts counting them.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use smithay_client_toolkit::compositor::Region;
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::RegistrationToken;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::slot::Buffer;
use wayland_client::protocol::{wl_shm, wl_subsurface::WlSubsurface, wl_surface::WlSurface};

use super::App;
use crate::ui;

/// Offset of the panel from the window's top-left corner, in logical pixels.
const MARGIN: i32 = 8;
/// How often the figures refresh.
const PERIOD: Duration = Duration::from_secs(1);

/// The overlay while it is shown.
pub struct Overlay {
    sub: WlSubsurface,
    surface: WlSurface,
    /// The buffer on screen; replaced on each redraw (sctk frees it once released).
    buffer: Option<Buffer>,
    timer: Option<RegistrationToken>,
    /// Counter values at the last redraw, for per-second rates.
    last: Instant,
    frames_at: u64,
    presented_at: u64,
}

impl Drop for Overlay {
    /// Destroy the subsurface before its surface, as the protocol asks.
    fn drop(&mut self) {
        self.sub.destroy();
        self.surface.destroy();
    }
}

impl App {
    /// Show the overlay, or hide it if shown. Does nothing without a window or without
    /// wl_subcompositor.
    pub(super) fn toggle_overlay(&mut self) {
        if let Some(mut o) = self.overlay.take() {
            if let Some(t) = o.timer.take() {
                self.loop_handle.remove(t);
            }
            drop(o);
            if let Some(win) = &self.win {
                win.window.commit();
            }
            return;
        }
        let (Some(sc), Some(win)) = (&self.subcompositor, &self.win) else { return };
        let (sub, surface) = sc.create_subsurface(win.window.wl_surface().clone(), &self.qh);
        sub.set_position(MARGIN, MARGIN);
        sub.set_desync();
        if let Ok(region) = Region::new(&self.compositor) {
            surface.set_input_region(Some(region.wl_region()));
        }
        // The position is parent state: it applies with the parent's next commit.
        win.window.commit();
        let timer = self
            .loop_handle
            .insert_source(Timer::immediate(), |_, _, app: &mut App| {
                app.draw_overlay();
                TimeoutAction::ToDuration(PERIOD)
            })
            .ok();
        self.overlay = Some(Overlay {
            sub,
            surface,
            buffer: None,
            timer,
            last: Instant::now(),
            frames_at: self.shared.frames.load(Ordering::Relaxed),
            presented_at: self.win.as_ref().map_or(0, |w| w.presented),
        });
    }

    /// Lines the overlay shows, updating the rate counters. Rates are per second since
    /// the previous redraw.
    fn overlay_lines(&mut self) -> Option<Vec<String>> {
        let (dw, dh) = {
            let d = self.shared.desktop();
            (d.width, d.height)
        };
        let frames = self.shared.frames.load(Ordering::Relaxed);
        let win = self.win.as_ref()?;
        let o = self.overlay.as_mut()?;
        let now = Instant::now();
        let dt = now.duration_since(o.last).as_secs_f64().max(1e-3);
        let updates = frames.saturating_sub(o.frames_at) as f64 / dt;
        let presented = win.presented.saturating_sub(o.presented_at) as f64 / dt;
        (o.last, o.frames_at, o.presented_at) = (now, frames, win.presented);
        let renderer = match &win.gl {
            Some(gl) => format!("EGL/GLES · {}", crate::prompt::clean(&gl.renderer_name(), false)),
            None => "shm (CPU copy)".into(),
        };
        Some(vec![
            format!("Renderer   {renderer}"),
            format!("Desktop    {dw}×{dh}"),
            format!(
                "Window     {}×{} at scale {:.2}{}",
                win.size.0,
                win.size.1,
                win.scale,
                if win.fullscreen { ", fullscreen" } else { "" }
            ),
            format!("Updates    {updates:.0}/s from the server"),
            format!("Presented  {presented:.0}/s"),
            "Ctrl+Alt+F12 hides this".into(),
        ])
    }

    /// Redraw the overlay with fresh figures. The buffer is drawn at the window's scale
    /// rounded up to a whole number (the compositor scales it down if fractional).
    fn draw_overlay(&mut self) {
        let Some(lines) = self.overlay_lines() else { return };
        let bscale = self.win.as_ref().map_or(1.0, |w| w.scale.ceil().max(1.0));
        let Some(img) = ui::text_panel(&lines, bscale) else { return };
        let Self { pool, overlay, .. } = self;
        let Some(o) = overlay.as_mut() else { return };
        let (w, h) = (img.width as i32, img.height as i32);
        let Ok((buffer, canvas)) = pool.create_buffer(w, h, w * 4, wl_shm::Format::Argb8888) else { return };
        canvas[..img.pixels.len()].copy_from_slice(&img.pixels);
        o.surface.set_buffer_scale(bscale as i32);
        if buffer.attach_to(&o.surface).is_err() {
            return;
        }
        o.surface.damage_buffer(0, 0, w, h);
        o.surface.commit();
        o.buffer = Some(buffer);
    }
}
