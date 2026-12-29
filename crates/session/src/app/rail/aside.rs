//! RemoteApp's dialogs that leave their window usable (Find and Replace), kept out of the
//! pointer's way. Windows keeps such a dialog above its window, and has both at the corner of
//! their monitor (`Rail::place`), wherever they are here: a click on the window would land in
//! the dialog. Not sending it, as for a window that takes no input (`Rail::blocked`), would
//! make the window useless.
//!
//! So the dialog goes elsewhere on its monitor, on the server only, once the pointer comes to a
//! point of the window that it covers there: beside the window if there is room, else (a
//! maximized one) as far from the pointer as it can. All of it stays on the monitor, or Windows
//! wouldn't draw the rest. A click waits until it is gone from there. To be resized it goes
//! back to the corner: from elsewhere it has less room to grow, or none.

use std::time::Instant;

use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use wayland_client::protocol::wl_surface::WlSurface;

use super::fit::{grown, holds};
use super::{monitor_at, App, Edges, Rail, Remote, Role, Waits, ACTIVE_WITHIN, SW_MAXIMIZE, SW_MINIMIZE};

/// Windows' invisible resize borders, about: they take clicks, and aren't in a window's rectangle.
const BORDERS: i32 = 16;

/// Input waits for a dialog to be gone from where it goes.
#[derive(Clone, Copy, Debug)]
pub(in crate::app) struct Behind {
    dialog: u32,
    /// The point clicked, in window-order coordinates.
    at: (i32, i32),
    since: Instant,
    /// Nothing else is waited for.
    pub(super) only: bool,
}

impl Remote {
    /// It is to be sent to its place again, however often it was already ([`App::rail_place`]
    /// gives up): the place is another, or the user clicks where it still is. A server that
    /// didn't move it for a while, its program being busy, may do so now.
    fn place_anew(&mut self) {
        if let Some(l) = self.local.as_mut() {
            l.place_tries = 0;
        }
    }
}

/// A window's rectangle on the remote desktop.
fn rect(at: (i32, i32), size: (u32, u32)) -> Edges {
    (at.0, at.1, at.0 + size.0 as i32, at.1 + size.1 as i32)
}

/// Where on `monitor` a dialog of `size` leaves the point `p` of window `of` free: where it
/// covers the least of the window. Beside it, that is as near the top as it can be, with room to
/// grow; over it, as far from `p`. `None` if there is no such place.
fn spot(monitor: Edges, size: (u32, u32), of: Edges, p: (i32, i32)) -> Option<(i32, i32)> {
    let (w, h) = (size.0 as i32, size.1 as i32);
    let beside = grown(of, BORDERS);
    let xs = [monitor.0, monitor.2 - w, beside.0 - w, beside.2];
    let ys = [monitor.1, monitor.3 - h, beside.1 - h, beside.3];
    let covers = |r: Edges| {
        let long = |from: i32, to: i32| i64::from((to - from).max(0));
        long(r.0.max(beside.0), r.2.min(beside.2)) * long(r.1.max(beside.1), r.3.min(beside.3))
    };
    let far = |at: (i32, i32)| {
        let (dx, dy) = (i64::from(at.0 + w / 2 - p.0), i64::from(at.1 + h / 2 - p.1));
        dx * dx + dy * dy
    };
    xs.into_iter()
        .flat_map(|x| ys.into_iter().map(move |y| (x, y)))
        .filter(|&at| within(monitor, at, size) && !holds(grown(rect(at, size), BORDERS), p))
        .min_by_key(|&at| match covers(rect(at, size)) {
            0 => (0, i64::from(at.1), i64::from(at.0)),
            over => (over, -far(at), 0),
        })
}

/// Whether a window of `size` at `at` is on `monitor`, all of it.
fn within(monitor: Edges, at: (i32, i32), size: (u32, u32)) -> bool {
    let r = rect(at, size);
    r.0 >= monitor.0 && r.1 >= monitor.1 && r.2 <= monitor.2 && r.3 <= monitor.3
}

impl Rail {
    /// Whether Windows keeps window `id` above window `of`, as a dialog of its. The server may
    /// name an owner that is none of its windows (4294967294 for Word's Find and Replace): then
    /// it is a dialog of its program's windows.
    fn stays_over(&self, id: u32, of: u32) -> bool {
        let (Some(r), Some(w)) = (self.windows.get(&id), self.windows.get(&of)) else { return false };
        if self.belongs_to(id, |x| std::ptr::eq(x, w)) == Some(of) {
            return true;
        }
        let unknown = |r: &Remote| r.owner != 0 && !self.windows.contains_key(&r.owner);
        let process = |r: &Remote| r.application.as_ref().and_then(|a| a.process);
        unknown(r)
            && !unknown(w)
            && match (process(r), process(w)) {
                (Some(a), Some(b)) => a == b,
                _ => self.program_of(id).is_some_and(|p| self.program_of(of) == Some(p)),
            }
    }

    /// Whether window `id` covers the point `p` on the server.
    fn covers(&self, id: u32, p: (i32, i32)) -> bool {
        self.windows.get(&id).is_some_and(|r| {
            let shown = !r.is_popup() && r.visible((u32::MAX, u32::MAX)) && !matches!(r.show_state(), SW_MINIMIZE | SW_MAXIMIZE);
            shown && holds(grown(rect(r.offset, r.size), BORDERS), p)
        })
    }

    /// The dialogs that the server has over the point `p` of window `id`, which can be used
    /// meanwhile.
    fn in_the_way(&self, id: u32, p: (i32, i32)) -> Vec<u32> {
        let over: Vec<u32> = self.windows.keys().copied().filter(|&d| d != id && self.covers(d, p) && self.stays_over(d, id)).collect();
        if over.is_empty() || self.blocked(Some(id)) { Vec::new() } else { over }
    }

    /// Have dialog `id` leave the point `p` of window `of`: its new place is in
    /// [`Remote::aside`]. False if there is none.
    fn step_aside(&mut self, id: u32, of: u32, p: (i32, i32), desk: (u32, u32)) -> bool {
        let (Some(r), Some(w)) = (self.windows.get(&id), self.windows.get(&of)) else { return false };
        // On its way already.
        if r.aside.is_some_and(|at| !holds(grown(rect(at, r.size), BORDERS), p)) {
            return true;
        }
        let whole = [(0, 0, desk.0 as i32, desk.1 as i32)];
        let monitors = if self.monitors.is_empty() { &whole[..] } else { &self.monitors[..] };
        let to = monitor_at(monitors, r.offset, r.size).and_then(|m| spot(m, r.size, rect(w.offset, w.size), p));
        if let (Some(_), Some(r)) = (to, self.windows.get_mut(&id)) {
            r.aside = to;
            r.place_anew();
        }
        to.is_some()
    }

    /// Window `id`'s place and the area it may cover, `placed` being those of any window
    /// ([`Rail::place`]): out of the way, as long as all of it is on that monitor there.
    pub(super) fn place_aside(&mut self, id: u32, placed: ((i32, i32), Edges)) -> ((i32, i32), Edges) {
        let (corner, area) = placed;
        let monitor = self.monitors.iter().find(|m| (m.0, m.1) == corner).copied().unwrap_or(area);
        let Some(r) = self.windows.get_mut(&id) else { return placed };
        let size = r.size;
        if r.aside.take_if(|at| !within(monitor, *at, size)).is_some() {
            r.place_anew();
        }
        r.aside.map_or(placed, |at| (at, monitor))
    }

    /// Whether a menu or drop-down of window `id` is open: placed by the window, it would jump.
    fn has_popup(&self, id: u32) -> bool {
        self.windows.values().any(|r| r.local.as_ref().is_some_and(|l| matches!(l.role, Role::Popup { parent, .. } if parent == id)))
    }
}

impl App {
    /// The pointer is at `x`,`y` (as the server is told) of `surface`: a dialog that the server
    /// has over that window there goes elsewhere. `press`: for a click, which waits for what is
    /// returned ([`App::rail_wait_behind`]).
    pub(in crate::app) fn rail_clear_way(&mut self, surface: &WlSurface, (x, y): (i32, i32), press: bool) -> Option<Behind> {
        // Dragged, the window has the pointer wherever it goes.
        if !press && !self.buttons_down.is_empty() {
            return None;
        }
        let desk = { let d = self.shared.desktop(); (d.width, d.height) };
        let rail = self.rail.as_ref().filter(|r| r.windows.len() > 1 && r.held.is_none() && r.key_loop.is_none())?;
        let (&id, _) = rail.windows.iter().find(|(_, r)| r.local.as_ref().is_some_and(|l| matches!(l.role, Role::Toplevel(_)) && l.surface() == surface))?;
        let (ox, oy) = rail.origin();
        let at = (x + ox, y + oy);
        let mut behind = None;
        for dialog in rail.in_the_way(id, at) {
            let rail = self.rail.as_mut()?;
            // (A click closes it.)
            if !press && rail.has_popup(dialog) || !rail.step_aside(dialog, id, at, desk) {
                continue;
            }
            if let Some(r) = rail.windows.get_mut(&dialog).filter(|_| press) {
                r.place_anew();
            }
            self.rail_place(dialog);
            let goes = self.rail.as_ref().and_then(|r| r.windows.get(&dialog)?.local.as_ref()).is_some_and(|l| l.awaiting());
            if goes {
                behind = Some(Behind { dialog, at, since: Instant::now(), only: true });
            }
        }
        behind
    }

    /// Input for the window of `surface` waits until the dialog in `behind` is out of its way,
    /// but no longer than for the window to be active.
    pub(in crate::app) fn rail_wait_behind(&mut self, surface: &WlSurface, behind: Option<Behind>) {
        let Some(behind) = behind else { return };
        let Some(window) = self.rail.as_ref().and_then(|r| r.windows.iter().find(|(_, r)| r.local.as_ref().is_some_and(|l| l.surface() == surface)).map(|(&id, _)| id)) else { return };
        if self.rail_waits.borrow().as_ref().is_some_and(|w| w.window != window) {
            self.rail_go_on();
        }
        {
            let mut waits = self.rail_waits.borrow_mut();
            // Waited for already: to be active, unless it was only for a dialog.
            let only = waits.as_ref().is_none_or(|w| w.behind.is_some_and(|b| b.only));
            let w = waits.get_or_insert_with(|| Waits { window, before: None, settles: true, behind: None, input: Vec::new() });
            w.behind = Some(Behind { only, ..behind });
        }
        let _ = self.loop_handle.insert_source(Timer::from_duration(ACTIVE_WITHIN), move |_, _, app: &mut App| {
            if app.rail_waits.borrow().as_ref().and_then(|w| w.behind).is_some_and(|b| b.since == behind.since) {
                rail_log!("window {}: the server didn't say that it is out of the way", behind.dialog);
                app.rail_out_of_way();
            }
            TimeoutAction::Drop
        });
    }

    /// Window `id` is about to be resized: back to its monitor's corner, if it was out of the way.
    pub(super) fn rail_back_to_corner(&mut self, id: u32) {
        let Some(r) = self.rail.as_mut().and_then(|rail| rail.windows.get_mut(&id)) else { return };
        if r.aside.take().is_some() {
            r.place_anew();
            self.rail_place(id);
        }
    }

    /// The server told something of window `id`, or that it is gone: if input waits for it to
    /// be out of the way, and it is, the input goes.
    pub(super) fn rail_moved_aside(&mut self, id: u32) {
        let behind = self.rail_waits.borrow().as_ref().and_then(|w| w.behind).filter(|b| b.dialog == id);
        if behind.is_some_and(|b| self.rail.as_ref().is_none_or(|r| !r.covers(id, b.at))) {
            self.rail_out_of_way();
        }
    }

    /// No dialog is waited for any more.
    fn rail_out_of_way(&mut self) {
        let behind = self.rail_waits.borrow_mut().as_mut().and_then(|w| w.behind.take());
        if behind.is_some_and(|b| b.only) {
            self.rail_go_on();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{WS_CAPTION, WS_DISABLED, WS_POPUP, WS_VISIBLE};
    use super::*;

    const SCREEN: Edges = (0, 0, 1920, 1080);
    /// Word's window and its Find and Replace, as seen on Windows 10.
    const WORD: u32 = 65924;
    const FIND: u32 = 262936;
    const NO_WINDOW: u32 = 4294967294;

    fn word_and_find(owner: u32) -> Rail {
        let mut rail = Rail::default();
        for (id, owner, size) in [(WORD, 0, (863, 896)), (FIND, owner, (575, 230))] {
            let r = rail.entry(id).unwrap();
            (r.owner, r.size, r.show, r.style) = (owner, size, 5, WS_VISIBLE | WS_CAPTION);
            r.application = Some(super::super::application(4960, r"C:\Office16\WINWORD.EXE"));
        }
        rail
    }

    /// The clicks on the document that went to the dialog, and some that didn't.
    #[test]
    fn a_dialog_over_the_document_is_in_the_way() {
        for owner in [NO_WINDOW, WORD] {
            let mut rail = word_and_find(owner);
            assert_eq!(rail.in_the_way(WORD, (349, 229)), [FIND]);
            assert_eq!(rail.in_the_way(WORD, (280, 234)), [FIND], "its invisible border");
            assert!(rail.in_the_way(WORD, (222, 261)).is_empty());
            assert!(rail.in_the_way(FIND, (349, 229)).is_empty(), "the document isn't over it");
            for (show, style) in [(SW_MINIMIZE, WS_CAPTION), (0, WS_CAPTION), (5, WS_POPUP)] {
                let r = rail.windows.get_mut(&FIND).unwrap();
                (r.show, r.style) = (show, style);
                assert!(rail.in_the_way(WORD, (349, 229)).is_empty(), "{show} {style:x}");
            }
        }
    }

    /// Windows that Windows doesn't keep above are taken care of by activation.
    #[test]
    fn other_windows_are_not_in_the_way() {
        let mut rail = word_and_find(0);
        assert!(rail.in_the_way(WORD, (349, 229)).is_empty(), "a second document");
        let find = rail.windows.get_mut(&FIND).unwrap();
        find.owner = NO_WINDOW;
        find.application.as_mut().unwrap().process = Some(5000);
        assert!(rail.in_the_way(WORD, (349, 229)).is_empty(), "another program's dialog");
        // A server that doesn't tell the process: by the program's name.
        rail.windows.get_mut(&FIND).unwrap().application.as_mut().unwrap().process = None;
        assert_eq!(rail.in_the_way(WORD, (349, 229)), [FIND]);
        // One that has to be answered first: clicks are ignored (`blocked`).
        rail.windows.get_mut(&FIND).unwrap().owner = WORD;
        rail.windows.get_mut(&WORD).unwrap().style |= WS_DISABLED;
        assert!(rail.in_the_way(WORD, (349, 229)).is_empty());
    }

    #[test]
    fn it_goes_beside_the_window_where_there_is_room() {
        let (find, word) = ((575, 230), (0, 0, 863, 896));
        assert_eq!(spot(SCREEN, find, word, (349, 229)), Some((879, 0)));
        // Only below.
        assert_eq!(spot(SCREEN, find, (0, 0, 1800, 800), (349, 229)), Some((0, 816)));
        // On a monitor left of the primary, and not over to another.
        assert_eq!(spot((-1920, 0, 0, 1080), find, (-1920, 0, -1057, 896), (-1571, 229)), Some((-1041, 0)));
    }

    /// Over a maximized window: away from the pointer each time, never off the monitor.
    #[test]
    fn over_a_maximized_window_it_goes_far_from_the_pointer() {
        let find = (575, 230);
        assert_eq!(spot(SCREEN, find, SCREEN, (349, 229)), Some((1345, 850)));
        assert_eq!(spot(SCREEN, find, SCREEN, (1500, 900)), Some((0, 0)));
        for p in [(0, 0), (960, 540), (1919, 1079), (960, 0), (0, 540)] {
            let at = spot(SCREEN, find, SCREEN, p).unwrap();
            assert!(within(SCREEN, at, find) && !holds(rect(at, find), p), "{p:?}: {at:?}");
        }
        assert_eq!(spot(SCREEN, (1900, 1070), SCREEN, (960, 540)), None, "no room at all");
    }

    #[test]
    fn it_stays_aside_while_it_fits_its_monitor() {
        let mut rail = word_and_find(NO_WINDOW);
        rail.monitors = vec![SCREEN, (1920, 0, 3840, 1080)];
        let corner = ((0, 0), (0, 0, 3840, 1080));
        assert_eq!(rail.place_aside(FIND, corner), corner);
        assert!(rail.step_aside(FIND, WORD, (349, 229), (3840, 1080)));
        assert_eq!(rail.place_aside(FIND, corner), ((879, 0), SCREEN));
        // On its way, the pointer goes on: the same place still.
        assert!(rail.step_aside(FIND, WORD, (100, 100), (3840, 1080)));
        assert_eq!(rail.windows[&FIND].aside, Some((879, 0)));
        // Taken to another screen: that one's corner. Nor does it keep a place it outgrew.
        let other = ((1920, 0), (1920, 0, 3840, 1080));
        assert_eq!(rail.place_aside(FIND, other), other);
        assert_eq!(rail.windows[&FIND].aside, None);
        assert!(rail.step_aside(FIND, WORD, (349, 229), (3840, 1080)));
        rail.windows.get_mut(&FIND).unwrap().size = (1100, 230);
        assert_eq!(rail.place_aside(FIND, corner), corner);
    }
}
