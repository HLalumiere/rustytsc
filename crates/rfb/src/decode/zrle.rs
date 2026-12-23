//! ZRLE (RFC 6143, 7.7.6): tiles of 64×64 pixels, each raw, one colour, a palette with
//! packed indexes, or runs (of colours, or of a palette's), the whole inside a zlib
//! stream.
//!
//! A pixel here is a CPIXEL: in our format, three bytes (blue, green, red).
use super::{Colour, Decoded, Painter};
use crate::error::{protocol, Result};
use crate::wire::Wire;
use std::io::Read;

fn cpixel<S: Read>(data: &mut Wire<S>) -> Result<Colour> {
    let [b, g, r] = data.array("a ZRLE tile")?;
    Ok([b, g, r, 0xff])
}

/// A run's length: one more than the sum of its bytes, of which the last isn't 255.
fn run_length<S: Read>(data: &mut Wire<S>) -> Result<usize> {
    let mut length = 1;
    loop {
        let byte = data.u8("a ZRLE tile")?;
        length += usize::from(byte);
        // No tile has more than 4096 pixels: a longer run is refused where it is used.
        if byte != 255 || length > 64 * 64 {
            return Ok(length);
        }
    }
}

/// One tile of `w`×`h`, as its pixels.
fn tile<S: Read>(data: &mut Wire<S>, w: usize, h: usize) -> Result<Vec<Colour>> {
    let kind = data.u8("a ZRLE tile")?;
    let mut pixels = Vec::with_capacity(w * h);
    let palette = |data: &mut Wire<S>, size: u8| (0..size).map(|_| cpixel(data)).collect::<Result<Vec<_>>>();
    match kind {
        // Raw.
        0 => {
            for _ in 0..w * h {
                pixels.push(cpixel(data)?);
            }
        }
        // One colour.
        1 => pixels.resize(w * h, cpixel(data)?),
        // A palette, and each pixel's place in it in 1, 2 or 4 bits, the row's first
        // pixel in the byte's highest bits, every row from a new byte.
        2..=16 => {
            let palette = palette(data, kind)?;
            let bits = match kind {
                2 => 1,
                3..=4 => 2,
                _ => 4,
            };
            let mut row = vec![0u8; (w * bits).div_ceil(8)];
            for _ in 0..h {
                data.fill(&mut row, "a ZRLE tile")?;
                for x in 0..w {
                    let index = usize::from(row[x * bits / 8] >> (8 - bits - x * bits % 8) & ((1 << bits) - 1));
                    let Some(colour) = palette.get(index) else {
                        return protocol(format!("a ZRLE tile with colour {index} of a palette of {kind}"));
                    };
                    pixels.push(*colour);
                }
            }
        }
        // Runs of a colour.
        128 => {
            while pixels.len() < w * h {
                let colour = cpixel(data)?;
                let length = run_length(data)?;
                if pixels.len() + length > w * h {
                    return protocol(format!("a ZRLE run of {length} pixels past the end of its tile"));
                }
                pixels.resize(pixels.len() + length, colour);
            }
        }
        // A palette, and runs of its colours: a byte below 128 is one pixel of that
        // colour, one above is the colour (less 128) of a run, whose length follows.
        130..=255 => {
            let palette = palette(data, kind - 128)?;
            while pixels.len() < w * h {
                let byte = data.u8("a ZRLE tile")?;
                let length = if byte & 128 != 0 { run_length(data)? } else { 1 };
                let Some(colour) = palette.get(usize::from(byte & 127)) else {
                    return protocol(format!("a ZRLE tile with colour {} of a palette of {}", byte & 127, kind - 128));
                };
                if pixels.len() + length > w * h {
                    return protocol(format!("a ZRLE run of {length} pixels past the end of its tile"));
                }
                pixels.resize(pixels.len() + length, *colour);
            }
        }
        other => return protocol(format!("a ZRLE tile of kind {other}, which there isn't")),
    }
    Ok(pixels)
}

/// One rectangle of `width`×`height`, from its inflated bytes.
pub(crate) fn decode<S: Read>(data: &mut Wire<S>, width: usize, height: usize) -> Result<Decoded> {
    let mut painter = Painter::new(width, height, [0, 0, 0, 0xff]);
    for ty in (0..height).step_by(64) {
        for tx in (0..width).step_by(64) {
            let (tw, th) = ((width - tx).min(64), (height - ty).min(64));
            let pixels = tile(data, tw, th)?;
            painter.put(tx, ty, tw, th, pixels.as_flattened());
        }
    }
    // One colour all over is worth saying so.
    let first: Option<Colour> = painter.bgra.first_chunk().copied();
    match first {
        Some(first) if painter.bgra.chunks_exact(4).all(|p| p == first) => Ok(Decoded::Solid(first)),
        _ => Ok(Decoded::Pixels(painter.bgra)),
    }
}

/// The most compressed bytes a rectangle of `width`×`height` may bring: what its pixels
/// take raw, and room for zlib's own bytes. A server that sends more is making us read.
pub(crate) fn most(width: usize, height: usize) -> usize {
    width * height * 4 + 1024
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;

    const R: [u8; 4] = [0, 0, 255, 255];
    const G: [u8; 4] = [0, 255, 0, 255];
    const B: [u8; 4] = [255, 0, 0, 255];
    // As CPIXELs.
    const RED: [u8; 3] = [0, 0, 255];
    const GREEN: [u8; 3] = [0, 255, 0];
    const BLUE: [u8; 3] = [255, 0, 0];

    fn run(bytes: &[u8], width: usize, height: usize) -> Result<Vec<[u8; 4]>> {
        let mut data = Wire::new(bytes);
        let out = match decode(&mut data, width, height)? {
            Decoded::Pixels(p) => p.chunks_exact(4).map(|p| p.try_into().unwrap()).collect(),
            Decoded::Planes { .. } => panic!("planes, which only a JPEG picture has"),
            Decoded::Solid(c) => vec![c; width * height],
        };
        assert_eq!(data.first_u8().unwrap(), None, "bytes left over");
        Ok(out)
    }

    #[test]
    fn raw_and_one_colour() {
        assert_eq!(run(&[&[0][..], &RED, &GREEN, &BLUE, &RED].concat(), 2, 2).unwrap(), [R, G, B, R]);
        let mut data = Wire::new(&[1, 0, 255, 0][..]);
        assert_eq!(decode(&mut data, 3, 2).unwrap(), Decoded::Solid(G));
    }

    #[test]
    fn palettes_pack_their_indexes_row_by_row() {
        // Two colours, a bit each: 9 pixels across are two bytes a row.
        let two = [&[2][..], &RED, &BLUE, &[0b1010_0000, 0b1000_0000, 0b0000_0000, 0b0000_0000]].concat();
        assert_eq!(run(&two, 9, 2).unwrap(), [[B, R, B, R, R, R, R, R, B], [R; 9]].concat());
        // Three colours, two bits each: 5 pixels across are two bytes a row.
        let three = [&[3][..], &RED, &GREEN, &BLUE, &[0b00_01_10_00, 0b01_000000]].concat();
        assert_eq!(run(&three, 5, 1).unwrap(), [R, G, B, R, G]);
        // Five colours, four bits each: 3 pixels across are two bytes a row.
        let five = [&[5][..], &RED, &GREEN, &BLUE, &RED, &GREEN, &[0x42, 0x10, 0x00, 0x30]].concat();
        assert_eq!(run(&five, 3, 2).unwrap(), [G, B, G, R, R, R]);
    }

    #[test]
    fn runs_of_colours_and_of_a_palettes() {
        // Red for 1, green for 3 (two more), blue for 2.
        let plain = [&[128][..], &RED, &[0], &GREEN, &[2], &BLUE, &[1]].concat();
        assert_eq!(run(&plain, 3, 2).unwrap(), [R, G, G, G, B, B]);
        // A run of 300: a byte of 255, and 44 more, and the one every run has.
        let long = [&[128][..], &GREEN, &[255, 44]].concat();
        assert_eq!(run(&long, 30, 10).unwrap(), [G; 300]);
        // A palette of two: one pixel of colour 1, a run of 4 of colour 0, one of colour 1.
        let palette = [&[130][..], &RED, &BLUE, &[1, 128, 3, 1]].concat();
        assert_eq!(run(&palette, 3, 2).unwrap(), [B, R, R, R, R, B]);
    }

    #[test]
    fn tiles_are_64_pixels_and_the_last_of_a_row_what_is_left() {
        // 65×1: a tile of 64, solid red, and one of 1, solid blue.
        let bytes = [&[1][..], &RED, &[1], &BLUE].concat();
        let out = run(&bytes, 65, 1).unwrap();
        assert_eq!((&out[..64], out[64]), (&[R; 64][..], B));
    }

    #[test]
    fn what_a_tile_cant_hold_is_refused() {
        for (bytes, said) in [
            (vec![17], "a ZRLE tile of kind 17, which there isn't"),
            (vec![127], "a ZRLE tile of kind 127, which there isn't"),
            (vec![129], "a ZRLE tile of kind 129, which there isn't"),
            ([&[128][..], &RED, &[4]].concat(), "a ZRLE run of 5 pixels past the end of its tile"),
            ([&[128][..], &RED, &[255; 40]].concat(), "a ZRLE run of 4336 pixels past the end of its tile"),
            ([&[130][..], &RED, &BLUE, &[2]].concat(), "a ZRLE tile with colour 2 of a palette of 2"),
            ([&[3][..], &RED, &GREEN, &BLUE, &[0b11_000000]].concat(), "a ZRLE tile with colour 3 of a palette of 3"),
        ] {
            let error = run(&bytes, 2, 2).unwrap_err().to_string();
            assert_eq!(error, format!("the server didn't follow the RFB protocol: {said}"));
        }
        assert!(matches!(run(&[0, 1, 2, 3, 4], 2, 2), Err(Error::Closed("a ZRLE tile"))));
    }
}
