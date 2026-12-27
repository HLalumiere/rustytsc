//! Tight (the community specification, "Tight Encoding"): a rectangle is one colour, or
//! its pixels through a filter (as they are, as a palette's indexes, or as differences
//! from their neighbours) and one of four zlib streams, or a JPEG picture.
//!
//! TightPNG ("Tight PNG Encoding") is Tight with a PNG picture in place of the filters
//! and the zlib streams.
//!
//! A pixel here is a TPIXEL: in our format, three bytes (red, green, blue).
use super::inflate::Inflater;
use super::{picture, Colour, Decoded};
use crate::error::{protocol, Result};
use crate::wire::Wire;
use std::io::Read;

/// The widest rectangle the encoding has (fills apart, which old servers sent wider).
pub(crate) const MAX_WIDTH: usize = 2048;
/// Filtered data shorter than this comes as it is, with no length and no zlib.
const MIN_TO_COMPRESS: usize = 12;

/// The decoder's state: Tight's four zlib streams, which last as long as the connection.
pub(crate) struct Tight {
    streams: [Inflater; 4],
    /// Room for a rectangle's filtered data, kept from one to the next.
    data: Vec<u8>,
    /// The same for its compressed bytes.
    compressed: Vec<u8>,
    /// Compression level 0 was asked for: then a server may leave zlib out.
    plain: bool,
    /// We named a JPEG quality: only then may a server send JPEG.
    jpeg: bool,
    /// A JPEG picture is handed on as its planes, not as pixels.
    planes: bool,
    /// The last rectangle was a JPEG picture.
    was_jpeg: bool,
}

#[inline]
fn tpixel(&[r, g, b]: &[u8; 3]) -> Colour {
    [b, g, r, 0xff]
}

/// A length in one to three bytes: seven bits, seven bits and eight, the lowest first,
/// the top bit of the first two saying that another byte follows.
fn compact<S: Read>(wire: &mut Wire<S>) -> Result<usize> {
    let mut length = 0;
    for shift in [0, 7, 14] {
        let byte = usize::from(wire.u8("a Tight rectangle")?);
        if shift == 14 {
            return Ok(length | byte << 14);
        }
        length |= (byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            break;
        }
    }
    Ok(length)
}

/// The most room kept for the next rectangle: servers send them of 64K pixels or fewer.
const KEPT: usize = 256 * 1024;

/// The largest picture handed on as planes, in bytes of pixels: a larger one goes as
/// pixels, which go in strips.
const PLANES_MOST: usize = 32 << 20;

impl Tight {
    pub fn new(jpeg: bool) -> Self {
        Self { streams: Default::default(), data: Vec::new(), compressed: Vec::new(), plain: false, jpeg, planes: false, was_jpeg: false }
    }
    /// A JPEG picture is handed on as its planes ([`Decoded::Planes`]) where it has
    /// the kind a GPU converts.
    pub fn with_planes(self, planes: bool) -> Self {
        Self { planes, ..self }
    }
    /// Whether compression level 0 is asked for from the start ([`Self::allow_plain`]).
    pub fn with_plain(self, plain: bool) -> Self {
        Self { plain, ..self }
    }
    /// JPEG is asked for from here on. (For good: a server that is told to stop may
    /// have more of it on the way.)
    pub fn allow_jpeg(&mut self) {
        self.jpeg = true;
    }

    /// Compression level 0 is asked for from here on: libvncserver's servers then send
    /// the filtered data without zlib. (For good, as [`Self::allow_jpeg`].)
    pub fn allow_plain(&mut self) {
        self.plain = true;
    }

    /// Whether the last rectangle decoded was a JPEG picture: not the server's pixels
    /// to the bit ([`crate::repair`]).
    pub fn was_jpeg(&self) -> bool {
        self.was_jpeg
    }

    /// One rectangle of `width`×`height`, of Tight or (`png`) of TightPNG.
    pub fn decode<S: Read>(&mut self, wire: &mut Wire<S>, width: usize, height: usize, png: bool) -> Result<Decoded> {
        self.was_jpeg = false;
        // The first byte: which streams begin anew (its low four bits), and what follows.
        let control = wire.u8("a Tight rectangle")?;
        for (i, stream) in self.streams.iter_mut().enumerate() {
            if control & 1 << i != 0 {
                stream.reset();
            }
        }
        let kind = control >> 4;
        if kind == 8 {
            return Ok(Decoded::Solid(tpixel(&wire.array::<3>("a Tight rectangle")?)));
        }
        if width > MAX_WIDTH {
            return protocol(format!("a Tight rectangle {width} pixels wide, where {MAX_WIDTH} is the most"));
        }
        let name = if png { "TightPNG" } else { "Tight" };
        // A picture: its length, and that many bytes.
        let whole = |wire: &mut Wire<S>| {
            let length = compact(wire)?;
            wire.text(length, length, "a Tight rectangle")
        };
        match kind {
            0..=7 if !png => {}
            0..=7 => return protocol("a TightPNG rectangle through Tight's filters and zlib, which TightPNG hasn't"),
            9 if self.jpeg => {
                self.was_jpeg = true;
                let data = whole(wire)?;
                if self.planes && width * height * 4 <= PLANES_MOST {
                    if let Some((yuv, planes)) = picture::jpeg_planes(&data, width, height) {
                        return Ok(Decoded::Planes { yuv, planes });
                    }
                }
                return Ok(Decoded::Pixels(picture::jpeg(&data, width, height)?));
            }
            9 => return protocol(format!("a {name} rectangle as JPEG, which we never asked for")),
            10 if png => return Ok(Decoded::Pixels(picture::png(&whole(wire)?, width, height)?)),
            // Tight's pixels with no zlib at all are for a client that asked for level 0.
            10 | 14 if !png && self.plain => {}
            10 | 14 if !png => return protocol("a Tight rectangle without zlib, which we never asked for"),
            _ => return protocol(format!("a {name} rectangle of kind {kind}, which there isn't")),
        }

        // Basic compression: a filter (named when bit 6 says so), and a row's bytes.
        let filter = if kind & 4 != 0 { wire.u8("a Tight rectangle")? } else { 0 };
        let mut palette = Vec::new();
        let row = match filter {
            0 | 2 => width * 3,
            1 => {
                let colours = usize::from(wire.u8("a Tight palette")?) + 1;
                if colours < 2 {
                    return protocol("a Tight palette of one colour, where two are the least");
                }
                let mut rgb = vec![0; colours * 3];
                wire.fill(&mut rgb, "a Tight palette")?;
                palette = rgb.as_chunks().0.iter().map(tpixel).collect();
                // One bit a pixel for two colours, else a byte.
                if colours == 2 {
                    width.div_ceil(8)
                } else {
                    width
                }
            }
            other => return protocol(format!("a Tight rectangle with filter {other}, which there isn't")),
        };

        // The filtered data: as it is when short, else a length and that much of a
        // stream, or of the data itself where the server left zlib out.
        // (What an earlier one left in the room is written over, all of it.)
        let (mut room, mut packed) = (std::mem::take(&mut self.data), std::mem::take(&mut self.compressed));
        let size = row * height;
        if room.len() < size {
            room.resize(size, 0);
        }
        let data = &mut room[..size];
        if size < MIN_TO_COMPRESS {
            wire.fill(data, "a Tight rectangle")?;
        } else {
            let length = compact(wire)?;
            if kind & 8 != 0 {
                if length != size {
                    return protocol(format!("{length} bytes without zlib for {size} of a Tight rectangle"));
                }
                wire.fill(data, "a Tight rectangle")?;
            } else {
                // zlib adds a few bytes to what it can't compress, never much.
                if length > size + size / 512 + 1024 {
                    return protocol(format!("{length} compressed bytes for {size} of a Tight rectangle"));
                }
                if packed.len() < length {
                    packed.resize(length, 0);
                }
                let compressed = &mut packed[..length];
                wire.fill(compressed, "a Tight rectangle")?;
                let mut inflating = self.streams[usize::from(kind & 3)].reading(compressed);
                if let Err(e) = inflating.read_exact(data) {
                    return protocol(e.to_string());
                }
                inflating.finish()?;
            }
        }
        let data = &room[..size];

        // (Copy, the pixels as they are, writes each once: no zeros before.)
        let mut bgra = match filter {
            0 => data.as_chunks().0.iter().map(tpixel).collect::<Vec<Colour>>().into_flattened(),
            _ => vec![0; width * height * 4],
        };
        // (A rectangle without pixels has no rows, whatever their length.)
        let (row, across) = (row.max(1), (width * 4).max(1));
        match filter {
            0 => {}
            // Palette: each pixel's place in it; for two colours a bit each, the row's
            // first pixel in the byte's highest bit, every row from a new byte.
            1 => {
                if let [zero, one] = palette[..] {
                    for (line, out) in data.chunks_exact(row).zip(bgra.chunks_exact_mut(across)) {
                        for (byte, eight) in line.iter().zip(out.chunks_mut(8 * 4)) {
                            for (i, p) in eight.as_chunks_mut().0.iter_mut().enumerate() {
                                *p = if byte >> (7 - i) & 1 == 0 { zero } else { one };
                            }
                        }
                    }
                } else {
                    for (&index, p) in data.iter().zip(bgra.as_chunks_mut().0) {
                        let Some(&colour) = palette.get(usize::from(index)) else {
                            return protocol(format!("a Tight rectangle with colour {index} of a palette of {}", palette.len()));
                        };
                        *p = colour;
                    }
                }
            }
            // Gradient: each colour of each pixel as its difference (modulo 256) from
            // left + above - above-left, kept within 0 to 255; what lies outside the
            // rectangle counts as 0.
            _ => {
                let mut above = vec![0u8; row];
                for (line, out) in data.chunks_exact(row).zip(bgra.chunks_exact_mut(across)) {
                    let (mut left, mut above_left) = ([0u8; 3], [0u8; 3]);
                    for ((data, above), p) in line.as_chunks::<3>().0.iter().zip(above.as_chunks_mut::<3>().0).zip(out.as_chunks_mut().0) {
                        let up = *above;
                        let sum = |c: usize| data[c].wrapping_add((i16::from(left[c]) + i16::from(up[c]) - i16::from(above_left[c])).clamp(0, 255) as u8);
                        (left, above_left) = ([sum(0), sum(1), sum(2)], up);
                        // (This row's pixel takes its place in the row above the next.)
                        *above = left;
                        *p = tpixel(&left);
                    }
                }
            }
        }
        if room.capacity() <= KEPT {
            self.data = room;
        }
        if packed.capacity() <= KEPT {
            self.compressed = packed;
        }
        Ok(Decoded::Pixels(bgra))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;
    use flate2::{Compress, Compression, FlushCompress};

    const R: [u8; 4] = [0, 0, 255, 255];
    const G: [u8; 4] = [0, 255, 0, 255];
    const B: [u8; 4] = [255, 0, 0, 255];
    // As TPIXELs.
    const RED: [u8; 3] = [255, 0, 0];
    const GREEN: [u8; 3] = [0, 255, 0];
    const BLUE: [u8; 3] = [0, 0, 255];

    fn run(tight: &mut Tight, bytes: &[u8], width: usize, height: usize) -> Result<Vec<[u8; 4]>> {
        let mut wire = Wire::new(bytes);
        let out = match tight.decode(&mut wire, width, height, false)? {
            Decoded::Pixels(p) => p.as_chunks().0.to_vec(),
            Decoded::Planes { yuv, planes } => planes.to_bgra(width, height, &yuv).unwrap().as_chunks().0.to_vec(),
            Decoded::Solid(c) => vec![c; width * height],
            Decoded::Strips(..) => panic!("strips, of a small rectangle"),
        };
        assert_eq!(wire.first_u8().unwrap(), None, "bytes left over");
        Ok(out)
    }
    fn once(bytes: &[u8], width: usize, height: usize) -> Result<Vec<[u8; 4]>> {
        run(&mut Tight::new(false), bytes, width, height)
    }
    /// `data` through a server's stream, flushed, with its compact length before it.
    fn deflated(z: &mut Compress, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() + 64);
        z.compress_vec(data, &mut out, FlushCompress::Sync).unwrap();
        assert!(out.len() < 128);
        [&[out.len() as u8][..], &out].concat()
    }

    #[test]
    fn a_length_takes_one_to_three_bytes() {
        for (bytes, length) in [(&[0x7f][..], 127), (&[0x80, 0x01], 128), (&[0xff, 0x7f], 16383), (&[0x80, 0x80, 0x01], 16384), (&[0xff, 0xff, 0xff], 4_194_303)] {
            let mut wire = Wire::new(bytes);
            assert_eq!(compact(&mut wire).unwrap(), length);
            assert_eq!(wire.first_u8().unwrap(), None);
        }
    }

    #[test]
    fn a_fill_is_one_colour_however_wide() {
        let mut wire = Wire::new(&[0x80, 0, 255, 0][..]);
        assert_eq!(Tight::new(false).decode(&mut wire, 5000, 3, false).unwrap(), Decoded::Solid(G));
    }

    #[test]
    fn short_data_comes_as_it_is() {
        // Copy, 3×1: nine bytes, red, green, blue.
        assert_eq!(once(&[&[0x00][..], &RED, &GREEN, &BLUE].concat(), 3, 1).unwrap(), [R, G, B]);
        // The same with the filter named.
        assert_eq!(once(&[&[0x40, 0][..], &RED, &GREEN, &BLUE].concat(), 3, 1).unwrap(), [R, G, B]);
        // A palette of two, a bit a pixel: 9 pixels across are two bytes a row.
        let two = [&[0x40, 1, 1][..], &RED, &BLUE, &[0b0110_0000, 0b1000_0000]].concat();
        assert_eq!(once(&two, 9, 1).unwrap(), [R, B, B, R, R, R, R, R, B]);
        // A palette of three, a byte a pixel.
        let three = [&[0x40, 1, 2][..], &RED, &GREEN, &BLUE, &[2, 1, 0, 0]].concat();
        assert_eq!(once(&three, 2, 2).unwrap(), [B, G, R, R]);
    }

    #[test]
    fn the_gradient_filter_adds_what_the_neighbours_predict() {
        // 3×1: each pixel from its left neighbour. 10, then +5, then 250 more: 9 (it wraps).
        let row = [&[0x40, 2][..], &[10, 20, 30], &[5, 5, 5], &[250, 0, 1]].concat();
        assert_eq!(once(&row, 3, 1).unwrap(), [[30, 20, 10, 255], [35, 25, 15, 255], [36, 25, 9, 255]]);
        // 1×3: each pixel from the one above.
        let column = [&[0x40, 2][..], &[10, 20, 30], &[1, 2, 3], &[0, 0, 0]].concat();
        assert_eq!(once(&column, 1, 3).unwrap(), [[30, 20, 10, 255], [33, 22, 11, 255], [33, 22, 11, 255]]);
        // 2×2 (twelve bytes: through zlib). The last pixel is predicted from left + above
        // - above-left: 200 + 200 - 100 is kept to 255; 0 + 0 - 100 to 0; 50 + 60 - 40 = 70.
        let mut z = Compress::new(Compression::default(), true);
        let data = [[100, 100, 40], [100, 156, 20], [100, 156, 10], [1, 2, 3]].concat();
        let square = [&[0x40, 2][..], &deflated(&mut z, &data)].concat();
        assert_eq!(once(&square, 2, 2).unwrap(), [[40, 100, 100, 255], [60, 0, 200, 255], [50, 0, 200, 255], [73, 2, 0, 255]]);
    }

    #[test]
    fn the_gradient_filter_is_the_texts_sum_on_any_picture() {
        // Noise, 37×23, against the sum as the text has it, pixel by pixel.
        let (width, height) = (37, 23);
        let mut seed = 1u32;
        let data: Vec<u8> = (0..width * height * 3).map(|_| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) as u8
        }).collect();
        let mut rgb = vec![0u8; data.len()];
        for i in 0..data.len() {
            let (x, y) = (i / 3 % width, i / 3 / width);
            let at = |dx: usize, dy: usize| if x >= dx && y >= dy { i32::from(rgb[i - dx * 3 - dy * width * 3]) } else { 0 };
            rgb[i] = data[i].wrapping_add((at(1, 0) + at(0, 1) - at(1, 1)).clamp(0, 255) as u8);
        }
        let mut compressed = Vec::with_capacity(data.len() + 64);
        Compress::new(Compression::default(), true).compress_vec(&data, &mut compressed, FlushCompress::Sync).unwrap();
        let bytes = [&[0x40, 2][..], &crate::testserver::compact(compressed.len()), &compressed].concat();
        let expected: Vec<[u8; 4]> = rgb.as_chunks().0.iter().map(tpixel).collect();
        assert_eq!(once(&bytes, width, height).unwrap(), expected);
    }

    #[test]
    fn four_streams_each_with_its_own_history_until_it_is_reset() {
        let mut tight = Tight::new(false);
        let mut servers = [0, 1].map(|_| Compress::new(Compression::default(), true));
        let pixels = [RED, GREEN, BLUE, RED].concat();
        // Stream 0, stream 1, and stream 0 again: its second rectangle leans on its first.
        for stream in [0, 1, 0] {
            let bytes = [&[(stream as u8) << 4][..], &deflated(&mut servers[stream], &pixels)].concat();
            assert_eq!(run(&mut tight, &bytes, 2, 2).unwrap(), [R, G, B, R]);
        }
        // Reset: the server's stream begins anew, and bit 0 says so.
        servers[0] = Compress::new(Compression::default(), true);
        let bytes = [&[0x01][..], &deflated(&mut servers[0], &pixels)].concat();
        assert_eq!(run(&mut tight, &bytes, 2, 2).unwrap(), [R, G, B, R]);
        // Without the bit, a stream begun anew can't be read.
        servers[1] = Compress::new(Compression::default(), true);
        let bytes = [&[0x10][..], &deflated(&mut servers[1], &pixels)].concat();
        assert!(matches!(run(&mut tight, &bytes, 2, 2), Err(Error::Protocol(_))));
    }

    #[test]
    fn at_level_0_the_pixels_may_come_without_zlib() {
        let mut tight = Tight::new(false);
        let copy = [&[0xa0, 12][..], &RED, &GREEN, &BLUE, &RED].concat();
        assert!(run(&mut tight, &copy, 2, 2).is_err());
        tight.allow_plain();
        assert_eq!(run(&mut tight, &copy, 2, 2).unwrap(), [R, G, B, R]);
        // With a filter named: a palette of two, a bit for each pixel. And short data,
        // which has no length.
        let palette = [&[0xe0, 1, 1][..], &RED, &GREEN, &[0b0100_0000, 0b1000_0000]].concat();
        assert_eq!(run(&mut tight, &palette, 2, 2).unwrap(), [R, G, G, R]);
        // zlib's streams go on beside it.
        let mut z = Compress::new(Compression::none(), true);
        for _ in 0..2 {
            let pixels = [RED, GREEN, BLUE, RED].concat();
            assert_eq!(run(&mut tight, &[&[0x00][..], &deflated(&mut z, &pixels)].concat(), 2, 2).unwrap(), [R, G, B, R]);
            assert_eq!(run(&mut tight, &copy, 2, 2).unwrap(), [R, G, B, R]);
        }
        // Its length is the pixels', no other.
        for length in [11, 13] {
            let error = run(&mut tight, &[&[0xa0, length][..], &[0; 13]].concat(), 2, 2).unwrap_err().to_string();
            assert_eq!(error, format!("the server didn't follow the RFB protocol: {length} bytes without zlib for 12 of a Tight rectangle"));
        }
    }

    #[test]
    fn what_tight_doesnt_have_is_refused() {
        let palette_of_three = [&[0x40, 1, 2][..], &RED, &GREEN, &BLUE, &[0, 1, 3, 0]].concat();
        let mut z = Compress::new(Compression::default(), true);
        let too_much = [&[0x00][..], &deflated(&mut z, &[7; 13])].concat();
        for (bytes, width, said) in [
            (vec![0xa0], 2, "a Tight rectangle without zlib, which we never asked for"),
            (vec![0xe0], 2, "a Tight rectangle without zlib, which we never asked for"),
            (vec![0xb0], 2, "a Tight rectangle of kind 11, which there isn't"),
            (vec![0x40, 1, 0, 1, 2, 3, 0, 0], 2, "a Tight palette of one colour, where two are the least"),
            (vec![0xf0], 2, "a Tight rectangle of kind 15, which there isn't"),
            (vec![0x90, 4, 1, 2, 3, 4], 2, "a Tight rectangle as JPEG, which we never asked for"),
            (vec![0x40, 3], 2, "a Tight rectangle with filter 3, which there isn't"),
            (palette_of_three, 2, "a Tight rectangle with colour 3 of a palette of 3"),
            (vec![0x00], 2049, "a Tight rectangle 2049 pixels wide, where 2048 is the most"),
            (vec![0x00, 0xff, 0xff, 0xff], 2, "4194303 compressed bytes for 12 of a Tight rectangle"),
            (too_much, 2, "more compressed data than its rectangle holds"),
        ] {
            let error = once(&bytes, width, 2).unwrap_err().to_string();
            assert_eq!(error, format!("the server didn't follow the RFB protocol: {said}"));
        }
        assert!(matches!(once(&[0x00, 1, 2, 3], 3, 1), Err(Error::Closed("a Tight rectangle"))));
    }

    #[test]
    fn a_jpeg_picture_is_handed_on_as_planes_only_where_asked_and_where_it_has_them() {
        use crate::decode::picture::tests::{JPEG_420, JPEG_GREY, SIZE};
        let decode = |mut tight: Tight, picture: &[u8]| {
            let bytes = pictured(0x90, picture);
            let mut wire = Wire::new(&bytes[..]);
            tight.decode(&mut wire, SIZE.0, SIZE.1, false).unwrap()
        };
        // Asked: the planes, the colours halved both ways as the picture has them.
        let Decoded::Planes { yuv, planes } = decode(Tight::new(true).with_planes(true), JPEG_420) else { panic!("planes") };
        assert_eq!((planes.across, planes.down, yuv.len()), (2, 2, SIZE.0 * SIZE.1 * 3 / 2));
        // Not asked, or a picture of brightness alone: pixels.
        for (tight, picture) in [(Tight::new(true), JPEG_420), (Tight::new(true).with_planes(true), JPEG_GREY)] {
            let Decoded::Pixels(bgra) = decode(tight, picture) else { panic!("pixels") };
            assert_eq!(bgra.len(), SIZE.0 * SIZE.1 * 4);
        }
        // Planes or pixels, a picture that can't be read is said to be one.
        let bytes = pictured(0x90, &JPEG_420[..JPEG_420.len() / 2]);
        let error = Tight::new(true).with_planes(true).decode(&mut Wire::new(&bytes[..]), SIZE.0, SIZE.1, false).unwrap_err().to_string();
        assert!(error.starts_with("the server didn't follow the RFB protocol: a JPEG picture that can't be read ("), "{error}");
    }

    /// A picture's bytes behind its kind and its length.
    fn pictured(kind: u8, picture: &[u8]) -> Vec<u8> {
        [&[kind][..], &crate::testserver::compact(picture.len()), picture].concat()
    }

    #[test]
    fn a_jpeg_picture_for_a_client_that_asked_for_one() {
        use picture::tests::{gradient, JPEG_444, SIZE};
        let bytes = pictured(0x90, JPEG_444);
        // Of Tight and of TightPNG alike.
        for png in [false, true] {
            let mut wire = Wire::new(&bytes[..]);
            let Decoded::Pixels(bgra) = Tight::new(true).decode(&mut wire, SIZE.0, SIZE.1, png).unwrap() else { panic!("one colour") };
            assert_eq!(wire.first_u8().unwrap(), None, "bytes left over");
            for (i, p) in bgra.as_chunks::<4>().0.iter().enumerate() {
                let was = gradient(i % SIZE.0, i / SIZE.0);
                assert!((0..3).all(|c| p[c].abs_diff(was[c]) <= 8) && p[3] == 0xff, "pixel {i}: {p:?}, was {was:?}");
            }
            // Not asked for, it is refused; and of another size than its rectangle.
            let said = |tight: &mut Tight, w| tight.decode(&mut Wire::new(&bytes[..]), w, SIZE.1, png).unwrap_err().to_string();
            let name = if png { "TightPNG" } else { "Tight" };
            assert_eq!(said(&mut Tight::new(false), SIZE.0), format!("the server didn't follow the RFB protocol: a {name} rectangle as JPEG, which we never asked for"));
            assert_eq!(said(&mut Tight::new(true), 47), "the server didn't follow the RFB protocol: a JPEG picture of 48×32 for a rectangle of 47×32");
        }
        // A picture of no bytes.
        let said = Tight::new(true).decode(&mut Wire::new(&[0x90, 0][..]), 2, 2, false).unwrap_err().to_string();
        assert!(said.contains("a JPEG picture that can't be read"), "{said}");
    }

    #[test]
    fn tightpng_has_png_pictures_and_none_of_tights_own_compression() {
        let rgb: Vec<u8> = (0..40 * 3 * 3).map(|i| (i * 7 % 251) as u8).collect();
        let picture = picture::tests::encode(40, 3, png::ColorType::Rgb, png::BitDepth::Eight, None, &rgb);
        let bytes = pictured(0xa0, &picture);
        let mut wire = Wire::new(&bytes[..]);
        let Decoded::Pixels(bgra) = Tight::new(false).decode(&mut wire, 40, 3, true).unwrap() else { panic!("one colour") };
        assert_eq!(wire.first_u8().unwrap(), None, "bytes left over");
        assert!(bgra.as_chunks::<4>().0.iter().zip(rgb.as_chunks::<3>().0).all(|(p, was)| *p == [was[2], was[1], was[0], 0xff]));
        // A fill is Tight's.
        let mut wire = Wire::new(&[0x80, 0, 255, 0][..]);
        assert_eq!(Tight::new(false).decode(&mut wire, 9, 9, true).unwrap(), Decoded::Solid(G));
        for (bytes, said) in [
            (vec![0x00, 1, 2, 3], "a TightPNG rectangle through Tight's filters and zlib, which TightPNG hasn't"),
            (vec![0x40, 1], "a TightPNG rectangle through Tight's filters and zlib, which TightPNG hasn't"),
            (vec![0xe0], "a TightPNG rectangle of kind 14, which there isn't"),
            (bytes.clone(), "a PNG picture of 40×3 for a rectangle of 1×1"),
        ] {
            let error = Tight::new(false).decode(&mut Wire::new(&bytes[..]), 1, 1, true).unwrap_err().to_string();
            assert_eq!(error, format!("the server didn't follow the RFB protocol: {said}"));
        }
        let broken = pictured(0xa0, &picture[..picture.len() - 30]);
        let said = Tight::new(false).decode(&mut Wire::new(&broken[..]), 40, 3, true).unwrap_err().to_string();
        assert!(said.contains("a PNG picture that can't be read"), "{said}");
    }
}
