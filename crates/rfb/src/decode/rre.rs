//! RRE, rise-and-run-length encoding (RFC 6143, 7.7.3): a background colour and
//! rectangles of one colour each on it.
use super::{pixel, Decoded, Painter};
use crate::error::{protocol, Result};
use crate::wire::Wire;
use std::io::Read;

/// How many times over the rectangles may cover the whole: they are the parts that aren't
/// the background, and a server has no use for many that lie over each other. Without a
/// limit, twelve bytes have us draw all of it, again and again.
const MOST_COVERS: u64 = 4;
/// And pixels that cost nothing, so that a small rectangle isn't held to it.
const SMALL: u64 = 64 * 64;

/// One rectangle of `width`×`height`.
pub(crate) fn decode<S: Read>(wire: &mut Wire<S>, width: usize, height: usize) -> Result<Decoded> {
    let count = wire.u32("an RRE rectangle")?;
    let background = pixel(wire, "an RRE rectangle")?;
    if count == 0 {
        return Ok(Decoded::Solid(background));
    }
    // More rectangles than pixels draw nothing new, and cost twelve bytes each to read.
    if u64::from(count) > (width * height) as u64 {
        return protocol(format!("{count} RRE rectangles in {width}×{height} pixels"));
    }
    let mut painter = Painter::new(width, height, background);
    let mut left = MOST_COVERS * (width * height) as u64 + SMALL;
    for _ in 0..count {
        let colour = pixel(wire, "an RRE rectangle")?;
        let [x, y, w, h] = [(); 4].map(|()| wire.u16("an RRE rectangle").map(usize::from));
        let (x, y, w, h) = (x?, y?, w?, h?);
        let Some(after) = left.checked_sub((w * h) as u64) else {
            return protocol(format!("RRE rectangles that cover their {width}×{height} pixels more than {MOST_COVERS} times"));
        };
        left = after;
        if !painter.fill(x, y, w, h, colour) {
            return protocol(format!("an RRE rectangle {w}×{h} at {x},{y}, outside its {width}×{height}"));
        }
    }
    Ok(Decoded::Pixels(painter.bgra))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;

    const RED: [u8; 4] = [0, 0, 255, 0];
    const BLUE: [u8; 4] = [255, 0, 0, 9];

    fn run(bytes: &[u8], width: usize, height: usize) -> Result<Decoded> {
        let mut wire = Wire::new(bytes);
        let out = decode(&mut wire, width, height)?;
        // Every byte was the rectangle's.
        assert_eq!(wire.first_u8().unwrap(), None, "bytes left over");
        Ok(out)
    }

    #[test]
    fn a_background_alone_is_one_colour() {
        // No rectangles; the pixel's fourth byte means nothing.
        assert_eq!(run(&[&[0, 0, 0, 0][..], &BLUE].concat(), 3, 2).unwrap(), Decoded::Solid([255, 0, 0, 255]));
    }

    #[test]
    fn rectangles_are_drawn_on_the_background_in_order() {
        // 3×2, blue; a red 2×1 at 1,0; then a blue 1×1 back on top of its first pixel.
        let bytes = [&[0, 0, 0, 2][..], &BLUE, &RED, &[0, 1, 0, 0, 0, 2, 0, 1], &BLUE, &[0, 1, 0, 0, 0, 1, 0, 1]].concat();
        let (b, r) = ([255, 0, 0, 255], [0, 0, 255, 255]);
        assert_eq!(run(&bytes, 3, 2).unwrap(), Decoded::Pixels([b, b, r, b, b, b].concat()));
    }

    #[test]
    fn what_doesnt_fit_the_rectangle_is_refused() {
        // A rectangle one pixel too wide.
        let outside = [&[0, 0, 0, 1][..], &BLUE, &RED, &[0, 2, 0, 0, 0, 2, 0, 1]].concat();
        assert_eq!(
            run(&outside, 3, 2).unwrap_err().to_string(),
            "the server didn't follow the RFB protocol: an RRE rectangle 2×1 at 2,0, outside its 3×2"
        );
        // A count no picture needs: refused before a byte of it is read.
        let many = [&[0xff, 0xff, 0xff, 0xff][..], &BLUE].concat();
        assert_eq!(
            run(&many, 3, 2).unwrap_err().to_string(),
            "the server didn't follow the RFB protocol: 4294967295 RRE rectangles in 3×2 pixels"
        );
        // The whole of it, again and again.
        let again = |times: u32| [&times.to_be_bytes()[..], &BLUE, &[&RED[..], &[0, 0, 0, 0, 0, 200, 0, 100]].concat().repeat(times as usize)].concat();
        assert!(run(&again(4), 200, 100).is_ok());
        assert_eq!(
            run(&again(5), 200, 100).unwrap_err().to_string(),
            "the server didn't follow the RFB protocol: RRE rectangles that cover their 200×100 pixels more than 4 times"
        );
        // Cut short.
        let short = [&[0, 0, 0, 1][..], &BLUE, &RED, &[0, 1]].concat();
        assert!(matches!(run(&short, 3, 2), Err(Error::Closed("an RRE rectangle"))));
    }
}
