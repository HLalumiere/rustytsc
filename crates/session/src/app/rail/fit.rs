//! RemoteApp's menus kept on the screen, and the pointer leaving the program's windows:
//! two things Windows can't know. It has each window at the corner of its monitor
//! (`Rail::place`), wherever it is here, and hears of the pointer only while it is over one
//! of the windows.
//!
//! A menu near the bottom of a window that is low on the screen would run past the screen's
//! edge, or under the desktop's bars. Wayland tells no client where its windows are, but a
//! compositor keeps an `xdg_popup` on the screen, and says where that put it before
//! anything is drawn in it. So one that is never drawn asks, and the menu's subsurface goes
//! where the answer says. What is drawn, and how, stays as it is: menus as `xdg_popup`s
//! themselves would need a grab the server's own menus don't fit.
//!
//! Only the place here changes: the server still has the menu where it put it, and is told
//! the points of it there ([`Rail::bend`]).

use std::time::{Duration, Instant};

use smithay_client_toolkit::compositor::CompositorState;
use smithay_client_toolkit::error::GlobalError;
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::protocols::xdg::shell::client::xdg_positioner::{Anchor, ConstraintAdjustment, Gravity};
use smithay_client_toolkit::shell::xdg::popup::{Popup, PopupConfigure, PopupHandler};
use smithay_client_toolkit::shell::xdg::window::Window;
use smithay_client_toolkit::shell::xdg::{XdgPositioner, XdgShell, XdgSurface};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Proxy, QueueHandle};

use super::{offset_to_local, to_local, App, Edges, Local, Rail, Role, SW_MINIMIZE};

/// How long the pointer must be away from all our windows before the server hears: it goes
/// from a window to its menu by a leave and an enter.
const LEFT_AFTER: Duration = Duration::from_millis(100);
/// The longest a menu waits, before it shows, for the compositor to say where it fits. Past
/// that it shows where Windows has it, and moves if the answer still comes.
const FIT_WAIT: Duration = Duration::from_millis(100);
/// `WS_EX_TRANSPARENT`: the pointer goes through the window (tooltips).
const WS_EX_TRANSPARENT: u32 = 0x0000_0020;

/// A popup's place and size in its window, in logical pixels.
type Place = ((i32, i32), (u32, u32));

/// Where a popup shows here, against where Windows has it.
#[derive(Default)]
pub(super) struct Fit {
    /// How far from its place in the window it shows (logical pixels).
    shift: (i32, i32),
    /// The place last asked about, and what was asked for it.
    asked: Option<Place>,
    wish: Option<Wish>,
    /// Its size then (remote pixels), with what is cut off it.
    asked_size: (u32, u32),
    /// The question the compositor hasn't answered yet.
    asking: Option<Asking>,
}

/// The mouse buttons went down, and one still is.
#[derive(Clone, Copy)]
pub(super) struct Pressed {
    at: Instant,
    /// The window it was in.
    id: u32,
    /// How far from the pointer the server was told of it (remote pixels).
    by: (i32, i32),
}

/// A popup on the screen.
#[derive(Clone, Copy)]
struct Shown {
    /// Its place as Windows has it, and how far from there it shows.
    place: Place,
    shift: (i32, i32),
    since: Instant,
    /// The pointer doesn't go through it.
    solid: bool,
}

/// A popup's place asked about.
struct Asking {
    /// Never drawn, so never shown.
    popup: Popup,
    at: (i32, i32),
    since: Instant,
}

impl Fit {
    /// Where a popup of this fit goes, for a place in its window.
    pub(super) fn shifted(&self, at: (i32, i32)) -> (i32, i32) {
        (at.0 + self.shift.0, at.1 + self.shift.1)
    }

    /// Whether a popup that hasn't shown yet still waits for the answer.
    pub(super) fn waits(&self) -> bool {
        self.asking.as_ref().is_some_and(|a| a.since.elapsed() < FIT_WAIT)
    }
}

impl Local {
    /// A popup's toplevel, and its place in it as Windows has it.
    fn popup_place(&self, scale: f64) -> Option<(u32, Place)> {
        let Role::Popup { parent, .. } = &self.role else { return None };
        let (l, t, r, b) = self.crop;
        let size = (self.size.0.saturating_sub(l + r).max(1), self.size.1.saturating_sub(t + b).max(1));
        Some((*parent, (self.position?.0, to_local(size, scale))))
    }
}

/// What to ask of the compositor for a popup.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Wish {
    /// The place it should have, if it fits there.
    at: (i32, i32),
    /// Where its right edge goes instead, if it doesn't fit to the right, and its bottom
    /// edge, if it doesn't fit below. Without one (or if it doesn't fit there either) it is
    /// moved as far as it must be.
    right: Option<i32>,
    bottom: Option<i32>,
}

/// What to ask for a popup at `at` (x, y, width, height as a [`Place`]), with the pointer at
/// `pointer` and the window's other popups `open`, top first, each with its shift. All but
/// the shifts are places as Windows has them.
///
/// As Windows does at the edge of its own screen: a submenu goes to the other side of its
/// menu, and what opened at the pointer (a context menu, a tooltip) to the other side of the
/// pointer. Only moved, it could come to lie under the pointer: a tooltip there goes away
/// and comes back without end, and a submenu takes the pointer from the item it is of.
fn wish((at, size): Place, pointer: Option<(i32, i32)>, open: &[(Place, (i32, i32))]) -> Wish {
    /// How far a submenu may lie over its menu, and how far from it.
    const OVER: i32 = 24;
    const GAP: i32 = 8;
    /// How far from the pointer a popup it opened may be, to either side, and below
    /// (Office's tooltips are below the ribbon, whatever the pointer is on in it).
    const NEAR: i32 = 64;
    const BELOW: i32 = 200;
    let me = edges((at, size));
    // Its menu, if it is a submenu, and whether it goes to that one's right.
    let menu = open.iter().find_map(|&(place, shift)| {
        let o = edges(place);
        let level = o.1 < me.3 && me.1 < o.3;
        let right = (o.2 - OVER..=o.2 + GAP).contains(&me.0);
        let left = (o.0 - GAP..=o.0 + OVER).contains(&me.2);
        (level && (right || left)).then_some((o, shift, right))
    });
    // It goes along with the menu it is of, or that the pointer is on.
    let under = |p: (i32, i32)| open.iter().find(|(place, _)| holds(edges(*place), p)).map(|&(_, shift)| shift);
    let by = menu.map(|m| m.1).or_else(|| pointer.and_then(under)).unwrap_or_default();
    let (mut right, mut bottom) = (None, None);
    if let Some((o, _, to_right)) = menu {
        // Over the menu as much on that side as on this one.
        right = to_right.then_some(o.0 + (o.2 - me.0));
    } else if let Some(p) = pointer {
        // As far from the pointer on that side as on this one.
        let (dx, dy) = (me.0 - p.0, me.1 - p.1);
        if (0..=BELOW).contains(&dy) && (me.0 - NEAR..=me.2 + NEAR).contains(&p.0) {
            bottom = Some(p.1 - dy);
        }
        // Beside the pointer, not below it.
        if (0..=NEAR).contains(&dx) && (me.1 - 4..=me.3).contains(&p.1) {
            right = Some(p.0 - dx);
        }
    }
    Wish { at: (at.0 + by.0, at.1 + by.1), right: right.map(|v| v + by.0), bottom: bottom.map(|v| v + by.1) }
}

impl Wish {
    /// The rectangle (x, y, width, height) a positioner anchors the popup to: it goes at its
    /// bottom right corner, and turned over, at its left and top edges. (At least a pixel
    /// each way: compositors refuse an empty one.)
    fn anchor(&self) -> (i32, i32, i32, i32) {
        let x = self.right.unwrap_or(i32::MAX).min(self.at.0 - 1);
        let y = self.bottom.unwrap_or(i32::MAX).min(self.at.1 - 1);
        (x, y, self.at.0 - x, self.at.1 - y)
    }

    /// What the compositor may do for it to fit.
    fn adjustment(&self) -> ConstraintAdjustment {
        let mut a = ConstraintAdjustment::SlideX | ConstraintAdjustment::SlideY;
        a.set(ConstraintAdjustment::FlipX, self.right.is_some());
        a.set(ConstraintAdjustment::FlipY, self.bottom.is_some());
        a
    }
}

/// A place as a rectangle.
fn edges(((x, y), (w, h)): Place) -> Edges {
    (x, y, x + w as i32, y + h as i32)
}

/// The rectangle `e` grown by `by` on every side.
pub(super) fn grown(e: Edges, by: i32) -> Edges {
    (e.0 - by, e.1 - by, e.2 + by, e.3 + by)
}

/// Whether the rectangle `e` has the point `p` in it.
pub(super) fn holds(e: Edges, p: (i32, i32)) -> bool {
    (e.0..e.2).contains(&p.0) && (e.1..e.3).contains(&p.1)
}

/// The point of `areas` that none of `taken` covers nearest to `from`, or farthest from it.
/// `None` where they cover everything.
fn free_point(areas: &[Edges], taken: &[Edges], from: (i32, i32), nearest: bool) -> Option<(i32, i32)> {
    /// Every point beside a rectangle's edges is tried, for this many of them at most.
    const TRIED: usize = 32;
    let far = |p: (i32, i32)| {
        let (dx, dy) = (i64::from(p.0) - i64::from(from.0), i64::from(p.1) - i64::from(from.1));
        dx * dx + dy * dy
    };
    let tried = &taken[..taken.len().min(TRIED)];
    areas
        .iter()
        .flat_map(|&a| {
            let xs = [a.0, a.2 - 1, from.0].into_iter().chain(tried.iter().flat_map(|t| [t.0 - 1, t.2])).filter(move |x| (a.0..a.2).contains(x));
            let ys = move || [a.1, a.3 - 1, from.1].into_iter().chain(tried.iter().flat_map(|t| [t.1 - 1, t.3])).filter(move |y| (a.1..a.3).contains(y));
            xs.flat_map(move |x| ys().map(move |y| (x, y)))
        })
        .filter(|&p| !taken.iter().any(|&t| holds(t, p)))
        .min_by_key(|&p| if nearest { far(p) } else { -far(p) })
}

/// Where the pointer is for the server once it is off all the program's `windows` here: the
/// point of the remote `monitors` farthest from `from` that none of them covers.
fn clear_point(monitors: &[Edges], windows: &[Edges], from: (i32, i32)) -> Option<(i32, i32)> {
    /// Windows' invisible resize borders, about: they aren't in a window's rectangle.
    const BORDERS: i32 = 16;
    // Off the borders too, if there is such a place.
    [BORDERS, 0].into_iter().find_map(|by| {
        let taken: Vec<Edges> = windows.iter().map(|&w| grown(w, by)).collect();
        free_point(monitors, &taken, from, false)
    })
}

/// How far from the point `p` of a window of `size` the server is to have the pointer, with
/// the window's `popups` on it, top first (logical pixels):
/// - on a popup, as far as that one is from its place;
/// - on the window itself, where the server has a popup that shows elsewhere here: at the
///   nearest point none covers. A click beside a menu closes it, and must not be one in it.
fn bend(p: (i32, i32), size: (u32, u32), popups: &[Shown]) -> (i32, i32) {
    /// What a place may be off by, from a cut to whole logical pixels.
    const ROUNDED: i32 = 2;
    if let Some(shift) = shift_at(p, popups) {
        return (-shift.0, -shift.1);
    }
    let taken: Vec<Edges> = popups.iter().map(|s| grown(edges(s.place), ROUNDED)).collect();
    if !popups.iter().zip(&taken).any(|(s, &t)| s.shift != (0, 0) && holds(t, p)) {
        return (0, 0);
    }
    free_point(&[edges(((0, 0), size))], &taken, p, true).map_or((0, 0), |to| (to.0 - p.0, to.1 - p.1))
}

/// How far from its place the popup that shows at `p` is, if one does.
fn shift_at(p: (i32, i32), popups: &[Shown]) -> Option<(i32, i32)> {
    popups.iter().find(|s| holds(edges(((s.place.0 .0 + s.shift.0, s.place.0 .1 + s.shift.1), s.place.1)), p)).map(|s| s.shift)
}

impl Rail {
    /// The popups shown on toplevel `parent` but for `but`, top first.
    fn popups_on(&self, parent: u32, but: Option<u32>) -> Vec<Shown> {
        let scale = self.scale_of(parent);
        let on = |id: u32| {
            let r = self.windows.get(&id)?;
            let l = r.local.as_ref().filter(|l| l.mapped)?;
            let (p, place) = l.popup_place(scale)?;
            (p == parent && Some(id) != but).then_some(Shown { place, shift: l.fit.shift, since: l.opened_at, solid: r.ex_style & WS_EX_TRANSPARENT == 0 })
        };
        self.draw_order().into_iter().rev().filter_map(on).collect()
    }

    /// How far (remote pixels) the pointer is to be, for the server, from the point of window
    /// `id` it is at, `pos`: menus may show away from where the server has them. `pressed`:
    /// since a button went down, all its motion comes through the window it went down in.
    pub(super) fn bend(&self, id: u32, pos: (f64, f64), pressed: Option<Pressed>) -> (i32, i32) {
        // Mostly there is nothing to it.
        if pressed.is_none_or(|p| p.by == (0, 0)) && !self.windows.values().any(|r| r.local.as_ref().is_some_and(|l| l.fit.shift != (0, 0))) {
            return (0, 0);
        }
        let Some(l) = self.windows.get(&id).and_then(|r| r.local.as_ref()) else { return (0, 0) };
        let scale = self.scale_of(id);
        let far = |by: (i32, i32)| ((f64::from(by.0) * scale).round() as i32, (f64::from(by.1) * scale).round() as i32);
        let p = (pos.0.floor() as i32, pos.1.floor() as i32);
        let solid = |parent: u32, but: Option<u32>| self.popups_on(parent, but).into_iter().filter(|s| s.solid);
        match (l.popup_place(scale), pressed) {
            (None, None) => far(bend(p, to_local(l.size, scale), &solid(id, None).collect::<Vec<_>>())),
            // In a menu the press opened: that one's point. Else as the press was: a
            // selection or a slider dragged over some toolbar mustn't jump. Nor must one
            // dragged out of a menu, which KDE gives us through the window under it: as in
            // the menu, for as long as that shows.
            (None, Some(press)) => {
                let since: Vec<Shown> = solid(id, None).filter(|s| s.since >= press.at).collect();
                let menu = self.windows.get(&press.id).and_then(|r| r.local.as_ref()).filter(|l| l.mapped && l.popup_place(scale).is_some());
                shift_at(p, &since).or(menu.map(|l| l.fit.shift)).map_or(press.by, |shift| far((-shift.0, -shift.1)))
            }
            // Dragged out of a menu into its submenu, say, which may be off by another way.
            (Some((parent, (at, size))), Some(_)) if !holds(edges(((0, 0), size)), p) => {
                let here = l.fit.shifted((at.0 + p.0, at.1 + p.1));
                shift_at(here, &solid(parent, Some(id)).collect::<Vec<_>>()).map_or((0, 0), |to| far((l.fit.shift.0 - to.0, l.fit.shift.1 - to.1)))
            }
            (Some(_), _) => (0, 0),
        }
    }

    /// Window `id` is about to go. A question asked for one of its popups goes first: GNOME
    /// ends the connection over an `xdg_popup` that is still there when its window isn't.
    pub(super) fn drop_questions(&mut self, id: u32) {
        for l in self.windows.values_mut().filter_map(|r| r.local.as_mut()) {
            if matches!(l.role, Role::Popup { parent, .. } if parent == id) {
                l.fit.asking = None;
            }
        }
    }
}

impl App {
    /// Popup `id` was placed: ask the compositor where it fits on the screen, if that wasn't
    /// asked for this place and size.
    pub(super) fn rail_fit(&mut self, id: u32, qh: &QueueHandle<Self>) {
        // Its compositor (Weston) doesn't look at the screen's edges for an `xdg_popup`
        // either: the answer would be the place asked for, and menus only later.
        if super::super::caps::is_wslg() {
            return;
        }
        let pressed = !self.buttons_down.is_empty();
        let pointer = self.pointer_serial.is_some().then_some(self.pointer_at);
        let Self { rail, xdg_shell, compositor, loop_handle, .. } = self;
        let Some(rail) = rail.as_mut() else { return };
        let scale = rail.scale_of(id);
        let Some(l) = rail.windows.get(&id).and_then(|r| r.local.as_ref()) else { return };
        let Some((parent, place)) = l.popup_place(scale) else { return };
        if l.fit.asked == Some(place) {
            return;
        }
        // Dragged, by the server's own move loop, which follows the pointer's place in it:
        // moved under the pointer here, it would run away from it.
        if pressed && l.fit.asked.is_some() && l.fit.asked_size == l.size {
            return;
        }
        let Some(p) = rail.windows.get(&parent).filter(|p| p.show != SW_MINIMIZE) else { return };
        let Some(Local { role: Role::Toplevel(window), mapped: true, .. }) = &p.local else { return };
        // The pointer, in the window as Windows has it.
        let (ox, oy) = rail.origin();
        let pointer = pointer.map(|(x, y)| offset_to_local((x + ox - p.offset.0, y + oy - p.offset.1), scale));
        let open: Vec<(Place, (i32, i32))> = rail.popups_on(parent, Some(id)).into_iter().map(|s| (s.place, s.shift)).collect();
        // One that only takes another size (a menu may, right after it opens) stays on the
        // side it is on, wherever the pointer went since.
        let wish = l.fit.wish.filter(|_| l.fit.asked.is_some_and(|(at, _)| at == place.0)).unwrap_or_else(|| wish(place, pointer, &open));
        let asked = ask(&wish, place.1, window, xdg_shell, compositor, qh);
        let Some(l) = rail.windows.get_mut(&id).and_then(|r| r.local.as_mut()) else { return };
        (l.fit.asked, l.fit.wish, l.fit.asked_size) = (Some(place), Some(wish), l.size);
        match asked {
            Ok(popup) => {
                l.fit.asking = Some(Asking { popup, at: place.0, since: Instant::now() });
                if !l.mapped {
                    // Drawn by then even without an answer.
                    let _ = loop_handle.insert_source(Timer::from_duration(FIT_WAIT), |_, _, app: &mut App| {
                        app.rail_present(&app.qh.clone());
                        TimeoutAction::Drop
                    });
                }
                if crate::flags::debug("rail") {
                    rail_log!("popup {id} at {:?} size {:?}: does it fit? ({wish:?})", place.0, place.1);
                }
            }
            Err(e) => eprintln!("remoteapp: a menu's place can't be asked for ({e})"),
        }
    }

    /// The compositor's answer for the popup asked about with `popup`: where it goes in its
    /// window (`None`: nowhere, it stays where Windows has it).
    fn rail_fitted(&mut self, popup: &Popup, to: Option<(i32, i32)>, qh: &QueueHandle<Self>) {
        let Some(rail) = self.rail.as_mut() else { return };
        let asked = |l: &&mut Local| l.fit.asking.as_ref().is_some_and(|a| a.popup == *popup);
        let Some((id, l)) = rail.windows.iter_mut().find_map(|(&id, r)| r.local.as_mut().filter(asked).map(|l| (id, l))) else { return };
        let Some(Asking { at, .. }) = l.fit.asking.take() else { return };
        let shift = to.map_or((0, 0), |to| (to.0 - at.0, to.1 - at.1));
        if crate::flags::debug("rail") {
            rail_log!("popup {id} shows {shift:?} from its place{}", if to.is_none() { " (no answer)" } else { "" });
        }
        if l.fit.shift != shift {
            l.fit.shift = shift;
            if let (Role::Popup { sub, .. }, Some((at, _))) = (&l.role, l.position) {
                let to = l.fit.shifted(at);
                sub.set_position(to.0, to.1);
                l.placed = true;
                l.dirty = true;
            }
        }
        self.rail_present(qh);
    }

    /// A button went down at `pos` of `surface`, the first one: what the pointer does until
    /// it is up goes by where that was.
    pub(in crate::app) fn rail_pressed(&mut self, surface: &WlSurface, pos: (f64, f64)) {
        let Some(rail) = self.rail.as_mut() else { return };
        let id = rail.windows.iter().find(|(_, r)| r.local.as_ref().is_some_and(|l| l.surface() == surface)).map(|(&id, _)| id);
        rail.pressed = id.map(|id| Pressed { at: Instant::now(), id, by: rail.bend(id, pos, None) });
    }

    /// Whether `a` and `b` show in the same window here: a program's window, and its menus.
    pub(in crate::app) fn rail_same_window(&self, a: &WlSurface, b: &WlSurface) -> bool {
        let window = |s: &WlSurface| {
            let (&id, l) = self.rail.as_ref()?.windows.iter().find_map(|(id, r)| r.local.as_ref().filter(|l| l.surface() == s).map(|l| (id, l)))?;
            Some(if let Role::Popup { parent, .. } = l.role { parent } else { id })
        };
        window(a).is_some_and(|w| window(b) == Some(w))
    }

    /// The pointer left `surface`, one of ours: if it comes to no other, the server is told a
    /// moment later that it is over none of the program's windows. Else what goes when the
    /// pointer does (Word's floating toolbar, a tooltip, a button lit up) would stay.
    pub(in crate::app) fn rail_pointer_left(&mut self, surface: &WlSurface) {
        let Some(rail) = self.rail.as_mut() else { return };
        // It didn't move: a menu closed under it. sway says nothing of the window that is
        // under it now until it does.
        let closed = !surface.is_alive();
        let at = Instant::now();
        rail.left_at = Some(at);
        let _ = self.loop_handle.insert_source(Timer::from_duration(LEFT_AFTER), move |_, _, app: &mut App| {
            if app.rail.as_mut().is_some_and(|r| r.left_at.take_if(|t| *t == at).is_some()) {
                app.rail_pointer_away(closed);
            }
            TimeoutAction::Drop
        });
    }

    /// Put the server's pointer over none of the program's windows. `closed`: it left a menu
    /// that closed, so it may be over the window still.
    fn rail_pointer_away(&mut self, closed: bool) {
        // The pointer is a program's own, or in the middle of something.
        if self.rel.active() || !self.buttons_down.is_empty() || self.pointer_serial.is_some() {
            return;
        }
        let desk = { let d = self.shared.desktop(); (0, 0, d.width as i32, d.height as i32) };
        let Some(rail) = self.rail.as_ref() else { return };
        // The compositor moves or sizes a window, for a loop of the server's or ours, or the
        // server does, by the keyboard: the window would follow the pointer.
        if rail.held.is_some() || rail.key_loop.is_some() || rail.windows.values().any(|r| r.local.as_ref().is_some_and(|l| l.resize.is_some())) {
            return;
        }
        let windows: Vec<Edges> = rail
            .windows
            .values()
            .filter(|r| r.local.is_some() && r.show != SW_MINIMIZE)
            .map(|r| (r.offset.0, r.offset.1, r.offset.0 + r.size.0 as i32, r.offset.1 + r.size.1 as i32))
            .collect();
        let monitors = if rail.monitors.is_empty() { vec![desk] } else { rail.monitors.clone() };
        let (ox, oy) = rail.origin();
        let (x, y) = self.pointer_at;
        if closed && windows.iter().any(|&w| holds(w, (x + ox, y + oy))) {
            return;
        }
        let to = clear_point(&monitors, &windows, (x + ox, y + oy));
        if crate::flags::debug("rail") {
            rail_log!("the pointer is off the windows: {to:?} for the server");
        }
        if let Some((x, y)) = to.map(|(x, y)| (x - ox, y - oy)) {
            self.pointer_at = (x, y);
            self.send(remote::InputEvent::MouseMove { x, y });
        }
    }
}

/// Ask where `wish` puts a popup of `size` on `window`: the answer is `popup`'s first
/// configure ([`PopupHandler`]).
fn ask(wish: &Wish, size: (u32, u32), window: &Window, xdg_shell: &XdgShell, compositor: &CompositorState, qh: &QueueHandle<App>) -> Result<Popup, GlobalError> {
    let positioner = XdgPositioner::new(xdg_shell)?;
    let (x, y, w, h) = wish.anchor();
    positioner.set_size(size.0 as i32, size.1 as i32);
    positioner.set_anchor_rect(x, y, w, h);
    positioner.set_anchor(Anchor::BottomRight);
    positioner.set_gravity(Gravity::BottomRight);
    positioner.set_constraint_adjustment(wish.adjustment());
    Popup::new(window.xdg_surface(), &positioner, qh, compositor, xdg_shell)
}

impl PopupHandler for App {
    fn configure(&mut self, _: &Connection, qh: &QueueHandle<Self>, popup: &Popup, c: PopupConfigure) {
        self.rail_fitted(popup, Some(c.position), qh);
    }

    fn done(&mut self, _: &Connection, qh: &QueueHandle<Self>, popup: &Popup) {
        self.rail_fitted(popup, None, qh);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a compositor answers by the xdg-shell rules, for a screen (in the window's own
    /// coordinates): turned over where that fits, else moved.
    fn answer(w: &Wish, size: (u32, u32), screen: Edges) -> (i32, i32) {
        let (ax, ay, aw, ah) = w.anchor();
        let axis = |from: i32, len: i32, size: i32, lo: i32, hi: i32, flip: bool| {
            let at = from + len;
            let fits = |at: i32| at >= lo && at + size <= hi;
            match () {
                _ if fits(at) => at,
                _ if flip && fits(from - size) => from - size,
                _ if at + size > hi => (hi - size).max(lo),
                _ => lo,
            }
        };
        let a = w.adjustment();
        (
            axis(ax, aw, size.0 as i32, screen.0, screen.2, a.contains(ConstraintAdjustment::FlipX)),
            axis(ay, ah, size.1 as i32, screen.1, screen.3, a.contains(ConstraintAdjustment::FlipY)),
        )
    }

    /// The window's corner is at 600,500 of a 1000x900 screen with a bar of 50 at the bottom.
    const SCREEN: Edges = (-600, -500, 400, 350);

    #[test]
    fn a_menu_that_fits_stays() {
        let size = (200, 150);
        for pointer in [None, Some((60, 90)), Some((60, 100))] {
            let w = wish(((60, 100), size), pointer, &[]);
            assert_eq!(answer(&w, size, SCREEN), (60, 100), "{pointer:?}");
        }
        // One at the window's own corner: the anchor isn't empty.
        let w = wish(((0, 0), size), Some((0, 0)), &[]);
        assert_eq!((w.anchor(), answer(&w, size, SCREEN)), ((-1, -1, 1, 1), (0, 0)));
    }

    #[test]
    fn a_menu_past_the_bottom_comes_up() {
        let size = (200, 150);
        // Opened by the keyboard, or with the pointer elsewhere: as far as it must.
        for pointer in [None, Some((-300, 20))] {
            assert_eq!(answer(&wish(((60, 300), size), pointer, &[]), size, SCREEN), (60, 200));
        }
        // At the pointer: above it, and as far from it (a tooltip is 20 below).
        assert_eq!(answer(&wish(((60, 300), size), Some((60, 300)), &[]), size, SCREEN), (60, 149));
        assert_eq!(answer(&wish(((60, 300), size), Some((60, 280)), &[]), size, SCREEN), (60, 110));
        // Past the right edge too.
        assert_eq!(answer(&wish(((300, 300), size), Some((300, 300)), &[]), size, SCREEN), (99, 149));
        // Too tall for either side.
        assert_eq!(answer(&wish(((60, 300), (200, 800)), Some((60, 300)), &[]), (200, 800), SCREEN), (60, -450));
    }

    #[test]
    fn a_tooltip_past_the_right_edge_stays_below_the_pointer() {
        let size = (200, 20);
        let w = wish(((300, 120), size), Some((300, 100)), &[]);
        assert_eq!(answer(&w, size, SCREEN), (200, 120));
    }

    #[test]
    fn a_submenu_goes_with_its_menu() {
        let menu = ((60, 300), (200, 150));
        // Its menu shows 151 higher: from there, beside the same item.
        let size = (100, 80);
        let w = wish(((256, 340), size), Some((200, 345)), &[(menu, (0, -151))]);
        assert_eq!(w, Wish { at: (256, 189), right: Some(64), bottom: None });
        assert_eq!(answer(&w, size, SCREEN), (256, 189));
        // No room to the right: on its menu's left, over it as much.
        let size = (180, 80);
        assert_eq!(answer(&wish(((256, 340), size), Some((200, 345)), &[(menu, (0, -151))]), size, SCREEN), (64 - 180, 189));
        // One the server opened to the left.
        let w = wish(((-36, 340), (100, 80)), Some((70, 345)), &[(menu, (0, -151))]);
        assert_eq!(w, Wish { at: (-36, 189), right: None, bottom: None });
        // A tooltip of an item: along with the menu, and below the pointer there.
        let w = wish(((100, 350), (100, 20)), Some((100, 330)), &[(menu, (0, -151))]);
        assert_eq!(w, Wish { at: (100, 199), right: None, bottom: Some(159) });
    }

    #[test]
    fn a_popup_elsewhere_is_no_menu_of_it() {
        // Word's floating toolbar over its context menu.
        let toolbar = ((60, 200), (300, 80));
        let w = wish(((60, 300), (200, 150)), Some((60, 300)), &[(toolbar, (0, -7))]);
        assert_eq!(w, Wish { at: (60, 300), right: Some(60), bottom: Some(300) });
    }

    #[test]
    fn a_tooltip_below_a_ribbon_goes_above_the_pointer() {
        let size = (200, 60);
        let w = wish(((60, 320), size), Some((70, 220)), &[]);
        assert_eq!(answer(&w, size, SCREEN), (60, 60));
    }

    #[test]
    fn the_pointer_is_where_the_server_has_the_menu() {
        let now = Instant::now();
        let shown = |place, shift| Shown { place, shift, since: now, solid: true };
        let menu = shown(((160, 260), (200, 150)), (0, -190));
        let window = (640, 400);
        let at = |p: (i32, i32), popups: &[Shown]| {
            let by = bend(p, window, popups);
            (p.0 + by.0, p.1 + by.1)
        };
        // On the menu here; beside it; where the server has it, a click is beside it there too.
        assert_eq!(at((170, 100), &[menu]), (170, 290));
        assert_eq!(at((20, 20), &[menu]), (20, 20));
        assert_eq!(at((200, 280), &[menu]), (200, 257));
        assert_eq!(at((340, 390), &[menu]), (362, 390));
        // Not in another one there either.
        let above = shown(((160, 200), (200, 60)), (0, 0));
        assert_eq!(at((200, 280), &[menu, above]), (157, 280));
        // One that shows in its place changes nothing.
        assert_eq!(at((200, 220), &[shown(((160, 200), (200, 150)), (0, 0))]), (200, 220));
    }

    #[test]
    fn the_pointer_goes_where_no_window_is() {
        let screen = [(0, 0, 1920, 1080)];
        let away = |windows: &[Edges], from| clear_point(&screen, windows, from);
        assert_eq!(away(&[(0, 0, 1368, 843)], (10, 10)), Some((1919, 1079)));
        assert_eq!(away(&[(0, 0, 1368, 843)], (1300, 800)), Some((0, 1079)));
        // Maximized under the desktop's bars: what is left of the screen; else nowhere.
        assert_eq!(away(&[(0, 0, 1920, 1053)], (900, 10)), Some((1919, 1079)));
        assert_eq!(away(&[(0, 0, 1920, 1080)], (900, 10)), None);
        assert_eq!(away(&[(0, 0, 1920, 1080), (0, 0, 640, 400)], (900, 10)), None);
        // Only the width of the borders is left.
        assert_eq!(away(&[(0, 0, 1920, 1075)], (900, 10)), Some((1919, 1079)));
        // No corner is free, but the middle is.
        let around = [(0, 0, 1920, 400), (0, 700, 1920, 1080), (0, 0, 500, 1080), (1400, 0, 1920, 1080)];
        let p = away(&around, (0, 0)).unwrap();
        assert!(!around.iter().any(|&w| holds(w, p)), "{p:?}");
        // On another monitor; and with more windows than are tried.
        assert_eq!(clear_point(&[(0, 0, 1920, 1080), (-1280, 0, 0, 1024)], &[(0, 0, 1920, 1080)], (900, 10)), Some((-1280, 1023)));
        let many: Vec<Edges> = (0..1024).map(|i| (i, i, i + 300, i + 40)).collect();
        assert!(away(&many, (0, 0)).is_some_and(|p| !many.iter().any(|&w| holds(w, p))));
    }
}
