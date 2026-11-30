//! Multi-monitor fullscreen (`use multimon`, `span monitors`, `selectedmonitors`), as
//! mstsc does it: the server gets one monitor per selected output (or one spanning them
//! all), and each output gets a fullscreen window showing its part of the desktop.
//!
//! The main window goes fullscreen on the primary monitor and keeps the connection bar,
//! overlay and decorations; the others are plain fullscreen windows. Leaving fullscreen
//! closes the extra windows and the main window shows the whole desktop, scaled to fit;
//! entering it again brings them back.
//!
//! Extra windows draw only through the GPU renderer, so multi-monitor needs EGL; without
//! it the session falls back to one window.

use freerdp::Rect;
use smithay_client_toolkit::shell::xdg::window::WindowConfigure;
use smithay_client_toolkit::shell::WaylandSurface;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::QueueHandle;

use super::{size_win, App};
use crate::render::Renderer;

/// The monitor layout in use and the outputs it maps to.
pub struct Plan {
    pub layout: layout::Layout,
    /// The output id of the primary monitor (the main window's).
    pub primary: u32,
    /// Every placed output's id and Wayland object.
    pub outputs: Vec<(u32, WlOutput)>,
}

impl Plan {
    /// The Wayland output for monitor `id`.
    pub fn output(&self, id: u32) -> Option<&WlOutput> {
        self.outputs.iter().find(|(i, _)| *i == id).map(|(_, o)| o)
    }

    /// `span monitors`: the server sees one monitor covering all the outputs.
    pub fn is_span(&self) -> bool {
        self.layout.monitors.len() == 1 && self.layout.outputs.len() > 1
    }

    /// What a windowed session shows: one remote monitor, or, spanning, the whole
    /// desktop (`None`).
    pub fn windowed_view(&self, shown: Option<u32>) -> Option<Rect> {
        if self.is_span() {
            None
        } else {
            self.rect(shown.unwrap_or(self.primary))
        }
    }

    /// The desktop area (framebuffer coordinates) that output `id` shows.
    pub fn rect(&self, id: u32) -> Option<Rect> {
        let (x, y, width, height) = self.layout.framebuffer_rect(id)?;
        Some(Rect { x, y, width, height })
    }
}

impl App {
    /// After the main window's configure: in fullscreen, show the primary monitor's area
    /// in it and open a window on every other placed output; otherwise close those and
    /// show the whole desktop. Nothing to do without a multi-monitor plan.
    pub(super) fn sync_extras(&mut self, qh: &QueueHandle<Self>) {
        let Some(plan) = &self.plan else { return };
        let fullscreen = self.win.as_ref().is_some_and(|w| w.fullscreen);
        // Windowed, the main window shows one remote monitor (Ctrl+Alt+PgUp/PgDn picks),
        // or, spanning, the whole desktop.
        let main_view = if fullscreen { plan.rect(plan.primary) } else { plan.windowed_view(self.shown_monitor) };
        let max = self.screen_max;
        let wanted: Vec<(WlOutput, Rect)> = if fullscreen {
            plan.layout
                .outputs
                .iter()
                .filter(|p| p.output_id != plan.primary)
                .filter_map(|p| Some((plan.output(p.output_id)?.clone(), plan.rect(p.output_id)?)))
                .collect()
        } else {
            Vec::new()
        };
        if let Some(win) = self.win.as_mut() {
            if win.view != main_view {
                win.view = main_view;
                // Redraw all of it from the new view at the next frame.
                let d = self.shared.desktop();
                win.damage = vec![Rect { x: 0, y: 0, width: d.width as i32, height: d.height as i32 }];
                drop(d);
                let (dw, dh) = {
                    let d = self.shared.desktop();
                    (d.width, d.height)
                };
                size_win(win, dw, dh, max);
            }
        }
        self.update_title();
        if wanted.is_empty() {
            if !self.extras.is_empty() {
                self.extras.clear();
                // Destroying the other windows' EGL surfaces leaves the main window's
                // swaps showing nothing (Mesa on WSLg; no error is reported), so its
                // renderer starts over too, and redraws everything.
                if let Some(win) = self.win.as_mut() {
                    win.gl = None;
                    let d = self.shared.desktop();
                    win.damage = vec![Rect { x: 0, y: 0, width: d.width as i32, height: d.height as i32 }];
                    drop(d);
                    win.frame_pending = false;
                }
                self.present(qh);
            }
            return;
        }
        if self.extras.is_empty() {
            for (output, rect) in wanted {
                let mut w = self.new_win(qh, Some(Some(&output)));
                w.view = Some(rect);
                self.extras.push(w);
            }
        }
    }

    /// A configure for extra window `i`: take the suggested size and scale, then draw.
    pub(super) fn extra_configure(&mut self, i: usize, c: &WindowConfigure, qh: &QueueHandle<Self>) {
        let (dw, dh) = {
            let d = self.shared.desktop();
            (d.width, d.height)
        };
        let Some(win) = self.extras.get_mut(i) else { return };
        win.fullscreen = c.is_fullscreen();
        win.suggested = match c.new_size {
            (Some(w), Some(h)) => Some((w.get(), h.get())),
            _ => None,
        };
        win.configured = true;
        win.frame_pending = false; // see the main window's configure
        size_win(win, dw, dh, None);
        let r = win.view.unwrap_or(Rect { x: 0, y: 0, width: dw as i32, height: dh as i32 });
        // Draw all of its area once it is configured.
        win.damage = vec![r];
        win.window.commit();
        self.present_extra(i, qh);
    }

    /// Draw extra window `i`'s damage through its own GPU renderer. A window whose
    /// renderer can't be set up stays black (and says so once).
    pub(super) fn present_extra(&mut self, i: usize, qh: &QueueHandle<Self>) {
        let Self { extras, shared, conn, .. } = self;
        let Some(win) = extras.get_mut(i) else { return };
        if !win.configured || win.frame_pending || win.size.0 == 0 || win.size.1 == 0 {
            return;
        }
        let desk = shared.desktop();
        if desk.width == 0 || desk.height == 0 {
            return;
        }
        let out = (
            ((win.size.0 as f64 * win.scale).round() as u32).max(1),
            ((win.size.1 as f64 * win.scale).round() as u32).max(1),
        );
        if win.gl.is_none() {
            match Renderer::new(conn, win.window.wl_surface(), out.0, out.1) {
                Ok(r) => win.gl = Some(r),
                Err(e) => {
                    eprintln!("monitor window: EGL unavailable ({e})");
                    win.configured = false; // don't try again
                    return;
                }
            }
        }
        let Some(r) = win.gl.as_mut() else { return };
        let damage = std::mem::take(&mut win.damage);
        if damage.is_empty() && r.output_size() == out {
            return;
        }
        let full = Rect { x: 0, y: 0, width: desk.width as i32, height: desk.height as i32 };
        let surface = win.window.wl_surface();
        surface.frame(qh, surface.clone());
        match r.present(&desk, &damage, win.view.unwrap_or(full), out) {
            Ok(()) => win.frame_pending = true,
            Err(e) => eprintln!("monitor window: {e}"),
        }
    }
}

impl App {
    /// Windowed multi-monitor: show the next (`step` 1) or previous (-1) remote monitor,
    /// in layout order, and say which in the title. Does nothing in fullscreen, with
    /// one monitor, or spanning.
    pub(super) fn switch_monitor(&mut self, step: i32, qh: &QueueHandle<Self>) {
        let Some(plan) = &self.plan else { return };
        if self.win.as_ref().is_none_or(|w| w.fullscreen) || plan.layout.outputs.len() < 2 || plan.is_span() {
            return;
        }
        let ids: Vec<u32> = plan.layout.outputs.iter().map(|p| p.output_id).collect();
        let current = self.shown_monitor.unwrap_or(plan.primary);
        let at = ids.iter().position(|&id| id == current).unwrap_or(0) as i32;
        let next = (at + step).rem_euclid(ids.len() as i32) as usize;
        self.shown_monitor = Some(ids[next]);
        self.sync_extras(qh);
        self.update_title();
        self.frame_place();
        if let Some(win) = &self.win {
            win.window.commit();
        }
        self.present(qh);
    }

    /// Window title: the computer, plus which remote monitor a windowed multi-monitor
    /// session shows.
    pub(super) fn update_title(&mut self) {
        let mut title = self.title.clone();
        if let Some(plan) = &self.plan {
            let fullscreen = self.win.as_ref().is_some_and(|w| w.fullscreen);
            let ids: Vec<u32> = plan.layout.outputs.iter().map(|p| p.output_id).collect();
            let current = self.shown_monitor.unwrap_or(plan.primary);
            if !fullscreen && ids.len() > 1 && !plan.is_span() {
                let n = ids.iter().position(|&id| id == current).unwrap_or(0) + 1;
                title = format!("{title} (monitor {n} of {})", ids.len());
            }
        }
        if let Some(win) = self.win.as_mut() {
            win.window.set_title(title.clone());
            if let Some(f) = win.frame.as_mut() {
                use smithay_client_toolkit::reexports::csd_frame::DecorationsFrame;
                f.set_title(title);
                if f.is_dirty() && !f.is_hidden() {
                    f.draw();
                }
            }
        }
    }
}
