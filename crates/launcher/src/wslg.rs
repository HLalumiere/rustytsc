//! WSLg shows each Wayland popup (a drop-down's list, a menu, a tooltip) as a Windows
//! window of its own, and keeps that window on screen after GTK hides the popup: GTK
//! keeps the popup's surface for next time, and WSLg only removes the window when the
//! surface goes. So on WSL, a popup's surface is dropped each time it closes (GTK makes
//! a new one when it opens again).
//!
//! Seen live: after a drop-down closed, its list stayed where it had opened while the
//! dialog moved away, and the Windows window list showed it as an untitled RAIL_WINDOW.

use gtk::prelude::*;

/// Drop the surface of every popup in `root` when it closes, on WSL: popovers now, and
/// tooltip windows as they are added (GTK makes them children of the window).
pub fn fix_popups(root: &gtk::Window) {
    if !promptproto::is_wsl() {
        return;
    }
    hook_popovers(root.upcast_ref());
    let children = root.observe_children();
    children.connect_items_changed(|list, pos, _, added| {
        for i in pos..pos + added {
            if let Some(w) = list.item(i).and_then(|o| o.downcast::<gtk::Widget>().ok()) {
                if w.type_().name() == "GtkTooltipWindow" {
                    hook(&w);
                }
            }
        }
    });
}

/// The popovers under `w` (drop-downs', menu buttons'), for rows added later too.
pub fn hook_popovers(w: &gtk::Widget) {
    if !promptproto::is_wsl() {
        return;
    }
    if w.is::<gtk::Popover>() {
        hook(w);
    }
    let mut c = w.first_child();
    while let Some(x) = c {
        hook_popovers(&x);
        c = x.next_sibling();
    }
}

/// Once per widget: when it unmaps, unrealize it once GTK is done hiding it.
/// Hide `win`; on WSL, drop its surface too, or WSLg keeps its Windows window on screen
/// (as for popups). GTK makes a new surface when it is shown again, at its old size; where
/// it goes is the compositor's choice (Wayland gives apps no say).
///
/// Seen live and in a probe: the dialog hidden for the connection manager stayed listed
/// as a visible RAIL_WINDOW while GTK reported it unmapped. Minimizing instead keeps its
/// place, but nothing can bring it back (Wayland has no unminimize; presenting it doesn't).
pub fn hide(win: &gtk::Window) {
    let (w, h) = (win.width(), win.height());
    win.set_visible(false);
    if w > 0 && h > 0 {
        win.set_default_size(w, h);
    }
    if !promptproto::is_wsl() {
        return;
    }
    let w = win.clone();
    gtk::glib::idle_add_local_once(move || drop_surface(&w));
}

/// Unrealize hidden `win`, unless a window showing is transient for it: GTK then
/// destroys its wl_surface before the xdg roles (a protocol error: the compositor drops
/// the app). Tried again when that window goes.
fn drop_surface(win: &gtk::Window) {
    if !win.is_realized() || win.is_visible() {
        return;
    }
    let child = gtk::Window::list_toplevels().into_iter().filter_map(|o| o.downcast::<gtk::Window>().ok()).find(|c| c.is_visible() && c.transient_for().as_ref() == Some(win));
    match child {
        Some(c) => {
            let w = win.clone();
            let once = std::cell::Cell::new(false);
            c.connect_hide(move |_| {
                if !once.replace(true) {
                    let w = w.clone();
                    gtk::glib::idle_add_local_once(move || drop_surface(&w));
                }
            });
        }
        None => WidgetExt::unrealize(win),
    }
}

fn hook(w: &gtk::Widget) {
    const MARK: &str = "rustytsc-wslg-hooked";
    // SAFETY: the key is only ever set to a bool here.
    if unsafe { w.data::<bool>(MARK) }.is_some() {
        return;
    }
    unsafe { w.set_data(MARK, true) };
    w.connect_unmap(|w| {
        let w = w.clone();
        gtk::glib::idle_add_local_once(move || {
            if w.is_realized() && !w.is_mapped() {
                WidgetExt::unrealize(&w);
            }
        });
    });
}

/// On WSL, a window's shadow only as wide as GTK's resize band (12 px). WSLg makes the
/// whole surface, shadow included, one Windows window, but only the window and that band
/// take input; past it, the last cursor (a resize arrow) stayed on screen with nothing
/// behind it (Wayland trace, 2026-12-09: no pointer event beyond the band, and GTK's
/// cursor requests after leaving are ignored). The shadow drawn stays a small one.
pub fn fit_shadows() {
    if !promptproto::is_wsl() {
        return;
    }
    let Some(display) = gtk::gdk::Display::default() else { return };
    let css = gtk::CssProvider::new();
    css.load_from_string(
        "window.csd, window.csd:backdrop { \
           box-shadow: 0 0 0 1px alpha(black, 0.12), 0 2px 8px 0 alpha(black, 0.25), 0 0 0 12px transparent; \
         }",
    );
    gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
}
