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
//! it, or once it is lost, the session falls back to one window.
//!
//! Monitors plugged in, removed or changed while connected (with `dynamic resolution`
//! on) give a new layout, sent over Display Control; the server resizes the desktop and
//! the windows move to the new set of monitors.
//!
//! Shown by the app (its window or a tab, one remote monitor at a time), the monitor
//! shown takes the view's size instead of its local monitor's, as one monitor follows
//! the window; the others keep theirs. Full screen goes back to the monitors' sizes.
//!
//! A connection may say only during the session whether its desktop takes a layout (a
//! VNC server, by its first picture): ours is asked of it then, and is in force once
//! the desktop has its size. One that takes none keeps its own desktop, and our
//! monitors show that as well as they can ([`fixed_plan`]): each of the desktop's own
//! screens full screen on one of ours, scaled where the sizes differ, or, spanning, the
//! whole picture cut over them. Nothing is asked of the server then.

use std::time::Duration;

use remote::Rect;
use smithay_client_toolkit::compositor::FrameCallbackData;
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::shell::xdg::window::WindowConfigure;
use smithay_client_toolkit::shell::WaylandSurface;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::{Proxy, QueueHandle};

use super::{size_win, turn, App, Turn};
use crate::outputs::LocalOutput;


/// The monitor layout in use and the outputs it maps to.
pub struct Plan {
    pub layout: layout::Layout,
    /// The output id of the primary monitor (the main window's).
    pub primary: u32,
    /// Every placed output's id and Wayland object.
    pub outputs: Vec<(u32, WlOutput)>,
    /// The monitors of those, to find them again ([`find_outputs`](Self::find_outputs)).
    known: Vec<Known>,
    /// The desktop isn't ours to lay out: the layout says which part of it, as its server
    /// has it, each output shows ([`fixed_plan`]), and is never sent.
    pub fixed: bool,
}

impl Plan {
    /// The Wayland output for monitor `id`, if it is still there: a request that names one
    /// that went away never leaves (full screen would do nothing).
    pub fn output(&self, id: u32) -> Option<&WlOutput> {
        self.outputs.iter().find(|(i, _)| *i == id).map(|(_, o)| o).filter(|o| o.is_alive())
    }

    /// The layout stays, but a monitor that went and came back has another Wayland object:
    /// take those there are now.
    fn find_outputs(&mut self, outs: &[LocalOutput]) {
        let wl = |id: u32| outs.iter().find(|o| o.info.id == id).map(|o| o.wl.clone());
        self.outputs = found_again(&self.known, &Known::all(outs)).into_iter().filter_map(|(id, now)| Some((id, wl(now)?))).collect();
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
    pub selected: Selected,
    /// Lay out again when monitors come and go (dynamic resolution).
    pub follow: bool,
}

/// `selectedmonitors` during a session: the monitors themselves. Their IDs are their
/// places in reading order, so one that comes or goes renumbers the others.
#[derive(Debug, Clone, Default)]
pub struct Selected {
    /// As the file has them (empty: all).
    ids: Vec<u32>,
    /// The chosen ones, in the same order.
    chosen: Vec<Known>,
}

/// What tells a monitor from the others: its connector (`DP-1`), and its make, model and
/// serial number as the desktop describes it (empty: not said), for a dock that names its
/// connectors anew when it's plugged in again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Known {
    id: u32,
    name: String,
    model: String,
}

impl Known {
    fn all(outs: &[LocalOutput]) -> Vec<Self> {
        outs.iter().map(|o| Self { id: o.info.id, name: o.info.name.clone(), model: o.model.clone() }).collect()
    }
}

/// Where the monitors `known` are among `outs` now, those that are there: the ID each had
/// and the one it has. By name first, so that none is taken for another of its kind.
fn found_again(known: &[Known], outs: &[Known]) -> Vec<(u32, u32)> {
    // Without names (an old compositor), the IDs are all there is.
    let named = known.iter().all(|k| !k.name.is_empty());
    let same = |k: &Known, o: &Known| if named { o.name == k.name } else { o.id == k.id };
    let mut found: Vec<(u32, u32)> = known.iter().filter_map(|k| Some((k.id, outs.iter().find(|o| same(k, o))?.id))).collect();
    if named {
        for k in known {
            let mut alike = outs.iter().filter(|o| !k.model.is_empty() && o.model == k.model && !found.iter().any(|(_, now)| *now == o.id));
            if let (false, Some(o), None) = (found.iter().any(|(id, _)| *id == k.id), alike.next(), alike.next()) {
                found.push((k.id, o.id));
            }
        }
    }
    found
}

impl Selected {
    /// The monitors `ids` stand for among the outputs there are at the start.
    pub fn new(ids: &[u32], outs: &[LocalOutput]) -> Self {
        Self::of(ids, &Known::all(outs))
    }

    fn of(ids: &[u32], outs: &[Known]) -> Self {
        let known = |id: &u32| outs.iter().find(|o| o.id == *id).cloned().unwrap_or(Known { id: *id, ..Known::default() });
        Self { ids: ids.to_vec(), chosen: ids.iter().map(known).collect() }
    }

    /// The IDs the chosen monitors have now, those that are still there; empty (all of
    /// them) if none is, which is said.
    pub(super) fn now(&self, outs: &[LocalOutput]) -> Vec<u32> {
        let ids = self.among(&Known::all(outs));
        if ids.is_empty() && !self.ids.is_empty() {
            eprintln!("monitors changed: none of the selected ones is there; using all monitors");
        }
        ids
    }

    fn among(&self, outs: &[Known]) -> Vec<u32> {
        // Without names (an old compositor), the IDs are all there is.
        if self.chosen.iter().any(|c| c.name.is_empty()) {
            return self.ids.iter().copied().filter(|id| outs.iter().any(|o| o.id == *id)).collect();
        }
        let one = |c: &Known| {
            // By its description only if that is one monitor's: two of a kind may have no
            // serial number to tell them apart.
            let mut alike = outs.iter().filter(|o| !c.model.is_empty() && o.model == c.model);
            let same = outs.iter().find(|o| o.name == c.name);
            same.or_else(|| alike.next().filter(|_| alike.next().is_none())).map(|o| o.id)
        };
        let mut ids: Vec<u32> = Vec::new();
        for id in self.chosen.iter().filter_map(one) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids
    }
}

/// The layout asked of the server and not in force yet.
#[derive(Default)]
pub(super) struct Asked {
    plan: Option<Plan>,
    /// The server hasn't answered in time ([`LAYOUT_ANSWER`]): nothing waits for it any
    /// more, but it is taken if the desktop gets its size after all.
    late: bool,
}

impl Asked {
    fn ask(&mut self, plan: Plan) {
        *self = Self { plan: Some(plan), late: false };
    }

    /// Whether the desktop is about to be laid out: it is left alone meanwhile.
    pub(super) fn waits(&self) -> bool {
        self.plan.is_some() && !self.late
    }

    /// The time for an answer is over. True if one was waited for.
    fn give_up(&mut self) -> bool {
        let waited = self.waits();
        self.late = true;
        waited
    }

    /// The layout asked for, if the desktop has its size, and whether it is late.
    /// `resized`: the desktop has just got that size. Only that tells of a late layout:
    /// the server's answers are then to the sizes asked for since.
    fn arrived(&mut self, desktop: (i32, i32), resized: bool) -> Option<(Plan, bool)> {
        let there = self.plan.as_ref().is_some_and(|p| (p.layout.desktop_width, p.layout.desktop_height) == desktop);
        if !there || self.late && !resized {
            return None;
        }
        self.plan.take().map(|p| (p, self.late))
    }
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
    Ok(plan_of(layout, outs, primary, false))
}

/// The plan for `layout` over `outs`, `primary` being the local primary output.
fn plan_of(layout: layout::Layout, outs: Vec<LocalOutput>, primary: u32, fixed: bool) -> Plan {
    // The layout may have another primary if ours isn't among its outputs.
    let primary = layout.monitors.iter().find(|m| m.primary).map_or(primary, |m| m.output_id);
    let primary = if layout.outputs.iter().any(|p| p.output_id == primary) { primary } else { layout.outputs[0].output_id };
    let placed: Vec<LocalOutput> = outs.into_iter().filter(|o| layout.outputs.iter().any(|p| p.output_id == o.info.id)).collect();
    let known = Known::all(&placed);
    let outputs = placed.into_iter().map(|o| (o.info.id, o.wl)).collect();
    Plan { layout, primary, outputs, known, fixed }
}

/// The plan for a desktop that isn't ours to lay out (its server takes no layout), over
/// the local outputs: see [`fixed_layout`].
pub fn fixed_plan(outs: Vec<LocalOutput>, span: bool, selected: &[u32], desktop: (u32, u32), screens: &[Rect]) -> Result<Plan, String> {
    let infos: Vec<layout::Output> = outs.iter().map(|o| o.info.clone()).collect();
    let primary = crate::outputs::primary(&outs);
    let layout = fixed_layout(&infos, primary, span, selected, desktop, screens)?;
    Ok(plan_of(layout, outs, primary, true))
}

/// Which part of a `desktop` that keeps its own size and screens each local output
/// shows (only the `selected` outputs, in that order, if any):
/// - several monitors: each of the desktop's own `screens`, in reading order, full
///   screen on one of the outputs, scaled where the sizes differ. A screen more than
///   there are outputs isn't shown; an output more than there are screens stays free.
/// - spanning: the whole picture, cut over the outputs as they lie beside each other.
///
/// The error says why there is nothing to spread (one output, a desktop with one screen
/// or none it tells of), as the start of "...; the remote desktop shows in one window".
fn fixed_layout(outputs: &[layout::Output], primary: u32, span: bool, selected: &[u32], desktop: (u32, u32), screens: &[Rect]) -> Result<layout::Layout, String> {
    let (dw, dh) = (i32::try_from(desktop.0).unwrap_or(0), i32::try_from(desktop.1).unwrap_or(0));
    if dw <= 0 || dh <= 0 {
        return Err("the remote desktop has no size yet".into());
    }
    let whole = |monitors, outputs| layout::Layout { monitors, outputs, desktop_left: 0, desktop_top: 0, desktop_width: dw, desktop_height: dh };
    if span {
        // The outputs as a layout of ours would have them, brought to the picture's size.
        let ours = layout::build(outputs, primary, &layout::Mode::Span { selected: selected.to_vec() }).map_err(|e| e.to_string())?;
        if ours.outputs.len() < 2 || ours.monitors.is_empty() {
            return Err("there is one monitor to span".into());
        }
        let (bw, bh) = (i64::from(ours.desktop_width.max(1)), i64::from(ours.desktop_height.max(1)));
        let across = |v: i32| (i64::from(v - ours.desktop_left) * i64::from(dw) / bw) as i32;
        let down = |v: i32| (i64::from(v - ours.desktop_top) * i64::from(dh) / bh) as i32;
        let placements = ours
            .outputs
            .iter()
            .map(|p| layout::OutputPlacement { output_id: p.output_id, left: across(p.left), top: down(p.top), right: across(p.right), bottom: down(p.bottom) })
            .collect();
        let monitor = layout::Monitor { left: 0, top: 0, right: dw, bottom: dh, ..ours.monitors[0].clone() };
        return Ok(whole(vec![monitor], placements));
    }
    let mut theirs: Vec<Rect> = screens.iter().copied().filter(|s| s.width > 0 && s.height > 0 && s.x >= 0 && s.y >= 0 && s.x + s.width <= dw && s.y + s.height <= dh).collect();
    theirs.sort_by_key(|s| (s.y, s.x));
    theirs.dedup();
    if theirs.len() < 2 {
        return Err(if theirs.is_empty() { "the remote desktop tells of no screens of its own" } else { "the remote desktop has one screen" }.into());
    }
    let chosen: Vec<&layout::Output> = if selected.is_empty() { outputs.iter().collect() } else { selected.iter().filter_map(|id| outputs.iter().find(|o| o.id == *id)).collect() };
    if chosen.len() < 2 {
        return Err("there is one monitor for its screens".into());
    }
    let pairs: Vec<(&layout::Output, Rect)> = chosen.into_iter().zip(theirs).collect();
    let first = if pairs.iter().any(|(o, _)| o.id == primary) { primary } else { pairs[0].0.id };
    let monitors = pairs
        .iter()
        .map(|(o, s)| layout::Monitor {
            output_id: o.id,
            left: s.x,
            top: s.y,
            right: s.x + s.width,
            bottom: s.y + s.height,
            primary: o.id == first,
            physical_width_mm: o.physical_width_mm,
            physical_height_mm: o.physical_height_mm,
            orientation: o.orientation,
            desktop_scale_factor: 100,
            device_scale_factor: 100,
        })
        .collect();
    let placements = pairs.iter().map(|(o, s)| layout::OutputPlacement { output_id: o.id, left: s.x, top: s.y, right: s.x + s.width, bottom: s.y + s.height }).collect();
    Ok(whole(monitors, placements))
}

/// How long after signing in a server may take to say that its desktop takes a layout,
/// before our monitors show the desktop as it is.
const LAYOUT_WAIT: Duration = Duration::from_secs(1);

/// How long a layout asked for may take to come. A server may pass it on to something
/// else (a virtual machine's own system) and never hear of it again.
const LAYOUT_ANSWER: Duration = Duration::from_secs(5);

impl App {
    /// An output appeared, changed or went away: in a multi-monitor session, lay the
    /// session out again once things settle. (Without dynamic resolution the layout
    /// stays, for the monitors as they come back.)
    pub(super) fn outputs_changed(&mut self) {
        // (Several monitors asked for, whether or not a layout is in force just now: a
        // desktop that isn't ours to lay out may show in one window for want of a second.)
        let follow = self.rail_follows_outputs() || self.hotplug.as_ref().is_some_and(|h| h.follow);
        if !(follow || self.hotplug.is_some()) || self.session.is_none() {
            return;
        }
        if let Some(t) = self.hotplug_timer.take() {
            self.loop_handle.remove(t);
        }
        self.hotplug_timer = self
            .loop_handle
            .insert_source(Timer::from_duration(SETTLE), move |_, _, app: &mut App| {
                app.hotplug_timer = None;
                if follow {
                    app.relayout();
                } else {
                    let outs = app.outputs();
                    for plan in app.plan.iter_mut().chain(app.layout_asked.plan.iter_mut()) {
                        plan.find_outputs(&outs);
                    }
                }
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
        // No layout of ours in force: the desktop isn't ours to lay out, or not yet. Our
        // monitors show it again as they are now, and a server that takes a layout is
        // asked for the one they make now.
        if self.plan.as_ref().is_none_or(|p| p.fixed) {
            let had = self.plan.is_some();
            self.layout_asked = Asked::default();
            if had || !self.caps.monitors {
                self.fixed_layout();
            }
            if self.caps.monitors {
                self.layout_begins();
            }
            return;
        }
        let outs = self.outputs();
        if outs.is_empty() {
            return; // all gone for now (a monitor switching modes); wait for them
        }
        let mut plan = match self.plan_now() {
            Some(Ok(p)) => p,
            Some(Err(e)) => {
                eprintln!("monitors changed: {e}; keeping the old layout");
                return;
            }
            None => return,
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
            self.host_damage_all();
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

    /// The layout of ours for the outputs there are now, as the settings ask (`None`:
    /// several monitors weren't asked for).
    fn plan_now(&self) -> Option<Result<Plan, String>> {
        let h = self.hotplug.as_ref()?;
        let outs = self.outputs();
        let selected = h.selected.now(&outs);
        Some(build_plan(outs, h.span, &selected))
    }

    /// The connection takes a layout of monitors from now on, having said so during the
    /// session: ours is asked of it, where several monitors were asked for. It is in
    /// force once the desktop has its size ([`layout_arrived`](Self::layout_arrived)).
    pub(super) fn layout_begins(&mut self) {
        if self.session.is_none() || self.rail.is_some() || self.layout_asked.waits() || self.plan.as_ref().is_some_and(|p| !p.fixed) {
            return;
        }
        let plan = match self.plan_now() {
            Some(Ok(p)) => p,
            Some(Err(e)) => {
                eprintln!("monitors: {e}; the remote desktop keeps its own layout");
                return;
            }
            None => return,
        };
        eprintln!("monitors: asking the server for {} monitor(s), {}x{} in all", plan.layout.monitors.len(), plan.layout.desktop_width, plan.layout.desktop_height);
        if let Some(s) = &self.session {
            s.send_layout(&plan.layout);
        }
        self.layout_asked.ask(plan);
        self.layout_wait(LAYOUT_ANSWER);
    }

    /// Wait `time` for the server's word on layouts, then do without
    /// ([`layout_unanswered`](Self::layout_unanswered)).
    fn layout_wait(&mut self, time: Duration) {
        if let Some(t) = self.layout_timer.take() {
            self.loop_handle.remove(t);
        }
        self.layout_timer = self
            .loop_handle
            .insert_source(Timer::from_duration(time), |_, _, app: &mut App| {
                app.layout_timer = None;
                app.layout_unanswered();
                TimeoutAction::Drop
            })
            .ok();
    }

    /// The server has said nothing in time, of the layout asked for or of taking any:
    /// our monitors show its desktop as it is.
    fn layout_unanswered(&mut self) {
        if self.layout_asked.give_up() {
            eprintln!("monitors: the server hasn't answered our layout; its desktop shows as it is until it does");
            self.fixed_layout();
            self.one_window_follows();
        } else if !self.caps.monitors {
            self.fixed_layout();
        }
    }

    /// The connection takes no layout any more (its server said so): one of ours is
    /// void, and our monitors show the desktop as it is.
    pub(super) fn layout_ends(&mut self) {
        if self.session.is_none() {
            return;
        }
        self.layout_refused();
        self.layout_asked = Asked::default();
        // Several monitors that waited for the server's word: this is it.
        self.fixed_layout();
    }

    /// The server's word on a size or a layout we asked for.
    pub(super) fn layout_answered(&mut self, taken: bool) {
        if taken {
            self.layout_arrived(false);
        } else {
            self.layout_refused();
        }
    }

    /// A layout of ours, asked for or in force, isn't the server's (it said no, or that
    /// it takes none any more, in either order: the first says it): the desktop is its
    /// own from here on.
    fn layout_refused(&mut self) {
        if self.layout_asked.waits() {
            self.layout_asked = Asked::default();
            eprintln!("monitors: the server didn't take our layout; its desktop stays as it is");
        } else if self.plan.as_ref().is_some_and(|p| !p.fixed) {
            // Our monitors changed, and the server didn't take the new layout.
            eprintln!("monitors: the server didn't take the new layout; its desktop stays as it is");
            self.set_plan(None);
        } else {
            return;
        }
        self.fixed_layout();
        self.one_window_follows();
    }

    /// The layout asked for is in force, if the desktop has its size by now. (It gets
    /// there by a frame (`resized`) and the server says so by its answer, in either
    /// order; where the desktop already had that size, only the answer comes.)
    fn layout_arrived(&mut self, resized: bool) {
        let size = {
            let d = self.shared.desktop();
            (d.width as i32, d.height as i32)
        };
        let Some((plan, late)) = self.layout_asked.arrived(size, resized) else { return };
        // The desktop followed its window meanwhile: a size asked for since may still
        // come, so the layout is asked for again, after it.
        if let Some(s) = self.session.as_ref().filter(|_| late) {
            s.send_layout(&plan.layout);
        }
        eprintln!("monitors: {} monitor(s), {}x{} desktop", plan.layout.monitors.len(), plan.layout.desktop_width, plan.layout.desktop_height);
        self.set_plan(Some(plan));
    }

    /// The desktop has a new size: a layout that waited for it, or one that goes by the
    /// desktop's own screens, follows once the frame that brought it is done with.
    pub(super) fn layout_follows_desktop(&mut self) {
        if self.layout_asked.plan.is_none() && self.plan.as_ref().is_none_or(|p| !p.fixed) {
            return;
        }
        let _ = self.loop_handle.insert_source(Timer::from_duration(Duration::ZERO), |_, _, app: &mut App| {
            app.layout_arrived(true);
            if app.plan.as_ref().is_some_and(|p| p.fixed) {
                app.fixed_layout();
            }
            TimeoutAction::Drop
        });
    }

    /// The server's own screens, as it reports them now.
    pub(super) fn remote_screens_seen(&mut self, screens: Vec<Rect>) {
        if self.remote_screens == screens {
            return;
        }
        self.remote_screens = screens;
        if self.plan.as_ref().is_some_and(|p| p.fixed) {
            self.fixed_layout();
        }
    }

    /// Signed in with several monitors asked for: a server that hasn't said by then that
    /// its desktop takes a layout keeps its own, and our monitors show that.
    pub(super) fn fixed_layout_soon(&mut self) {
        if self.hotplug.is_none() || self.rail.is_some() || self.caps.monitors || self.layout_timer.is_some() {
            return;
        }
        self.layout_wait(LAYOUT_WAIT);
    }

    /// Where the desktop isn't ours to lay out and several monitors were asked for: our
    /// monitors show its own screens, or the whole picture spanned ([`fixed_plan`]), as
    /// the desktop and our monitors are now. One window where there is nothing to spread.
    pub(super) fn fixed_layout(&mut self) {
        if self.session.is_none() || self.rail.is_some() || self.layout_asked.waits() || self.plan.as_ref().is_some_and(|p| !p.fixed) {
            return;
        }
        let Some(h) = &self.hotplug else { return };
        let desktop = {
            let d = self.shared.desktop();
            (d.width, d.height)
        };
        let outs = self.outputs();
        let selected = h.selected.now(&outs);
        match fixed_plan(outs, h.span, &selected, desktop, &self.remote_screens) {
            Ok(plan) => {
                if self.plan.as_ref().is_some_and(|old| old.layout == plan.layout && old.outputs == plan.outputs) {
                    return;
                }
                let parts: Vec<String> = plan.layout.outputs.iter().map(|p| format!("{}x{} at {},{}", p.right - p.left, p.bottom - p.top, p.left, p.top)).collect();
                let what = if plan.is_span() { "its picture spans" } else { "each of its screens is on one of" };
                eprintln!("monitors: the remote desktop keeps its own layout; {what} {} monitor(s) here: {}", parts.len(), parts.join("; "));
                self.set_plan(Some(plan));
            }
            Err(why) => {
                if self.plan.is_some() {
                    eprintln!("monitors: {why}; the remote desktop shows in one window");
                    self.set_plan(None);
                    self.one_window_follows();
                } else if !std::mem::replace(&mut self.one_window_said, true) {
                    eprintln!("monitors: {why}; the remote desktop shows in one window");
                }
            }
        }
    }

    /// No layout is in force or asked for: the desktop follows its one window again,
    /// where the settings ask and the connection can.
    fn one_window_follows(&mut self) {
        if self.plan.is_some() || self.layout_asked.waits() {
            return;
        }
        self.settle_resizing();
        if self.dynamic_resolution {
            self.follow_window_size();
        }
    }

    /// The GPU was lost: only it draws the other monitors' windows, and a part of the
    /// desktop in the main one, so several monitors end here, for good.
    pub(super) fn one_window_without_gpu(&mut self) {
        if self.hotplug.take().is_none() {
            return;
        }
        self.layout_asked = Asked::default();
        // Once the picture being drawn just now is done with: this draws, too.
        let _ = self.loop_handle.insert_source(Timer::from_duration(Duration::ZERO), |_, _, app: &mut App| {
            if app.plan.is_some() {
                eprintln!("monitors: without the GPU, the remote desktop shows in one window");
                app.set_plan(None);
            }
            app.one_window_follows();
            TimeoutAction::Drop
        });
    }

    /// Put a layout in force, or none (the main window shows the whole desktop): the
    /// windows follow.
    fn set_plan(&mut self, plan: Option<Plan>) {
        let qh = self.qh();
        match plan {
            Some(plan) => {
                let primary = plan.output(plan.primary).cloned();
                if self.shown_monitor.is_some_and(|id| plan.output(id).is_none()) {
                    self.shown_monitor = None;
                }
                self.plan = Some(plan);
                // The layout fixes each monitor's size.
                self.dynamic_resolution = false;
                if let Some(t) = self.resize_timer.take() {
                    self.loop_handle.remove(t);
                }
                self.host_send_monitor();
                if self.win.as_ref().is_some_and(|w| w.fullscreen) {
                    // New windows for this set of monitors; the main one on the primary.
                    if !self.extras.is_empty() {
                        self.drop_extras(&qh);
                    }
                    if let Some(win) = &self.win {
                        win.window.set_fullscreen(primary.as_ref());
                    }
                }
                self.sync_extras(&qh);
            }
            None => {
                if self.plan.take().is_none() {
                    return;
                }
                self.shown_monitor = None;
                if !self.extras.is_empty() {
                    self.drop_extras(&qh);
                }
                let (dw, dh) = {
                    let d = self.shared.desktop();
                    (d.width, d.height)
                };
                let max = self.screen_max;
                if let Some(win) = self.win.as_mut() {
                    win.view = None;
                    win.damage = vec![Rect { x: 0, y: 0, width: dw as i32, height: dh as i32 }];
                    size_win(win, dw, dh, max);
                }
                self.update_title();
            }
        }
        self.frame_place();
        if let Some(win) = self.win.as_ref().filter(|w| w.configured) {
            win.window.commit();
        }
        self.host_damage_all();
        self.present(&qh);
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
        // One with the keyboard may send no leave.
        if self.shortcuts.focus.as_ref().is_some_and(|f| self.extras.iter().any(|w| w.window.wl_surface() == f)) {
            self.keys_left();
        }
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
        super::debug_window(|| format!("monitor window {i}: configure fullscreen={} state={:?} size={:?} (was {:?}, drawn at {:?})", c.is_fullscreen(), c.state, c.new_size, win.size, win.gl.as_ref().map(|t| t.output_size())));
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
        let held = self.picture_held();
        let Self { extras, shared, gpu, compositor, .. } = self;
        let Some(g) = gpu.as_mut() else { return };
        let Some(win) = extras.get_mut(i) else { return };
        if !win.configured || win.frame_pending || win.size.0 == 0 || win.size.1 == 0 {
            return;
        }
        let turn = turn(held, win.drawn_at.is_some());
        if turn == Turn::Wait {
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
        surface.frame(qh, FrameCallbackData(surface.clone()));
        // Only that part of the window goes to the compositor again.
        t.set_damage(&damage);
        super::debug_window(|| format!("monitor window {i}: draws {}x{} at {},{} as {}x{} (was {:?})", view.width, view.height, view.x, view.y, out.0, out.1, t.output_size()));
        let drawn = if turn == Turn::Blank { g.draw_blank(t, out) } else { g.draw(t, view, out) };
        match drawn {
            Ok(()) => {
                win.frame_pending = true;
                win.drawn_at = Some(std::time::Instant::now());
                if turn == Turn::Blank {
                    win.damage = vec![view];
                }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Chosen monitors keep being the chosen ones when the IDs move.
    #[test]
    fn the_selection_follows_its_monitors() {
        // "A", or "A=model".
        let outs = |names: &[&str]| -> Vec<Known> {
            let known = |(i, n): (usize, &&str)| {
                let (name, model) = n.split_once('=').unwrap_or((n, ""));
                Known { id: i as u32, name: name.into(), model: model.into() }
            };
            names.iter().enumerate().map(known).collect()
        };
        let s = Selected::of(&[3, 1], &outs(&["A", "B", "C", "D"]));
        let now = |s: &Selected, names: &[&str]| s.among(&outs(names));
        assert_eq!(now(&s, &["A", "B", "C", "D"]), [3, 1]);
        assert_eq!(now(&s, &["B", "C", "D"]), [2, 0], "A, not chosen, went: the same two");
        assert_eq!(now(&s, &["A", "B", "C"]), [1], "D went: B alone, not C");
        assert!(now(&s, &["A", "C"]).is_empty());
        assert!(now(&Selected::of(&[], &outs(&["A"])), &["A"]).is_empty());
        // A dock that names its connectors anew: by the monitor's description.
        let s = Selected::of(&[0, 1], &outs(&["A=x", "B=y", "C=z"]));
        assert_eq!(now(&s, &["A=x", "C=z", "E=y"]), [0, 2]);
        // Not where two are alike, nor one monitor twice.
        assert_eq!(now(&s, &["A=x", "E=y", "F=y"]), [0]);
        assert_eq!(now(&s, &["B=x"]), [0]);
        // Without names, by ID.
        assert_eq!(now(&Selected::of(&[0, 2], &outs(&["", "", ""])), &["", ""]), [0]);
    }

    /// Review 2026-12-26 #35: a layout that stays finds its monitors again.
    #[test]
    fn a_layouts_monitors_are_found_again() {
        let known = |id: u32, name: &str, model: &str| Known { id, name: name.into(), model: model.into() };
        let plan = [known(0, "DP-1", "x"), known(1, "DP-2", "x")];
        assert_eq!(found_again(&plan, &plan), [(0, 0), (1, 1)]);
        // One went, and the other has its ID now: it isn't taken for the one that went,
        // though it is of the same kind.
        assert_eq!(found_again(&plan, &[known(0, "DP-2", "x")]), [(1, 0)]);
        // Back in another place, or under another name.
        assert_eq!(found_again(&plan, &[known(0, "DP-2", "x"), known(1, "DP-1", "x")]), [(0, 1), (1, 0)]);
        assert_eq!(found_again(&plan, &[known(0, "DP-7", "x"), known(1, "DP-2", "x")]), [(1, 1), (0, 0)]);
        // Two of a kind under new names: which is which isn't known.
        assert!(found_again(&plan, &[known(0, "DP-7", "x"), known(1, "DP-8", "x")]).is_empty());
        // Without names, by ID.
        assert_eq!(found_again(&[known(0, "", ""), known(1, "", "")], &[known(0, "", "")]), [(0, 0)]);
    }

    fn output(id: u32, x: i32, width: i32, height: i32) -> layout::Output {
        layout::Output {
            id,
            name: format!("OUT-{id}"),
            logical_x: x,
            logical_y: 0,
            logical_width: width,
            logical_height: height,
            pixel_width: width,
            pixel_height: height,
            scale: 1.0,
            physical_width_mm: 500,
            physical_height_mm: 300,
            orientation: layout::Orientation::Landscape,
        }
    }

    fn rect(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect { x, y, width, height }
    }

    fn shown(l: &layout::Layout) -> Vec<(u32, (i32, i32, i32, i32))> {
        l.outputs.iter().map(|p| (p.output_id, l.framebuffer_rect(p.output_id).unwrap())).collect()
    }

    /// Review 2026-12-26 #36: a layout the server never answers doesn't hold up the rest
    /// for good, and is taken if it comes after all.
    #[test]
    fn a_layout_is_waited_for_a_while_and_taken_whenever_it_comes() {
        let plan = || {
            let outs = [output(0, 0, 1920, 1080), output(1, 1920, 1920, 1080)];
            let layout = layout::build(&outs, 0, &layout::Mode::Multimon { selected: Vec::new() }).unwrap();
            Plan { layout, primary: 0, outputs: Vec::new(), known: Vec::new(), fixed: false }
        };
        let mut asked = Asked::default();
        assert!(!asked.waits() && !asked.give_up(), "nothing asked");
        // In time: by its frame or by the server's word, once the size is there.
        for resized in [true, false] {
            asked.ask(plan());
            assert!(asked.waits());
            assert!(asked.arrived((1920, 1080), resized).is_none() && asked.waits());
            assert!(asked.arrived((3840, 1080), resized).is_some_and(|(_, late)| !late));
            assert!(!asked.waits() && !asked.give_up(), "it is there");
        }
        // Late: nothing waits for it, and an answer (to another size) isn't its own.
        asked.ask(plan());
        assert!(asked.give_up() && !asked.waits() && !asked.give_up());
        assert!(asked.arrived((3840, 1080), false).is_none());
        assert!(asked.arrived((3840, 1080), true).is_some_and(|(_, late)| late));
        assert!(asked.arrived((3840, 1080), true).is_none(), "once");
        // Asked again (our monitors changed): waited for as the first time.
        asked.ask(plan());
        asked.give_up();
        asked.ask(plan());
        assert!(asked.waits());
    }

    #[test]
    fn a_fixed_desktops_screens_go_one_to_a_monitor() {
        let outs = [output(0, 0, 1920, 1080), output(1, 1920, 2560, 1440), output(2, 4480, 1280, 1024)];
        // Two screens side by side, told of right to left: in reading order, on our
        // monitors in theirs. The third monitor stays free.
        let screens = [rect(1024, 0, 800, 600), rect(0, 0, 1024, 768)];
        let l = fixed_layout(&outs, 0, false, &[], (1824, 768), &screens).unwrap();
        assert_eq!(shown(&l), [(0, (0, 0, 1024, 768)), (1, (1024, 0, 800, 600))]);
        assert_eq!((l.desktop_left, l.desktop_top, l.desktop_width, l.desktop_height), (0, 0, 1824, 768));
        assert_eq!(l.monitors.iter().map(|m| (m.output_id, m.primary)).collect::<Vec<_>>(), [(0, true), (1, false)]);
        // The monitors picked, in the order picked: the first screen on monitor 2. Our
        // primary isn't among them, so the first picked stands in for it.
        let l = fixed_layout(&outs, 0, false, &[2, 1], (1824, 768), &screens).unwrap();
        assert_eq!(shown(&l), [(2, (0, 0, 1024, 768)), (1, (1024, 0, 800, 600))]);
        assert!(l.monitors.iter().find(|m| m.output_id == 2).unwrap().primary);
        // More screens than monitors: the first ones. Stacked screens: top to bottom.
        let stacked = [rect(0, 600, 800, 600), rect(0, 0, 800, 600), rect(0, 1200, 800, 600)];
        let l = fixed_layout(&outs[..2], 0, false, &[], (800, 1800), &stacked).unwrap();
        assert_eq!(shown(&l), [(0, (0, 0, 800, 600)), (1, (0, 600, 800, 600))]);
    }

    #[test]
    fn nothing_to_spread_is_one_window() {
        let outs = [output(0, 0, 1920, 1080), output(1, 1920, 1920, 1080)];
        let two = [rect(0, 0, 800, 600), rect(800, 0, 800, 600)];
        // One screen, none told of, the same one twice, one that isn't inside the picture.
        assert!(fixed_layout(&outs, 0, false, &[], (800, 600), &[rect(0, 0, 800, 600)]).is_err());
        assert!(fixed_layout(&outs, 0, false, &[], (800, 600), &[]).is_err());
        assert!(fixed_layout(&outs, 0, false, &[], (800, 600), &[two[0], two[0]]).is_err());
        assert!(fixed_layout(&outs, 0, false, &[], (800, 600), &two).is_err());
        // One monitor here, or one picked; a desktop with no size yet.
        assert!(fixed_layout(&outs[..1], 0, false, &[], (1600, 600), &two).is_err());
        assert!(fixed_layout(&outs, 0, false, &[1], (1600, 600), &two).is_err());
        assert!(fixed_layout(&outs, 0, false, &[], (0, 0), &two).is_err());
        assert!(fixed_layout(&outs, 0, true, &[], (0, 600), &[]).is_err());
        assert!(fixed_layout(&outs[..1], 0, true, &[], (800, 600), &[]).is_err());
    }

    #[test]
    fn a_fixed_picture_spans_the_monitors_as_they_lie() {
        // Two monitors of the same size side by side: half of the picture each, whatever
        // screens the desktop tells of. One monitor for the server, so a window shows
        // all of it.
        let outs = [output(0, 0, 1920, 1080), output(1, 1920, 1920, 1080)];
        let l = fixed_layout(&outs, 0, true, &[], (800, 600), &[]).unwrap();
        assert_eq!(shown(&l), [(0, (0, 0, 400, 600)), (1, (400, 0, 400, 600))]);
        assert_eq!(l.monitors.len(), 1);
        assert_eq!((l.monitors[0].left, l.monitors[0].top, l.monitors[0].right, l.monitors[0].bottom), (0, 0, 800, 600));
        // A wider one beside a narrower one: the picture is cut where they meet.
        let outs = [output(0, 0, 3000, 1000), output(1, 3000, 1000, 1000)];
        let l = fixed_layout(&outs, 0, true, &[], (800, 600), &[]).unwrap();
        assert_eq!(shown(&l), [(0, (0, 0, 600, 600)), (1, (600, 0, 200, 600))]);
    }
}
