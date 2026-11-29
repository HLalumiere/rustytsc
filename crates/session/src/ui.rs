//! Client-drawn UI (connection bar, statistics overlay), drawn with Cairo + Pango into
//! premultiplied ARGB images that go on a Wayland subsurface.

/// A drawn panel: premultiplied ARGB8888 pixels (wl_shm's `Argb8888` byte order on
/// little-endian machines, which is all Wayland runs on in practice), tightly packed.
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Text panel for the statistics overlay: `lines` in a monospace font on a translucent
/// dark rounded box, drawn at `scale` device pixels per logical pixel. `None` only if
/// Cairo fails to allocate.
pub fn text_panel(lines: &[String], scale: f64) -> Option<Image> {
    let scale = scale.clamp(1.0, 4.0);
    let pad = 8.0 * scale;
    let text = lines.join("\n");
    let font = pango::FontDescription::from_string(&format!("Monospace {}", (10.0 * scale).round()));

    // Measure on a scratch surface, then draw at the measured size.
    let probe = cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1).ok()?;
    let (tw, th) = {
        let cr = cairo::Context::new(&probe).ok()?;
        let layout = pangocairo::functions::create_layout(&cr);
        layout.set_font_description(Some(&font));
        layout.set_text(&text);
        layout.pixel_size()
    };
    // Whole multiples of the scale, as wl_surface.set_buffer_scale requires.
    let s = scale.ceil() as i32;
    let width = ((tw as f64 + 2.0 * pad).ceil() as i32 + s - 1) / s * s;
    let height = ((th as f64 + 2.0 * pad).ceil() as i32 + s - 1) / s * s;

    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, width, height).ok()?;
    {
        let cr = cairo::Context::new(&surface).ok()?;
        rounded_rect(&cr, width as f64, height as f64, 6.0 * scale);
        cr.set_source_rgba(0.08, 0.08, 0.10, 0.82);
        cr.fill().ok()?;
        let layout = pangocairo::functions::create_layout(&cr);
        layout.set_font_description(Some(&font));
        layout.set_text(&text);
        cr.move_to(pad, pad);
        cr.set_source_rgb(0.92, 0.94, 0.96);
        pangocairo::functions::show_layout(&cr, &layout);
    }
    surface.flush();
    let stride = surface.stride() as usize;
    let data = surface.data().ok()?;
    let row = width as usize * 4;
    let mut pixels = Vec::with_capacity(row * height as usize);
    for y in 0..height as usize {
        pixels.extend_from_slice(&data[y * stride..y * stride + row]);
    }
    Some(Image { width: width as u32, height: height as u32, pixels })
}

/// Path a rectangle of `w`×`h` at the origin with corners of radius `r`.
fn rounded_rect(cr: &cairo::Context, w: f64, h: f64, r: f64) {
    use std::f64::consts::{FRAC_PI_2, PI};
    cr.new_sub_path();
    cr.arc(w - r, r, r, -FRAC_PI_2, 0.0);
    cr.arc(w - r, h - r, r, 0.0, FRAC_PI_2);
    cr.arc(r, h - r, r, FRAC_PI_2, PI);
    cr.arc(r, r, r, PI, 3.0 * FRAC_PI_2);
    cr.close_path();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text is laid out, the panel grows with it, and something is drawn.
    #[test]
    fn panel_draws_text() {
        let one = text_panel(&["AVC444 · 60 fps".into()], 1.0).unwrap();
        let two = text_panel(&["AVC444 · 60 fps".into(), "second line".into()], 1.0).unwrap();
        assert!(one.width > 16 && one.height > 16);
        assert!(two.height > one.height);
        assert_eq!(one.pixels.len(), (one.width * one.height * 4) as usize);
        assert!(one.pixels.iter().any(|&b| b != 0));
        let hidpi = text_panel(&["x".into()], 2.0).unwrap();
        assert!(hidpi.height > text_panel(&["x".into()], 1.0).unwrap().height);
    }
}
