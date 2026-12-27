//! The remote pointer's shape as a GTK cursor, as large as the picture under it: an image
//! pixel is a device pixel of the view (or as many as the picture is scaled to), not a
//! logical one, which at 200 % made it twice as large as in the session's own window.
//!
//! GTK 4.16 asks for a cursor's image at the screen's scale (`gdk_cursor_new_from_callback`),
//! so it is drawn pixel for pixel. The function is looked up as we run: we build for GTK
//! 4.14, whose cursors have one pixel per logical pixel. There it has the right size too,
//! only softer on a scaled screen.

use std::ffi::{c_int, c_void};

use gtk::glib::translate::{from_glib_full, IntoGlibPtr};
use gtk::{gdk, glib};

/// The remote pointer's image, premultiplied BGRA.
#[derive(Clone)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub hotspot: (u32, u32),
    pub pixels: std::rc::Rc<[u8]>,
    /// The view's device pixels for one of the image's.
    pub scale: f64,
}

/// `Image` at a scale: its size and hotspot in logical pixels, and the pixels drawn for it.
struct Drawn {
    size: (i32, i32),
    hotspot: (i32, i32),
    pixels: Vec<u8>,
    /// Their size.
    drawn: (usize, usize),
}

impl Image {
    /// The image on a surface of `surface_scale`, with `density` pixels drawn for a logical
    /// one. What rounding up to whole logical pixels adds stays transparent, so that at the
    /// surface's own density the image's pixels stay as they are.
    fn draw(&self, surface_scale: f64, density: f64) -> Drawn {
        let logical = self.scale / surface_scale;
        // (A hair over a whole pixel is a rounding of the picture's size, not a pixel more.)
        let size = |v: u32| ((f64::from(v) * logical - 0.05).ceil() as i32).max(1);
        let (w, h) = (size(self.width), size(self.height));
        let spot = |v: u32, max: i32| ((f64::from(v) * logical).round() as i32).min(max - 1);
        let drawn = ((f64::from(w) * density).round().max(1.0) as usize, (f64::from(h) * density).round().max(1.0) as usize);
        let pixels = resampled(&self.pixels, (self.width as usize, self.height as usize), logical * density, drawn);
        Drawn { size: (w, h), hotspot: (spot(self.hotspot.0, w), spot(self.hotspot.1, h)), pixels, drawn }
    }

    /// The cursor for a view on a surface of `surface_scale`.
    pub fn cursor(&self, surface_scale: f64) -> gdk::Cursor {
        match from_callback() {
            Some(new) => {
                let data = Box::into_raw(Box::new((self.clone(), surface_scale)));
                // SAFETY: GTK's function, with the types it documents; the data is `texture`'s,
                // and freed by `free` once the cursor goes.
                unsafe { from_glib_full(new(texture, data.cast(), free, std::ptr::null_mut())) }
            }
            None => {
                let d = self.draw(surface_scale, 1.0);
                gdk::Cursor::from_texture(&d.texture(), d.hotspot.0, d.hotspot.1, None)
            }
        }
    }
}

impl Drawn {
    fn texture(&self) -> gdk::MemoryTexture {
        let (w, h) = self.drawn;
        gdk::MemoryTexture::new(w as i32, h as i32, gdk::MemoryFormat::B8g8r8a8Premultiplied, &glib::Bytes::from(&self.pixels), w * 4)
    }
}

/// `src` (premultiplied, four bytes a pixel) drawn `k` times as large from the corner of
/// an image of size `out`: each pixel is the average of what it covers, transparent
/// outside `src`. At 1 the pixels are the same.
fn resampled(src: &[u8], (sw, sh): (usize, usize), k: f64, (ow, oh): (usize, usize)) -> Vec<u8> {
    // The source pixels under each drawn one along a side, and how much of each. Larger
    // than the source, one drawn pixel covers less than a source pixel: no averaging.
    let covers = |n: usize, from: usize| -> Vec<Vec<(usize, f64)>> {
        (0..n)
            .map(|i| {
                let (a, b) = (i as f64 / k, (i + 1) as f64 / k);
                (a as usize..(b.ceil() as usize).min(from)).map(|s| (s, (b.min((s + 1) as f64) - a.max(s as f64)).max(0.0) * k)).collect()
            })
            .collect()
    };
    let (xs, ys) = (covers(ow, sw), covers(oh, sh));
    let mut out = vec![0; ow * oh * 4];
    for (row, ys) in out.chunks_exact_mut(ow * 4).zip(&ys) {
        for (px, xs) in row.as_chunks_mut::<4>().0.iter_mut().zip(&xs) {
            let mut sum = [0.0; 4];
            for &(y, wy) in ys {
                for &(x, wx) in xs {
                    let at = (y * sw + x) * 4;
                    for (s, v) in sum.iter_mut().zip(&src[at..at + 4]) {
                        *s += f64::from(*v) * wx * wy;
                    }
                }
            }
            *px = sum.map(|s| s.round() as u8);
        }
    }
    out
}

type GetTexture = unsafe extern "C" fn(*mut gdk::ffi::GdkCursor, c_int, f64, *mut c_int, *mut c_int, *mut c_int, *mut c_int, *mut c_void) -> *mut gdk::ffi::GdkTexture;
type NewFromCallback = unsafe extern "C" fn(GetTexture, *mut c_void, unsafe extern "C" fn(*mut c_void), *mut gdk::ffi::GdkCursor) -> *mut gdk::ffi::GdkCursor;

/// `gdk_cursor_new_from_callback`, where GTK has it (4.16 and on).
fn from_callback() -> Option<NewFromCallback> {
    // SAFETY: a lookup by name; the function has had this type since it came.
    unsafe {
        let f = libc::dlsym(libc::RTLD_DEFAULT, c"gdk_cursor_new_from_callback".as_ptr());
        (!f.is_null()).then(|| std::mem::transmute::<*mut c_void, NewFromCallback>(f))
    }
}

/// The image for a cursor on a screen of `scale`, for GTK, which owns the texture then.
unsafe extern "C" fn texture(_: *mut gdk::ffi::GdkCursor, _size: c_int, scale: f64, width: *mut c_int, height: *mut c_int, hot_x: *mut c_int, hot_y: *mut c_int, data: *mut c_void) -> *mut gdk::ffi::GdkTexture {
    // SAFETY: `cursor`'s data, alive as long as the cursor; and GTK's places for the answer.
    unsafe {
        let (image, surface_scale) = &*data.cast::<(Image, f64)>();
        let d = image.draw(*surface_scale, scale);
        (*width, *height) = d.size;
        (*hot_x, *hot_y) = d.hotspot;
        let t: *mut gdk::ffi::GdkMemoryTexture = d.texture().into_glib_ptr();
        t.cast()
    }
}

unsafe extern "C" fn free(data: *mut c_void) {
    // SAFETY: from `Box::into_raw` in `cursor`; GTK calls this once.
    drop(unsafe { Box::from_raw(data.cast::<(Image, f64)>()) });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `w` by `h` image, each pixel of its own.
    fn image(w: u32, h: u32, hotspot: (u32, u32), scale: f64) -> Image {
        Image { width: w, height: h, hotspot, pixels: (0..w * h * 4).map(|i| (i % 251) as u8).collect(), scale }
    }

    /// Review 2026-12-26 #42: a 32 px image is 32 device pixels, not 32 logical ones.
    #[test]
    fn the_pointer_is_as_large_as_the_picture() {
        let i = image(32, 32, (9, 31), 1.0);
        for (scale, size, hotspot) in [(1.0, 32, (9, 31)), (1.25, 26, (7, 25)), (1.5, 22, (6, 21)), (2.0, 16, (5, 15))] {
            // GTK 4.16's way: drawn at the screen's scale, its pixels untouched.
            let d = i.draw(scale, scale);
            assert_eq!((d.size, d.hotspot), ((size, size), hotspot), "at {scale}");
            for y in 0..32 {
                assert_eq!(d.pixels[y * d.drawn.0 * 4..][..32 * 4], i.pixels[y * 32 * 4..][..32 * 4], "row {y} at {scale}");
            }
            // 4.14's: as large, a pixel for each logical one.
            let d = i.draw(scale, 1.0);
            assert_eq!((d.size, d.hotspot, d.drawn), ((size, size), hotspot, (size as usize, size as usize)), "at {scale}");
        }
    }

    /// With smart sizing it shrinks and grows with the desktop, and its hotspot with it.
    #[test]
    fn the_pointer_scales_with_the_desktop() {
        let d = image(32, 48, (16, 8), 0.5).draw(1.0, 1.0);
        assert_eq!((d.size, d.hotspot), ((16, 24), (8, 4)));
        let d = image(32, 48, (16, 8), 2.0).draw(2.0, 2.0);
        assert_eq!((d.size, d.hotspot, d.drawn), ((32, 48), (16, 8), (64, 96)));
        // A desktop a pixel off the view's size makes no larger pointer.
        assert_eq!(image(32, 32, (0, 0), 1.0008).draw(1.0, 1.0).size, (32, 32));
        // Never nothing, nor a hotspot outside it.
        let d = image(4, 1, (3, 0), 0.05).draw(1.0, 1.0);
        assert_eq!((d.size, d.hotspot), ((1, 1), (0, 0)));
    }

    #[test]
    fn resampling_averages_and_leaves_the_rest_clear() {
        let src = [[0, 0, 0, 0], [200, 100, 0, 200], [0, 0, 0, 0], [200, 100, 0, 200]].concat();
        assert_eq!(resampled(&src, (2, 2), 0.5, (1, 1)), [100, 50, 0, 100]);
        assert_eq!(resampled(&src, (2, 2), 1.0, (3, 2))[4..12], [200, 100, 0, 200, 0, 0, 0, 0]);
        assert_eq!(resampled(&src, (2, 2), 2.0, (4, 4))[8..16], [200, 100, 0, 200, 200, 100, 0, 200]);
    }
}
