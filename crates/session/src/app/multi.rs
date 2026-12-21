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
//!
//! Monitors plugged in, removed or changed while connected (with `dynamic resolution`
//! on) give a new layout, sent over Display Control; the server resizes the desktop and
//! the windows move to the new set of monitors.
//!
//! Shown by the app (its window or a tab, one remote monitor at a time), the monitor
//! shown takes the view's size instead of its local monitor's, as one monitor follows
//! the window; the others keep theirs. Full screen goes back to the monitors' sizes.

use std::time::Duration;

use freerdp::Rect;
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::shell::xdg::window::WindowConfigure;
use smithay_client_toolkit::shell::WaylandSurface;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::QueueHandle;

use super::{size_win, App};
use crate::outputs::LocalOutput;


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

/// How the session's layout was chosen, to choose it again when monitors change.
pub struct Hotplug {
    pub span: bool,
    /// `selectedmonitors` (empty: all).
    pub selected: Vec<u32>,
    /// Lay out again when monitors come and go (dynamic resolution).
    pub follow: bool,
}

/// Quiet time after the last output event before re-laying out (a monitor coming or
/// going sends several events, and the compositor may rearrange the others too).
const SETTLE: Duration = Duration::from_millis(500);

/// The layout for the local outputs: one RDP monitor per output (only the `selected`
/// IDs, if any, as `/l` lists them), or one spanning them.
pub fn build_plan(outs: Vec<LocalOutput>, span: bool, selected: &[u32]) -> Result<Plan, String> {
    let infos: Vec<layout::Output> = outs.iter().map(|o| o.info.clone()).collect();
    let primary = crate::outputs::primary(&outs);
    let mode = if span {
        layout::Mode::Span { selected: selected.to_vec() }
    } else {
        layout::Mode::Multimon { selected: selected.to_vec() }
    };
    let layout = layout::build(&infos, primary, &mode).map_err(|e| e.to_string())?;
    // `build` may pick another primary if ours isn't selected.
    let primary = layout.monitors.iter().find(|m| m.primary).map_or(primary, |m| m.output_id);
    let primary = if layout.outputs.iter().any(|p| p.output_id == primary) { primary } else { layout.outputs[0].output_id };
    let outputs = outs
        .into_iter()
        .filter(|o| layout.outputs.iter().any(|p| p.output_id == o.info.id))
        .map(|o| (o.info.id, o.wl))
        .collect();
    Ok(Plan { layout, primary, outputs })
}

impl App {
    /// An output appeared, changed or went away: in a multi-monitor session, lay the
    /// session out again once things settle.
    pub(super) fn outputs_changed(&mut self) {
        let multi = self.hotplug.as_ref().is_some_and(|h| h.follow) && self.plan.is_some();
        if !(multi || self.rail_follows_outputs()) || self.session.is_none() {
            return;
        }
        if let Some(t) = self.hotplug_timer.take() {
            self.loop_handle.remove(t);
        }
        self.hotplug_timer = self
            .loop_handle
            .insert_source(Timer::from_duration(SETTLE), |_, _, app: &mut App| {
                app.hotplug_timer = None;
                app.relayout();
                TimeoutAction::Drop
            })
            .ok();
    }

    /// Shown by the app: the view's size changed; the monitor shown follows it (the app
    /// settled the size already; when the app asks to resize, and not spanning).
    pub(super) fn follow_view_size(&mut self) {
        if !self.host_resizes() || self.session.is_none() || self.plan.as_ref().is_none_or(|p| p.is_span()) {
            return;
        }
        if let Some(t) = self.hotplug_timer.take() {
            self.loop_handle.remove(t);
        }
        self.hotplug_timer = self
            .loop_handle
            .insert_source(Timer::from_duration(Duration::ZERO), |_, _, app: &mut App| {
                app.hotplug_timer = None;
                app.relayout();
                TimeoutAction::Drop
            })
            .ok();
    }

    /// Build the layout from the outputs there are now (the monitor the app shows at
    /// the view's size); if it changed, send it to the server (which resizes the
    /// desktop) and put the windows on the new outputs.
    pub(super) fn relayout(&mut self) {
        if self.rail_follows_outputs() {
            self.rail_relayout();
            return;
        }
        let Some(h) = &self.hotplug else { return };
        let outs = self.outputs();
        if outs.is_empty() {
            return; // all gone for now (a monitor switching modes); wait for them
        }
        let plan = build_plan(outs.clone(), h.span, &h.selected).or_else(|e| {
            if h.selected.is_empty() {
                return Err(e);
            }
            // A selected monitor went away: use the ones there are.
            eprintln!("monitors changed: {e}; using all monitors");
            build_plan(outs.clone(), h.span, &[])
        });
        let mut plan = match plan {
            Ok(p) => p,
            Err(e) => {
                eprintln!("monitors changed: {e}; keeping the old layout");
                return;
            }
        };
        // Shown by the app, one monitor at a time: that one takes the view's size.
        let fitted = self.host_size().filter(|_| self.shown_by_app() && self.host_resizes() && !plan.is_span()).map(super::resize::even);
        if let Some((w, h)) = fitted {
            let id = self.shown_monitor.filter(|id| plan.output(*id).is_some()).unwrap_or(plan.primary);
            match plan.layout.resized(id, w as i32, h as i32) {
                Some(l) => plan.layout = l,
                None => {
                    // Moving the others along would make them overlap: lay the same
                    // monitors out again, that one at the view's size.
                    let selected: Vec<u32> = plan.layout.outputs.iter().map(|p| p.output_id).collect();
                    let mut outs = outs;
                    for o in outs.iter_mut().filter(|o| o.info.id == id) {
                        (o.info.pixel_width, o.info.pixel_height) = (w as i32, h as i32);
                    }
                    match build_plan(outs, false, &selected) {
                        Ok(p) => plan.layout = p.layout,
                        Err(e) => eprintln!("monitor layout: {e}; monitors keep their own sizes"),
                    }
                }
            }
        }
        let Some(old) = &self.plan else { return };
        if old.layout == plan.layout && old.outputs == plan.outputs {
            return;
        }
        let layout_changed = old.layout != plan.layout;
        if layout_changed {
            if old.outputs == plan.outputs && old.layout.outputs.len() == plan.layout.outputs.len() {
                let size = fitted.map_or_else(|| "their own sizes".to_string(), |(w, h)| format!("{w}x{h} for the view"));
                eprintln!("monitor layout: {size}, {}x{} desktop", plan.layout.desktop_width, plan.layout.desktop_height);
            } else {
                eprintln!(
                    "monitors changed: {} monitor(s), {}x{} desktop",
                    plan.layout.outputs.len(),
                    plan.layout.desktop_width,
                    plan.layout.desktop_height
                );
            }
            if let Some(s) = &self.session {
                s.send_layout(&plan.layout);
            }
        }
        let primary = plan.output(plan.primary).cloned();
        if self.shown_monitor.is_some_and(|id| plan.output(id).is_none()) {
            self.shown_monitor = None;
        }
        self.plan = Some(plan);
        if layout_changed {
            self.host_send_monitor();
        }
        let qh = self.qh();
        let fullscreen = self.win.as_ref().is_some_and(|w| w.fullscreen);
        if fullscreen {
            // New windows for the new set of monitors; the main one moves to the primary.
            if !self.extras.is_empty() {
                self.drop_extras(&qh);
            }
            if let Some(win) = &self.win {
                win.window.set_fullscreen(primary.as_ref());
            }
        }
        self.sync_extras(&qh);
    }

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
                self.drop_extras(qh);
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

    /// Close the extra windows. Destroying their EGL surfaces leaves the main window's
    /// swaps showing nothing (Mesa on WSLg; no error is reported), so its renderer starts
    /// over too, and redraws everything.
    fn drop_extras(&mut self, qh: &QueueHandle<Self>) {
        self.extras.clear();
        if let Some(win) = self.win.as_mut() {
            win.gl = None;
            let d = self.shared.desktop();
            win.damage = vec![Rect { x: 0, y: 0, width: d.width as i32, height: d.height as i32 }];
            drop(d);
            win.frame_pending = false;
        }
        self.present(qh);
    }

    /// A configure for extra window `i`: take the suggested size and scale, then draw.
    pub(super) fn extra_configure(&mut self, i: usize, c: &WindowConfigure, qh: &QueueHandle<Self>) {
        let (dw, dh) = {
            let d = self.shared.desktop();
            (d.width, d.height)
        };
        let Some(win) = self.extras.get_mut(i) else { return };
        win.fullscreen = c.is_fullscreen();
        // A monitor's window is full screen: a scale change keeps its size (#22's fix
        // dropped the size of floating windows only, and this was never marked).
        win.floating = super::floating(c);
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
        self.ack_drawn();
    }

    /// Draw extra window `i`'s damage through its own GPU renderer. A window whose
    /// renderer can't be set up stays black (and says so once).
    pub(super) fn present_extra(&mut self, i: usize, qh: &QueueHandle<Self>) {
        let Self { extras, shared, gpu, compositor, .. } = self;
        let Some(g) = gpu.as_mut() else { return };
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
            match g.target(win.window.wl_surface(), out.0, out.1) {
                Ok(t) => win.gl = Some(t),
                Err(e) => {
                    eprintln!("monitor window: EGL surface failed ({e})");
                    win.configured = false; // don't try again
                    return;
                }
            }
        }
        let Some(t) = win.gl.as_mut() else { return };
        let damage = std::mem::take(&mut win.damage);
        let full = Rect { x: 0, y: 0, width: desk.width as i32, height: desk.height as i32 };
        drop(desk);
        // Only what changed on its own monitor redraws it.
        let view = win.view.unwrap_or(full);
        if !crate::desktop::touches(&damage, view) && t.output_size() == out {
            return;
        }
        let surface = win.window.wl_surface();
        super::mark_opaque(compositor, surface, t, Some(win.size));
        surface.frame(qh, surface.clone());
        // Only that part of the window goes to the compositor again.
        t.set_damage(&damage);
        match g.draw(t, view, out) {
            Ok(()) => {
                win.frame_pending = true;
                win.drawn_at = Some(std::time::Instant::now());
            }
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
            let changed = win.title != title;
            if changed {
                win.window.set_title(title.clone());
            }
            if let Some(f) = win.frame.as_mut() {
                use smithay_client_toolkit::reexports::csd_frame::DecorationsFrame;
                if changed {
                    f.set_title(title.clone());
                }
                if f.is_dirty() && !f.is_hidden() {
                    f.draw();
                }
            }
            win.title = title;
        }
    }
}
