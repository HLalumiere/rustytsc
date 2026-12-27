//! The pointer held in a window: locked, its motion as the mouse's own, or kept inside a
//! part of it: for the relative mouse in a tab. GTK has no call for either, so this asks the compositor itself
//! (`zwp_pointer_constraints_v1`, `zwp_relative_pointer_v1`), on GTK's connection with an
//! event queue of our own: GTK reads the socket, which fills every queue on it, and a watch
//! on the same descriptor then hands ours out.

use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::RefCell;
use std::os::fd::{AsFd, AsRawFd};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_compositor::{self, WlCompositor};
use wayland_client::protocol::wl_region::{self, WlRegion};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_confined_pointer_v1::{self, ZwpConfinedPointerV1};
use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_locked_pointer_v1::{self, ZwpLockedPointerV1};
use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_pointer_constraints_v1::{self, Lifetime, ZwpPointerConstraintsV1};
use wayland_protocols::wp::relative_pointer::zv1::client::zwp_relative_pointer_manager_v1::{self, ZwpRelativePointerManagerV1};
use wayland_protocols::wp::relative_pointer::zv1::client::zwp_relative_pointer_v1::{self, ZwpRelativePointerV1};

/// What a hold tells.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    /// The compositor holds the pointer.
    Held,
    /// It let it go: this hold is over.
    Freed,
    /// The mouse moved by this, in its own counts (no acceleration).
    Moved(f64, f64),
}

/// A place in a surface, in its own units: x, y, width, height.
pub type Rect = (i32, i32, i32, i32);

enum Kind {
    Locked(ZwpLockedPointerV1),
    /// Kept in that place.
    Inside(ZwpConfinedPointerV1, Rect),
}

/// The pointer held in a window (once [`Event::Held`] says so), until dropped.
pub struct Lock {
    conn: Connection,
    kind: Kind,
    qh: QueueHandle<Heard>,
    relative: ZwpRelativePointerV1,
    watch: Option<glib::SourceId>,
}

/// The constraints, the relative pointers, and what makes a region.
type Managers = (ZwpPointerConstraintsV1, ZwpRelativePointerManagerV1, WlCompositor);

thread_local! {
    /// The compositor's globals, bound at the first hold (GTK has one display).
    static MANAGERS: RefCell<Option<Managers>> = const { RefCell::new(None) };
}

impl Lock {
    /// Ask to lock the pointer where it is, in `surface`, which it must be over, or to keep
    /// it `inside` that place there. `on` hears what comes of it; it may drop the hold. A
    /// surface takes one hold at a time: the one before must be dropped first.
    pub fn new(surface: &gdk::Surface, inside: Option<Rect>, on: impl Fn(Event) + 'static) -> Result<Lock, String> {
        use gdk_wayland::prelude::WaylandSurfaceExtManual;
        const NOT_WAYLAND: &str = "the app isn't a Wayland window";
        let pointer = surface.display().default_seat().and_then(|s| s.pointer()).ok_or("no mouse")?;
        let pointer = pointer.downcast::<gdk_wayland::WaylandDevice>().map_err(|_| NOT_WAYLAND)?.wl_pointer().ok_or("no mouse")?;
        let surface = surface.downcast_ref::<gdk_wayland::WaylandSurface>().ok_or(NOT_WAYLAND)?.wl_surface().ok_or("no surface")?;
        let conn = Connection::from_backend(surface.backend().upgrade().ok_or("no connection")?);
        let (constraints, relatives, compositor) = managers(&conn)?;
        let mut queue = conn.new_event_queue::<Heard>();
        let qh = queue.handle();
        let relative = relatives.get_relative_pointer(&pointer, &qh, ());
        let kind = match inside {
            None => Kind::Locked(constraints.lock_pointer(&surface, &pointer, None, Lifetime::Oneshot, &qh, ())),
            Some(rect) => {
                let region = region(&compositor, &qh, rect);
                let c = constraints.confine_pointer(&surface, &pointer, Some(&region), Lifetime::Oneshot, &qh, ());
                region.destroy();
                Kind::Inside(c, rect)
            }
        };
        let mut lock = Lock { conn: conn.clone(), kind, qh, relative, watch: None };
        conn.flush().map_err(|e| e.to_string())?;
        let mut heard = Heard::default();
        let fd = conn.backend().poll_fd().as_fd().as_raw_fd();
        lock.watch = Some(glib_unix::unix_fd_add_local(fd, glib::IOCondition::IN, move |_, _| {
            // An error is the connection's end, which GTK sees too.
            let _ = conn.backend().dispatch_inner_queue();
            let _ = queue.dispatch_pending(&mut heard);
            for e in heard.0.drain(..) {
                on(e);
            }
            glib::ControlFlow::Continue
        }));
        Ok(lock)
    }

    /// The place to keep the pointer in moved (from the surface's next commit on). Nothing
    /// for a locked pointer.
    pub fn keep_inside(&mut self, rect: Rect) {
        let Kind::Inside(c, now) = &mut self.kind else { return };
        if *now == rect {
            return;
        }
        let Some((_, _, compositor)) = MANAGERS.with_borrow(Clone::clone) else { return };
        *now = rect;
        let region = region(&compositor, &self.qh, rect);
        c.set_region(Some(&region));
        region.destroy();
        let _ = self.conn.flush();
    }
}

fn region(compositor: &WlCompositor, qh: &QueueHandle<Heard>, (x, y, w, h): Rect) -> WlRegion {
    let r = compositor.create_region(qh, ());
    r.add(x, y, w, h);
    r
}

impl Drop for Lock {
    fn drop(&mut self) {
        if let Some(w) = self.watch.take() {
            w.remove();
        }
        match &self.kind {
            Kind::Locked(l) => l.destroy(),
            Kind::Inside(c, _) => c.destroy(),
        }
        self.relative.destroy();
        let _ = self.conn.flush();
    }
}

fn managers(conn: &Connection) -> Result<Managers, String> {
    if let Some(m) = MANAGERS.with_borrow(Clone::clone) {
        return Ok(m);
    }
    let (globals, queue) = registry_queue_init::<Heard>(conn).map_err(|e| e.to_string())?;
    let qh = queue.handle();
    let none = |_| "this compositor has no pointer lock (zwp_pointer_constraints_v1 / zwp_relative_pointer_manager_v1)".to_string();
    let m = (globals.bind(&qh, 1..=1, ()).map_err(none)?, globals.bind(&qh, 1..=1, ()).map_err(none)?, globals.bind(&qh, 1..=1, ()).map_err(|e| e.to_string())?);
    MANAGERS.set(Some(m.clone()));
    Ok(m)
}

/// The events not handed on yet.
#[derive(Default)]
struct Heard(Vec<Event>);

impl Dispatch<ZwpLockedPointerV1, ()> for Heard {
    fn event(heard: &mut Self, _: &ZwpLockedPointerV1, ev: zwp_locked_pointer_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            zwp_locked_pointer_v1::Event::Locked => heard.0.push(Event::Held),
            zwp_locked_pointer_v1::Event::Unlocked => heard.0.push(Event::Freed),
            _ => {}
        }
    }
}

impl Dispatch<ZwpConfinedPointerV1, ()> for Heard {
    fn event(heard: &mut Self, _: &ZwpConfinedPointerV1, ev: zwp_confined_pointer_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            zwp_confined_pointer_v1::Event::Confined => heard.0.push(Event::Held),
            zwp_confined_pointer_v1::Event::Unconfined => heard.0.push(Event::Freed),
            _ => {}
        }
    }
}

impl Dispatch<WlCompositor, ()> for Heard {
    fn event(_: &mut Self, _: &WlCompositor, _: wl_compositor::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlRegion, ()> for Heard {
    fn event(_: &mut Self, _: &WlRegion, _: wl_region::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ZwpRelativePointerV1, ()> for Heard {
    fn event(heard: &mut Self, _: &ZwpRelativePointerV1, ev: zwp_relative_pointer_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion { dx_unaccel, dy_unaccel, .. } = ev {
            heard.0.push(Event::Moved(dx_unaccel, dy_unaccel));
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Heard {
    fn event(_: &mut Self, _: &WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ZwpPointerConstraintsV1, ()> for Heard {
    fn event(_: &mut Self, _: &ZwpPointerConstraintsV1, _: zwp_pointer_constraints_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ZwpRelativePointerManagerV1, ()> for Heard {
    fn event(_: &mut Self, _: &ZwpRelativePointerManagerV1, _: zwp_relative_pointer_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
