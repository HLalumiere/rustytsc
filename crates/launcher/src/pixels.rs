//! A widget around a session's picture that puts it on the screen's own pixels.
//!
//! GTK places widgets in logical pixels, so at a fractional scale the picture may begin at
//! a part of a device pixel; and it draws a `GtkGLArea` at the next integer scale (2 at
//! 125 %) and shrinks the result. Either way every line of the picture is spread over two.
//! Here a pixel of the area's framebuffer is one of the screen's, from a whole one on; the
//! area draws its picture 1:1 from its top left corner, and what is beyond is cut off.

use std::cell::Cell;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

/// How the area is drawn at `scale` device pixels per logical one, beginning at `at`
/// (logical, in the surface) and `size` large, its framebuffer at `buffer` pixels per
/// logical one.
#[derive(Debug, PartialEq)]
struct Fit {
    /// How far it moves, in device pixels: half of one at most.
    shift: (f64, f64),
    /// How much larger it is drawn than its place, for a framebuffer pixel on each device
    /// pixel.
    grow: f64,
    /// What shows of it, logical: whole device pixels.
    shown: (f64, f64),
}

fn fit(at: (f64, f64), size: (i32, i32), scale: f64, buffer: i32) -> Fit {
    let shift = |v: f64| (v * scale).round() - v * scale;
    let whole = |v: i32| (f64::from(v) * scale).round() / scale;
    Fit { shift: (shift(at.0), shift(at.1)), grow: f64::from(buffer) / scale, shown: (whole(size.0), whole(size.1)) }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Pixels {
        pub shift: Cell<(f64, f64)>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Pixels {
        const NAME: &'static str = "RustytscPixels";
        type Type = super::Pixels;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_layout_manager_type::<gtk::BinLayout>();
        }
    }

    impl ObjectImpl for Pixels {
        fn dispose(&self) {
            while let Some(c) = self.obj().first_child() {
                c.unparent();
            }
        }
    }

    impl WidgetImpl for Pixels {
        fn snapshot(&self, s: &gtk::Snapshot) {
            let me = self.obj();
            let Some(child) = me.first_child() else { return };
            let Some((at, scale)) = me.place() else { return me.snapshot_child(&child, s) };
            let f = fit(at, (me.width(), me.height()), scale, me.scale_factor().max(1));
            self.shift.set(f.shift);
            s.save();
            s.translate(&gtk::graphene::Point::new((f.shift.0 / scale) as f32, (f.shift.1 / scale) as f32));
            s.push_clip(&gtk::graphene::Rect::new(0.0, 0.0, f.shown.0 as f32, f.shown.1 as f32));
            s.scale(f.grow as f32, f.grow as f32);
            me.snapshot_child(&child, s);
            s.pop();
            s.restore();
        }
    }
}

glib::wrapper! {
    /// See the module.
    pub struct Pixels(ObjectSubclass<imp::Pixels>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Pixels {
    pub fn new(area: &gtk::GLArea) -> Self {
        let me: Self = glib::Object::new();
        // (A widget of our own doesn't take its child's wish for room.)
        me.set_hexpand(true);
        me.set_vexpand(true);
        area.set_parent(&me);
        me
    }

    /// Where it begins in its surface (logical pixels), and the surface's scale.
    fn place(&self) -> Option<((f64, f64), f64)> {
        let native = self.native()?;
        let scale = native.surface()?.scale();
        let p = self.compute_point(&native, &gtk::graphene::Point::zero())?;
        let (dx, dy) = native.surface_transform();
        Some(((f64::from(p.x()) + dx, f64::from(p.y()) + dy), scale))
    }

    /// How far from its place the picture was drawn last, in device pixels.
    pub fn shift(&self) -> (f64, f64) {
        self.imp().shift.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_framebuffer_pixel_is_a_device_pixel() {
        // An integer scale: nothing to do.
        assert_eq!(fit((321.0, 47.0), (800, 600), 2.0, 2), Fit { shift: (0.0, 0.0), grow: 1.0, shown: (800.0, 600.0) });
        // 125 %: 321 is at 401.25 and 47 at 58.75.
        let f = fit((321.0, 47.0), (801, 600), 1.25, 2);
        assert_eq!(f.shift, (-0.25, 0.25));
        // 2 framebuffer pixels per logical one, drawn 1.6 times as large: 2 device pixels.
        assert_eq!(f.grow * 1.25, 2.0);
        assert_eq!((f.shown.0 * 1.25, f.shown.1 * 1.25), (1001.0, 750.0));
    }
}
