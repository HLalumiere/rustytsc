//! Resize grips just inside a window's edges. GTK resizes only from the band outside the
//! window (in its shadow), so the resize cursor showed only once the pointer had left
//! it; these overlap the edge, as a Windows window's do. Shown while the window can be
//! resized.

use adw::prelude::*;
use gtk::gdk;

/// Width of a grip along an edge, and of a corner's square.
const EDGE: i32 = 4;
const CORNER: i32 = 12;

/// `child` in an overlay with the grips of `win` around it.
pub fn with_grips(win: &gtk::Window, child: &impl IsA<gtk::Widget>) -> gtk::Overlay {
    use gdk::SurfaceEdge as E;
    use gtk::Align::{End, Fill, Start};
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(child));
    let grips = [
        (E::North, Fill, Start, -1, EDGE, "n-resize"),
        (E::South, Fill, End, -1, EDGE, "s-resize"),
        (E::West, Start, Fill, EDGE, -1, "w-resize"),
        (E::East, End, Fill, EDGE, -1, "e-resize"),
        (E::NorthWest, Start, Start, CORNER, CORNER, "nw-resize"),
        (E::NorthEast, End, Start, CORNER, CORNER, "ne-resize"),
        (E::SouthWest, Start, End, CORNER, CORNER, "sw-resize"),
        (E::SouthEast, End, End, CORNER, CORNER, "se-resize"),
    ];
    for (edge, halign, valign, w, h, cursor) in grips {
        let g = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        g.set_halign(halign);
        g.set_valign(valign);
        g.set_size_request(w, h);
        g.set_cursor_from_name(Some(cursor));
        let click = gtk::GestureClick::new();
        click.set_button(gdk::BUTTON_PRIMARY);
        // Weakly: the window owns the grip, and a strong hold would keep it alive.
        let w = win.downgrade();
        click.connect_pressed(move |gesture, _, x, y| {
            let (Some(widget), Some(w)) = (gesture.widget(), w.upgrade()) else { return };
            let Some(surface) = w.surface() else { return };
            let Ok(toplevel) = surface.downcast::<gdk::Toplevel>() else { return };
            // Surface coordinates: the window's, plus where the window sits in its
            // surface (after the shadow).
            let Some(p) = widget.compute_point(&w, &gtk::graphene::Point::new(x as f32, y as f32)) else { return };
            let (dx, dy) = w.surface_transform();
            gesture.set_state(gtk::EventSequenceState::Claimed);
            toplevel.begin_resize(edge, gesture.device().as_ref(), gdk::BUTTON_PRIMARY as i32, f64::from(p.x()) + dx, f64::from(p.y()) + dy, gesture.current_event_time());
        });
        g.add_controller(click);
        g.set_visible(win.is_resizable() && !win.is_maximized());
        let show = {
            let g = g.clone();
            move |w: &gtk::Window| g.set_visible(w.is_resizable() && !w.is_maximized())
        };
        let s = show.clone();
        win.connect_resizable_notify(move |w| s(w));
        win.connect_maximized_notify(move |w| show(w));
        overlay.add_overlay(&g);
    }
    overlay
}
