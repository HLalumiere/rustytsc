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
    name: Option<gio::OwnerId>,
    /// The windows hidden there, brought back together.
    hidden: RefCell<Vec<glib::WeakRef<gtk::Window>>>,
}

impl Tray {
    /// Show the icon; clicking it calls the launcher's `show_from_tray`.
    pub fn new(launcher: Weak<Launcher>) -> Option<Tray> {
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
        let info = gio::DBusNodeInfo::for_xml(ITEM_XML).ok()?.lookup_interface("org.kde.StatusNotifierItem")?;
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
            .build()
            .ok()?;
        // A well-known name, given to the watcher once ours.
        let name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
        let owner = gio::bus_own_name_on_connection(
            &bus,
            &name,
            gio::BusNameOwnerFlags::NONE,
            |bus, name| {
                let args = (name,).to_variant();
                bus.call(Some(WATCHER), WATCHER_PATH, WATCHER, "RegisterStatusNotifierItem", Some(&args), None, gio::DBusCallFlags::NONE, 2000, gio::Cancellable::NONE, |r| {
                    if let Err(e) = r {
                        eprintln!("tray: the notification area didn't take the icon: {e}");
                    }
                });
            },
            |_, _| {},
        );
        eprintln!("tray: icon shown");
        Some(Tray { bus, object: Some(object), name: Some(owner), hidden: Default::default() })
    }

    /// Hide `win` there.
    pub fn hide(&self, win: &gtk::Window) {
        crate::surfaces::hide(win);
        self.hidden.borrow_mut().push(win.downgrade());
    }

    /// Whether `win` is hidden there.
    pub fn holds(&self, win: &gtk::Window) -> bool {
        self.hidden.borrow().iter().any(|w| w.upgrade().as_ref() == Some(win))
    }

    /// The windows hidden there, still open.
    pub fn take_hidden(&self) -> Vec<gtk::Window> {
        self.hidden.borrow_mut().drain(..).filter_map(|w| w.upgrade()).collect()
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // The watcher drops the item when its name goes.
        if let Some(n) = self.name.take() {
            gio::bus_unown_name(n);
        }
        if let Some(o) = self.object.take() {
            let _ = self.bus.unregister_object(o);
        }
        eprintln!("tray: icon gone");
    }
}

/// Make `win`'s minimize button (GTK's, in its header bar) call `win.minimize-to-tray`
/// instead, which the launcher gives it. GTK rebuilds the buttons when the layout
/// changes, so this runs again then.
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
    let hooked = Rc::new(Cell::new(false));
    win.connect_map(move |w| {
        apply(w.upcast_ref());
        // Once per window: its controls are built by now.
        if !hooked.replace(true) {
            hook_controls(w.upcast_ref());
        }
    });
}
