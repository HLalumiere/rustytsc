//! A session in a window of its own, of the same kind as the manager's: a libadwaita
//! window whose header bar has minimize, maximize and close and a menu (Move to Tab,
//! Full Screen, Statistics, Save to Directory, Next and Previous Monitor, Ctrl+Alt+Del,
//! Disconnect), around
//! the session's viewport. With several remote monitors it shows one at a time, as the
//! session's own window did, and says which in its title. Full screen is
//! the session's own window, as before (its connection bar): this one hides meanwhile. The session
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
use hostproto::{Capabilities, Marks, Scaling};

/// The window's size when the connection doesn't say, in logical pixels.
const DEFAULT: (i32, i32) = (1280, 800);

/// Show viewport `v` in a new window, with room for about `size` device pixels of
/// desktop if given (within the screen: `monitor`, where the window it was started from
/// is, see [`monitor_of`]).
pub fn open(l: &Rc<Launcher>, v: &Viewport, size: Option<(u32, u32)>, monitor: Option<gdk::Monitor>) -> adw::ApplicationWindow {
    let win = adw::ApplicationWindow::builder().application(&l.app).title(title(&v.name(), v.monitor(), v.marks())).build();
    win.set_widget_name(WINDOW_NAME);

    let header = crate::manager::header_bar();
    let menu = gio::Menu::new();
    menu.append(Some("Move to _Tab"), Some("win.to-tab"));
    menu.append(Some("_Full Screen"), Some("win.fullscreen"));
    menu.append(Some("_Statistics"), Some("win.statistics"));
    // Left out where the session is of an entry already.
    let save = gio::MenuItem::new(Some("Save to D_irectory"), Some("win.save-directory"));
    save.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
    menu.append_item(&save);
    let scaling = scaling_menu("win.scaling", v.capabilities());
    menu.append_section(None, &scaling);
    // The viewport keeps this callback; it holds the menu, not the window.
    v.on_capabilities(move |c| fill_scaling_menu(&scaling, "win.scaling", c));
    let monitors = gio::Menu::new();
    monitors.append(Some("_Next Monitor"), Some("win.next-monitor"));
    monitors.append(Some("_Previous Monitor"), Some("win.previous-monitor"));
    menu.append_section(None, &monitors);
    let keys = gio::Menu::new();
    keys.append(Some("Send Ctrl+Alt+_Del"), Some("win.ctrl-alt-del"));
    menu.append_section(None, &keys);
    let last = gio::Menu::new();
    last.append(Some("_Disconnect"), Some("win.disconnect"));
    menu.append_section(None, &last);
    let button = gtk::MenuButton::builder().icon_name("open-menu-symbolic").menu_model(&menu).tooltip_text("Session menu").build();
    header.pack_end(&button);

    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    // Resize grips just inside the edges, as the manager has, but over a thin frame
    // around the picture rather than over it: the pointer must reach the desktop's
    // last rows and columns (an auto-hide taskbar, the Start button's corner).
    let frame = crate::resize::frame(win.upcast_ref(), v.widget());
    view.set_content(Some(&frame));
    win.set_content(Some(&crate::resize::with_thin_grips(win.upcast_ref(), &view)));

    // The window's actions hold it and the viewport weakly: GTK keeps a window's
    // actions after the window goes, and they would keep the viewport (its textures,
    // its shared picture buffers) alive for good.
    {
        let (l, frame, win2) = (l.clone(), frame.downgrade(), win.downgrade());
        add_action(&win, v, "to-tab", move |v| {
            // Taken out, the window goes without ending the session, and a tab shows it.
            if let Some(frame) = frame.upgrade() {
                frame.set_child(None::<&gtk::Widget>);
            }
            if let Some(w) = win2.upgrade() {
                w.destroy();
            }
            l.show_in_tab(v);
        });
    }
    {
        // Full screen is the session's own, as before the app showed sessions (its
        // connection bar, statistics, monitors); this window hides meanwhile and shows
        // again when the session leaves full screen.
        let w = win.downgrade();
        add_action(&win, v, "fullscreen", move |v| {
            v.detach_fullscreen();
            if let Some(w) = w.upgrade() {
                crate::surfaces::hide(w.upcast_ref());
            }
        });
    }
    {
        let me = Rc::downgrade(l);
        add_action(&win, v, "save-directory", move |v| {
            if let Some(l) = me.upgrade() {
                l.save_view(v);
            }
        });
        refresh_save(&win, l.can_save_view(v));
    }
    {
        // Statistics: the session's own panel, drawn over the picture (Ctrl+Alt+Shift+F12 too).
        let stats = gio::SimpleAction::new_stateful("statistics", None, &v.stats_shown().to_variant());
        let v2 = v.downgrade();
        stats.connect_activate(move |a, _| {
            let Some(v2) = v2.upgrade() else { return };
            let on = !a.state().and_then(|s| s.get::<bool>()).unwrap_or(false);
            a.set_state(&on.to_variant());
            v2.set_stats(on);
        });
        win.add_action(&stats);
        let weak = stats.downgrade();
        v.on_stats(move |on| {
            if let Some(a) = weak.upgrade() {
                a.set_state(&on.to_variant());
            }
        });
    }
    {
        let a = scaling_action("scaling", v);
        win.add_action(&a);
        let weak = a.downgrade();
        v.on_scaling(move |s| {
            if let Some(a) = weak.upgrade() {
                a.set_state(&scaling_name(s).to_variant());
            }
        });
    }
    {
        // Next and Previous Monitor (Ctrl+Alt+PgDn and PgUp too): only with several.
        let several = v.monitor().is_some();
        for (name, next) in [("next-monitor", true), ("previous-monitor", false)] {
            add_action(&win, v, name, move |v| v.switch_monitor(next));
            win.action_set_enabled(&format!("win.{name}"), several);
        }
        // The viewport keeps this one, so it holds the viewport weakly.
        let (w, v2) = (win.downgrade(), v.downgrade());
        v.on_monitor(move |_, _| {
            let (Some(w), Some(v2)) = (w.upgrade(), v2.upgrade()) else { return };
            let several = v2.monitor().is_some();
            w.set_title(Some(&title(&v2.name(), v2.monitor(), v2.marks())));
            for name in ["next-monitor", "previous-monitor"] {
                w.action_set_enabled(&format!("win.{name}"), several);
            }
        });
    }
    add_action(&win, v, "ctrl-alt-del", |v| v.ctrl_alt_del());
    {
        let l = Rc::downgrade(l);
        add_action(&win, v, "disconnect", move |v| {
            if let Some(l) = l.upgrade() {
                l.disconnect_view(v);
            }
        });
    }
    {
        let (l, v) = (Rc::downgrade(l), v.downgrade());
        win.connect_close_request(move |_| {
            if let (Some(l), Some(v)) = (l.upgrade(), v.upgrade()) {
                l.disconnect_view(&v);
            }
            glib::Propagation::Proceed
        });
    }
    // The header bar's height is its own: it differs by libadwaita's version and the font,
    // and a pixel off would be one in the remote desktop's size.
    let (_, bar, _, _) = header.measure(gtk::Orientation::Vertical, -1);
    let (w, h) = logical_size(size, monitor, bar);
    // The frame around the picture (sides and bottom) while the window isn't maximized.
    win.set_default_size(w + 2 * crate::resize::EDGE, h + bar + crate::resize::EDGE);
    crate::window::fix_app_id(win.upcast_ref());
    crate::surfaces::fix_popups(win.upcast_ref());
    win.present();
    v.grab_focus();
    win
}

/// Offer Save to Directory in session window `win`, or not (any more).
pub fn refresh_save(win: &adw::ApplicationWindow, can: bool) {
    // The action itself: `action_set_enabled` is for those of a widget's class.
    if let Some(a) = win.lookup_action("save-directory").and_downcast::<gio::SimpleAction>() {
        a.set_enabled(can);
    }
}

/// Full screen for the session in our window `widget` is in; false if in none.
pub fn toggle_fullscreen_of(widget: &gtk::Widget) -> bool {
    window_of(widget).map(|w| WidgetExt::activate_action(&w, "win.fullscreen", None)).is_some()
}

/// Whether `w` is a session window of ours.
pub fn is_session_window(w: &gtk::Window) -> bool {
    w.widget_name() == WINDOW_NAME
}

/// The session window `widget` is in, if any.
pub fn window_of(widget: &gtk::Widget) -> Option<adw::ApplicationWindow> {
    widget.root()?.downcast::<adw::ApplicationWindow>().ok().filter(|w| w.widget_name() == WINDOW_NAME)
}

/// The scaling choices a connection with `caps` has, with their labels (mstsc's smart
/// sizing among them): resizing the remote desktop only where it can be resized.
pub fn scaling_choices(caps: Capabilities) -> Vec<(&'static str, Scaling)> {
    [
        ("_Resize the Remote Desktop", Scaling::Resize),
        ("S_mart Sizing", Scaling::Stretch),
        ("Smart Sizing, _Keep Aspect Ratio", Scaling::Fit),
    ]
    .into_iter()
    .filter(|(_, s)| caps.resize || *s != Scaling::Resize)
    .collect()
}

/// The scaling choices of a connection with `caps`, as radio items of `action`.
pub fn scaling_menu(action: &str, caps: Capabilities) -> gio::Menu {
    let m = gio::Menu::new();
    fill_scaling_menu(&m, action, caps);
    m
}

/// Make `menu` the scaling choices of a connection with `caps` (see [`scaling_menu`]):
/// a choice the connection doesn't have is left out, not greyed.
pub fn fill_scaling_menu(menu: &gio::Menu, action: &str, caps: Capabilities) {
    menu.remove_all();
    for (label, s) in scaling_choices(caps) {
        let item = gio::MenuItem::new(Some(label), None);
        item.set_action_and_target_value(Some(action), Some(&scaling_name(s).to_variant()));
        menu.append_item(&item);
    }
}

/// A radio action `name` choosing how viewport `v` fits its desktop, showing its state.
pub fn scaling_action(name: &str, v: &Viewport) -> gio::SimpleAction {
    let a = gio::SimpleAction::new_stateful(name, Some(glib::VariantTy::STRING), &scaling_name(v.scaling()).to_variant());
    let v = v.downgrade();
    a.connect_activate(move |a, target| {
        let Some(v) = v.upgrade() else { return };
        let Some(s) = target.and_then(|t| t.get::<String>()).and_then(|t| scaling_of(&t)) else { return };
        a.set_state(&scaling_name(s).to_variant());
        v.set_scaling(s);
    });
    a
}

/// A scaling's name in actions.
pub fn scaling_name(s: Scaling) -> &'static str {
    match s {
        Scaling::Resize => "resize",
        Scaling::Stretch => "smart-sizing",
        Scaling::Fit => "keep-aspect-ratio",
    }
}

pub fn scaling_of(name: &str) -> Option<Scaling> {
    [Scaling::Resize, Scaling::Stretch, Scaling::Fit].into_iter().find(|s| scaling_name(*s) == name)
}

/// Marks our session windows among the app's.
const WINDOW_NAME: &str = "rustytsc-session";

/// "name - rustytsc", or with several remote monitors "name (monitor 2 of 3) - rustytsc".
/// What the session says of itself comes first, where a title cut short still shows it,
/// as in the session's own windows: "Not encrypted - View only - name - rustytsc".
fn title(name: &str, monitor: Option<(u32, u32, u32, u32)>, marks: Marks) -> String {
    format!("{}{} - rustytsc", if marks.unencrypted { "Not encrypted - " } else { "" }, label(name, monitor, marks))
}

/// "name", or with several remote monitors "name (monitor 2 of 3)" (a tab's title). A
/// session that only looks says so first; one that isn't encrypted has a sign in its
/// tab ([`mark_tab`]) and the words in its window's title.
pub fn label(name: &str, monitor: Option<(u32, u32, u32, u32)>, marks: Marks) -> String {
    let only = if marks.view_only { "View only - " } else { "" };
    match monitor {
        Some((index, count, _, _)) if count > 1 => format!("{only}{name} (monitor {} of {count})", index + 1),
        _ => format!("{only}{name}"),
    }
}

/// A tab's sign for a session that isn't encrypted, with why in its tooltip; none
/// otherwise.
pub fn mark_tab(page: &adw::TabPage, marks: Marks) {
    if marks.unencrypted {
        page.set_indicator_icon(Some(&gio::ThemedIcon::new("dialog-warning-symbolic")));
        page.set_indicator_tooltip(&format!("Security: {}", crate::prompts::NOT_ENCRYPTED));
    } else {
        page.set_indicator_icon(gio::Icon::NONE);
        page.set_indicator_tooltip("");
    }
}

/// Action `name` of `win`, doing `f` to viewport `v` while it lives.
fn add_action(win: &adw::ApplicationWindow, v: &Viewport, name: &str, f: impl Fn(&Viewport) + 'static) {
    let a = gio::SimpleAction::new(name, None);
    let v = v.downgrade();
    a.connect_activate(move |_, _| {
        if let Some(v) = v.upgrade() {
            f(&v);
        }
    });
    win.add_action(&a);
}

/// The monitor window `w` is on, while it shows.
pub fn monitor_of(w: &gtk::Window) -> Option<gdk::Monitor> {
    let surface = w.surface().filter(|_| w.is_visible())?;
    WidgetExt::display(w).monitor_at_surface(&surface)
}

/// `size` device pixels as logical ones on `monitor`, within 90 % of it less the window's
/// header `bar`; [`DEFAULT`] without a size. Wayland neither says where a window will open
/// nor lets us choose, so `monitor` is a guess (that of the window it was started from).
/// Without one, or with one unplugged since, it is the largest: the first one listed may
/// be a small one beside the others.
fn logical_size(size: Option<(u32, u32)>, monitor: Option<gdk::Monitor>, bar: i32) -> (i32, i32) {
    let monitor = monitor.filter(|m| m.is_valid()).or_else(|| {
        let all: Vec<gdk::Monitor> = gdk::Display::default()?.monitors().iter::<gdk::Monitor>().flatten().collect();
        let sizes: Vec<_> = all.iter().map(|m| (m.geometry().width(), m.geometry().height(), m.scale())).collect();
        all.get(largest(&sizes)?).cloned()
    });
    let scale = monitor.as_ref().map_or(1.0, |m| m.scale());
    let room = monitor.map(|m| m.geometry()).map(|g| ((g.width() as f64 * 0.9) as i32, (g.height() as f64 * 0.9) as i32 - bar));
    fit(size, scale, room)
}

/// Which of `monitors` (logical width and height, scale) has the most device pixels; the
/// first of equal ones.
fn largest(monitors: &[(i32, i32, f64)]) -> Option<usize> {
    let pixels = |&(w, h, scale): &(i32, i32, f64)| f64::from(w) * f64::from(h) * scale * scale;
    (0..monitors.len()).rev().max_by(|&a, &b| pixels(&monitors[a]).total_cmp(&pixels(&monitors[b])))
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
    fn a_desktop_that_cant_be_resized_has_no_resize_choice() {
        let kinds = |c| scaling_choices(c).into_iter().map(|(_, s)| s).collect::<Vec<_>>();
        assert_eq!(kinds(Capabilities::ALL), [Scaling::Resize, Scaling::Stretch, Scaling::Fit]);
        assert_eq!(kinds(Capabilities { resize: false, ..Capabilities::ALL }), [Scaling::Stretch, Scaling::Fit]);
        assert_eq!(kinds(Capabilities::NONE), [Scaling::Stretch, Scaling::Fit]);
    }

    #[test]
    fn scaling_names_go_both_ways() {
        for s in [Scaling::Resize, Scaling::Stretch, Scaling::Fit] {
            assert_eq!(scaling_of(scaling_name(s)), Some(s));
        }
        assert_eq!(scaling_of("zoom"), None);
    }

    #[test]
    fn titles() {
        let none = Marks::default();
        assert_eq!(title("Office", None, none), "Office - rustytsc");
        assert_eq!(title("Office", Some((1, 3, 1920, 1080)), none), "Office (monitor 2 of 3) - rustytsc");
        assert_eq!(title("Office", Some((0, 1, 1920, 1080)), none), "Office - rustytsc");
        // What the session says of itself, first, as its own windows have it.
        let (plain, looks) = (Marks { unencrypted: true, ..none }, Marks { view_only: true, ..none });
        assert_eq!(title("Wall", None, plain), "Not encrypted - Wall - rustytsc");
        assert_eq!(title("Wall", Some((1, 2, 800, 600)), looks), "View only - Wall (monitor 2 of 2) - rustytsc");
        assert_eq!(title("Wall", None, Marks { view_only: true, unencrypted: true }), "Not encrypted - View only - Wall - rustytsc");
        // A tab has a sign for the first and the words for the second.
        assert_eq!(label("Wall", None, plain), "Wall");
        assert_eq!(label("Wall", None, looks), "View only - Wall");
    }

    #[test]
    fn window_size_from_the_desktop() {
        assert_eq!(fit(Some((1600, 900)), 1.0, Some((3000, 2000))), (1600, 900));
        assert_eq!(fit(Some((3200, 1800)), 2.0, None), (1600, 900));
        assert_eq!(fit(Some((4000, 3000)), 1.0, Some((2304, 1250))), (2304, 1250));
        assert_eq!(fit(None, 1.0, None), DEFAULT);
        assert_eq!(fit(None, 1.0, Some((648, 385))), (648, 385));
        // 1920x1080 beside a 720x480 monitor: whole on a 3840x2160 one, also at 200 %.
        assert_eq!(fit(Some((1920, 1080)), 1.0, Some((3456, 1897))), (1920, 1080));
        assert_eq!(fit(Some((1920, 1080)), 2.0, Some((1728, 925))), (960, 540));
    }

    #[test]
    fn the_largest_monitor_is_not_the_first() {
        assert_eq!(largest(&[(720, 480, 1.0), (1920, 1080, 1.0), (3840, 2160, 1.0), (2560, 1440, 1.0)]), Some(2));
        // By device pixels: a 3840x2160 one at 200 % over a 2560x1440 one at 100 %.
        assert_eq!(largest(&[(2560, 1440, 1.0), (1920, 1080, 2.0)]), Some(1));
        assert_eq!(largest(&[(720, 480, 1.0), (1920, 1080, 1.0), (1920, 1080, 1.0)]), Some(1));
        assert_eq!(largest(&[(720, 480, 1.0)]), Some(0));
        assert_eq!(largest(&[]), None);
    }
}
