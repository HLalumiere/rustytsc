//! A session in a window of its own, of the same kind as the manager's: a libadwaita
//! window whose header bar has minimize, maximize and close and a menu (Move to Tab,
//! Full Screen, Ctrl+Alt+Del, Disconnect), around the session's viewport. The session
//! draws into shared buffers for it, as for a tab (PLAN.md "The app" §5); full screen
//! on several monitors and RemoteApp keep the session's own windows.
//!
//! The viewport moves between a tab and a window without reconnecting: the widget is
//! taken out of one and put in the other.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::app::Launcher;
use crate::viewport::Viewport;

/// The window's size when the connection doesn't say, in logical pixels.
const DEFAULT: (i32, i32) = (1280, 800);
/// Room for the header bar above the desktop, in logical pixels.
const HEADER: i32 = 47;
/// In full screen, the header bar shows while the pointer is this close to the top.
const REVEAL_EDGE: f64 = 3.0;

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

    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(v.widget()));
    win.set_content(Some(&view));

    {
        let (l, v, view, win2) = (l.clone(), v.clone(), view.clone(), win.clone());
        add_action(&win, "to-tab", move || {
            // Taken out, the window goes without ending the session, and a tab shows it.
            view.set_content(None::<&gtk::Widget>);
            win2.destroy();
            l.show_in_tab(&v);
        });
    }
    {
        let w = win.clone();
        add_action(&win, "fullscreen", move || toggle_fullscreen(&w));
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
    // Full screen: the desktop takes the whole screen and the header bar shows over it
    // while the pointer is at the top edge.
    {
        let view2 = view.clone();
        win.connect_fullscreened_notify(move |w| {
            let full = w.is_fullscreen();
            view2.set_extend_content_to_top_edge(full);
            view2.set_reveal_top_bars(!full);
        });
        let motion = gtk::EventControllerMotion::new();
        motion.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (w, view2) = (win.clone(), view.clone());
        motion.connect_motion(move |_, _, y| {
            if w.is_fullscreen() {
                if y <= REVEAL_EDGE {
                    view2.set_reveal_top_bars(true);
                } else if y > f64::from(HEADER) + 12.0 && view2.reveals_top_bars() {
                    view2.set_reveal_top_bars(false);
                }
            }
        });
        view.add_controller(motion);
    }
    crate::window::fix_app_id(win.upcast_ref());
    crate::wslg::fix_popups(win.upcast_ref());
    win.present();
    v.widget().grab_focus();
    win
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
