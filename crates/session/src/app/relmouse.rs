//! Relative mouse mode, for games and 3D programs that turn the view with the mouse:
//! Ctrl+Alt+M locks the pointer in the window (`zwp_pointer_constraints_v1`) and sends
//! its motion as deltas (`zwp_relative_pointer_v1`, unaccelerated: the remote side
//! applies its own pointer acceleration). Buttons go without a position, so the remote
//! cursor stays where the program put it. The local cursor is hidden while locked.
//!
//! The server takes relative events from RDP 10.12 (recent Windows); with an older one
//! the deltas move the remote pointer through absolute positions instead (see
//! `remote::InputEvent::RelMove`). Ctrl+Alt+M again, or losing keyboard focus,
//! releases the pointer, and the compositor may offer its own way out.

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
use remote::InputEvent;

/// Relative-mouse state.
pub(super) struct RelMouse {
    constraints: PointerConstraintsState,
    relative: RelativePointerState,
    rel_pointer: Option<ZwpRelativePointerV1>,
    lock: Option<ZwpLockedPointerV1>,
    /// The compositor confirmed the lock.
    pub locked: bool,
    /// Fractions of a pixel not sent yet.
    rest: (f64, f64),
    /// Our window surface the pointer is over.
    pub focus: Option<WlSurface>,
    /// Said once that the compositor can't do it.
    told: bool,
    /// The compositor offers both protocols.
    available: bool,
    /// When the current lock was asked for.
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
            lock: None,
            locked: false,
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
        self.lock.is_some()
    }
}

impl App {
    /// Ctrl+Alt+M: lock the pointer in the window under it, or release it.
    pub(super) fn toggle_relative_mouse(&mut self, qh: &QueueHandle<Self>) {
        if self.rel.active() {
            self.release_pointer();
            return;
        }
        let (Some(p), Some(surface)) = (&self.pointer, self.rel.focus.clone()) else {
            eprintln!("relative mouse: move the pointer into the window first");
            return;
        };
        let pointer = p.pointer().clone();
        if !self.rel.available {
            eprintln!("relative mouse: this compositor has no pointer lock (zwp_pointer_constraints_v1 / zwp_relative_pointer_manager_v1)");
            return;
        }
        eprintln!("relative mouse: asking the compositor to lock the pointer");
        // A compositor may accept the request and never lock (WSLg): say so, and give up.
        self.rel.asked = Some(std::time::Instant::now());
        let _ = self.loop_handle.insert_source(
            smithay_client_toolkit::reexports::calloop::timer::Timer::from_duration(std::time::Duration::from_secs(1)),
            |_, _, app: &mut App| {
                if app.rel.active() && !app.rel.locked && app.rel.asked.is_some_and(|t| t.elapsed().as_millis() >= 900) {
                    eprintln!("relative mouse: the compositor didn't lock the pointer");
                    app.release_pointer();
                }
                smithay_client_toolkit::reexports::calloop::timer::TimeoutAction::Drop
            },
        );
        let r = &mut self.rel;
        if r.rel_pointer.is_none() {
            r.rel_pointer = r.relative.get_relative_pointer(&pointer, qh).ok();
        }
        let lock = r.rel_pointer.as_ref().and_then(|_| r.constraints.lock_pointer(&surface, &pointer, None, Lifetime::Persistent, qh).ok());
        match lock {
            Some(l) => {
                r.lock = Some(l);
                r.rest = (0.0, 0.0);
            }
            None if !r.told => {
                r.told = true;
                eprintln!("relative mouse: this compositor can't lock the pointer");
            }
            None => {}
        }
    }

    /// Leave relative mode (also on focus loss and when the window is replaced).
    pub(super) fn release_pointer(&mut self) {
        if let Some(l) = self.rel.lock.take() {
            l.destroy();
            if self.rel.locked {
                eprintln!("relative mouse off");
            }
        }
        self.rel.locked = false;
        let qh = self.qh();
        self.apply_cursor(&qh);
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

impl PointerConstraintsHandler for App {
    fn confined(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &ZwpConfinedPointerV1, _: &WlSurface, _: &WlPointer) {}

    fn unconfined(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &ZwpConfinedPointerV1, _: &WlSurface, _: &WlPointer) {}

    /// The compositor locked the pointer: hide the local cursor.
    fn locked(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &ZwpLockedPointerV1, _: &WlSurface, _: &WlPointer) {
        if !self.rel.locked {
            eprintln!("relative mouse on (Ctrl+Alt+M releases the pointer)");
        }
        self.rel.locked = true;
        self.apply_cursor(qh);
    }

    /// Unlocked for now (the pointer left, or the compositor's own escape); a persistent
    /// lock comes back when the pointer returns, until Ctrl+Alt+M.
    fn unlocked(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &ZwpLockedPointerV1, _: &WlSurface, _: &WlPointer) {
        self.rel.locked = false;
        self.apply_cursor(qh);
    }
}

impl RelativePointerHandler for App {
    /// Motion while locked: send the unaccelerated deltas, keeping fractions for later.
    fn relative_pointer_motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &ZwpRelativePointerV1, _: &WlPointer, ev: RelativeMotionEvent) {
        if !self.rel.locked {
            return;
        }
        let (x, y) = (self.rel.rest.0 + ev.delta_unaccel.0, self.rel.rest.1 + ev.delta_unaccel.1);
        let (dx, dy) = (x.trunc(), y.trunc());
        self.rel.rest = (x - dx, y - dy);
        if dx != 0.0 || dy != 0.0 {
            self.send(InputEvent::RelMove { dx: dx as i32, dy: dy as i32 });
        }
    }
}

smithay_client_toolkit::delegate_pointer_constraints!(App);
smithay_client_toolkit::delegate_relative_pointer!(App);
