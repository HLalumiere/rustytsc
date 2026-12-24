//! Hextile (RFC 6143, 7.7.4): tiles of 16×16 pixels, each raw or a background with
//! rectangles on it; a tile may keep the colours of the one before.
use super::{pixel, Colour, Decoded, Painter};
use crate::error::{protocol, Result};
use crate::wire::Wire;
use std::io::Read;

const RAW: u8 = 1;
const BACKGROUND_SPECIFIED: u8 = 2;
const FOREGROUND_SPECIFIED: u8 = 4;
const ANY_SUBRECTS: u8 = 8;
const SUBRECTS_COLOURED: u8 = 16;

/// One rectangle of `width`×`height`.
pub(crate) fn decode<S: Read>(wire: &mut Wire<S>, width: usize, height: usize) -> Result<Decoded> {
    let mut painter = Painter::blank(width, height);
    let mut raw = [0; 16 * 16 * 4];
    // "The same as the last tile": of this rectangle. A first tile that says so has none.
    let (mut background, mut foreground): (Option<Colour>, Option<Colour>) = (None, None);
    for ty in (0..height).step_by(16) {
        for tx in (0..width).step_by(16) {
            let (tw, th) = ((width - tx).min(16), (height - ty).min(16));
            let mask = wire.u8("a Hextile tile")?;
            if mask & RAW != 0 {
                let raw = &mut raw[..tw * th * 4];
                wire.fill(raw, "a Hextile tile")?;
                raw.chunks_exact_mut(4).for_each(|p| p[3] = 0xff);
                painter.put(tx, ty, tw, th, raw);
                continue;
            }
            if mask & BACKGROUND_SPECIFIED != 0 {
                background = Some(pixel(wire, "a Hextile tile")?);
            }
            if mask & FOREGROUND_SPECIFIED != 0 {
                foreground = Some(pixel(wire, "a Hextile tile")?);
            }
            let Some(background) = background else {
                return protocol("a Hextile tile with the background of the tile before, where none was before");
            };
            let _inside = painter.fill(tx, ty, tw, th, background);
            if mask & ANY_SUBRECTS == 0 {
                continue;
            }
            for _ in 0..wire.u8("a Hextile tile")? {
                let colour = match (mask & SUBRECTS_COLOURED != 0, foreground) {
                    (true, _) => pixel(wire, "a Hextile tile")?,
                    (false, Some(foreground)) => foreground,
                    (false, None) => return protocol("a Hextile tile with the foreground of the tile before, where none was before"),
                };
                // Two bytes: x and y in one, width and height, each less one, in the other.
                let [xy, wh] = wire.array("a Hextile tile")?;
                let (x, y, w, h) = (usize::from(xy >> 4), usize::from(xy & 15), usize::from(wh >> 4) + 1, usize::from(wh & 15) + 1);
                if x + w > tw || y + h > th {
                    return protocol(format!("a Hextile rectangle {w}×{h} at {x},{y}, outside its tile of {tw}×{th}"));
                }
                let _inside = painter.fill(tx + x, ty + y, w, h, colour);
            }
        }
    }
    Ok(Decoded::Pixels(painter.bgra))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;

    const RED: [u8; 4] = [0, 0, 255, 0];
    const BLUE: [u8; 4] = [255, 0, 0, 0];
    const GREEN: [u8; 4] = [0, 255, 0, 0];
    const R: [u8; 4] = [0, 0, 255, 255];
    const B: [u8; 4] = [255, 0, 0, 255];
    const G: [u8; 4] = [0, 255, 0, 255];

    fn run(bytes: &[u8], width: usize, height: usize) -> Result<Vec<u8>> {
        let mut wire = Wire::new(bytes);
        let Decoded::Pixels(out) = decode(&mut wire, width, height)? else { panic!("pixels") };
        assert_eq!(wire.first_u8().unwrap(), None, "bytes left over");
        Ok(out)
    }

    /// The pixel at a place of a decoded rectangle.
    fn at(pixels: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
        pixels[(y * width + x) * 4..][..4].try_into().unwrap()
    }

    #[test]
    fn tiles_keep_the_colours_of_the_tile_before() {
        // 34×3: three tiles of 16, 16 and 2 pixels across.
        let bytes = [
            // Blue, with red rectangles: 2×1 at 1,0 and 1×3 at 15,0.
            &[BACKGROUND_SPECIFIED | FOREGROUND_SPECIFIED | ANY_SUBRECTS][..],
            &BLUE,
            &RED,
            &[2, 0x10, 0x10, 0xf0, 0x02],
            // The same background, and nothing on it.
            &[0],
            // The same background and foreground: one rectangle, 1×1 at 1,2.
            &[ANY_SUBRECTS, 1, 0x12, 0x00],
        ]
        .concat();
        let out = run(&bytes, 34, 3).unwrap();
        let reds = [(1, 0), (2, 0), (15, 0), (15, 1), (15, 2), (33, 2)];
        for y in 0..3 {
            for x in 0..34 {
                assert_eq!(at(&out, 34, x, y), if reds.contains(&(x, y)) { R } else { B }, "{x},{y}");
            }
        }
    }

    #[test]
    fn rectangles_with_their_own_colours_and_raw_tiles() {
        // 17×2: a tile of 16×2 and one of 1×2.
        let raw: Vec<u8> = [GREEN, RED].concat();
        let bytes = [
            // Red, with a green 16×1 at 0,1 and a blue 1×1 at 3,1 on top of it.
            &[BACKGROUND_SPECIFIED | ANY_SUBRECTS | SUBRECTS_COLOURED][..],
            &RED,
            &[2],
            &GREEN,
            &[0x01, 0xf0],
            &BLUE,
            &[0x31, 0x00],
            // Raw: green above red. Its other bits mean nothing.
            &[RAW | ANY_SUBRECTS],
            &raw,
        ]
        .concat();
        let out = run(&bytes, 17, 2).unwrap();
        for x in 0..16 {
            assert_eq!(at(&out, 17, x, 0), R);
            assert_eq!(at(&out, 17, x, 1), if x == 3 { B } else { G });
        }
        assert_eq!((at(&out, 17, 16, 0), at(&out, 17, 16, 1)), (G, R));
        // A tile after a raw one still has the background from before it.
        let after = [&[BACKGROUND_SPECIFIED][..], &BLUE, &[RAW], &[GREEN; 16].concat(), &[0]].concat();
        let out = run(&after, 33, 1).unwrap();
        assert_eq!((at(&out, 33, 0, 0), at(&out, 33, 16, 0), at(&out, 33, 32, 0)), (B, G, B));
    }

    #[test]
    fn what_a_tile_cant_hold_is_refused() {
        // The first tile has no tile before it.
        assert_eq!(
            run(&[0], 4, 4).unwrap_err().to_string(),
            "the server didn't follow the RFB protocol: a Hextile tile with the background of the tile before, where none was before"
        );
        let no_foreground = [&[BACKGROUND_SPECIFIED | ANY_SUBRECTS][..], &BLUE, &[1, 0x00, 0x00]].concat();
        assert_eq!(
            run(&no_foreground, 4, 4).unwrap_err().to_string(),
            "the server didn't follow the RFB protocol: a Hextile tile with the foreground of the tile before, where none was before"
        );
        // 2×1 at 3,0 in a tile of 4×4.
        let outside = [&[BACKGROUND_SPECIFIED | FOREGROUND_SPECIFIED | ANY_SUBRECTS][..], &BLUE, &RED, &[1, 0x30, 0x10]].concat();
        assert_eq!(
            run(&outside, 4, 4).unwrap_err().to_string(),
            "the server didn't follow the RFB protocol: a Hextile rectangle 2×1 at 3,0, outside its tile of 4×4"
        );
        // Cut short in a raw tile.
        assert!(matches!(run(&[RAW, 1, 2, 3], 4, 4), Err(Error::Closed("a Hextile tile"))));
    }

    #[test]
    fn a_rectangle_with_no_pixels_has_no_tiles() {
        assert_eq!(run(&[], 0, 5).unwrap(), Vec::<u8>::new());
    }
}
