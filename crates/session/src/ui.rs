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
        let layout = crisp_layout(&cr)?;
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
        let layout = crisp_layout(&cr)?;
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

/// Buttons on the connection bar, left to right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarButton {
    Pin,
    Stats,
    Minimize,
    Restore,
    Close,
}

/// Connection bar height, in logical pixels.
pub const BAR_HEIGHT: u32 = 34;
/// Width of one bar button, in logical pixels.
const BUTTON_W: u32 = 36;
/// Widest the bar gets, in logical pixels (narrower windows get a bar as wide as they are).
const BAR_MAX_W: u32 = 580;

/// Bar width for a window `window_width` logical pixels wide.
pub fn bar_width(window_width: u32) -> u32 {
    window_width.clamp(5 * BUTTON_W, BAR_MAX_W)
}

/// Each button and its span `[x0, x1)` in logical pixels from the bar's left edge:
/// pin and statistics on the left, minimize, restore and close on the right.
pub fn bar_buttons(width: u32) -> [(BarButton, u32, u32); 5] {
    let (b, w) = (BUTTON_W, width.max(5 * BUTTON_W));
    [
        (BarButton::Pin, 0, b),
        (BarButton::Stats, b, 2 * b),
        (BarButton::Minimize, w - 3 * b, w - 2 * b),
        (BarButton::Restore, w - 2 * b, w - b),
        (BarButton::Close, w - b, w),
    ]
}

/// The button under logical position `x` (bar-local), if any.
pub fn bar_hit(width: u32, x: f64) -> Option<BarButton> {
    if x < 0.0 {
        return None;
    }
    bar_buttons(width).into_iter().find(|&(_, x0, x1)| x >= x0 as f64 && x < x1 as f64).map(|(b, ..)| b)
}

/// What the bar shows besides its buttons.
pub struct BarLook<'a> {
    /// The remote computer's name, centered (ellipsized if too long).
    pub title: &'a str,
    pub pinned: bool,
    /// The statistics overlay is open (its button is highlighted).
    pub stats_on: bool,
    /// The button under the pointer.
    pub hover: Option<BarButton>,
    /// How far the bar has slid up out of view: 0 fully shown, 1 fully hidden.
    pub slide: f64,
}

/// Draw the connection bar, `width` logical pixels wide, at whole-number `scale`. `None`
/// only if Cairo fails to allocate.
pub fn bar_panel(width: u32, look: &BarLook<'_>, scale: f64) -> Option<Image> {
    use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI};
    let s = scale.ceil().clamp(1.0, 4.0);
    let (lw, lh) = (bar_width(width) as f64, BAR_HEIGHT as f64);
    let (pw, ph) = ((lw * s) as i32, (lh * s) as i32);
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, pw, ph).ok()?;
    {
        let cr = cairo::Context::new(&surface).ok()?;
        cr.scale(s, s);
        // Slid up by whole device pixels, so the drawing stays crisp while it moves.
        cr.translate(0.0, -(look.slide.clamp(0.0, 1.0) * lh * s).round() / s);
        // Body: square top (it hangs from the screen edge), rounded bottom corners.
        let r = 6.0;
        cr.new_sub_path();
        cr.move_to(0.0, 0.0);
        cr.line_to(lw, 0.0);
        cr.arc(lw - r, lh - r, r, 0.0, FRAC_PI_2);
        cr.arc(r, lh - r, r, FRAC_PI_2, PI);
        cr.close_path();
        cr.set_source_rgb(0.13, 0.15, 0.19);
        cr.fill().ok()?;

        for (button, x0, x1) in bar_buttons(lw as u32) {
            let (x0, x1) = (x0 as f64, x1 as f64);
            let lit = look.hover == Some(button) || (button == BarButton::Stats && look.stats_on);
            if lit {
                match button {
                    BarButton::Close if look.hover == Some(button) => cr.set_source_rgb(0.77, 0.17, 0.17),
                    _ => cr.set_source_rgba(1.0, 1.0, 1.0, if look.hover == Some(button) { 0.16 } else { 0.08 }),
                }
                cr.rectangle(x0, 0.0, x1 - x0, lh);
                cr.fill().ok()?;
            }
            // Icons on a 1 px grid: `cx` is the pixel column at the button's centre, and
            // straight strokes sit on half-pixel coordinates so they cover whole pixels.
            let (cx, cy) = (((x0 + x1) / 2.0).floor(), (lh / 2.0).floor());
            cr.set_source_rgb(0.92, 0.94, 0.96);
            cr.set_line_width(1.0);
            match button {
                BarButton::Pin => {
                    cr.save().ok()?;
                    if !look.pinned {
                        cr.translate(cx + 0.5, cy);
                        cr.rotate(FRAC_PI_4);
                        cr.translate(-(cx + 0.5), -cy);
                    }
                    cr.rectangle(cx - 2.5, cy - 6.5, 6.0, 4.0);
                    cr.move_to(cx - 4.0, cy - 2.5);
                    cr.line_to(cx + 5.0, cy - 2.5);
                    cr.move_to(cx + 0.5, cy - 2.0);
                    cr.line_to(cx + 0.5, cy + 7.0);
                    cr.stroke().ok()?;
                    cr.restore().ok()?;
                }
                BarButton::Stats => {
                    for (i, h) in [4.0, 7.0, 10.0].into_iter().enumerate() {
                        cr.rectangle(cx - 4.0 + 3.0 * i as f64, cy + 5.0 - h, 2.0, h);
                    }
                    cr.fill().ok()?;
                }
                BarButton::Minimize => {
                    cr.move_to(cx - 4.0, cy + 4.5);
                    cr.line_to(cx + 5.0, cy + 4.5);
                    cr.stroke().ok()?;
                }
                BarButton::Restore => {
                    cr.rectangle(cx - 3.5, cy - 1.5, 6.0, 6.0);
                    cr.move_to(cx - 1.5, cy - 1.5);
                    cr.line_to(cx - 1.5, cy - 3.5);
                    cr.line_to(cx + 4.5, cy - 3.5);
                    cr.line_to(cx + 4.5, cy + 2.5);
                    cr.line_to(cx + 2.5, cy + 2.5);
                    cr.stroke().ok()?;
                }
                BarButton::Close => {
                    cr.set_line_width(1.2);
                    cr.move_to(cx - 4.0, cy - 4.0);
                    cr.line_to(cx + 5.0, cy + 5.0);
                    cr.move_to(cx + 5.0, cy - 4.0);
                    cr.line_to(cx - 4.0, cy + 5.0);
                    cr.stroke().ok()?;
                }
            }
        }

        // Title in the space between the button groups.
        let left = 2.0 * BUTTON_W as f64 + 8.0;
        let room = (lw - 5.0 * BUTTON_W as f64 - 16.0).max(0.0);
        let layout = crisp_layout(&cr)?;
        layout.set_font_description(Some(&pango::FontDescription::from_string("Sans Bold 10.5")));
        layout.set_text(look.title);
        layout.set_width((room * pango::SCALE as f64) as i32);
        layout.set_ellipsize(pango::EllipsizeMode::End);
        layout.set_alignment(pango::Alignment::Center);
        let (_, th) = layout.pixel_size();
        cr.move_to(left, (lh - th as f64) / 2.0);
        cr.set_source_rgb(0.92, 0.94, 0.96);
        pangocairo::functions::show_layout(&cr, &layout);
    }
    surface.flush();
    let stride = surface.stride() as usize;
    let data = surface.data().ok()?;
    let row = pw as usize * 4;
    let mut pixels = Vec::with_capacity(row * ph as usize);
    for y in 0..ph as usize {
        pixels.extend_from_slice(&data[y * stride..y * stride + row]);
    }
    Some(Image { width: pw as u32, height: ph as u32, pixels })
}

/// A Pango layout for `cr` with greyscale antialiasing and slight hinting. Subpixel
/// antialiasing (the default with some font configurations) leaves coloured fringes on
/// a surface the compositor blends, and full hinting distorts small text. `None` only if
/// Cairo can't allocate font options.
fn crisp_layout(cr: &cairo::Context) -> Option<pango::Layout> {
    let layout = pangocairo::functions::create_layout(cr);
    let mut fo = cairo::FontOptions::new().ok()?;
    fo.set_antialias(cairo::Antialias::Gray);
    fo.set_hint_style(cairo::HintStyle::Slight);
    fo.set_hint_metrics(cairo::HintMetrics::On);
    pangocairo::functions::context_set_font_options(&layout.context(), Some(&fo));
    layout.context_changed();
    Some(layout)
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

    /// Buttons tile the bar's ends without overlapping, and hits find them.
    #[test]
    fn bar_geometry() {
        assert_eq!(bar_width(1600), 580);
        assert_eq!(bar_width(300), 300);
        assert_eq!(bar_width(50), 180);
        let b = bar_buttons(580);
        assert_eq!(b[0], (BarButton::Pin, 0, 36));
        assert_eq!(b[4], (BarButton::Close, 544, 580));
        assert!(b.windows(2).all(|w| w[0].2 <= w[1].1));
        assert_eq!(bar_hit(580, 10.0), Some(BarButton::Pin));
        assert_eq!(bar_hit(580, 40.0), Some(BarButton::Stats));
        assert_eq!(bar_hit(580, 290.0), None);
        assert_eq!(bar_hit(580, 560.0), Some(BarButton::Close));
        assert_eq!(bar_hit(580, 580.0), None);
        assert_eq!(bar_hit(580, -1.0), None);
    }

    /// The bar draws at its logical size times the scale.
    #[test]
    fn bar_draws() {
        let mut look =
            BarLook { title: "server.example.com", pinned: true, stats_on: false, hover: Some(BarButton::Close), slide: 0.0 };
        let one = bar_panel(580, &look, 1.0).unwrap();
        assert_eq!((one.width, one.height), (580, BAR_HEIGHT));
        assert!(one.pixels.iter().any(|&b| b != 0));
        let two = bar_panel(580, &look, 1.5).unwrap();
        assert_eq!((two.width, two.height), (1160, 2 * BAR_HEIGHT));
        // Fully slid up: nothing left to see.
        look.slide = 1.0;
        assert!(bar_panel(580, &look, 1.0).unwrap().pixels.iter().all(|&b| b == 0));
        // Half way: the bottom rows are empty, the top ones aren't.
        look.slide = 0.5;
        let half = bar_panel(580, &look, 1.0).unwrap();
        let row = |y: u32| &half.pixels[(y * 580 * 4) as usize..((y + 1) * 580 * 4) as usize];
        assert!(row(0).iter().any(|&b| b != 0));
        assert!(row(BAR_HEIGHT - 1).iter().all(|&b| b == 0));
    }
}
