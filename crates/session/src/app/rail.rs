//! RemoteApp: each remote window the server shows becomes a Wayland window of its own,
//! drawn from the graphics surface the server maps to it (MS-RDPEGFX "map surface to
//! window"). Top-level windows are undecorated xdg toplevels, since remote windows draw
//! their own frames; popups (menus, tooltips, drop-downs) are subsurfaces of a top-level
//! window, placed where they are relative to it on the remote desktop, since Wayland
//! lets no client place a toplevel.
//!
//! The remote desktop's coordinates stay the server's: input on a window goes to its
//! remote position plus the pointer's place in it.

use std::collections::HashMap;
use std::time::Duration;

use freerdp::{RailCommand, RailEvent, RailWindow, Rect};
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
use smithay_client_toolkit::seat::pointer::{CursorIcon, PointerEvent, PointerEventKind, BTN_LEFT};
use smithay_client_toolkit::shell::xdg::window::{Window, WindowConfigure, WindowDecorations};
use smithay_client_toolkit::shell::WaylandSurface;
use wayland_client::protocol::{wl_subsurface::WlSubsurface, wl_surface::WlSurface};
use wayland_client::QueueHandle;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;

use super::App;
use crate::render::Target;

/// Win32 window styles that decide how a window is shown.
const WS_POPUP: u32 = 0x8000_0000;
const WS_CHILD: u32 = 0x4000_0000;
const WS_CAPTION: u32 = 0x00C0_0000;
/// `SW_HIDE`; `SW_MINIMIZE` is 2 (shown, but minimized).
const SW_HIDE: u32 = 0;
const SW_MINIMIZE: u32 = 2;
/// `SC_CLOSE`: the window's close command.
const SC_CLOSE: u16 = 0xF060;

/// What we know of one remote window: its fields merged over every order so far.
#[derive(Default)]
pub(crate) struct Remote {
    owner: u32,
    style: u32,
    show: u32,
    title: String,
    offset: (i32, i32),
    size: (u32, u32),
    /// The smallest and largest size it can be resized to (from the server's MinMax).
    min_max: Option<((u32, u32), (u32, u32))>,
    /// Its Wayland window, while shown.
    local: Option<Local>,
}

impl Remote {
    fn merge(&mut self, w: &RailWindow) {
        if let Some(o) = w.owner {
            self.owner = o;
        }
        if let Some((s, _)) = w.style {
            self.style = s;
        }
        if let Some(s) = w.show {
            self.show = s;
        }
        if let Some(t) = &w.title {
            self.title = crate::prompt::clean(t, false);
        }
        if let Some(o) = w.offset {
            self.offset = o;
        }
        if let Some(s) = w.size {
            self.size = s;
        }
    }

    /// Whether it should be on screen: shown, of some size, not a child control.
    fn visible(&self) -> bool {
        self.show != SW_HIDE && self.show != SW_MINIMIZE && self.size.0 > 0 && self.size.1 > 0 && self.style & WS_CHILD == 0
    }

    /// Whether it has a sizing border (`WS_THICKFRAME`) and isn't maximized.
    fn resizable(&self) -> bool {
        const WS_THICKFRAME: u32 = 0x0004_0000;
        const SW_MAXIMIZE: u32 = 3;
        self.style & WS_THICKFRAME != 0 && self.show != SW_MAXIMIZE
    }

    /// A popup without a caption (menus, tooltips, drop-downs) goes on top of another
    /// window; everything else (main windows, dialogs) is a toplevel.
    fn is_popup(&self) -> bool {
        self.style & WS_POPUP != 0 && self.style & WS_CAPTION != WS_CAPTION
    }
}

/// How a remote window shows locally.
enum Role {
    Toplevel(Window),
    /// A subsurface of the toplevel of remote window `parent`.
    Popup { surface: WlSurface, sub: WlSubsurface, parent: u32 },
}

/// A remote window's Wayland window.
pub(crate) struct Local {
    /// Its EGL surface; dropped before the role's surface.
    gl: Option<Target>,
    viewport: Option<WpViewport>,
    role: Role,
    /// Shown size in logical pixels (the remote size at scale 1).
    size: (u32, u32),
    configured: bool,
    frame_pending: bool,
    /// Its surface changed since it was last drawn.
    dirty: bool,
    /// The compositor is resizing it (the server asked, from the remote frame).
    resize: Option<Resize>,
    /// The corners (right, bottom) the remote picture sits against while its size and
    /// the local one differ: those of the edges the last resize didn't drag.
    anchor: (bool, bool),
    /// A resize was sent to the server, which hasn't answered with a size yet.
    awaiting_size: bool,
}

/// A local resize in progress.
struct Resize {
    /// The edge being dragged (`RAIL_WMSZ_*`, 1 to 8).
    kind: u16,
    /// The compositor has sent a resizing configure.
    started: bool,
}

impl Local {
    fn surface(&self) -> &WlSurface {
        match &self.role {
            Role::Toplevel(w) => w.wl_surface(),
            Role::Popup { surface, .. } => surface,
        }
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        self.gl = None;
        if let Some(v) = self.viewport.take() {
            v.destroy();
        }
        if let Role::Popup { surface, sub, .. } = &self.role {
            sub.destroy();
            surface.destroy();
        }
    }
}

/// How long keyboard focus must stay away from our windows before the server hears.
const DEACTIVATE_AFTER: Duration = Duration::from_millis(100);

/// The xdg edge for a `RAIL_WMSZ_*` resize kind (none for a move or an unknown kind).
fn resize_edge(kind: u16) -> Option<ResizeEdge> {
    Some(match kind {
        1 => ResizeEdge::Left,
        2 => ResizeEdge::Right,
        3 => ResizeEdge::Top,
        4 => ResizeEdge::TopLeft,
        5 => ResizeEdge::TopRight,
        6 => ResizeEdge::Bottom,
        7 => ResizeEdge::BottomLeft,
        8 => ResizeEdge::BottomRight,
        _ => return None,
    })
}

/// Width of the edge band that resizes a window, and how far its corners reach along
/// the edges, in logical pixels.
const EDGE_BAND: f64 = 6.0;
const CORNER_REACH: f64 = 20.0;

/// The resize kind (`RAIL_WMSZ_*`) for a pointer at `pos` on a window of `size`, if it
/// is in the edge band.
fn edge_at(pos: (f64, f64), size: (u32, u32)) -> Option<u16> {
    let (w, h) = (f64::from(size.0), f64::from(size.1));
    let (x, y) = pos;
    let (left, right, top, bottom) = (x < EDGE_BAND, x >= w - EDGE_BAND, y < EDGE_BAND, y >= h - EDGE_BAND);
    if !(left || right || top || bottom) {
        return None;
    }
    // Near a corner along either edge counts as the corner.
    let (l, r) = (x < CORNER_REACH, x >= w - CORNER_REACH);
    let (t, b) = (y < CORNER_REACH, y >= h - CORNER_REACH);
    Some(match () {
        _ if (top && l) || (left && t) => 4,
        _ if (top && r) || (right && t) => 5,
        _ if (bottom && l) || (left && b) => 7,
        _ if (bottom && r) || (right && b) => 8,
        _ if left => 1,
        _ if right => 2,
        _ if top => 3,
        _ => 6,
    })
}

/// Whether resize kind `kind` drags the left edge (left, top-left, bottom-left).
fn drags_left(kind: u16) -> bool {
    matches!(kind, 1 | 4 | 7)
}

/// Whether resize kind `kind` drags the top edge (top, top-left, top-right).
fn drags_top(kind: u16) -> bool {
    (3..=5).contains(&kind)
}

/// The remote rectangle (left, top, right, bottom) of a window at `offset` and `old`
/// size resized to `new` from edge `kind`: the edges not dragged stay where they were.
fn resized_rect(kind: u16, offset: (i32, i32), old: (u32, u32), new: (u32, u32)) -> (i16, i16, i16, i16) {
    let (l, t) = (i64::from(offset.0), i64::from(offset.1));
    let (r, b) = (l + i64::from(old.0), t + i64::from(old.1));
    let (w, h) = (i64::from(new.0), i64::from(new.1));
    let (l, r) = if drags_left(kind) { (r - w, r) } else { (l, l + w) };
    let (t, b) = if drags_top(kind) { (b - h, b) } else { (t, t + h) };
    let c = |v: i64| v.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
    (c(l), c(t), c(r), c(b))
}

/// The session's RemoteApp windows.
#[derive(Default)]
pub(crate) struct Rail {
    windows: HashMap<u32, Remote>,
    /// The remote window whose Wayland window has keyboard focus.
    focused: Option<u32>,
    /// The server's active window, as it last reported it (`None`: none of ours).
    server_active: Option<u32>,
    /// Some window was shown once (the session then ends when the last one goes).
    shown_once: bool,
    /// The window edge band under the pointer: window and resize kind.
    edge: Option<(u32, u16)>,
    /// The remote desktop's extent (left, top, right, bottom), when it covers several
    /// monitors; else it is the desktop's size from 0,0.
    bounds: Option<(i32, i32, i32, i32)>,
}

impl Rail {
    /// The remote desktop's top-left corner in window-order coordinates. Those put the
    /// primary monitor's corner at 0,0, while mouse input counts from the desktop's
    /// corner: input points are window points minus this.
    fn origin(&self) -> (i32, i32) {
        self.bounds.map_or((0, 0), |b| (b.0, b.1))
    }
}

impl App {
    /// The remote desktop's extent (left, top, right, bottom) when it covers several
    /// monitors, for keeping resizes on it.
    pub fn set_remote_app_bounds(&mut self, bounds: (i32, i32, i32, i32)) {
        if let Some(r) = self.rail.as_mut() {
            r.bounds = Some(bounds);
        }
    }

    /// A RemoteApp event: track the window and show, move or hide its Wayland window.
    pub(super) fn rail_event(&mut self, ev: RailEvent, qh: &QueueHandle<Self>) {
        let Some(rail) = self.rail.as_mut() else { return };
        match ev {
            RailEvent::Window { window, .. } => {
                let id = window.id;
                let r = rail.windows.entry(id).or_default();
                r.merge(&window);
                if let (Some(l), Some(_)) = (r.local.as_mut(), window.size) {
                    l.awaiting_size = false;
                }
                self.rail_sync(id, qh);
            }
            RailEvent::WindowDeleted(id) => {
                rail.windows.remove(&id);
                // Its popups go with it.
                let orphans: Vec<u32> = rail
                    .windows
                    .iter()
                    .filter(|(_, r)| matches!(&r.local, Some(Local { role: Role::Popup { parent, .. }, .. }) if *parent == id))
                    .map(|(k, _)| *k)
                    .collect();
                for o in orphans {
                    if let Some(r) = rail.windows.get_mut(&o) {
                        r.local = None;
                    }
                }
                if rail.focused == Some(id) {
                    rail.focused = None;
                }
            }
            RailEvent::Desktop { active: Some(a), .. } => {
                rail.server_active = (a != u32::MAX).then_some(a);
            }
            RailEvent::MinMax { id, min, max } => {
                if let Some(r) = rail.windows.get_mut(&id) {
                    let u = |(w, h): (i16, i16)| (w.max(0) as u32, h.max(0) as u32);
                    r.min_max = Some((u(min), u(max)));
                }
            }
            RailEvent::MoveSize { id, start: true, kind, x, y } => self.rail_local_move(id, kind, (x, y)),
            _ => {}
        }
    }

    /// The user started moving a window from its remote title bar (the server asks the
    /// client to do it, `ALLOWLOCALMOVESIZE`). The compositor moves the Wayland window;
    /// the server is told at once that the move is over with the window where it was,
    /// so its remote position (to which input is mapped) stays put. The button that
    /// started it is released remotely, since the compositor now has the pointer.
    /// A resize from the remote frame is done by the compositor too, and the server hears
    /// the new size when it is over (`rail_configure`).
    fn rail_local_move(&mut self, id: u32, kind: u16, at: (i16, i16)) {
        const RAIL_WMSZ_MOVE: u16 = 9;
        let Some(rail) = self.rail.as_ref() else { return };
        let Some(r) = rail.windows.get(&id) else { return };
        let (offset, size) = (r.offset, r.size);
        if kind == RAIL_WMSZ_MOVE {
            if let (Some(Local { role: Role::Toplevel(w), .. }), Some(seat)) = (&r.local, self.seat_state.seats().next()) {
                w.move_(&seat, self.last_serial);
            }
        }
        let resizing = kind != RAIL_WMSZ_MOVE && self.rail_start_resize(id, kind);
        // For a move, (x, y) is the pointer relative to the window.
        let (px, py) = if kind == RAIL_WMSZ_MOVE { (offset.0 + i32::from(at.0), offset.1 + i32::from(at.1)) } else { (i32::from(at.0), i32::from(at.1)) };
        let (ox, oy) = self.rail.as_ref().map_or((0, 0), Rail::origin);
        self.send(freerdp::InputEvent::MouseButton { button: freerdp::MouseButton::Left, down: false, x: px - ox, y: py - oy });
        if resizing {
            return;
        }
        let c = |v: i64| v.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
        let (l, t) = (i64::from(offset.0), i64::from(offset.1));
        self.rail_send(RailCommand::Move { id, left: c(l), top: c(t), right: c(l + i64::from(size.0)), bottom: c(t + i64::from(size.1)) });
    }

    /// Have the compositor resize window `id` from edge `kind` (`RAIL_WMSZ_*`), within
    /// the remote window's limits and the remote desktop (Windows draws nothing past
    /// its edge, and a border out there can't be grabbed). The server hears the new size
    /// when it is over. False if it can't be resized.
    fn rail_start_resize(&mut self, id: u32, kind: u16) -> bool {
        let Some(edge) = resize_edge(kind) else { return false };
        let bounds = self.rail.as_ref().and_then(|r| r.bounds).unwrap_or_else(|| {
            let d = self.shared.desktop();
            (0, 0, d.width as i32, d.height as i32)
        });
        let seat = self.seat_state.seats().next();
        let serial = self.last_serial;
        let Some(r) = self.rail.as_mut().and_then(|rail| rail.windows.get_mut(&id)) else { return false };
        let (offset, size) = (r.offset, r.size);
        let (min, max) = r.min_max.unwrap_or(((1, 1), (u32::MAX, u32::MAX)));
        let Some(l @ Local { role: Role::Toplevel(_), .. }) = r.local.as_mut() else { return false };
        let Role::Toplevel(w) = &l.role else { return false };
        let Some(seat) = seat else { return false };
        // How far each dragged edge can go: to the desktop's edge, the other edge staying.
        let room = |start: i32, len: u32, (lo, hi): (i32, i32), from_start: bool| -> u32 {
            let end = i64::from(start) + i64::from(len);
            let r = if from_start { end - i64::from(lo) } else { i64::from(hi) - i64::from(start) };
            r.clamp(1, i64::from(u32::MAX)) as u32
        };
        let horizontal = !matches!(kind, 3 | 6);
        let vertical = !matches!(kind, 1 | 2);
        let max_w = if horizontal { room(offset.0, size.0, (bounds.0, bounds.2), drags_left(kind)).min(max.0) } else { size.0 };
        let max_h = if vertical { room(offset.1, size.1, (bounds.1, bounds.3), drags_top(kind)).min(max.1) } else { size.1 };
        let (max_w, max_h) = (max_w.max(1), max_h.max(1));
        w.set_min_size(Some((min.0.clamp(1, max_w), min.1.clamp(1, max_h))));
        w.set_max_size(Some((max_w, max_h)));
        w.commit();
        w.resize(&seat, serial, edge);
        l.resize = Some(Resize { kind, started: false });
        l.anchor = (drags_left(kind), drags_top(kind));
        true
    }

    /// Pointer events on a RemoteApp window's edge: a band wider than the remote frame's
    /// own border shows a resize cursor and starts a resize on a left click. True if the
    /// event was used here.
    pub(super) fn rail_pointer(&mut self, e: &PointerEvent) -> bool {
        let Some(rail) = self.rail.as_mut() else { return false };
        let hit = rail.windows.iter().find_map(|(&id, r)| match &r.local {
            Some(l @ Local { role: Role::Toplevel(_), .. }) if l.surface() == &e.surface => Some((id, r.resizable(), l.size, l.resize.is_some())),
            _ => None,
        });
        let kind = match (&e.kind, hit) {
            (PointerEventKind::Leave { .. }, _) | (_, None) => None,
            (_, Some((_, resizable, size, busy))) => (resizable && !busy).then(|| edge_at(e.position, size)).flatten(),
        };
        let id = hit.map(|h| h.0);
        let was = rail.edge.take();
        rail.edge = kind.zip(id).map(|(k, id)| (id, k));
        if rail.edge != was {
            let qh = self.qh();
            self.apply_cursor(&qh);
        }
        let Some((id, kind)) = self.rail.as_ref().and_then(|r| r.edge) else { return false };
        match e.kind {
            PointerEventKind::Press { button: BTN_LEFT, serial, .. } => {
                self.last_serial = serial;
                self.rail_press(&e.surface);
                if let Some(rail) = self.rail.as_mut() {
                    rail.edge = None;
                }
                self.rail_start_resize(id, kind);
                true
            }
            PointerEventKind::Motion { .. } => true,
            _ => false,
        }
    }

    /// The resize cursor to show instead of the server's, over a window's edge band.
    pub(super) fn rail_edge_cursor(&self) -> Option<CursorIcon> {
        let (_, kind) = self.rail.as_ref()?.edge?;
        Some(match kind {
            1 => CursorIcon::WResize,
            2 => CursorIcon::EResize,
            3 => CursorIcon::NResize,
            4 => CursorIcon::NwResize,
            5 => CursorIcon::NeResize,
            6 => CursorIcon::SResize,
            7 => CursorIcon::SwResize,
            _ => CursorIcon::SeResize,
        })
    }

    /// A button press on `surface`: if it is a RemoteApp window, make it the server's
    /// active window first, so the click lands on it and not on a remote window that
    /// overlaps it there (positions on the remote desktop don't follow local ones).
    pub(super) fn rail_press(&mut self, surface: &WlSurface) {
        let Some(rail) = self.rail.as_mut() else { return };
        // A popup's toplevel stays active (activating the popup would close a menu).
        let id = rail.windows.iter().find(|(_, r)| matches!(&r.local, Some(l) if l.surface() == surface && matches!(l.role, Role::Toplevel(_)))).map(|(k, _)| *k);
        let Some(id) = id else { return };
        // Compared with what the server last said, not with what we asked: it may not
        // have followed, or moved on since.
        if rail.server_active == Some(id) {
            return;
        }
        rail.server_active = Some(id);
        self.rail_send(RailCommand::Activate { id, active: true });
    }

    /// Send a RemoteApp command (logged with `--debug=rail`).
    fn rail_send(&self, c: RailCommand) {
        if crate::flags::debug("rail") {
            eprintln!("rail: sending {c:?}");
        }
        if let Some(s) = &self.session {
            s.rail(c);
        }
    }

    /// Bring window `id`'s Wayland window in line with its remote state.
    fn rail_sync(&mut self, id: u32, qh: &QueueHandle<Self>) {
        {
            let Self { rail, compositor, xdg_shell, subcompositor, viewporter, title: app_title, .. } = self;
            let Some(rail) = rail.as_mut() else { return };
            let Some(r) = rail.windows.get(&id) else { return };
            let (visible, is_popup, size, offset, owner) = (r.visible(), r.is_popup(), r.size, r.offset, r.owner);
            let title = if r.title.is_empty() { app_title.clone() } else { r.title.clone() };
            let current = r.local.as_ref().map(|l| match &l.role {
                Role::Popup { parent, .. } => Some(*parent),
                Role::Toplevel(_) => None,
            });
            // The toplevel a popup goes on: its owner's, else the focused window's, else
            // any toplevel; with its remote position and surface.
            let top = |k: u32| -> Option<(u32, (i32, i32), WlSurface)> {
                let w = rail.windows.get(&k)?;
                match &w.local {
                    Some(l @ Local { role: Role::Toplevel(_), .. }) if k != id => Some((k, w.offset, l.surface().clone())),
                    _ => None,
                }
            };
            let any_top = rail.windows.keys().copied().find_map(top);
            let parent = top(owner).or_else(|| rail.focused.and_then(top)).or(any_top);
            let popup = is_popup && parent.is_some() && subcompositor.is_some();
            let entry = rail.windows.get_mut(&id).expect("present");
            if !visible || current.is_some_and(|p| p.is_some() != popup) {
                // Hidden, or changed kind (a popup becoming a dialog): starts over.
                entry.local = None;
                if !visible {
                    return;
                }
            }
            match entry.local.as_mut() {
                None => {
                    let role = match (popup, parent, subcompositor.as_ref()) {
                        (true, Some((p, poff, parent_surface)), Some(sc)) => {
                            let (sub, surface) = sc.create_subsurface(parent_surface, qh);
                            sub.set_desync();
                            sub.set_position(offset.0 - poff.0, offset.1 - poff.1);
                            Role::Popup { surface, sub, parent: p }
                        }
                        _ => {
                            let surface = compositor.create_surface(qh);
                            let window = xdg_shell.create_window(surface, WindowDecorations::RequestClient, qh);
                            window.set_title(title);
                            window.set_app_id("io.github.hlalumiere.rustytsc");
                            // Remote windows resize themselves (from their own frames),
                            // so the compositor keeps them at the server's size.
                            window.set_min_size(Some(size));
                            window.set_max_size(Some(size));
                            window.commit();
                            Role::Toplevel(window)
                        }
                    };
                    // Sized by a viewport when there is one, so the EGL surface stays in
                    // device pixels.
                    let viewport = viewporter.as_ref().and_then(|v| v.get().ok()).map(|vp| {
                        let surface = match &role {
                            Role::Toplevel(w) => w.wl_surface(),
                            Role::Popup { surface, .. } => surface,
                        };
                        let v = vp.get_viewport(surface, qh, ());
                        v.set_destination(size.0 as i32, size.1 as i32);
                        v
                    });
                    let configured = matches!(role, Role::Popup { .. });
                    entry.local = Some(Local { gl: None, viewport, role, size, configured, frame_pending: false, dirty: true, resize: None, anchor: (false, false), awaiting_size: false });
                    rail.shown_once = true;
                }
                // The local size leads while the compositor resizes it.
                Some(l) if l.resize.is_some() || l.awaiting_size => {}
                Some(l) => {
                    if let Role::Toplevel(w) = &l.role {
                        w.set_title(title);
                        if l.size != size {
                            w.set_min_size(Some(size));
                            w.set_max_size(Some(size));
                            w.commit();
                        }
                    }
                    if l.size != size {
                        l.size = size;
                        l.dirty = true;
                        if let Some(v) = &l.viewport {
                            v.set_destination(size.0 as i32, size.1 as i32);
                        }
                    }
                    if let (Role::Popup { sub, .. }, Some(Some(p))) = (&l.role, current) {
                        // Placed again relative to its parent (applies with the parent's
                        // next commit).
                        if let Some(poff) = parent.as_ref().filter(|(k, ..)| *k == p).map(|(_, o, _)| *o) {
                            sub.set_position(offset.0 - poff.0, offset.1 - poff.1);
                        }
                    }
                }
            }
        }
        self.rail_present(qh);
    }

    /// Mark the windows shown by these surfaces' remote windows as changed (after a
    /// graphics frame), then draw.
    pub(super) fn rail_frame_drawn(&mut self, qh: &QueueHandle<Self>) {
        if let Some(rail) = self.rail.as_mut() {
            for r in rail.windows.values_mut() {
                if let Some(l) = r.local.as_mut() {
                    l.dirty = true;
                }
            }
        }
        self.rail_present(qh);
    }

    /// Draw every shown window that changed and isn't waiting for a frame callback.
    pub(super) fn rail_present(&mut self, qh: &QueueHandle<Self>) {
        let Self { rail, gpu, .. } = self;
        let (Some(rail), Some(g)) = (rail.as_mut(), gpu.as_mut()) else { return };
        let mut drew = false;
        for (id, r) in rail.windows.iter_mut() {
            let Some(l) = r.local.as_mut() else { continue };
            // Nothing to draw before the server maps a surface to it; a frame callback
            // asked for then would never come.
            if !l.configured || l.frame_pending || !l.dirty || !g.has_window(u64::from(*id)) {
                continue;
            }
            let out = (l.size.0.max(1), l.size.1.max(1));
            if l.gl.is_none() {
                match g.target(l.surface(), out.0, out.1) {
                    Ok(t) => l.gl = Some(t),
                    Err(e) => {
                        eprintln!("remoteapp: EGL surface failed ({e})");
                        l.configured = false;
                        continue;
                    }
                }
            }
            let surface = l.surface().clone();
            let Some(t) = l.gl.as_mut() else { continue };
            surface.frame(qh, surface.clone());
            // While the compositor resizes it, and until the server has the new size, the
            // remote picture is shown unscaled against the edges not dragged.
            let drawn = if l.resize.is_some() || r.size != l.size {
                g.draw_window_unscaled(t, u64::from(*id), out, l.anchor)
            } else {
                g.draw_window(t, u64::from(*id), Rect { x: 0, y: 0, width: out.0 as i32, height: out.1 as i32 }, out)
            };
            match drawn {
                Ok(()) => {
                    l.frame_pending = true;
                    l.dirty = false;
                    drew = true;
                }
                Err(e) => eprintln!("remoteapp: {e}"),
            }
        }
        if drew && !self.pending_acks.is_empty() {
            self.flush_acks();
        }
    }

    /// A frame callback for one of our windows, or the first configure of a toplevel.
    /// True if `surface` is a RemoteApp window.
    pub(super) fn rail_frame_done(&mut self, surface: &WlSurface) -> bool {
        let Some(rail) = self.rail.as_mut() else { return false };
        for r in rail.windows.values_mut() {
            if let Some(l) = r.local.as_mut().filter(|l| l.surface() == surface) {
                l.frame_pending = false;
                return true;
            }
        }
        false
    }

    /// A toplevel was configured: it can be drawn now, at the compositor's size while it
    /// resizes it. True if it is a RemoteApp window.
    pub(super) fn rail_configure(&mut self, window: &Window, c: &WindowConfigure, qh: &QueueHandle<Self>) -> bool {
        let Some(rail) = self.rail.as_mut() else { return false };
        let found = rail.windows.iter_mut().find(|(_, r)| matches!(&r.local, Some(Local { role: Role::Toplevel(w), .. }) if w == window));
        let Some((&id, r)) = found else { return false };
        let Some(l) = r.local.as_mut() else { return false };
        l.configured = true;
        l.frame_pending = false;
        l.dirty = true;
        let mut done = None;
        if let Some(rs) = l.resize.as_mut() {
            if let (Some(w), Some(h)) = c.new_size {
                let size = (w.get(), h.get());
                if size != l.size {
                    l.size = size;
                    if let Some(v) = &l.viewport {
                        v.set_destination(size.0 as i32, size.1 as i32);
                    }
                }
            }
            if c.is_resizing() {
                rs.started = true;
            } else if rs.started {
                done = Some(rs.kind);
            }
        }
        if let Some(kind) = done {
            l.resize = None;
            l.awaiting_size = l.size != r.size;
            // Held at this size again; the server's answer may still change it.
            if let Role::Toplevel(w) = &l.role {
                w.set_min_size(Some(l.size));
                w.set_max_size(Some(l.size));
                w.commit();
            }
            let rect = resized_rect(kind, r.offset, r.size, l.size);
            self.rail_send(RailCommand::Move { id, left: rect.0, top: rect.1, right: rect.2, bottom: rect.3 });
        }
        self.rail_present(qh);
        true
    }

    /// The user closed a toplevel: ask the remote window to close, as its own close
    /// button would. True if it is a RemoteApp window.
    pub(super) fn rail_close(&mut self, window: &Window) -> bool {
        let Some(rail) = self.rail.as_ref() else { return false };
        let id = rail.windows.iter().find(|(_, r)| matches!(&r.local, Some(Local { role: Role::Toplevel(w), .. }) if w == window)).map(|(k, _)| *k);
        let Some(id) = id else { return false };
        self.rail_send(RailCommand::SysCommand { id, command: SC_CLOSE });
        true
    }

    /// The remote desktop point under the pointer at `pos` on `surface`, if it is a
    /// RemoteApp window.
    pub(super) fn rail_point(&self, surface: &WlSurface, pos: (f64, f64)) -> Option<(i32, i32)> {
        let rail = self.rail.as_ref()?;
        let r = rail.windows.values().find(|r| r.local.as_ref().is_some_and(|l| l.surface() == surface))?;
        let l = r.local.as_ref()?;
        // Shown unscaled while the sizes differ (a resize not yet applied remotely).
        let dx = if l.anchor.0 { r.size.0 as f64 - l.size.0 as f64 } else { 0.0 };
        let dy = if l.anchor.1 { r.size.1 as f64 - l.size.1 as f64 } else { 0.0 };
        let (ox, oy) = rail.origin();
        Some((r.offset.0 + (pos.0 + dx).floor() as i32 - ox, r.offset.1 + (pos.1 + dy).floor() as i32 - oy))
    }

    /// Keyboard focus moved to `surface` (`None`: away from us): tell the server which
    /// window is active, as mstsc does.
    pub(super) fn rail_focus(&mut self, surface: Option<&WlSurface>) {
        let Some(rail) = self.rail.as_mut() else { return };
        let id = surface.and_then(|s| {
            rail.windows.iter().find(|(_, r)| matches!(&r.local, Some(l) if l.surface() == s && matches!(l.role, Role::Toplevel(_)))).map(|(k, _)| *k)
        });
        if id == rail.focused {
            return;
        }
        let old = std::mem::replace(&mut rail.focused, id);
        match (old, id) {
            (_, Some(n)) => {
                rail.server_active = Some(n);
                self.rail_send(RailCommand::Activate { id: n, active: true });
            }
            // Focus left: the server is told a moment later, and only if it didn't come
            // to another of our windows meanwhile (Wayland sends leave before enter). A
            // deactivate just before an activate leaves the server with no active window.
            (Some(o), None) => {
                let timer = Timer::from_duration(DEACTIVATE_AFTER);
                let _ = self.loop_handle.insert_source(timer, move |_, _, app: &mut App| {
                    if app.rail.as_ref().is_some_and(|r| r.focused.is_none()) {
                        app.rail_send(RailCommand::Activate { id: o, active: false });
                    }
                    TimeoutAction::Drop
                });
            }
            (None, None) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resizing_keeps_the_edges_not_dragged() {
        // Bottom-right: the top-left corner stays.
        assert_eq!(resized_rect(8, (10, 20), (100, 50), (150, 80)), (10, 20, 160, 100));
        // Top-left: the bottom-right corner stays.
        assert_eq!(resized_rect(4, (10, 20), (100, 50), (150, 80)), (-40, -10, 110, 70));
        // Left only: top stays, height follows the new size.
        assert_eq!(resized_rect(1, (10, 20), (100, 50), (60, 50)), (50, 20, 110, 70));
        assert!(resize_edge(9).is_none());
    }

    #[test]
    fn edge_band_finds_sides_and_corners() {
        let size = (400, 300);
        assert_eq!(edge_at((200.0, 150.0), size), None);
        assert_eq!(edge_at((2.0, 150.0), size), Some(1));
        assert_eq!(edge_at((398.0, 150.0), size), Some(2));
        assert_eq!(edge_at((200.0, 1.0), size), Some(3));
        assert_eq!(edge_at((200.0, 299.0), size), Some(6));
        // Corners reach along both edges.
        assert_eq!(edge_at((15.0, 2.0), size), Some(4));
        assert_eq!(edge_at((399.0, 285.0), size), Some(8));
        assert_eq!(edge_at((2.0, 290.0), size), Some(7));
        assert_eq!(edge_at((390.0, 3.0), size), Some(5));
    }
}
