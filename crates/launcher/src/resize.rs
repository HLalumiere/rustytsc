//! Resize grips just inside a window's edges. GTK resizes only from the band outside the
//! window (in its shadow), so the resize cursor showed only once the pointer had left
//! it; these overlap the edge, as a Windows window's do. Shown while the window can be
//! resized.
//!
//! A session window's picture must take the pointer up to its last row and column (a
//! remote auto-hide taskbar, the Start button's corner), so there the grips don't cover
//! it: the picture sits in a [`frame`] of [`EDGE`] px on its sides and bottom, and the
//! grips ([`with_thin_grips`]) stay within that frame.

use adw::prelude::*;
use gtk::gdk;

/// Width of a grip along an edge, and of a corner's square.
pub const EDGE: i32 = 4;
const CORNER: i32 = 12;

/// `child` in an overlay with the grips of `win` around it, the corners squares that
/// reach [`CORNER`] px into the window.
pub fn with_grips(win: &gtk::Window, child: &impl IsA<gtk::Widget>) -> gtk::Overlay {
    overlay(win, child, false)
}

/// As [`with_grips`], but every grip, corners included, stays within [`EDGE`] px of the
/// window's edges: a corner is an L of two bands, each [`CORNER`] px long. For a window
/// whose content sits in a [`frame`].
pub fn with_thin_grips(win: &gtk::Window, child: &impl IsA<gtk::Widget>) -> gtk::Overlay {
    overlay(win, child, true)
}

/// `child` with a border of [`EDGE`] px on its left, right and bottom while `win`'s grips
/// show, so that the grips of [`with_thin_grips`] lie over the border, not over `child`.
/// Without the grips (maximized, not resizable) `child` reaches the edges.
pub fn frame(win: &gtk::Window, child: &impl IsA<gtk::Widget>) -> adw::Bin {
    let bin = adw::Bin::new();
    bin.set_child(Some(child));
    let set = {
        let bin = bin.downgrade();
        move |w: &gtk::Window| {
            let Some(bin) = bin.upgrade() else { return };
            let m = if shown(w) { EDGE } else { 0 };
            bin.set_margin_start(m);
            bin.set_margin_end(m);
            bin.set_margin_bottom(m);
        }
    };
    set(win);
    let s = set.clone();
    win.connect_resizable_notify(move |w| s(w));
    win.connect_maximized_notify(move |w| set(w));
    bin
}

/// Whether `win`'s grips show.
fn shown(win: &gtk::Window) -> bool {
    win.is_resizable() && !win.is_maximized()
}

/// The grips: where each sits, its size and its cursor. `thin`: corners as two bands of
/// [`EDGE`] px instead of a square of [`CORNER`] px.
fn grips(thin: bool) -> Vec<(gdk::SurfaceEdge, gtk::Align, gtk::Align, i32, i32, &'static str)> {
    use gdk::SurfaceEdge as E;
    use gtk::Align::{End, Fill, Start};
    let mut grips = vec![
        (E::North, Fill, Start, -1, EDGE, "n-resize"),
        (E::South, Fill, End, -1, EDGE, "s-resize"),
        (E::West, Start, Fill, EDGE, -1, "w-resize"),
        (E::East, End, Fill, EDGE, -1, "e-resize"),
    ];
    let corners = [
        (E::NorthWest, Start, Start, "nw-resize"),
        (E::NorthEast, End, Start, "ne-resize"),
        (E::SouthWest, Start, End, "sw-resize"),
        (E::SouthEast, End, End, "se-resize"),
    ];
    for (edge, halign, valign, cursor) in corners {
        if thin {
            // Added after the edges, so over them: the corner's cursor wins there.
            grips.push((edge, halign, valign, CORNER, EDGE, cursor));
            grips.push((edge, halign, valign, EDGE, CORNER, cursor));
        } else {
            grips.push((edge, halign, valign, CORNER, CORNER, cursor));
        }
    }
    grips
}

fn overlay(win: &gtk::Window, child: &impl IsA<gtk::Widget>, thin: bool) -> gtk::Overlay {
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(child));
    for (edge, halign, valign, w, h, cursor) in grips(thin) {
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
        g.set_visible(shown(win));
        let show = {
            let g = g.clone();
            move |w: &gtk::Window| g.set_visible(shown(w))
        };
        let s = show.clone();
        win.connect_resizable_notify(move |w| s(w));
        win.connect_maximized_notify(move |w| show(w));
        overlay.add_overlay(&g);
    }
    overlay
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How far into the window each grip reaches from the edges it sits on.
    fn depth((_, halign, valign, w, h, _): &(gdk::SurfaceEdge, gtk::Align, gtk::Align, i32, i32, &str)) -> i32 {
        use gtk::Align::Fill;
        match (halign, valign) {
            (Fill, _) => *h,
            (_, Fill) => *w,
            // A corner: the band along one edge reaches into the window by its other side.
            _ => (*w).min(*h),
        }
    }

    #[test]
    fn thin_grips_stay_within_the_frame() {
        let thin = grips(true);
        assert!(thin.iter().all(|g| depth(g) <= EDGE));
        // Every edge and corner still has a grip.
        for e in [gdk::SurfaceEdge::North, gdk::SurfaceEdge::South, gdk::SurfaceEdge::West, gdk::SurfaceEdge::East, gdk::SurfaceEdge::NorthWest, gdk::SurfaceEdge::NorthEast, gdk::SurfaceEdge::SouthWest, gdk::SurfaceEdge::SouthEast] {
            assert!(thin.iter().any(|g| g.0 == e), "{e:?}");
        }
        // The manager's corners are squares reaching further in.
        assert!(grips(false).iter().any(|g| depth(g) == CORNER));
    }
}
