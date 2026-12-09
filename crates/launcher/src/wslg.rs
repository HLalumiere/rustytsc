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
