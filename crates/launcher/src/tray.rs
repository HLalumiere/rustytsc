//! The notification area: with ☰ › Preferences… › "Minimize to the notification area",
//! minimizing the manager or a connection dialog hides it there, as an icon that
//! brings the hidden windows back when clicked. Session windows minimize as usual.
//!
//! GTK has no API for it: the icon is a StatusNotifierItem on the session bus, which
//! KDE, most panels and GNOME's AppIndicator extension show (WSLg and plain GNOME have
//! none, and the preference is greyed there). Wayland doesn't tell an app when the
//! compositor minimizes it, so it is the window's own minimize button (GTK's, in our
//! header bar) that hides it.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::app::Launcher;

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM_PATH: &str = "/StatusNotifierItem";

const ITEM_XML: &str = r#"<node>
  <interface name="org.kde.StatusNotifierItem">
    <property name="Category" type="s" access="read"/>
    <property name="Id" type="s" access="read"/>
    <property name="Title" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="IconName" type="s" access="read"/>
    <property name="IconPixmap" type="a(iiay)" access="read"/>
    <property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
    <property name="ItemIsMenu" type="b" access="read"/>
    <method name="Activate"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
    <method name="SecondaryActivate"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
    <method name="ContextMenu"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
    <method name="Scroll"><arg name="delta" type="i" direction="in"/><arg name="orientation" type="s" direction="in"/></method>
    <signal name="NewIcon"/>
    <signal name="NewStatus"><arg name="status" type="s"/></signal>
  </interface>
</node>"#;

/// Whether the desktop shows StatusNotifierItems: a watcher on the session bus with a
/// host (a panel) registered. Asked each time (a panel can come and go).
pub fn available() -> bool {
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else { return false };
    let args = (WATCHER, "IsStatusNotifierHostRegistered").to_variant();
    let reply = bus.call_sync(Some(WATCHER), WATCHER_PATH, "org.freedesktop.DBus.Properties", "Get", Some(&args), None, gio::DBusCallFlags::NONE, 500, gio::Cancellable::NONE);
    reply.ok().and_then(|r| r.child_value(0).as_variant()).and_then(|v| v.get::<bool>()).unwrap_or(false)
}

/// The app's icon as StatusNotifierItem pixels: ARGB, one byte each, in that order.
fn icon_pixmap() -> Vec<(i32, i32, Vec<u8>)> {
    let png = include_bytes!("../../../data/icons/hicolor/64x64/apps/io.github.hlalumiere.rustytsc.png");
    let Ok(tex) = gdk::Texture::from_bytes(&glib::Bytes::from_static(png)) else { return Vec::new() };
    let mut d = gdk::TextureDownloader::new(&tex);
    d.set_format(gdk::MemoryFormat::A8r8g8b8);
    let (bytes, stride) = d.download_bytes();
    let (w, h) = (tex.width() as usize, tex.height() as usize);
    let mut out = Vec::with_capacity(w * h * 4);
    for row in 0..h {
        out.extend_from_slice(&bytes[row * stride..row * stride + w * 4]);
    }
    vec![(w as i32, h as i32, out)]
}

/// The icon while windows are hidden in the notification area.
pub struct Tray {
    bus: gio::DBusConnection,
    object: Option<gio::RegistrationId>,
    /// Stops watching the watcher (which brings the windows back if it goes). A closure:
    /// gio's `WatcherId` for names can't be named.
    unwatch: Option<Box<dyn FnOnce()>>,
    /// The windows hidden there, brought back together, each with its handler that
    /// notices when something else shows it again.
    hidden: Rc<RefCell<Vec<Hidden>>>,
    launcher: Weak<Launcher>,
}

struct Hidden {
    win: glib::WeakRef<gtk::Window>,
    shown: glib::SignalHandlerId,
}

impl Hidden {
    /// The window, still open, and no longer watched.
    fn release(self) -> Option<gtk::Window> {
        let w = self.win.upgrade()?;
        w.disconnect(self.shown);
        Some(w)
    }
}

impl Tray {
    /// Show the icon; clicking it calls the launcher's `show_from_tray`.
    pub fn new(launcher: Weak<Launcher>) -> Option<Tray> {
        let back = launcher.clone();
        let owner = launcher.clone();
        let info = gio::DBusNodeInfo::for_xml(ITEM_XML).ok()?.lookup_interface("org.kde.StatusNotifierItem")?;
        // A connection of its own: the watcher drops the item when it closes.
        let address = gio::dbus_address_get_for_bus_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
        let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
        let bus = gio::DBusConnection::for_address_sync(&address, flags, None, gio::Cancellable::NONE).ok()?;
        let object = bus
            .register_object(ITEM_PATH, &info)
            .method_call(move |_, _, _, _, method, _, invocation| {
                if matches!(method, "Activate" | "SecondaryActivate" | "ContextMenu") {
                    let l = launcher.clone();
                    glib::idle_add_local_once(move || {
                        if let Some(l) = l.upgrade() {
                            l.show_from_tray();
                        }
                    });
                }
                invocation.return_value(None);
            })
            .property(|_, _, _, _, name| match name {
                "Category" => "ApplicationStatus".to_variant(),
                "Id" => "rustytsc".to_variant(),
                "Title" => "rustytsc".to_variant(),
                "Status" => "Active".to_variant(),
                "IconName" => promptproto::APP_ID.to_variant(),
                "IconPixmap" => icon_pixmap().to_variant(),
                "ToolTip" => (String::new(), Vec::<(i32, i32, Vec<u8>)>::new(), "rustytsc".to_string(), "Click to show its windows again".to_string()).to_variant(),
                "ItemIsMenu" => false.to_variant(),
                _ => "".to_variant(),
            })
            .build();
        let Ok(object) = object else {
            let _ = bus.close_sync(gio::Cancellable::NONE);
            return None;
        };
        // Given to the watcher by the connection's unique name: owning a well-known one
        // (org.kde.StatusNotifierItem-<pid>-1) needs a permission the Flatpak doesn't have.
        // Not taken, the window isn't hidden: nothing would bring it back.
        let unique = bus.unique_name().unwrap_or_default();
        let args = (unique.as_str(),).to_variant();
        if let Err(e) = bus.call_sync(Some(WATCHER), WATCHER_PATH, WATCHER, "RegisterStatusNotifierItem", Some(&args), None, gio::DBusCallFlags::NONE, 2000, gio::Cancellable::NONE) {
            eprintln!("tray: the notification area didn't take the icon: {e}");
            let _ = bus.unregister_object(object);
            let _ = bus.close_sync(gio::Cancellable::NONE);
            return None;
        }
        // The icon goes with the watcher (a panel that quits or crashes): the windows come back.
        let watch = gio::bus_watch_name_on_connection(&bus, WATCHER, gio::BusNameWatcherFlags::NONE, |_, _, _| {}, move |_, _| {
            let l = back.clone();
            glib::idle_add_local_once(move || {
                if let Some(l) = l.upgrade() {
                    eprintln!("tray: the notification area went away");
                    l.show_from_tray();
                }
            });
        });
        eprintln!("tray: icon shown");
        let unwatch: Box<dyn FnOnce()> = Box::new(move || gio::bus_unwatch_name(watch));
        Some(Tray { bus, object: Some(object), unwatch: Some(unwatch), hidden: Default::default(), launcher: owner })
    }

    /// Hide `win` there. Shown again by something else (`rustytsc --manager`, a
    /// session's end), it is no longer the tray's; with none left there, the icon goes.
    pub fn hide(&self, win: &gtk::Window) {
        crate::surfaces::hide(win);
        let (hidden, launcher) = (Rc::downgrade(&self.hidden), self.launcher.clone());
        let shown = win.connect_visible_notify(move |w| {
            let Some(hidden) = hidden.upgrade() else { return };
            if !w.is_visible() {
                return;
            }
            let mine = {
                let mut list = hidden.borrow_mut();
                let at = list.iter().position(|h| h.win.upgrade().as_ref() == Some(w));
                at.map(|i| list.remove(i))
            };
            // Disconnected after the borrow: this handler is the one it removes.
            if let Some(h) = mine {
                h.release();
            }
            if hidden.borrow().is_empty() {
                let (hidden, launcher) = (Rc::downgrade(&hidden), launcher.clone());
                glib::idle_add_local_once(move || {
                    // Still this tray, and still nothing in it (no window hidden meanwhile).
                    if let (Some(hidden), Some(l)) = (hidden.upgrade(), launcher.upgrade()) {
                        if hidden.borrow().is_empty() {
                            l.show_from_tray();
                        }
                    }
                });
            }
        });
        self.hidden.borrow_mut().push(Hidden { win: win.downgrade(), shown });
    }

    /// Whether `win` is hidden there.
    pub fn holds(&self, win: &gtk::Window) -> bool {
        !win.is_visible() && self.hidden.borrow().iter().any(|h| h.win.upgrade().as_ref() == Some(win))
    }

    /// `win` goes for good: no longer hidden there. Returns whether it was the last one.
    pub fn forget(&self, win: &gtk::Window) -> bool {
        let gone = {
            let mut list = self.hidden.borrow_mut();
            let at = list.iter().position(|h| h.win.upgrade().as_ref() == Some(win));
            at.map(|i| list.remove(i))
        };
        // Released after the borrow, as in `hide`.
        gone.and_then(Hidden::release).is_some() && self.hidden.borrow().is_empty()
    }

    /// The windows hidden there, still open.
    pub fn take_hidden(&self) -> Vec<gtk::Window> {
        let taken: Vec<Hidden> = self.hidden.borrow_mut().drain(..).collect();
        taken.into_iter().filter_map(Hidden::release).collect()
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        if let Some(f) = self.unwatch.take() {
            f();
        }
        if let Some(o) = self.object.take() {
            let _ = self.bus.unregister_object(o);
        }
        for h in self.hidden.borrow_mut().drain(..) {
            h.release();
        }
        // The watcher drops the item when its connection goes.
        self.bus.close(gio::Cancellable::NONE, |_| {});
        eprintln!("tray: icon gone");
    }
}

/// The window properties whose change makes GTK's window controls rebuild their buttons
/// (gtkwindowcontrols.c), the minimize one with its own action again.
const REBUILDS: [&str; 6] = ["deletable", "icon-name", "modal", "resizable", "scale-factor", "transient-for"];

/// Make `win`'s minimize button (GTK's, in its header bar) call `win.minimize-to-tray`
/// instead, which the launcher gives it. GTK rebuilds the buttons when the layout
/// changes, when the desktop's button layout changes, and when one of [`REBUILDS`]
/// changes (the dialog's Show Options makes it resizable), so this runs again then.
pub fn hook_minimize(win: &gtk::Window) {
    fn apply(w: &gtk::Widget) {
        if w.is::<gtk::WindowControls>() {
            let mut c = w.first_child();
            while let Some(b) = c {
                if b.has_css_class("minimize") {
                    if let Some(b) = b.downcast_ref::<gtk::Button>() {
                        b.set_action_name(Some("win.minimize-to-tray"));
                    }
                }
                c = b.next_sibling();
            }
            return;
        }
        let mut c = w.first_child();
        while let Some(child) = c {
            apply(&child);
            c = child.next_sibling();
        }
    }
    fn hook_controls(w: &gtk::Widget) {
        if let Some(wc) = w.downcast_ref::<gtk::WindowControls>() {
            wc.connect_decoration_layout_notify(|wc| {
                let wc = wc.clone();
                glib::idle_add_local_once(move || apply(wc.upcast_ref()));
            });
        }
        let mut c = w.first_child();
        while let Some(child) = c {
            hook_controls(&child);
            c = child.next_sibling();
        }
    }
    // After GTK's rebuild, once however many changes come together.
    let pending = Rc::new(Cell::new(false));
    let again = move |w: &gtk::Window| {
        if !pending.replace(true) {
            let (pending, w) = (pending.clone(), w.downgrade());
            glib::idle_add_local_once(move || {
                pending.set(false);
                if let Some(w) = w.upgrade() {
                    apply(w.upcast_ref());
                }
            });
        }
    };
    {
        let again = again.clone();
        win.connect_notify_local(None, move |w, p| {
            if REBUILDS.contains(&p.name()) {
                again(w);
            }
        });
    }
    {
        let w = win.downgrade();
        let settings = win.settings();
        let id = settings.connect_gtk_decoration_layout_notify(move |_| {
            if let Some(w) = w.upgrade() {
                again(&w);
            }
        });
        // The settings outlive the window.
        let id = RefCell::new(Some(id));
        win.connect_destroy(move |_| {
            if let Some(id) = id.take() {
                settings.disconnect(id);
            }
        });
    }
    let hooked = Rc::new(Cell::new(false));
    win.connect_map(move |w| {
        apply(w.upcast_ref());
        // Once per window: its controls are built by now.
        if !hooked.replace(true) {
            hook_controls(w.upcast_ref());
        }
    });
}
