//! Whole pictures inside a rectangle: JPEG (Tight, TightPNG) and PNG (TightPNG). Each
//! must be exactly its rectangle's size, which is known before a pixel is decoded.
use crate::error::{protocol, Result};
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

/// A JPEG picture as BGRA.
pub(crate) fn jpeg(data: &[u8], width: usize, height: usize) -> Result<Vec<u8>> {
    // Strict: a picture cut short or damaged is an error, not grey where data lacks.
    // (No limit of the decoder's own on the size: the size is checked here, with our
    // words, before anything is decoded.)
    let options = DecoderOptions::default().set_strict_mode(true).set_max_width(usize::from(u16::MAX)).set_max_height(usize::from(u16::MAX)).jpeg_set_out_colorspace(ColorSpace::BGRA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data), options);
    let unreadable = |e: zune_jpeg::errors::DecodeErrors| crate::Error::Protocol(format!("a JPEG picture that can't be read ({e})"));
    decoder.decode_headers().map_err(unreadable)?;
    let Some(info) = decoder.info() else {
        return protocol("a JPEG picture that can't be read (no size)");
    };
    if (usize::from(info.width), usize::from(info.height)) != (width, height) {
        return protocol(format!("a JPEG picture of {}×{} for a rectangle of {width}×{height}", info.width, info.height));
    }
    let mut bgra = decoder.decode().map_err(unreadable)?;
    if bgra.len() != width * height * 4 {
        return protocol(format!("a JPEG picture of {} bytes for a rectangle of {width}×{height}", bgra.len()));
    }
    bgra.chunks_exact_mut(4).for_each(|p| p[3] = 0xff);
    Ok(bgra)
}

/// A PNG picture as BGRA: of any colour type and depth; what it has of transparency is
/// left out, a desktop has none.
pub(crate) fn png(data: &[u8], width: usize, height: usize) -> Result<Vec<u8>> {
    let unreadable = |e: png::DecodingError| crate::Error::Protocol(format!("a PNG picture that can't be read ({e})"));
    let mut decoder = png::Decoder::new(std::io::Cursor::new(data));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    // The picture's own bytes, and what a decoder keeps beside them.
    decoder.set_limits(png::Limits { bytes: width * height * 4 + (1 << 20) });
    let mut reader = decoder.read_info().map_err(unreadable)?;
    let info = reader.info();
    if (info.width as usize, info.height as usize) != (width, height) {
        return protocol(format!("a PNG picture of {}×{} for a rectangle of {width}×{height}", info.width, info.height));
    }
    let Some(size) = reader.output_buffer_size() else {
        return protocol("a PNG picture too large to read");
    };
    let mut buffer = vec![0; size];
    let frame = reader.next_frame(&mut buffer).map_err(unreadable)?;
    buffer.truncate(frame.buffer_size());
    let samples = match frame.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        // (EXPAND turns a palette's indexes into its colours.)
        png::ColorType::Indexed => return protocol("a PNG picture whose palette wasn't applied"),
    };
    if buffer.len() != width * height * samples {
        return protocol(format!("a PNG picture of {} bytes for a rectangle of {width}×{height}", buffer.len()));
    }
    let mut bgra = Vec::with_capacity(width * height * 4);
    for p in buffer.chunks_exact(samples) {
        bgra.extend_from_slice(&if samples < 3 { [p[0], p[0], p[0], 0xff] } else { [p[2], p[1], p[0], 0xff] });
    }
    Ok(bgra)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const JPEG_444: &[u8] = include_bytes!("../../tests/data/gradient-444.jpg");
    pub(crate) const JPEG_420: &[u8] = include_bytes!("../../tests/data/gradient-420.jpg");
    /// The size of the pictures in `tests/data`.
    pub(crate) const SIZE: (usize, usize) = (48, 32);

    /// What the pictures in `tests/data` were made from (B, G, R): ffmpeg's
    /// `geq=r='X*5':g='Y*8':b='(X+Y)*3'`, at its JPEG quality 2.
    pub(crate) fn gradient(x: usize, y: usize) -> [u8; 3] {
        [((x + y) * 3) as u8, (y * 8) as u8, (x * 5) as u8]
    }

    /// The largest difference in any colour of any pixel.
    fn worst(bgra: &[u8], reference: impl Fn(usize, usize) -> [u8; 3]) -> u8 {
        let mut worst = 0;
        for (i, p) in bgra.chunks_exact(4).enumerate() {
            assert_eq!(p[3], 0xff);
            let r = reference(i % SIZE.0, i / SIZE.0);
            (0..3).for_each(|c| worst = worst.max(p[c].abs_diff(r[c])));
        }
        worst
    }

    #[test]
    fn a_jpeg_picture_comes_out_as_it_went_in_nearly() {
        // Full colour for every pixel: close everywhere.
        let bgra = jpeg(JPEG_444, SIZE.0, SIZE.1).unwrap();
        assert_eq!(bgra.len(), SIZE.0 * SIZE.1 * 4);
        assert!(worst(&bgra, gradient) <= 8, "{}", worst(&bgra, gradient));
        // Colour for every four pixels: a gradient survives that too.
        let bgra = jpeg(JPEG_420, SIZE.0, SIZE.1).unwrap();
        assert!(worst(&bgra, gradient) <= 16, "{}", worst(&bgra, gradient));
    }

    #[test]
    fn a_jpeg_picture_of_another_size_or_none_is_refused() {
        let said = |r: Result<Vec<u8>>| r.unwrap_err().to_string();
        assert_eq!(said(jpeg(JPEG_444, 48, 33)), "the server didn't follow the RFB protocol: a JPEG picture of 48×32 for a rectangle of 48×33");
        assert_eq!(said(jpeg(JPEG_444, 24, 16)), "the server didn't follow the RFB protocol: a JPEG picture of 48×32 for a rectangle of 24×16");
        for broken in [&b""[..], b"not a picture at all", &JPEG_444[..JPEG_444.len() / 2], &JPEG_444[..20]] {
            let said = said(jpeg(broken, 48, 32));
            assert!(said.starts_with("the server didn't follow the RFB protocol: a JPEG picture that can't be read ("), "{said}");
        }
    }

    pub(crate) fn encode(width: u32, height: u32, colour: png::ColorType, depth: png::BitDepth, palette: Option<&[u8]>, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, width, height);
        e.set_color(colour);
        e.set_depth(depth);
        if let Some(palette) = palette {
            e.set_palette(palette.to_vec());
        }
        let mut w = e.write_header().unwrap();
        w.write_image_data(data).unwrap();
        w.finish().unwrap();
        out
    }

    #[test]
    fn a_png_picture_of_any_kind_comes_out_exactly() {
        use png::{BitDepth::*, ColorType::*};
        const R: [u8; 4] = [0, 0, 255, 255];
        const G: [u8; 4] = [0, 255, 0, 255];
        const B: [u8; 4] = [255, 0, 0, 255];
        let rgb = [255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 0, 0];
        assert_eq!(png(&encode(2, 2, Rgb, Eight, None, &rgb), 2, 2).unwrap(), [R, G, B, R].concat());
        // What it has of transparency is left out.
        let rgba = [255, 0, 0, 0, 0, 255, 0, 128, 0, 0, 255, 255, 255, 0, 0, 7];
        assert_eq!(png(&encode(2, 2, Rgba, Eight, None, &rgba), 2, 2).unwrap(), [R, G, B, R].concat());
        // A palette, two bits a pixel.
        let indexed = encode(4, 1, Indexed, Two, Some(&[255, 0, 0, 0, 255, 0, 0, 0, 255]), &[0b00_01_10_00]);
        assert_eq!(png(&indexed, 4, 1).unwrap(), [R, G, B, R].concat());
        // Grey, and sixteen bits a colour: the high eight are kept.
        assert_eq!(png(&encode(2, 1, Grayscale, Eight, None, &[0, 200]), 2, 1).unwrap(), [0, 0, 0, 255, 200, 200, 200, 255]);
        let deep = [0xff, 0x12, 0, 0, 0, 0, 0, 0, 0xff, 0x34, 0, 0];
        assert_eq!(png(&encode(2, 1, Rgb, Sixteen, None, &deep), 2, 1).unwrap(), [R, G].concat());
    }

    #[test]
    fn a_png_picture_of_another_size_or_none_is_refused() {
        let picture = encode(2, 2, png::ColorType::Rgb, png::BitDepth::Eight, None, &[9; 12]);
        let said = |r: Result<Vec<u8>>| r.unwrap_err().to_string();
        assert_eq!(said(png(&picture, 2, 3)), "the server didn't follow the RFB protocol: a PNG picture of 2×2 for a rectangle of 2×3");
        for broken in [&b""[..], b"not a picture at all", &picture[..picture.len() - 20], &picture[..12]] {
            let said = said(png(broken, 2, 2));
            assert!(said.starts_with("the server didn't follow the RFB protocol: a PNG picture that can't be read ("), "{said}");
        }
        // A picture that claims a size past what its rectangle allows costs no memory.
        let mut huge = picture.clone();
        huge[16..24].copy_from_slice(&[0, 0, 0x40, 0, 0, 0, 0x40, 0]);
        assert!(png(&huge, 2, 2).is_err());
    }
}
