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
//! Only the place here changes. The server is still told the points of the menu where it
//! has it (`App::rail_point` counts from the menu's own corner).

use std::time::{Duration, Instant};

use smithay_client_toolkit::globals::ProvidesBoundGlobal;
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::protocols::xdg::shell::client::xdg_positioner::{Anchor, ConstraintAdjustment, Gravity};
use smithay_client_toolkit::shell::xdg::popup::{Popup, PopupConfigure, PopupHandler};
use smithay_client_toolkit::shell::xdg::{XdgPositioner, XdgSurface};
use wayland_client::{Connection, QueueHandle};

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
    /// The question the compositor hasn't answered yet.
    asking: Option<Asking>,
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
    /// How far from the pointer a popup it opened may be.
    const NEAR: i32 = 64;
    let edges = |((x, y), (w, h)): Place| -> Edges { (x, y, x + w as i32, y + h as i32) };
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
        if (0..=NEAR).contains(&dy) && (me.0 - NEAR..=me.2 + NEAR).contains(&p.0) {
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

/// Whether the rectangle `e` has the point `p` in it.
fn holds(e: Edges, p: (i32, i32)) -> bool {
    (e.0..e.2).contains(&p.0) && (e.1..e.3).contains(&p.1)
}

/// The point of the remote `monitors` farthest from `from` that none of `windows` covers:
/// where the pointer is, for the server, once it is off them all here. `None` where they
/// cover everything.
fn clear_point(monitors: &[Edges], windows: &[Edges], from: (i32, i32)) -> Option<(i32, i32)> {
    /// Windows' invisible resize borders, about: they aren't in a window's rectangle.
    const BORDERS: i32 = 16;
    /// Every point beside a window's edges is tried, for this many windows at most.
    const TRIED: usize = 32;
    let far = |p: (i32, i32)| {
        let (dx, dy) = (i64::from(p.0) - i64::from(from.0), i64::from(p.1) - i64::from(from.1));
        dx * dx + dy * dy
    };
    // Off the borders too, if there is such a place.
    [BORDERS, 0].into_iter().find_map(|by| {
        let taken: Vec<Edges> = windows.iter().map(|w| (w.0 - by, w.1 - by, w.2 + by, w.3 + by)).collect();
        let tried = &taken[..taken.len().min(TRIED)];
        monitors
            .iter()
            .flat_map(|&m| {
                let xs = [m.0, m.2 - 1].into_iter().chain(tried.iter().flat_map(|w| [w.0 - 1, w.2])).filter(move |x| (m.0..m.2).contains(x));
                let ys = move || [m.1, m.3 - 1].into_iter().chain(tried.iter().flat_map(|w| [w.1 - 1, w.3])).filter(move |y| (m.1..m.3).contains(y));
                xs.flat_map(move |x| ys().map(move |y| (x, y)))
            })
            .filter(|&p| !taken.iter().any(|&w| holds(w, p)))
            .max_by_key(|&p| far(p))
    })
}

impl Rail {
    /// The popups shown on toplevel `parent` but for `but`, top first: id, place as Windows
    /// has it, and shift.
    fn popups_on(&self, parent: u32, but: Option<u32>) -> Vec<(u32, Place, (i32, i32))> {
        let scale = self.scale();
        let on = |id: u32| {
            let l = self.windows.get(&id)?.local.as_ref().filter(|l| l.mapped)?;
            let (p, place) = l.popup_place(scale)?;
            (p == parent && Some(id) != but).then_some((id, place, l.fit.shift))
        };
        self.draw_order().into_iter().rev().filter_map(on).collect()
    }

    /// How far the popup that shows at `pos` of toplevel `parent` is from where Windows has
    /// it. A menu opened by a press gets its pointer motion through the window the press was
    /// in, until the button is up.
    pub(super) fn shift_at(&self, parent: u32, pos: (f64, f64)) -> (i32, i32) {
        let p = (pos.0.floor() as i32, pos.1.floor() as i32);
        let clicked = |id: &u32| self.windows.get(id).is_some_and(|r| r.ex_style & WS_EX_TRANSPARENT == 0);
        self.popups_on(parent, None)
            .into_iter()
            .filter(|(id, ..)| clicked(id))
            .find(|&(_, ((x, y), (w, h)), (dx, dy))| holds((x + dx, y + dy, x + dx + w as i32, y + dy + h as i32), p))
            .map_or((0, 0), |(_, _, shift)| shift)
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
        let scale = rail.scale();
        let Some(l) = rail.windows.get(&id).and_then(|r| r.local.as_ref()) else { return };
        let Some((parent, place)) = l.popup_place(scale) else { return };
        if l.fit.asked == Some(place) {
            return;
        }
        // Dragged, by the server's own move loop, which follows the pointer's place in it:
        // moved under the pointer here, it would run away from it.
        if pressed && l.fit.asked.is_some_and(|(_, size)| size == place.1) {
            return;
        }
        let Some(p) = rail.windows.get(&parent).filter(|p| p.show != SW_MINIMIZE) else { return };
        let Some(Local { role: Role::Toplevel(window), mapped: true, .. }) = &p.local else { return };
        // The pointer, in the window as Windows has it.
        let (ox, oy) = rail.origin();
        let pointer = pointer.map(|(x, y)| offset_to_local((x + ox - p.offset.0, y + oy - p.offset.1), scale));
        let open: Vec<(Place, (i32, i32))> = rail.popups_on(parent, Some(id)).into_iter().map(|(_, place, shift)| (place, shift)).collect();
        // One that only takes another size (a menu may, right after it opens) stays on the
        // side it is on, wherever the pointer went since.
        let wish = l.fit.wish.filter(|_| l.fit.asked.is_some_and(|(at, _)| at == place.0)).unwrap_or_else(|| wish(place, pointer, &open));
        let asked = ask(&wish, place.1, window, xdg_shell, compositor, qh);
        let Some(l) = rail.windows.get_mut(&id).and_then(|r| r.local.as_mut()) else { return };
        (l.fit.asked, l.fit.wish) = (Some(place), Some(wish));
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

    /// The pointer left one of our surfaces: if it comes to no other, the server is told a
    /// moment later that it is over none of the program's windows. Else what goes when the
    /// pointer does (Word's floating toolbar, a tooltip, a button lit up) would stay.
    pub(in crate::app) fn rail_pointer_left(&mut self) {
        let Some(rail) = self.rail.as_mut() else { return };
        let at = Instant::now();
        rail.left_at = Some(at);
        let _ = self.loop_handle.insert_source(Timer::from_duration(LEFT_AFTER), move |_, _, app: &mut App| {
            if app.rail.as_mut().is_some_and(|r| r.left_at.take_if(|t| *t == at).is_some()) {
                app.rail_pointer_away();
            }
            TimeoutAction::Drop
        });
    }

    /// Put the server's pointer over none of the program's windows.
    fn rail_pointer_away(&mut self) {
        // The pointer is a program's own, or in the middle of something.
        if self.rel.locked() || !self.buttons_down.is_empty() || self.pointer_serial.is_some() {
            return;
        }
        let desk = { let d = self.shared.desktop(); (0, 0, d.width as i32, d.height as i32) };
        let Some(rail) = self.rail.as_ref() else { return };
        // The compositor moves or sizes a window, for a loop of the server's or ours.
        if rail.held.is_some() || rail.windows.values().any(|r| r.local.as_ref().is_some_and(|l| l.resize.is_some())) {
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
fn ask(
    wish: &Wish,
    size: (u32, u32),
    window: &smithay_client_toolkit::shell::xdg::window::Window,
    xdg_shell: &smithay_client_toolkit::shell::xdg::XdgShell,
    compositor: &impl ProvidesBoundGlobal<wayland_client::protocol::wl_compositor::WlCompositor, 6>,
    qh: &QueueHandle<App>,
) -> Result<Popup, smithay_client_toolkit::error::GlobalError> {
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
