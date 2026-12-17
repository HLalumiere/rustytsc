//! A session in a window of its own, of the same kind as the manager's: a libadwaita
//! window whose header bar has minimize, maximize and close and a menu (Move to Tab,
//! Full Screen, Ctrl+Alt+Del, Disconnect), around the session's viewport; in full
//! screen no header bar, and mstsc's connection bar over the desktop instead. The session
//! draws into shared buffers for it, as for a tab (PLAN.md "The app" §5); full screen
//! on several monitors and RemoteApp keep the session's own windows.
//!
//! The viewport moves between a tab and a window without reconnecting: the widget is
//! taken out of one and put in the other.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::app::Launcher;
use crate::viewport::Viewport;

/// The window's size when the connection doesn't say, in logical pixels.
const DEFAULT: (i32, i32) = (1280, 800);
/// Room for the header bar above the desktop, in logical pixels.
const HEADER: i32 = 47;
/// In full screen, the connection bar comes while the pointer is this close to the top.
const REVEAL_EDGE: f64 = 3.0;
/// Unpinned, the connection bar goes this long after it came or the pointer left it.
const HIDE_AFTER_MS: u64 = 1500;

/// Show viewport `v` in a new window, with room for about `size` device pixels of
/// desktop if given (within the screen).
pub fn open(l: &Rc<Launcher>, v: &Viewport, size: Option<(u32, u32)>) -> adw::ApplicationWindow {
    let win = adw::ApplicationWindow::builder().application(&l.app).title(title(&v.name())).build();
    win.set_widget_name(WINDOW_NAME);
    let (w, h) = logical_size(size);
    win.set_default_size(w, h + HEADER);

    let header = crate::manager::header_bar();
    let menu = gio::Menu::new();
    menu.append(Some("Move to _Tab"), Some("win.to-tab"));
    menu.append(Some("_Full Screen"), Some("win.fullscreen"));
    menu.append(Some("Send Ctrl+Alt+_Del"), Some("win.ctrl-alt-del"));
    let last = gio::Menu::new();
    last.append(Some("_Disconnect"), Some("win.disconnect"));
    menu.append_section(None, &last);
    let button = gtk::MenuButton::builder().icon_name("open-menu-symbolic").menu_model(&menu).tooltip_text("Session menu").build();
    header.pack_end(&button);

    // The desktop, and over it in full screen the connection bar.
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(v.widget()));
    let bar = ConnectionBar::new(&v.name());
    overlay.add_overlay(&bar.revealer);

    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&overlay));
    win.set_content(Some(&view));

    {
        let (l, v, overlay, win2) = (l.clone(), v.clone(), overlay.clone(), win.clone());
        add_action(&win, "to-tab", move || {
            // Taken out, the window goes without ending the session, and a tab shows it.
            overlay.set_child(None::<&gtk::Widget>);
            win2.destroy();
            l.show_in_tab(&v);
        });
    }
    {
        let w = win.clone();
        add_action(&win, "fullscreen", move || toggle_fullscreen(&w));
    }
    {
        let w = win.clone();
        add_action(&win, "minimize", move || w.minimize());
    }
    {
        let w = win.clone();
        add_action(&win, "close", move || w.close());
    }
    {
        let v = v.clone();
        add_action(&win, "ctrl-alt-del", move || v.ctrl_alt_del());
    }
    {
        let v = v.clone();
        add_action(&win, "disconnect", move || v.disconnect());
    }
    {
        let v = v.clone();
        win.connect_close_request(move |_| {
            v.disconnect();
            glib::Propagation::Proceed
        });
    }
    // Full screen: no title bar (its window buttons have no place there: maximize and
    // restore on a full-screen window made GTK draw at the old size before the
    // compositor had left full screen, and the compositor closed the connection). The
    // connection bar takes its place, as in mstsc.
    {
        let (view2, bar2) = (view.clone(), bar.clone());
        win.connect_fullscreened_notify(move |w| {
            let full = w.is_fullscreen();
            view2.set_extend_content_to_top_edge(full);
            view2.set_reveal_top_bars(!full);
            bar2.set_shown(full);
        });
        let motion = gtk::EventControllerMotion::new();
        motion.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (w, bar2) = (win.clone(), bar.clone());
        motion.connect_motion(move |_, _, y| {
            if w.is_fullscreen() && y <= REVEAL_EDGE {
                bar2.come();
            }
        });
        overlay.add_controller(motion);
    }
    // A test aid: `RUSTYTSC_DEBUG_WINDOW=fullscreen` enters full screen after 3 s and
    // leaves it after 6 s, to check that path without a hand on the mouse.
    if std::env::var("RUSTYTSC_DEBUG_WINDOW").is_ok_and(|m| m == "fullscreen") {
        for (secs, full) in [(3, true), (6, false)] {
            let w = win.downgrade();
            glib::timeout_add_seconds_local_once(secs, move || {
                if let Some(w) = w.upgrade() {
                    eprintln!("debug: {} full screen", if full { "entering" } else { "leaving" });
                    if full {
                        w.fullscreen();
                    } else {
                        w.unfullscreen();
                    }
                }
            });
        }
    }
    crate::window::fix_app_id(win.upcast_ref());
    crate::wslg::fix_popups(win.upcast_ref());
    win.present();
    v.widget().grab_focus();
    win
}

/// The bar at the top of a full-screen session, as mstsc's: pin, the connection's
/// name, minimize, restore (leave full screen) and close. Pinned it stays; unpinned it
/// slides away after a moment and comes back at the top edge.
#[derive(Clone)]
struct ConnectionBar {
    revealer: gtk::Revealer,
    pin: gtk::ToggleButton,
    /// Showing at all (full screen).
    shown: Rc<Cell<bool>>,
    hovered: Rc<Cell<bool>>,
    hide: Rc<RefCell<Option<glib::SourceId>>>,
}

impl ConnectionBar {
    fn new(name: &str) -> ConnectionBar {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        row.add_css_class("toolbar");
        row.add_css_class("osd");
        row.add_css_class("connection-bar");
        let pin = gtk::ToggleButton::builder().icon_name("view-pin-symbolic").tooltip_text("Pin the connection bar").active(true).build();
        pin.add_css_class("flat");
        let label = gtk::Label::new(Some(name));
        label.add_css_class("heading");
        label.set_hexpand(true);
        label.set_margin_start(24);
        label.set_margin_end(24);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        row.append(&pin);
        row.append(&label);
        for (icon, tip, action) in [
            ("window-minimize-symbolic", "Minimize", "win.minimize"),
            ("view-restore-symbolic", "Leave Full Screen (Ctrl+Alt+Enter)", "win.fullscreen"),
            ("window-close-symbolic", "Disconnect", "win.close"),
        ] {
            let b = gtk::Button::builder().icon_name(icon).tooltip_text(tip).action_name(action).build();
            b.add_css_class("flat");
            row.append(&b);
        }
        let revealer = gtk::Revealer::builder()
            .child(&row)
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(250)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Start)
            .reveal_child(false)
            .visible(false)
            .build();
        row.set_size_request(480, -1);
        let bar = ConnectionBar { revealer, pin, shown: Rc::default(), hovered: Rc::default(), hide: Rc::default() };
        let over = gtk::EventControllerMotion::new();
        {
            let b = bar.clone();
            over.connect_enter(move |_, _, _| b.hovered.set(true));
            let b = bar.clone();
            over.connect_leave(move |_| {
                b.hovered.set(false);
                b.hide_soon();
            });
        }
        row.add_controller(over);
        {
            let b = bar.clone();
            bar.pin.connect_toggled(move |p| {
                p.set_tooltip_text(Some(if p.is_active() { "Unpin the connection bar" } else { "Pin the connection bar" }));
                b.hide_soon();
            });
        }
        bar.pin.set_tooltip_text(Some("Unpin the connection bar"));
        bar
    }

    /// Full screen began (`true`) or ended.
    fn set_shown(&self, shown: bool) {
        self.shown.set(shown);
        self.revealer.set_visible(shown);
        self.revealer.set_reveal_child(shown);
        if shown {
            self.hide_soon();
        }
    }

    /// The pointer reached the top edge.
    fn come(&self) {
        if self.shown.get() && !self.revealer.reveals_child() {
            self.revealer.set_reveal_child(true);
            self.hide_soon();
        }
    }

    /// Slide away in a moment, unless pinned or under the pointer by then.
    fn hide_soon(&self) {
        if let Some(t) = self.hide.borrow_mut().take() {
            t.remove();
        }
        if self.pin.is_active() {
            return;
        }
        let b = self.clone();
        let t = glib::timeout_add_local_once(std::time::Duration::from_millis(HIDE_AFTER_MS), move || {
            b.hide.borrow_mut().take();
            if !b.pin.is_active() && !b.hovered.get() {
                b.revealer.set_reveal_child(false);
            }
        });
        *self.hide.borrow_mut() = Some(t);
    }
}

/// Full screen and back, for the window `widget` is in; false if it is in none of ours.
pub fn toggle_fullscreen_of(widget: &gtk::Widget) -> bool {
    window_of(widget).map(|w| toggle_fullscreen(&w)).is_some()
}

/// The session window `widget` is in, if any.
pub fn window_of(widget: &gtk::Widget) -> Option<adw::ApplicationWindow> {
    widget.root()?.downcast::<adw::ApplicationWindow>().ok().filter(|w| w.widget_name() == WINDOW_NAME)
}

/// Marks our session windows among the app's.
const WINDOW_NAME: &str = "rustytsc-session";

fn title(name: &str) -> String {
    format!("{name} - rustytsc")
}

fn toggle_fullscreen(w: &adw::ApplicationWindow) {
    if w.is_fullscreen() {
        w.unfullscreen();
    } else {
        w.fullscreen();
    }
}

fn add_action(win: &adw::ApplicationWindow, name: &str, f: impl Fn() + 'static) {
    let a = gio::SimpleAction::new(name, None);
    a.connect_activate(move |_, _| f());
    win.add_action(&a);
}

/// `size` device pixels as logical ones on the first monitor, within 90 % of it;
/// [`DEFAULT`] without one.
fn logical_size(size: Option<(u32, u32)>) -> (i32, i32) {
    let monitor = gdk::Display::default().and_then(|d| d.monitors().item(0)).and_then(|m| m.downcast::<gdk::Monitor>().ok());
    let scale = monitor.as_ref().map_or(1.0, |m| m.scale());
    let room = monitor.map(|m| m.geometry()).map(|g| ((g.width() as f64 * 0.9) as i32, (g.height() as f64 * 0.9) as i32 - HEADER));
    fit(size, scale, room)
}

fn fit(size: Option<(u32, u32)>, scale: f64, room: Option<(i32, i32)>) -> (i32, i32) {
    let (w, h) = match size {
        Some((w, h)) if w > 0 && h > 0 => ((f64::from(w) / scale.max(0.25)).round() as i32, (f64::from(h) / scale.max(0.25)).round() as i32),
        _ => DEFAULT,
    };
    match room {
        Some((rw, rh)) if rw > 0 && rh > 0 => (w.min(rw), h.min(rh)),
        _ => (w, h),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_size_from_the_desktop() {
        assert_eq!(fit(Some((1600, 900)), 1.0, Some((3000, 2000))), (1600, 900));
        assert_eq!(fit(Some((3200, 1800)), 2.0, None), (1600, 900));
        assert_eq!(fit(Some((4000, 3000)), 1.0, Some((2304, 1250))), (2304, 1250));
        assert_eq!(fit(None, 1.0, None), DEFAULT);
    }
}
