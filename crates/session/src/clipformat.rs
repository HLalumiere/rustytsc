//! Rich clipboard formats between Windows and Wayland:
//!
//! * **HTML:** Windows' "HTML Format" (CF_HTML: a header of byte offsets, then UTF-8
//!   HTML with `<!--StartFragment-->` / `<!--EndFragment-->` marks) and `text/html`.
//! * **Images:** device-independent bitmaps (CF_DIB / CF_DIBV5: a BITMAPINFOHEADER, then
//!   rows of pixels, usually bottom-up) and `image/png`. Windows apps also offer a "PNG"
//!   format, which needs no conversion.
//!
//! Everything here reads untrusted data from the server or from another local app: sizes
//! and offsets are checked, and conversions fail rather than panic.

/// Windows' registered name for HTML on the clipboard.
pub const HTML_FORMAT: &str = "HTML Format";
/// Windows' registered name for RTF (passed through as `text/rtf`).
pub const RTF_FORMAT: &str = "Rich Text Format";
/// The registered name Windows apps use for PNG images.
pub const PNG_FORMAT: &str = "PNG";
/// Standard bitmap formats.
pub const CF_DIB: u32 = 8;
pub const CF_DIBV5: u32 = 17;

/// Largest image converted, in pixels (enough for an 8K screenshot, twice over).
const MAX_PIXELS: u64 = 64 * 1024 * 1024;

/// Largest clipboard data moved in either direction, in bytes (an uncompressed 4K
/// screenshot is about 33 MB).
pub const MAX_DATA: usize = 64 << 20;

/// Remote text and HTML up to this size convert where they arrive (a few ms at most);
/// larger, on a helper thread.
const CONVERT_HERE: usize = 1 << 20;

/// Our ids for the registered formats we offer the server (any unused id ≥ 0xC000).
pub const OUR_HTML: u32 = 0xC0F0;
pub const OUR_PNG: u32 = 0xC0F1;
pub const OUR_RTF: u32 = 0xC0F2;
pub const OUR_FILES: u32 = 0xC0F3;

/// What a clipboard holds, as both sides understand it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Text,
    Html,
    Rtf,
    Image,
    /// Files (a list of them; their contents move on demand, see `remote::FileCopy`).
    Files,
}

impl Kind {
    pub const ALL: [Kind; 5] = [Kind::Text, Kind::Html, Kind::Rtf, Kind::Image, Kind::Files];

    /// The MIME types offered to other Wayland clients for it, best first.
    pub fn mimes(self) -> &'static [&'static str] {
        match self {
            Kind::Text => &crate::cliptext::TEXT_MIMES,
            Kind::Html => &["text/html"],
            Kind::Rtf => &["text/rtf", "application/rtf"],
            Kind::Image => &["image/png"],
            // File managers: the standard list, and GNOME's (Nautilus pastes only that).
            Kind::Files => &["text/uri-list", "x-special/gnome-copied-files"],
        }
    }

    /// The best MIME type in `offered` to read this kind as, if any.
    pub fn pick(self, offered: &[String]) -> Option<&'static str> {
        self.mimes().iter().copied().find(|t| offered.iter().any(|m| m == t))
    }

    /// The kind a pasting client asks for with `mime`.
    pub fn of_mime(mime: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.mimes().contains(&mime))
    }
}

/// A remote format we can fetch, with how to convert it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Remote {
    Unicode,
    Ansi(u32),
    Html(u32),
    Rtf(u32),
    Png(u32),
    Dib(u32),
    /// "FileGroupDescriptorW": converted through `remote::FileCopy`, not here.
    Files(u32),
}

impl Remote {
    pub fn id(self) -> u32 {
        match self {
            Remote::Unicode => remote::CF_UNICODETEXT,
            Remote::Ansi(id) | Remote::Html(id) | Remote::Rtf(id) | Remote::Png(id) | Remote::Dib(id) | Remote::Files(id) => id,
        }
    }

    pub fn kind(self) -> Kind {
        match self {
            Remote::Unicode | Remote::Ansi(_) => Kind::Text,
            Remote::Html(_) => Kind::Html,
            Remote::Rtf(_) => Kind::Rtf,
            Remote::Png(_) | Remote::Dib(_) => Kind::Image,
            Remote::Files(_) => Kind::Files,
        }
    }

    /// The server's data in this format, as bytes for a local paste (UTF-8 text, HTML,
    /// PNG). `None` if it doesn't convert. PNG and RTF are the server's bytes, kept
    /// (up to [`MAX_DATA`]: not copied).
    pub fn to_local(self, mut data: Vec<u8>) -> Option<Vec<u8>> {
        match self {
            Remote::Unicode => Some(crate::cliptext::from_unicode_text(&data).into_bytes()),
            Remote::Ansi(_) => Some(crate::cliptext::from_ansi_text(&data).into_bytes()),
            Remote::Html(_) => cf_to_html(&data).map(String::into_bytes),
            Remote::Rtf(_) => {
                data.truncate(until_nul(&data).len());
                data.starts_with(br"{\rtf").then_some(data)
            }
            Remote::Png(_) => data.starts_with(b"\x89PNG").then_some(data),
            Remote::Dib(_) => dib_to_png(&data),
            Remote::Files(_) => None,
        }
    }

    /// Whether converting `len` bytes of this format is left to a helper thread: images
    /// (a bitmap to PNG takes a moment), file lists (they may be copied first), and text
    /// or HTML large enough to hold up drawing and input. PNG and RTF need no work.
    pub fn converts_on_helper(self, len: usize) -> bool {
        match self {
            Remote::Dib(_) | Remote::Files(_) => true,
            Remote::Unicode | Remote::Ansi(_) | Remote::Html(_) => len > CONVERT_HERE,
            Remote::Rtf(_) | Remote::Png(_) => false,
        }
    }
}

/// `data` up to its first NUL (Windows text formats end with one).
fn until_nul(data: &[u8]) -> &[u8] {
    &data[..data.iter().position(|&b| b == 0).unwrap_or(data.len())]
}

/// The best format of each kind in the server's list (`(id, name)` pairs).
pub fn remote_formats(list: &[(u32, Option<&str>)]) -> Vec<Remote> {
    use remote::{CF_OEMTEXT, CF_TEXT, CF_UNICODETEXT};
    let has = |id| list.iter().any(|(i, _)| *i == id);
    let named = |n: &str| list.iter().find(|(_, name)| *name == Some(n)).map(|(i, _)| *i);
    let mut out = Vec::new();
    if has(CF_UNICODETEXT) {
        out.push(Remote::Unicode);
    } else if let Some(id) = [CF_TEXT, CF_OEMTEXT].into_iter().find(|&f| has(f)) {
        out.push(Remote::Ansi(id));
    }
    if let Some(id) = named(HTML_FORMAT) {
        out.push(Remote::Html(id));
    }
    if let Some(id) = named(RTF_FORMAT) {
        out.push(Remote::Rtf(id));
    }
    if let Some(id) = named(PNG_FORMAT) {
        out.push(Remote::Png(id));
    } else if let Some(id) = [CF_DIB, CF_DIBV5].into_iter().find(|&f| has(f)) {
        out.push(Remote::Dib(id));
    }
    if let Some(id) = named(remote::FILE_LIST_FORMAT) {
        out.push(Remote::Files(id));
    }
    out
}

/// Turns local data into what the server asked for (`None`: it can't be converted). Data
/// that needs no work is kept, not copied (up to [`MAX_DATA`]).
pub type Convert = fn(Vec<u8>) -> Option<Vec<u8>>;

/// What the server asks for when it pastes our format `id`: the kind to read locally
/// and how to convert it. `None` for formats we didn't offer.
pub fn local_request(id: u32) -> Option<(Kind, Convert)> {
    use remote::{CF_OEMTEXT, CF_TEXT, CF_UNICODETEXT};
    fn unicode(b: Vec<u8>) -> Option<Vec<u8>> {
        Some(crate::cliptext::to_unicode_text(&String::from_utf8_lossy(&b)))
    }
    fn ansi(b: Vec<u8>) -> Option<Vec<u8>> {
        Some(crate::cliptext::to_ansi_text(&String::from_utf8_lossy(&b)))
    }
    fn html(b: Vec<u8>) -> Option<Vec<u8>> {
        Some(html_to_cf(&String::from_utf8_lossy(&b)))
    }
    fn rtf(mut b: Vec<u8>) -> Option<Vec<u8>> {
        b.truncate(until_nul(&b).len());
        b.push(0);
        Some(b)
    }
    fn png(b: Vec<u8>) -> Option<Vec<u8>> {
        b.starts_with(b"\x89PNG").then_some(b)
    }
    let pick: (Kind, Convert) = match id {
        CF_UNICODETEXT => (Kind::Text, unicode),
        CF_TEXT | CF_OEMTEXT => (Kind::Text, ansi),
        OUR_HTML => (Kind::Html, html),
        OUR_RTF => (Kind::Rtf, rtf),
        OUR_PNG => (Kind::Image, png),
        CF_DIB => (Kind::Image, |b| png_to_dib(&b)),
        CF_DIBV5 => (Kind::Image, |b| png_to_dibv5(&b)),
        // Normalised to a uri-list here; the app turns it into the server's file list.
        OUR_FILES => (Kind::Files, |b| to_uri_list(&b)),
        _ => return None,
    };
    Some(pick)
}

/// A local file list as `text/uri-list` (CRLF lines): a uri-list as is, or GNOME's
/// `copy`/`cut` list. Only `file:` URIs count; `None` if there are none.
pub fn to_uri_list(b: &[u8]) -> Option<Vec<u8>> {
    let text = String::from_utf8_lossy(until_nul(b));
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).peekable();
    if matches!(lines.peek(), Some(&"copy" | &"cut")) {
        lines.next();
    }
    let uris: Vec<&str> = lines.filter(|l| l.starts_with("file://")).collect();
    (!uris.is_empty()).then(|| uris.iter().map(|u| format!("{u}\r\n")).collect::<String>().into_bytes())
}

/// A uri-list as GNOME's `x-special/gnome-copied-files` (`copy`, then one URI a line).
pub fn gnome_copied_files(uri_list: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(uri_list);
    let uris: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
    format!("copy\n{}", uris.join("\n")).into_bytes()
}

/// The formats to offer the server for the local kinds.
pub fn offer_for(kinds: &[Kind]) -> Vec<(u32, Option<&'static str>)> {
    let mut out = Vec::new();
    for k in kinds {
        match k {
            Kind::Text => out.push((remote::CF_UNICODETEXT, None)),
            Kind::Html => out.push((OUR_HTML, Some(HTML_FORMAT))),
            Kind::Rtf => out.push((OUR_RTF, Some(RTF_FORMAT))),
            Kind::Image => {
                out.push((OUR_PNG, Some(PNG_FORMAT)));
                out.push((CF_DIB, None));
            }
            Kind::Files => out.push((OUR_FILES, Some(remote::FILE_LIST_FORMAT))),
        }
    }
    out
}

// ---------------------------------------------------------------------------------------
// HTML

/// `text/html` to CF_HTML: the header with its offsets, then the HTML (wrapped in
/// `<html><body>` with fragment marks if it has none), NUL-terminated.
pub fn html_to_cf(html: &str) -> Vec<u8> {
    let body = if html.contains("<!--StartFragment") {
        html.to_string()
    } else {
        format!("<html><body>\r\n<!--StartFragment-->{html}<!--EndFragment-->\r\n</body></html>")
    };
    // Offsets are fixed-width (10 digits), so the header's length doesn't depend on them.
    let header = |sh: usize, eh: usize, sf: usize, ef: usize| {
        format!("Version:0.9\r\nStartHTML:{sh:010}\r\nEndHTML:{eh:010}\r\nStartFragment:{sf:010}\r\nEndFragment:{ef:010}\r\n")
    };
    let len = header(0, 0, 0, 0).len();
    // Found by its prefix, like the check above and the end mark: `<!--StartFragment -->`
    // and other spellings count.
    let sf = body.find("<!--StartFragment").map_or(0, |i| {
        // After the mark's closing `-->`, whatever the mark's exact spelling.
        body[i..].find("-->").map_or(i, |e| i + e + 3)
    });
    let ef = body.find("<!--EndFragment").unwrap_or(body.len());
    let mut out = header(len, len + body.len(), len + sf, len + ef.max(sf)).into_bytes();
    out.extend_from_slice(body.as_bytes());
    out.push(0);
    out
}

/// CF_HTML to `text/html`: the HTML between `StartHTML` and `EndHTML` (the whole document
/// the source app put there). `None` if the header is missing or its offsets are wrong.
pub fn cf_to_html(cf: &[u8]) -> Option<String> {
    let end = cf.iter().position(|&b| b == 0).unwrap_or(cf.len());
    let cf = &cf[..end];
    // The header is ASCII and short; read its fields from the first 1 KB.
    let head = String::from_utf8_lossy(&cf[..cf.len().min(1024)]);
    let field = |name: &str| -> Option<usize> {
        let at = head.find(&format!("{name}:"))? + name.len() + 1;
        let digits: String = head[at..].chars().take_while(|c| c.is_ascii_digit() || *c == '-').collect();
        digits.parse::<i64>().ok().filter(|&v| v >= 0).map(|v| v as usize)
    };
    let (start, stop) = match (field("StartHTML"), field("EndHTML")) {
        (Some(s), Some(e)) => (s, e),
        // StartHTML/EndHTML may be -1 ("no context"): use the fragment then.
        _ => (field("StartFragment")?, field("EndFragment")?),
    };
    if start > stop || stop > cf.len() {
        return None;
    }
    Some(String::from_utf8_lossy(&cf[start..stop]).into_owned())
}

// ---------------------------------------------------------------------------------------
// Images

/// An 8-bit RGBA image, rows top to bottom.
#[derive(Debug, Clone, PartialEq)]
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

fn le16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;

/// A CF_DIB or CF_DIBV5 (no file header) as RGBA. Takes 24- and 32-bit uncompressed
/// bitmaps (BI_RGB, or BI_BITFIELDS with the usual masks), bottom-up or top-down, which
/// is what Windows puts on the clipboard for screenshots and copied images. A 32-bit
/// bitmap whose alpha is all zero (the BI_RGB norm) is opaque.
pub fn dib_to_rgba(dib: &[u8]) -> Option<Rgba> {
    let size = le32(dib, 0)? as usize;
    if !(40..=dib.len()).contains(&size) {
        return None;
    }
    let width = le32(dib, 4)? as i32;
    let height = le32(dib, 8)? as i32;
    let bits = le16(dib, 14)?;
    let compression = le32(dib, 16)?;
    if width <= 0 || height == 0 || height == i32::MIN || !(bits == 24 || bits == 32) {
        return None;
    }
    let (w, h) = (width as u64, u64::from(height.unsigned_abs()));
    if w * h > MAX_PIXELS {
        return None;
    }
    // Masks: inside a V4/V5 header, or right after a 40-byte header for BI_BITFIELDS.
    let mut offset = size;
    let masks = match compression {
        BI_RGB => None,
        BI_BITFIELDS if bits == 32 => {
            let at = if size >= 52 { 40 } else { offset += 12; size };
            Some((le32(dib, at)?, le32(dib, at + 4)?, le32(dib, at + 8)?))
        }
        _ => return None,
    };
    if let Some(m) = masks {
        // Only the byte layouts Windows uses (BGRA and RGBA).
        if m != (0x00FF_0000, 0x0000_FF00, 0x0000_00FF) && m != (0x0000_00FF, 0x0000_FF00, 0x00FF_0000) {
            return None;
        }
    }
    let bpp = usize::from(bits / 8);
    let stride = (w as usize * bpp).div_ceil(4) * 4;
    let rows = dib.get(offset..offset.checked_add(stride.checked_mul(h as usize)?)?)?;
    let rgb_order = masks == Some((0x0000_00FF, 0x0000_FF00, 0x00FF_0000));
    let mut pixels = Vec::with_capacity(w as usize * h as usize * 4);
    let mut any_alpha = false;
    for y in 0..h as usize {
        let src_row = if height > 0 { h as usize - 1 - y } else { y };
        let row = &rows[src_row * stride..src_row * stride + w as usize * bpp];
        for px in row.chunks_exact(bpp) {
            let (r, b) = if rgb_order { (px[0], px[2]) } else { (px[2], px[0]) };
            let a = if bpp == 4 { px[3] } else { 0xFF };
            any_alpha |= bpp == 4 && a != 0;
            pixels.extend_from_slice(&[r, px[1], b, a]);
        }
    }
    if bpp == 4 && !any_alpha {
        for a in pixels.iter_mut().skip(3).step_by(4) {
            *a = 0xFF;
        }
    }
    Some(Rgba { width: w as u32, height: h as u32, pixels })
}

/// RGBA as a CF_DIB: a 40-byte BITMAPINFOHEADER, then 32-bit BGRA rows bottom-up.
pub fn rgba_to_dib(img: &Rgba) -> Vec<u8> {
    let (w, h) = (img.width as usize, img.height as usize);
    let mut out = Vec::with_capacity(40 + w * h * 4);
    let image_size = (w * h * 4) as u32;
    for v in [40u32, img.width, img.height] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    for v in [BI_RGB, image_size, 2835, 2835, 0, 0] {
        out.extend_from_slice(&v.to_le_bytes()); // compression, size, 72 dpi, palette
    }
    for y in (0..h).rev() {
        for &[r, g, b, a] in img.pixels[y * w * 4..(y + 1) * w * 4].as_chunks().0 {
            out.extend_from_slice(&[b, g, r, a]);
        }
    }
    out
}

/// RGBA as a CF_DIBV5: a 124-byte BITMAPV5HEADER that says where the alpha is, then the
/// rows as in [`rgba_to_dib`].
pub fn rgba_to_dibv5(img: &Rgba) -> Vec<u8> {
    let dib = rgba_to_dib(img);
    let mut out = Vec::with_capacity(dib.len() + 84);
    out.extend_from_slice(&124u32.to_le_bytes());
    out.extend_from_slice(&dib[4..16]);
    out.extend_from_slice(&BI_BITFIELDS.to_le_bytes());
    out.extend_from_slice(&dib[20..40]);
    // The masks (red, green, blue, alpha), then the colour space: sRGB.
    for v in [0x00FF_0000u32, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000, 0x7352_4742] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    // Its end points and gammas, which sRGB has no need of; how to render it (as a
    // picture, LCS_GM_IMAGES); no colour profile.
    out.resize(108, 0);
    out.extend_from_slice(&4u32.to_le_bytes());
    out.resize(124, 0);
    out.extend_from_slice(&dib[40..]);
    out
}

/// PNG bytes as RGBA (any colour type and depth, expanded to 8-bit RGBA).
pub fn png_to_rgba(png_bytes: &[u8]) -> Option<Rgba> {
    let mut d = png::Decoder::new(std::io::Cursor::new(png_bytes));
    d.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16 | png::Transformations::ALPHA);
    d.set_limits(png::Limits { bytes: (MAX_PIXELS * 4) as usize });
    let mut r = d.read_info().ok()?;
    let (w, h) = (r.info().width, r.info().height);
    if u64::from(w) * u64::from(h) > MAX_PIXELS {
        return None;
    }
    let mut buf = vec![0; r.output_buffer_size()?];
    let frame = r.next_frame(&mut buf).ok()?;
    buf.truncate(frame.buffer_size());
    let pixels = match frame.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::GrayscaleAlpha => buf.as_chunks().0.iter().flat_map(|&[grey, a]| [grey, grey, grey, a]).collect(),
        _ => return None,
    };
    (pixels.len() == w as usize * h as usize * 4).then_some(Rgba { width: w, height: h, pixels })
}

/// RGBA as PNG bytes.
pub fn rgba_to_png(img: &Rgba) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut e = png::Encoder::new(&mut out, img.width, img.height);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        e.set_compression(png::Compression::Fast);
        let mut w = e.write_header().ok()?;
        w.write_image_data(&img.pixels).ok()?;
    }
    Some(out)
}

/// CF_DIB(V5) to PNG.
pub fn dib_to_png(dib: &[u8]) -> Option<Vec<u8>> {
    rgba_to_png(&dib_to_rgba(dib)?)
}

/// PNG to CF_DIB.
pub fn png_to_dib(png_bytes: &[u8]) -> Option<Vec<u8>> {
    Some(rgba_to_dib(&png_to_rgba(png_bytes)?))
}

/// PNG to CF_DIBV5.
pub fn png_to_dibv5(png_bytes: &[u8]) -> Option<Vec<u8>> {
    Some(rgba_to_dibv5(&png_to_rgba(png_bytes)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn best_remote_format_per_kind() {
        // What Windows 11 offers for an image copied from a browser.
        let list = [(13, None), (1, None), (0xC1A0, Some("HTML Format")), (8, None), (17, None), (0xC2B4, Some("PNG"))];
        assert_eq!(remote_formats(&list), vec![Remote::Unicode, Remote::Html(0xC1A0), Remote::Png(0xC2B4)]);
        // Only a bitmap and 8-bit text.
        assert_eq!(remote_formats(&[(17, None), (1, None)]), vec![Remote::Ansi(1), Remote::Dib(17)]);
        // What Word offered on a host whose policy keeps HTML on the server.
        let word = [(49307, Some("Rich Text Format")), (1, None), (13, None), (3, None), (49156, Some("Native")), (16, None), (7, None)];
        assert_eq!(remote_formats(&word), vec![Remote::Unicode, Remote::Rtf(49307)]);
        assert_eq!(remote_formats(&[(0xC3, Some("Native"))]), vec![]);
    }

    #[test]
    fn what_we_offer_and_answer() {
        assert_eq!(offer_for(&[Kind::Text, Kind::Image]), vec![(13, None), (OUR_PNG, Some("PNG")), (CF_DIB, None)]);
        assert_eq!(local_request(OUR_HTML).map(|(k, _)| k), Some(Kind::Html));
        assert_eq!(local_request(CF_DIB).map(|(k, _)| k), Some(Kind::Image));
        // The bitmap a VNC server is told of (the "PNG" format is Windows' own).
        assert!(offer_for(&[Kind::Image]).contains(&(rfb::session::CF_DIB, None)));
        assert!(local_request(0xBEEF).is_none());
        let (_, to_unicode) = local_request(13).unwrap();
        assert_eq!(to_unicode(b"a\nb".to_vec()).unwrap(), vec![b'a', 0, 13, 0, 10, 0, b'b', 0, 0, 0]);
        assert_eq!(Kind::of_mime("image/png"), Some(Kind::Image));
        assert_eq!(Kind::of_mime("UTF8_STRING"), Some(Kind::Text));
        assert_eq!(Kind::Text.pick(&["STRING".into(), "text/plain;charset=utf-8".into()]), Some("text/plain;charset=utf-8"));
        // RTF passes through, without Windows' NUL; NUL-terminated again for the server.
        assert_eq!(Remote::Rtf(1).to_local(b"{\\rtf1 hi}\0junk".to_vec()).as_deref(), Some(&b"{\\rtf1 hi}"[..]));
        assert_eq!(Remote::Rtf(1).to_local(b"not rtf".to_vec()), None);
        let (kind, to_rtf) = local_request(OUR_RTF).unwrap();
        assert_eq!((kind, to_rtf(b"{\\rtf1 x}".to_vec()).unwrap()), (Kind::Rtf, b"{\\rtf1 x}\0".to_vec()));
        assert_eq!(to_rtf(b"{\\rtf1 x}\0junk".to_vec()).unwrap(), b"{\\rtf1 x}\0");
        // A PNG goes as it is, in the buffer it was read into; what isn't one, not at all.
        let (_, to_png) = local_request(OUR_PNG).unwrap();
        let png = b"\x89PNG\r\n".to_vec();
        let at = png.as_ptr();
        let sent = to_png(png).unwrap();
        assert_eq!((&sent[..], sent.as_ptr()), (&b"\x89PNG\r\n"[..], at));
        assert_eq!(to_png(b"GIF89a".to_vec()), None);
        assert_eq!(Kind::of_mime("text/rtf"), Some(Kind::Rtf));
        // A PNG that isn't one is refused both ways.
        assert_eq!(Remote::Png(1).to_local(b"GIF89a".to_vec()), None);
        assert_eq!(Remote::Png(1).to_local(b"\x89PNG\r\n".to_vec()).as_deref(), Some(&b"\x89PNG\r\n"[..]));
    }

    /// Review 2026-12-20 #68: what takes work, or may be large, converts off the
    /// Wayland thread.
    #[test]
    fn large_or_slow_conversions_go_to_a_helper() {
        for r in [Remote::Dib(8), Remote::Files(0xC0A1)] {
            assert!(r.converts_on_helper(0));
        }
        for r in [Remote::Unicode, Remote::Ansi(1), Remote::Html(0xC0A0)] {
            assert!(!r.converts_on_helper(CONVERT_HERE));
            assert!(r.converts_on_helper(CONVERT_HERE + 1));
        }
        for r in [Remote::Png(0xC0A2), Remote::Rtf(0xC0A3)] {
            assert!(!r.converts_on_helper(MAX_DATA));
        }
    }

    #[test]
    fn file_lists_in_both_shapes() {
        assert_eq!(to_uri_list(b"file:///home/me/a.txt\r\n# comment\r\nfile:///tmp/b%20c\r\n").unwrap(), b"file:///home/me/a.txt\r\nfile:///tmp/b%20c\r\n");
        // GNOME's list (what Nautilus copies), and non-file URIs dropped.
        assert_eq!(to_uri_list(b"copy\nfile:///x\nhttps://example.com/\0").unwrap(), b"file:///x\r\n");
        assert_eq!(to_uri_list(b"cut\n"), None);
        assert_eq!(gnome_copied_files(b"file:///a\r\nfile:///b\r\n"), b"copy\nfile:///a\nfile:///b");
        assert_eq!(Kind::of_mime("x-special/gnome-copied-files"), Some(Kind::Files));
        assert_eq!(remote_formats(&[(0xC0A1, Some("FileGroupDescriptorW")), (0xC0A2, Some("FileContents"))]), vec![Remote::Files(0xC0A1)]);
        assert_eq!(offer_for(&[Kind::Files]), vec![(OUR_FILES, Some("FileGroupDescriptorW"))]);
    }

    #[test]
    fn html_round_trip_keeps_the_fragment() {
        let cf = html_to_cf("<b>bold</b> é");
        let text = String::from_utf8_lossy(&cf);
        assert!(text.starts_with("Version:0.9\r\nStartHTML:"));
        assert_eq!(cf.last(), Some(&0));
        let field = |n: &str| text[text.find(n).unwrap() + n.len() + 1..][..10].parse::<usize>().unwrap();
        // The offsets point at the document and at the fragment itself (bytes, UTF-8).
        assert_eq!(&cf[field("StartFragment")..field("EndFragment")], "<b>bold</b> é".as_bytes());
        assert!(cf[field("StartHTML")..].starts_with(b"<html>"));
        let back = cf_to_html(&cf).unwrap();
        assert!(back.contains("<!--StartFragment--><b>bold</b> é<!--EndFragment-->"), "{back}");
    }

    /// Review 2026-12-20 #66: a fragment mark spelt otherwise than `<!--StartFragment-->`
    /// still starts the fragment after its closing `-->`.
    #[test]
    fn other_spellings_of_the_fragment_marks_count() {
        let html = "<html><head><style>p{}</style></head><body><!--StartFragment --><p>x</p><!--EndFragment --></body></html>";
        let cf = html_to_cf(html);
        let text = String::from_utf8_lossy(&cf);
        let field = |n: &str| text[text.find(n).unwrap() + n.len() + 1..][..10].parse::<usize>().unwrap();
        assert_eq!(&cf[field("StartFragment")..field("EndFragment")], b"<p>x</p>");
    }

    #[test]
    fn windows_html_with_bad_offsets_is_refused() {
        assert_eq!(cf_to_html(b"no header at all"), None);
        assert_eq!(cf_to_html(b"Version:0.9\r\nStartHTML:0000000050\r\nEndHTML:0000099999\r\n"), None);
        assert_eq!(cf_to_html(b"Version:0.9\r\nStartHTML:0000000090\r\nEndHTML:0000000010\r\n"), None);
        // -1 for the document: the fragment offsets are used.
        let head = "Version:1.0\r\nStartHTML:-1\r\nEndHTML:-1\r\nStartFragment:0000000000\r\nEndFragment:0000000000\r\n";
        let (sf, ef) = (head.len(), head.len() + 3);
        let s = format!("Version:1.0\r\nStartHTML:-1\r\nEndHTML:-1\r\nStartFragment:{sf:010}\r\nEndFragment:{ef:010}\r\n<b>");
        assert_eq!(cf_to_html(s.as_bytes()).as_deref(), Some("<b>"));
    }

    fn sample() -> Rgba {
        // 3×2: red, green, blue / white, black, half-transparent grey.
        Rgba { width: 3, height: 2, pixels: vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255, 0, 0, 0, 255, 128, 128, 128, 128] }
    }

    #[test]
    fn dib_round_trip_is_exact() {
        let dib = rgba_to_dib(&sample());
        assert_eq!(dib.len(), 40 + 3 * 2 * 4);
        assert_eq!(&dib[40..44], &[255, 255, 255, 255], "bottom row first, BGRA");
        assert_eq!(dib_to_rgba(&dib), Some(sample()));
    }

    #[test]
    fn a_version_5_bitmap_has_its_header() {
        let dib = rgba_to_dibv5(&sample());
        assert_eq!((le32(&dib, 0), dib.len()), (Some(124), 124 + 3 * 2 * 4));
        assert_eq!((le32(&dib, 16), le32(&dib, 52), le32(&dib, 108)), (Some(BI_BITFIELDS), Some(0xFF00_0000), Some(4)));
        assert_eq!(dib_to_rgba(&dib), Some(sample()));
        let (kind, to_v5) = local_request(CF_DIBV5).unwrap();
        assert_eq!((kind, to_v5(rgba_to_png(&sample()).unwrap())), (Kind::Image, Some(dib)));
    }

    #[test]
    fn png_round_trip_is_exact() {
        let png = rgba_to_png(&sample()).unwrap();
        assert_eq!(&png[1..4], b"PNG");
        assert_eq!(png_to_rgba(&png), Some(sample()));
        assert_eq!(dib_to_rgba(&png_to_dib(&png).unwrap()), Some(sample()));
    }

    #[test]
    fn png_in_other_formats_becomes_8_bit_rgba() {
        // 2×1 grey with alpha, 16 bits a channel (big-endian): grey 0x12.., alpha 0xFF..; grey 0xAB.., alpha 0x80...
        let mut png = Vec::new();
        {
            let mut e = png::Encoder::new(&mut png, 2, 1);
            e.set_color(png::ColorType::GrayscaleAlpha);
            e.set_depth(png::BitDepth::Sixteen);
            e.write_header().unwrap().write_image_data(&[0x12, 0x34, 0xFF, 0xFF, 0xAB, 0xCD, 0x80, 0x00]).unwrap();
        }
        assert_eq!(png_to_rgba(&png), Some(Rgba { width: 2, height: 1, pixels: vec![0x12, 0x12, 0x12, 0xFF, 0xAB, 0xAB, 0xAB, 0x80] }));
        // Cut short: nothing, not a panic.
        assert_eq!(png_to_rgba(&png[..png.len() - 20]), None);
    }

    #[test]
    fn windows_style_24_bit_and_top_down_bitmaps() {
        // 2×1, 24-bit, rows padded to 4 bytes, bottom-up: blue, red.
        let mut dib = vec![0u8; 40];
        dib[..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&2u32.to_le_bytes());
        dib[8..12].copy_from_slice(&1u32.to_le_bytes());
        dib[14..16].copy_from_slice(&24u16.to_le_bytes());
        dib.extend_from_slice(&[255, 0, 0, 0, 0, 255, 0, 0]);
        let img = dib_to_rgba(&dib).unwrap();
        assert_eq!(img.pixels, vec![0, 0, 255, 255, 255, 0, 0, 255]);
        // 32-bit with all-zero alpha (normal for BI_RGB) is opaque; height < 0 is top-down.
        let mut d32 = rgba_to_dib(&Rgba { width: 1, height: 2, pixels: vec![1, 2, 3, 0, 4, 5, 6, 0] });
        d32[8..12].copy_from_slice(&(-2i32).to_le_bytes());
        // Read top-down, the rows come out in the opposite order.
        assert_eq!(dib_to_rgba(&d32).unwrap().pixels, vec![4, 5, 6, 255, 1, 2, 3, 255]);
    }

    #[test]
    fn malformed_bitmaps_fail_without_panicking() {
        let good = rgba_to_dib(&sample());
        for cut in [0, 10, 39, 40, 50, good.len() - 1] {
            assert_eq!(dib_to_rgba(&good[..cut]), None, "cut at {cut}");
        }
        let mut huge = good.clone();
        huge[4..8].copy_from_slice(&100_000u32.to_le_bytes());
        huge[8..12].copy_from_slice(&100_000u32.to_le_bytes());
        assert_eq!(dib_to_rgba(&huge), None);
        let mut rle = good.clone();
        rle[16..20].copy_from_slice(&1u32.to_le_bytes()); // BI_RLE8
        assert_eq!(dib_to_rgba(&rle), None);
        assert_eq!(png_to_rgba(b"\x89PNG\r\n\x1a\nnot really"), None);
    }
}
