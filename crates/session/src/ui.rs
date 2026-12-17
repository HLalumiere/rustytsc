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

/// RemoteApp title-bar label: `text` alone (no box), small, in a lighter tint of the
/// theme's blue that reads on both light and dark title bars, sized for `scale` (remote
/// pixels per logical pixel). `None` only if Cairo fails to allocate.
pub fn label(text: &str, scale: f64) -> Option<Image> {
    let font = pango::FontDescription::from_string(&format!("Sans Semi-Bold {:.2}", 8.5 * scale));
    let probe = cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1).ok()?;
    let (tw, th) = {
        let cr = cairo::Context::new(&probe).ok()?;
        let layout = crisp_layout(&cr)?;
        layout.set_font_description(Some(&font));
        layout.set_text(text);
        layout.pixel_size()
    };
    let (width, height) = (tw.max(1), th.max(1));
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, width, height).ok()?;
    {
        let cr = cairo::Context::new(&surface).ok()?;
        let layout = crisp_layout(&cr)?;
        layout.set_font_description(Some(&font));
        layout.set_text(text);
        cr.set_source_rgb(0.33, 0.55, 0.92);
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

/// The theme's blue (the panel's Done button; RemoteApp windows' outline).
pub const ACCENT: [f32; 3] = [0.22, 0.40, 0.70];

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

/// Buttons on the window strip (the row above a windowed session's desktop).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripButton {
    PrevMonitor,
    NextMonitor,
    ToTab,
    CtrlAltDel,
    Stats,
    Fullscreen,
}

impl StripButton {
    fn label(self) -> &'static str {
        match self {
            StripButton::PrevMonitor => "‹",
            StripButton::NextMonitor => "›",
            StripButton::ToTab => "Move to Tab",
            StripButton::CtrlAltDel => "Ctrl+Alt+Del",
            StripButton::Stats => "Statistics",
            StripButton::Fullscreen => "Full Screen",
        }
    }
}

/// Window strip height, in logical pixels.
pub const STRIP_HEIGHT: u32 = 34;
/// Space around and between the strip's buttons, and inside them beside the label.
const STRIP_GAP: f64 = 4.0;
const STRIP_PAD: f64 = 10.0;

/// What the window strip shows.
pub struct StripLook<'a> {
    /// "Monitor 1 of 2" between its arrows, when a multi-monitor session shows one
    /// remote monitor in the window.
    pub monitor: Option<&'a str>,
    /// The session can go back to a tab of the manager.
    pub to_tab: bool,
    /// The statistics overlay is open (its button is highlighted).
    pub stats_on: bool,
    pub hover: Option<StripButton>,
    pub pressed: Option<StripButton>,
}

/// A button's span on the strip, `[x0, x1)` in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StripRect {
    pub button: StripButton,
    pub x0: f64,
    pub x1: f64,
}

/// The button under logical `x`, if any.
pub fn strip_hit(rects: &[StripRect], x: f64) -> Option<StripButton> {
    rects.iter().find(|r| x >= r.x0 && x < r.x1).map(|r| r.button)
}

/// Lay the strip out: the monitor switch on the left, the actions on the right (an
/// action that doesn't fit is left out). `measure` gives a text's width in logical
/// pixels. The rects, and where the monitor label goes.
fn strip_layout(width: f64, look: &StripLook<'_>, measure: &dyn Fn(&str) -> f64) -> (Vec<StripRect>, Option<f64>) {
    let mut rects = Vec::new();
    let mut left = STRIP_GAP;
    let mut label_at = None;
    if let Some(m) = look.monitor {
        let arrow = |b: StripButton, x: f64| StripRect { button: b, x0: x, x1: x + 28.0 };
        rects.push(arrow(StripButton::PrevMonitor, left));
        left += 28.0 + STRIP_GAP;
        label_at = Some(left);
        left += measure(m) + STRIP_GAP;
        rects.push(arrow(StripButton::NextMonitor, left));
        left += 28.0 + STRIP_GAP;
    }
    let mut right = width - STRIP_GAP;
    let mut actions = vec![StripButton::Fullscreen, StripButton::Stats, StripButton::CtrlAltDel];
    if look.to_tab {
        actions.push(StripButton::ToTab);
    }
    for b in actions {
        let w = measure(b.label()) + 2.0 * STRIP_PAD;
        if right - w < left {
            break;
        }
        rects.push(StripRect { button: b, x0: right - w, x1: right });
        right -= w + STRIP_GAP;
    }
    (rects, label_at)
}

/// Draw the window strip, `width` logical pixels wide, at `scale` (rounded up to a
/// whole number). `None` only if Cairo fails to allocate.
pub fn strip_panel(width: u32, look: &StripLook<'_>, scale: f64) -> Option<(Image, Vec<StripRect>)> {
    let s = scale.ceil().clamp(1.0, 4.0);
    let (lw, lh) = (width.max(1) as f64, STRIP_HEIGHT as f64);
    let (pw, ph) = ((lw * s) as i32, (lh * s) as i32);
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, pw, ph).ok()?;
    let rects;
    {
        let cr = cairo::Context::new(&surface).ok()?;
        cr.scale(s, s);
        cr.set_source_rgb(0.13, 0.15, 0.19);
        cr.paint().ok()?;
        // A hairline between the strip and the desktop.
        cr.set_source_rgb(0.22, 0.24, 0.29);
        cr.rectangle(0.0, lh - 1.0, lw, 1.0);
        cr.fill().ok()?;
        let layout = crisp_layout(&cr)?;
        layout.set_font_description(Some(&pango::FontDescription::from_string("Sans 10")));
        let measure = |t: &str| {
            layout.set_text(t);
            f64::from(layout.pixel_size().0)
        };
        let (r, label_at) = strip_layout(lw, look, &measure);
        rects = r;
        let (top, bh) = (STRIP_GAP, lh - 2.0 * STRIP_GAP - 1.0);
        let text = |cr: &cairo::Context, t: &str, x: f64| {
            layout.set_text(t);
            let (_, th) = layout.pixel_size();
            cr.move_to(x, top + (bh - f64::from(th)) / 2.0);
            cr.set_source_rgb(0.92, 0.94, 0.96);
            pangocairo::functions::show_layout(cr, &layout);
        };
        for r in &rects {
            let lit = if look.pressed == Some(r.button) && look.hover == Some(r.button) {
                0.24
            } else if look.hover == Some(r.button) {
                0.16
            } else if r.button == StripButton::Stats && look.stats_on {
                0.10
            } else {
                0.0
            };
            if lit > 0.0 {
                cr.save().ok()?;
                cr.translate(r.x0, top);
                rounded_rect(&cr, r.x1 - r.x0, bh, 5.0);
                cr.restore().ok()?;
                cr.set_source_rgba(1.0, 1.0, 1.0, lit);
                cr.fill().ok()?;
            }
            layout.set_text(r.button.label());
            let tw = f64::from(layout.pixel_size().0);
            text(&cr, r.button.label(), ((r.x0 + r.x1 - tw) / 2.0).round());
        }
        if let (Some(m), Some(x)) = (look.monitor, label_at) {
            text(&cr, m, x);
        }
    }
    surface.flush();
    let stride = surface.stride() as usize;
    let data = surface.data().ok()?;
    let row = pw as usize * 4;
    let mut pixels = Vec::with_capacity(row * ph as usize);
    for y in 0..ph as usize {
        pixels.extend_from_slice(&data[y * stride..y * stride + row]);
    }
    Some((Image { width: pw as u32, height: ph as u32, pixels }, rects))
}

/// Buttons on the live test panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelButton {
    /// The case's own button ("Done", "Sample CPU").
    Done,
    Pass,
    Fail,
    Skip,
    Retry,
}

impl PanelButton {
    fn label(self) -> &'static str {
        match self {
            PanelButton::Done => "",
            PanelButton::Pass => "Pass",
            PanelButton::Fail => "Fail",
            PanelButton::Skip => "Skip",
            PanelButton::Retry => "Retry",
        }
    }
}

/// What the live test panel shows.
pub struct PanelLook<'a> {
    /// "F1 · Text both ways · 11/64".
    pub heading: &'a str,
    pub steps: &'a str,
    pub pass: &'a str,
    /// The case's own button label; shown until the checks come.
    pub button: &'a str,
    /// The automatic checks (ok, text), once the case's button was clicked; the verdict
    /// buttons then replace the case's own.
    pub checks: Option<&'a [(bool, String)]>,
    /// Waiting for the runner (after a click): no buttons.
    pub waiting: bool,
    pub hover: Option<PanelButton>,
}

/// Width of the live test panel, logical pixels.
pub const PANEL_WIDTH: u32 = 460;
const PANEL_PAD: f64 = 12.0;
const PANEL_BUTTON_H: f64 = 30.0;
const PANEL_BUTTON_GAP: f64 = 8.0;

/// A panel button and its logical rectangle `(x, y, w, h)`.
pub type PanelRect = (PanelButton, (f64, f64, f64, f64));

/// The live test panel: heading, steps, pass criteria, checks and buttons on a dark
/// rounded box, `PANEL_WIDTH` logical pixels wide, at whole-number `scale`. Returns the
/// image and each button's logical rectangle `(x, y, w, h)` for hit-testing. `None` only
/// if Cairo fails to allocate.
pub fn test_panel(look: &PanelLook<'_>, scale: f64) -> Option<(Image, Vec<PanelRect>)> {
    let s = scale.ceil().clamp(1.0, 4.0);
    let lw = PANEL_WIDTH as f64;
    let inner = lw - 2.0 * PANEL_PAD;
    let heading_font = pango::FontDescription::from_string("Sans Bold 11");
    let body_font = pango::FontDescription::from_string("Sans 10");
    let small_font = pango::FontDescription::from_string("Sans 8.5");
    // Text, font, colour and the gap after it.
    type Block<'f> = (String, &'f pango::FontDescription, (f64, f64, f64), f64);
    let mut blocks: Vec<Block> = vec![
        (look.heading.to_string(), &heading_font, (1.0, 1.0, 1.0), 8.0),
        (format!("Do:  {}", look.steps), &body_font, (0.92, 0.94, 0.96), 6.0),
        (format!("Pass:  {}", look.pass), &body_font, (0.75, 0.82, 0.90), 8.0),
    ];
    if let Some(checks) = look.checks {
        for (ok, text) in checks {
            let (mark, color) = if *ok { ("✓", (0.55, 0.85, 0.55)) } else { ("✗", (1.0, 0.55, 0.5)) };
            blocks.push((format!("{mark} {text}"), &body_font, color, 2.0));
        }
        if let Some(last) = blocks.last_mut() {
            last.3 = 8.0;
        }
    }
    let hint = if look.waiting { "Waiting for the runner…" } else { "Ctrl+Alt+F11 moves or hides this panel" };

    // Buttons: the verdicts once the checks are in, else the case's own.
    let buttons: Vec<(PanelButton, String)> = if look.waiting || (look.button.is_empty() && look.checks.is_none()) {
        Vec::new() // waiting, or an automatic case: nothing to click
    } else if look.checks.is_some() {
        [PanelButton::Pass, PanelButton::Fail, PanelButton::Skip, PanelButton::Retry].into_iter().map(|b| (b, b.label().to_string())).collect()
    } else {
        vec![(PanelButton::Done, look.button.to_string())]
    };

    // Measure on a scratch surface.
    let probe = cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1).ok()?;
    let pcr = cairo::Context::new(&probe).ok()?;
    let measure = |text: &str, font: &pango::FontDescription, width: Option<f64>| -> Option<(f64, f64)> {
        let l = crisp_layout(&pcr)?;
        l.set_font_description(Some(font));
        if let Some(w) = width {
            l.set_width((w * pango::SCALE as f64) as i32);
            l.set_wrap(pango::WrapMode::WordChar);
        }
        l.set_text(text);
        let (w, h) = l.pixel_size();
        Some((w as f64, h as f64))
    };
    let mut height = PANEL_PAD;
    for (text, font, _, gap) in &blocks {
        height += measure(text, font, Some(inner))?.1 + gap;
    }
    let button_y = height;
    if !buttons.is_empty() {
        height += PANEL_BUTTON_H + 8.0;
    }
    let hint_h = measure(hint, &small_font, Some(inner))?.1;
    height += hint_h + PANEL_PAD;
    let lh = height.ceil();

    // Button rectangles, left to right.
    let mut rects = Vec::new();
    let mut x = PANEL_PAD;
    for (b, label) in &buttons {
        let w = (measure(label, &body_font, None)?.0 + 28.0).max(72.0);
        rects.push((*b, (x, button_y, w, PANEL_BUTTON_H)));
        x += w + PANEL_BUTTON_GAP;
    }

    let (pw, ph) = ((lw * s) as i32, (lh * s) as i32);
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, pw, ph).ok()?;
    {
        let cr = cairo::Context::new(&surface).ok()?;
        cr.scale(s, s);
        rounded_rect(&cr, lw, lh, 8.0);
        cr.set_source_rgba(0.09, 0.10, 0.13, 0.94);
        cr.fill().ok()?;
        let mut y = PANEL_PAD;
        for (text, font, (r, g, b), gap) in &blocks {
            let l = crisp_layout(&cr)?;
            l.set_font_description(Some(font));
            l.set_width((inner * pango::SCALE as f64) as i32);
            l.set_wrap(pango::WrapMode::WordChar);
            l.set_text(text);
            cr.move_to(PANEL_PAD, y);
            cr.set_source_rgb(*r, *g, *b);
            pangocairo::functions::show_layout(&cr, &l);
            y += l.pixel_size().1 as f64 + gap;
        }
        for ((b, label), (_, (bx, by, bw, bh))) in buttons.iter().zip(&rects) {
            let hover = look.hover == Some(*b);
            let base = match b {
                PanelButton::Pass => (0.20, 0.50, 0.28),
                PanelButton::Fail => (0.62, 0.22, 0.22),
                PanelButton::Done => (ACCENT[0] as f64, ACCENT[1] as f64, ACCENT[2] as f64),
                _ => (0.26, 0.29, 0.35),
            };
            let k: f64 = if hover { 1.25 } else { 1.0 };
            let base: (f64, f64, f64) = base;
            cr.save().ok()?;
            cr.translate(*bx, *by);
            rounded_rect(&cr, *bw, *bh, 5.0);
            cr.set_source_rgb((base.0 * k).min(1.0), (base.1 * k).min(1.0), (base.2 * k).min(1.0));
            cr.fill().ok()?;
            let l = crisp_layout(&cr)?;
            l.set_font_description(Some(&body_font));
            l.set_text(label);
            let (tw, th) = l.pixel_size();
            cr.move_to((bw - tw as f64) / 2.0, (bh - th as f64) / 2.0);
            cr.set_source_rgb(1.0, 1.0, 1.0);
            pangocairo::functions::show_layout(&cr, &l);
            cr.restore().ok()?;
        }
        let l = crisp_layout(&cr)?;
        l.set_font_description(Some(&small_font));
        l.set_width((inner * pango::SCALE as f64) as i32);
        l.set_text(hint);
        cr.move_to(PANEL_PAD, lh - PANEL_PAD - hint_h);
        cr.set_source_rgb(0.6, 0.64, 0.70);
        pangocairo::functions::show_layout(&cr, &l);
    }
    surface.flush();
    let stride = surface.stride() as usize;
    let data = surface.data().ok()?;
    let row = pw as usize * 4;
    let mut pixels = Vec::with_capacity(row * ph as usize);
    for y in 0..ph as usize {
        pixels.extend_from_slice(&data[y * stride..y * stride + row]);
    }
    Some((Image { width: pw as u32, height: ph as u32, pixels }, rects))
}

/// The panel button at logical `(x, y)`, if any.
pub fn panel_hit(rects: &[PanelRect], x: f64, y: f64) -> Option<PanelButton> {
    rects.iter().find(|(_, (bx, by, bw, bh))| x >= *bx && x < bx + bw && y >= *by && y < by + bh).map(|(b, _)| *b)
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

    /// The test panel grows with its text and checks, offers the case's button and then
    /// the four verdicts, and its buttons can be hit.
    #[test]
    fn test_panel_lays_out_buttons() {
        let mut look = PanelLook {
            heading: "F1 · Text both ways · 11/64",
            steps: "Copy local text with accents and an emoji into remote Notepad, then remote text into a local editor.",
            pass: "Both arrive exactly.",
            button: "Done",
            checks: None,
            waiting: false,
            hover: None,
        };
        let (img, rects) = test_panel(&look, 1.0).unwrap();
        assert_eq!(img.width, PANEL_WIDTH);
        assert_eq!(rects.len(), 1);
        assert_eq!(rects[0].0, PanelButton::Done);
        let (x, y, w, h) = rects[0].1;
        assert_eq!(panel_hit(&rects, x + w / 2.0, y + h / 2.0), Some(PanelButton::Done));
        assert_eq!(panel_hit(&rects, x - 1.0, y), None);
        let checks = vec![(true, "no panic".to_string()), (false, "log has \"x\": not found".to_string())];
        look.checks = Some(&checks);
        let (with, rects) = test_panel(&look, 1.0).unwrap();
        assert!(with.height > img.height);
        assert_eq!(rects.iter().map(|r| r.0).collect::<Vec<_>>(), [PanelButton::Pass, PanelButton::Fail, PanelButton::Skip, PanelButton::Retry]);
        assert!(rects.windows(2).all(|w| w[0].1 .0 + w[0].1 .2 <= w[1].1 .0), "buttons overlap");
        assert!(rects.iter().all(|r| r.1 .0 + r.1 .2 <= PANEL_WIDTH as f64), "a button sticks out");
        look.waiting = true;
        assert!(test_panel(&look, 1.0).unwrap().1.is_empty());
        let (hidpi, _) = test_panel(&look, 2.0).unwrap();
        assert_eq!(hidpi.width, 2 * PANEL_WIDTH);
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

    /// The strip: monitor switch on the left, actions on the right in order, and an
    /// action that doesn't fit left out.
    #[test]
    fn strip_lays_out() {
        let look = StripLook { monitor: Some("Monitor 1 of 2"), to_tab: true, stats_on: false, hover: None, pressed: None };
        let measure = |t: &str| 7.0 * t.chars().count() as f64;
        let (rects, label) = strip_layout(900.0, &look, &measure);
        let order: Vec<_> = rects.iter().map(|r| r.button).collect();
        use StripButton::*;
        assert_eq!(order, [PrevMonitor, NextMonitor, Fullscreen, Stats, CtrlAltDel, ToTab]);
        assert!(label.is_some_and(|x| x > rects[0].x1 && x < rects[1].x0));
        assert!(rects.iter().all(|r| r.x0 >= 0.0 && r.x1 <= 900.0));
        assert_eq!(strip_hit(&rects, rects[2].x0 + 1.0), Some(Fullscreen));
        assert_eq!(strip_hit(&rects, 450.0), None);
        // Narrow: the left group stays, actions drop from the left end.
        let (narrow, _) = strip_layout(330.0, &look, &measure);
        assert!(!narrow.iter().any(|r| r.button == ToTab));
        assert!(narrow.windows(2).all(|w| w[0].x1 <= w[1].x0 || w[0].x0 >= w[1].x1));
        // No monitor switch, no tab: three actions.
        let plain = StripLook { monitor: None, to_tab: false, ..look };
        assert_eq!(strip_layout(900.0, &plain, &measure).0.len(), 3);
        let (img, _) = strip_panel(640, &plain, 2.0).unwrap();
        assert_eq!((img.width, img.height), (1280, 2 * STRIP_HEIGHT));
    }
}
