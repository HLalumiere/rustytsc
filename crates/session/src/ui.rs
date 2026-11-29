//! Client-drawn UI (connection bar, statistics overlay), drawn with Cairo + Pango into
//! ARGB32 images that go on a Wayland subsurface. Only the smoke test exists so far.

#[cfg(test)]
mod tests {
    /// Cairo and Pango are linked and can shape and draw text into an image.
    #[test]
    fn draws_text() {
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 200, 40).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            let layout = pangocairo::functions::create_layout(&cr);
            layout.set_font_description(Some(&pango::FontDescription::from_string("Sans 12")));
            layout.set_text("AVC444 · 60 fps");
            let (w, h) = layout.pixel_size();
            assert!(w > 0 && h > 0);
            cr.set_source_rgb(1.0, 1.0, 1.0);
            pangocairo::functions::show_layout(&cr, &layout);
        }
        surface.flush();
        let data = surface.data().unwrap();
        assert!(data.iter().any(|&b| b != 0), "nothing was drawn");
    }
}
