//! Relative mouse mode, for games and 3D programs that turn the view with the mouse:
//! Ctrl+Alt+M holds the pointer in the window (`zwp_pointer_constraints_v1`). While the
//! server shows its pointer (a game's menu, the desktop), ours shows it and moves as ever,
//! only it can't leave the window. While the server hides it, ours is locked: its motion
//! goes as deltas (`zwp_relative_pointer_v1`, unaccelerated: the remote side applies its
//! own pointer acceleration), and buttons go without a position, so the remote cursor stays
//! where the program put it. With VNC ours is always locked: a server that wants motion
//! says so itself, and has no use for a place then.
//!
//! The server takes relative events from RDP 10.12 (recent Windows); with an older one
//! the deltas move the remote pointer through absolute positions instead (see
//! `remote::InputEvent::RelMove`). Ctrl+Alt+M again, or losing keyboard focus,
//! releases the pointer, and the compositor may offer its own way out.
//!
//! In a tab the pointer is the app's: it holds it when asked and sends the motion
//! (`ToApp::HoldPointer`; the launcher's ptrlock.rs).

use smithay_client_toolkit::seat::pointer_constraints::{PointerConstraintsHandler, PointerConstraintsState};
use smithay_client_toolkit::seat::relative_pointer::{RelativeMotionEvent, RelativePointerHandler, RelativePointerState};
use wayland_client::globals::GlobalList;
use wayland_client::protocol::{wl_pointer::WlPointer, wl_surface::WlSurface};
use wayland_client::{Connection, QueueHandle};
use wayland_protocols::wp::pointer_constraints::zv1::client::{
    zwp_confined_pointer_v1::ZwpConfinedPointerV1, zwp_locked_pointer_v1::ZwpLockedPointerV1,
    zwp_pointer_constraints_v1::Lifetime,
};
use wayland_protocols::wp::relative_pointer::zv1::client::zwp_relative_pointer_v1::ZwpRelativePointerV1;

use super::App;
use crate::cursor::CursorShape;
use hostproto::Hold;
use remote::InputEvent;

/// The pointer held in our window.
enum Held {
    Locked(ZwpLockedPointerV1),
    Inside(ZwpConfinedPointerV1),
}

/// Relative-mouse state.
pub(super) struct RelMouse {
    constraints: PointerConstraintsState,
    relative: RelativePointerState,
    rel_pointer: Option<ZwpRelativePointerV1>,
    /// How the pointer is to be held (in a tab, by the app); free while the mode is off.
    want: Hold,
    held: Option<Held>,
    /// The compositor confirmed it (in a tab, the app did).
    on: bool,
    /// How it was last said to be held, since the mode came on.
    said: Option<Hold>,
    /// Our window surface it is held in.
    surface: Option<WlSurface>,
    /// Fractions of a pixel not sent yet.
    rest: (f64, f64),
    /// Our window surface the pointer is over.
    pub focus: Option<WlSurface>,
    /// Said once that the compositor can't do it.
    told: bool,
    /// The compositor offers both protocols.
    available: bool,
    /// When it was last asked to be held.
    asked: Option<std::time::Instant>,
}

impl RelMouse {
    /// Bind the two globals if the compositor has them (missing ones fail on use).
    pub(super) fn new(globals: &GlobalList, qh: &QueueHandle<App>) -> Self {
        let has = |name: &str| globals.contents().with_list(|l| l.iter().any(|g| g.interface == name));
        let available = has("zwp_pointer_constraints_v1") && has("zwp_relative_pointer_manager_v1");
        Self {
            available,
            asked: None,
            constraints: PointerConstraintsState::bind(globals, qh),
            relative: RelativePointerState::bind(globals, qh),
            rel_pointer: None,
            want: Hold::Free,
            held: None,
            on: false,
            said: None,
            surface: None,
            rest: (0.0, 0.0),
            focus: None,
            told: false,
        }
    }

    /// The compositor offers both protocols.
    pub(super) fn available(&self) -> bool {
        self.available
    }

    /// True while relative mode is on (asked for, even before the compositor confirms).
    pub(super) fn active(&self) -> bool {
        self.want != Hold::Free
    }

    /// The pointer is locked now: only its motion counts, not its place.
    pub(super) fn locked(&self) -> bool {
        self.on && self.want == Hold::Locked
    }

    /// Let go of it in our window, if it is held there.
    fn drop_held(&mut self) {
        match self.held.take() {
            Some(Held::Locked(l)) => l.destroy(),
            Some(Held::Inside(c)) => c.destroy(),
            None => {}
        }
        self.on = false;
    }
}

impl App {
    /// How relative mouse mode holds the pointer now. Windows doesn't draw its pointer into
    /// the picture: we do, with ours. So while the server shows one, ours shows and moves
    /// as ever, only kept in the window; a program that turns the view with the mouse
    /// hides it, and then ours is locked. (FreeRDP's own client sends deltas by the same
    /// rule.)
    fn hold_wanted(&self) -> Hold {
        let hidden = match &self.cursor {
            CursorShape::Default => false,
            CursorShape::Hidden => true,
            CursorShape::Image(img) => img.is_invisible(),
        };
        if self.always_lock || hidden { Hold::Locked } else { Hold::Inside }
    }

    /// Ctrl+Alt+M: hold the pointer in the window under it, or release it.
    pub(super) fn toggle_relative_mouse(&mut self) {
        if self.rel.active() {
            self.release_pointer();
            return;
        }
        if !self.shown_by_app() {
            let Some(surface) = self.rel.focus.clone().filter(|_| self.pointer.is_some()) else {
                eprintln!("relative mouse: move the pointer into the window first");
                return;
            };
            if !self.rel.available {
                eprintln!("relative mouse: this compositor has no pointer lock (zwp_pointer_constraints_v1 / zwp_relative_pointer_manager_v1)");
                return;
            }
            self.rel.surface = Some(surface);
        }
        eprintln!("relative mouse: asking {} to hold the pointer", if self.shown_by_app() { "the app" } else { "the compositor" });
        self.hold_pointer(self.hold_wanted());
    }

    /// The server's pointer changed: hold ours the other way, if that says so.
    pub(super) fn follow_remote_pointer(&mut self) {
        let want = self.hold_wanted();
        if self.rel.active() && self.rel.want != want {
            self.hold_pointer(want);
        }
    }

    /// Ask for the pointer to be held so (not [`Hold::Free`]), instead of as it was.
    fn hold_pointer(&mut self, want: Hold) {
        self.rel.drop_held();
        self.rel.want = want;
        self.rel.rest = (0.0, 0.0);
        if self.shown_by_app() {
            if !self.host_send(hostproto::ToApp::HoldPointer(want)) {
                self.rel.want = Hold::Free;
            }
            return;
        }
        let qh = self.qh();
        let pointer = self.pointer.as_ref().map(|p| p.pointer().clone());
        let r = &mut self.rel;
        if let (Some(pointer), Some(surface)) = (pointer, r.surface.clone()) {
            if r.rel_pointer.is_none() {
                r.rel_pointer = r.relative.get_relative_pointer(&pointer, &qh).ok();
            }
            r.held = match want {
                _ if r.rel_pointer.is_none() => None,
                Hold::Locked => r.constraints.lock_pointer(&surface, &pointer, None, Lifetime::Persistent, &qh).ok().map(Held::Locked),
                _ => r.constraints.confine_pointer(&surface, &pointer, None, Lifetime::Persistent, &qh).ok().map(Held::Inside),
            };
        }
        if r.held.is_none() {
            if !std::mem::replace(&mut r.told, true) {
                eprintln!("relative mouse: this compositor can't lock the pointer");
            }
            self.release_pointer();
            return;
        }
        // A compositor may accept the request and never do it (WSLg): say so, and give up.
        // (With the pointer elsewhere, it is held once it comes back.)
        let asked = std::time::Instant::now();
        r.asked = Some(asked);
        let _ = self.loop_handle.insert_source(
            smithay_client_toolkit::reexports::calloop::timer::Timer::from_duration(std::time::Duration::from_secs(1)),
            move |_, _, app: &mut App| {
                if app.rel.active() && !app.rel.on && app.rel.asked == Some(asked) && app.rel.focus.is_some() {
                    eprintln!("relative mouse: the compositor didn't lock the pointer");
                    app.release_pointer();
                }
                smithay_client_toolkit::reexports::calloop::timer::TimeoutAction::Drop
            },
        );
    }

    /// Leave relative mode (also on focus loss and when the window is replaced).
    pub(super) fn release_pointer(&mut self) {
        self.rel.drop_held();
        if std::mem::take(&mut self.rel.want) != Hold::Free && self.shown_by_app() {
            self.host_send(hostproto::ToApp::HoldPointer(Hold::Free));
        }
        self.rel.surface = None;
        if std::mem::take(&mut self.rel.said).is_some() {
            eprintln!("relative mouse off");
        }
        self.show_pointer();
    }

    /// Our pointer as it should look now, in the tab or our window.
    fn show_pointer(&mut self) {
        self.host_cursor();
        let qh = self.qh();
        self.apply_cursor(&qh);
    }

    /// The pointer is held as asked (`on`), or not for now.
    fn held(&mut self, on: bool) {
        self.rel.on = on;
        let how = self.rel.want;
        if on && self.rel.said != Some(how) {
            if self.rel.said.replace(how).is_none() {
                eprintln!("relative mouse on (Ctrl+Alt+M releases the pointer)");
            }
            eprintln!("relative mouse: {}", if how == Hold::Locked { "locked, its motion goes as deltas" } else { "kept in the window while the remote pointer shows" });
        }
        self.show_pointer();
    }

    /// The app holds the pointer in the tab so, or doesn't any more (or can't).
    pub(super) fn host_pointer_held(&mut self, hold: Hold) {
        if !self.rel.active() {
            // Asked for and given up before the answer came.
            if hold != Hold::Free {
                self.host_send(hostproto::ToApp::HoldPointer(Hold::Free));
            }
        } else if hold == Hold::Free {
            self.release_pointer();
        } else if hold == self.rel.want {
            self.held(true);
        }
        // Else the answer to what was asked before the last change: the next one comes.
    }

    /// The mouse moved by this while locked: whole pixels go, fractions are kept for later.
    pub(super) fn relative_motion(&mut self, (dx, dy): (f64, f64)) {
        if !self.rel.locked() {
            return;
        }
        let (x, y) = (self.rel.rest.0 + dx, self.rel.rest.1 + dy);
        let (dx, dy) = (x.trunc(), y.trunc());
        self.rel.rest = (x - dx, y - dy);
        if dx != 0.0 || dy != 0.0 {
            self.send(InputEvent::RelMove { dx: dx as i32, dy: dy as i32 });
        }
    }

    /// The seat has no pointer any more: nothing made for it is used with the next one.
    pub(super) fn forget_pointer(&mut self) {
        if self.rel.active() {
            self.release_pointer();
        }
        if let Some(p) = self.rel.rel_pointer.take() {
            p.destroy();
        }
        self.rel.focus = None;
        self.pointer_serial = None;
        self.cursor_shown = None;
    }

    /// A button while relative mode is on: sent without a position.
    pub(super) fn relative_button(&self, button: remote::MouseButton, down: bool) {
        self.send(InputEvent::RelButton { button, down });
    }
}

/// A persistent hold ends for now when the pointer leaves (or by the compositor's own
/// escape), and comes back when it returns, until Ctrl+Alt+M. What comes of one we let go
/// of already doesn't count.
impl PointerConstraintsHandler for App {
    fn confined(&mut self, _: &Connection, _: &QueueHandle<Self>, p: &ZwpConfinedPointerV1, _: &WlSurface, _: &WlPointer) {
        if matches!(&self.rel.held, Some(Held::Inside(h)) if h == p) {
            self.held(true);
        }
    }

    fn unconfined(&mut self, _: &Connection, _: &QueueHandle<Self>, p: &ZwpConfinedPointerV1, _: &WlSurface, _: &WlPointer) {
        if matches!(&self.rel.held, Some(Held::Inside(h)) if h == p) {
            self.held(false);
        }
    }

    fn locked(&mut self, _: &Connection, _: &QueueHandle<Self>, p: &ZwpLockedPointerV1, _: &WlSurface, _: &WlPointer) {
        if matches!(&self.rel.held, Some(Held::Locked(h)) if h == p) {
            self.held(true);
        }
    }

    fn unlocked(&mut self, _: &Connection, _: &QueueHandle<Self>, p: &ZwpLockedPointerV1, _: &WlSurface, _: &WlPointer) {
        if matches!(&self.rel.held, Some(Held::Locked(h)) if h == p) {
            self.held(false);
        }
    }
}

impl RelativePointerHandler for App {
    /// Motion while locked: send the unaccelerated deltas.
    fn relative_pointer_motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &ZwpRelativePointerV1, _: &WlPointer, ev: RelativeMotionEvent) {
        self.relative_motion(ev.delta_unaccel);
    }
}

smithay_client_toolkit::delegate_pointer_constraints!(App);
smithay_client_toolkit::delegate_relative_pointer!(App);
