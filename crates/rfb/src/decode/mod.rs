//! The encodings' decoders (RFC 6143, 7.7; the community specification for Tight): each
//! reads one rectangle's bytes from the stream and gives its pixels as the compositor
//! takes them (B, G, R, alpha 255), or one colour when the rectangle is one.
//!
//! The bytes are the server's and untrusted: every place and size they give is checked
//! against the rectangle before anything is drawn, and the most a decoder holds is the
//! rectangle's own pixels, which lie inside the desktop.
use crate::error::Result;
use crate::wire::Wire;
use std::io::Read;

pub(crate) mod h264;
pub(crate) mod hextile;
pub(crate) mod inflate;
pub(crate) mod picture;
pub(crate) mod rre;
pub(crate) mod tight;
pub(crate) mod zrle;

/// Pixels go to the GPU in strips of about this many bytes.
pub(crate) const STRIP_BYTES: usize = 4 << 20;

/// One colour, as the compositor takes it.
pub(crate) type Colour = [u8; 4];

/// What a rectangle decoded to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Decoded {
    /// All of it is one colour.
    Solid(Colour),
    /// Its pixels, rows packed.
    Pixels(Vec<u8>),
    /// The same in strips from the top down, of this many rows each (the last of what is
    /// left): as they go to the GPU ([`STRIP_BYTES`]).
    Strips(usize, Vec<Vec<u8>>),
    /// A picture's own planes, for the GPU to make pixels of
    /// ([`remote::GfxOp::UploadPlanes`]).
    Planes { yuv: Vec<u8>, planes: remote::Planes },
}

/// A pixel of our format ([`crate::PixelFormat::BGRX`]): blue, green, red and a byte
/// that means nothing, which becomes the alpha.
pub(crate) fn pixel<S: Read>(wire: &mut Wire<S>, what: &'static str) -> Result<Colour> {
    let [b, g, r, _] = wire.array(what)?;
    Ok([b, g, r, 0xff])
}

/// The rows of a strip end with a row of tiles, ZRLE's (64 pixels) or smaller ones: a
/// tile lies in one strip.
const TILE_ROWS: usize = 64;

/// A rectangle's pixels, being painted.
pub(crate) struct Painter {
    width: usize,
    height: usize,
    /// The rows of a strip; and the strips, from the top.
    rows: usize,
    strips: Vec<Vec<u8>>,
}

impl Painter {
    /// `width`×`height` pixels for a decoder that paints every one of them. (Memory the
    /// system has as zeros, for large ones: nothing is written twice.)
    pub fn blank(width: usize, height: usize) -> Self {
        let rows = (STRIP_BYTES / (width * 4).max(1) / TILE_ROWS * TILE_ROWS).max(TILE_ROWS);
        let strips = (0..height).step_by(rows).map(|y| vec![0; (height - y).min(rows) * width * 4]).collect();
        Self { width, height, rows, strips }
    }

    /// `width`×`height` pixels of `colour`.
    pub fn new(width: usize, height: usize, colour: Colour) -> Self {
        let mut painter = Self::blank(width, height);
        let _inside = painter.fill(0, 0, width, height, colour);
        painter
    }

    /// Each row of `w`×`h` at (`x`, `y`), in turn.
    #[inline]
    fn each_row(&mut self, x: usize, y: usize, w: usize, mut h: usize, mut paint: impl FnMut(&mut [u8])) {
        let (mut strip, mut row) = if y < self.rows { (0, y) } else { (y / self.rows, y % self.rows) };
        while h > 0 {
            let here = h.min(self.rows - row);
            let pixels = &mut self.strips[strip][..];
            for row in row..row + here {
                let at = (row * self.width + x) * 4;
                paint(&mut pixels[at..at + w * 4]);
            }
            (strip, row, h) = (strip + 1, 0, h - here);
        }
    }

    /// Whether all of it is one colour, and which. (None for one without pixels.)
    pub fn one_colour(&self) -> Option<Colour> {
        let first: Colour = *self.strips.first()?.first_chunk()?;
        self.strips.iter().all(|s| s.chunks_exact(4).all(|p| p == first)).then_some(first)
    }

    /// What was painted.
    pub fn done(mut self) -> Decoded {
        match self.strips.len() {
            0 | 1 => Decoded::Pixels(self.strips.pop().unwrap_or_default()),
            _ => Decoded::Strips(self.rows, self.strips),
        }
    }

    /// Fill `w`×`h` at (`x`, `y`). `false`, and nothing drawn, if it isn't inside.
    #[must_use]
    pub fn fill(&mut self, x: usize, y: usize, w: usize, h: usize, colour: Colour) -> bool {
        if x + w > self.width || y + h > self.height {
            return false;
        }
        self.each_row(x, y, w, h, |row| row.chunks_exact_mut(4).for_each(|p| p.copy_from_slice(&colour)));
        true
    }

    /// Copy `w`×`h` pixels (`bgra`, rows packed) to (`x`, `y`), which the caller knows to
    /// be inside.
    pub fn put(&mut self, x: usize, y: usize, w: usize, h: usize, bgra: &[u8]) {
        let mut from = bgra.chunks_exact((w * 4).max(1));
        self.each_row(x, y, w, h, |row| row.copy_from_slice(from.next().expect("a row for each")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_rectangle_is_painted_in_strips() {
        // 2048 pixels across: 512 rows to a strip.
        let (width, height) = (2048, 1100);
        let mut painter = Painter::new(width, height, [1, 2, 3, 255]);
        assert_eq!(painter.one_colour(), Some([1, 2, 3, 255]));
        // Across the end of a strip, and a tile at the start of the last.
        assert!(painter.fill(5, 510, 3, 4, [9; 4]));
        painter.put(2047, 1024, 1, 2, &[7; 8]);
        assert!(!painter.fill(0, 1100, 1, 1, [9; 4]));
        assert_eq!(painter.one_colour(), None);
        let Decoded::Strips(rows, strips) = painter.done() else { panic!("strips") };
        assert_eq!((rows, strips.iter().map(|s| s.len() / width / 4).collect::<Vec<_>>()), (512, vec![512, 512, 76]));
        for (i, p) in strips.concat().chunks_exact(4).enumerate() {
            let (x, y) = (i % width, i / width);
            let is = if (5..8).contains(&x) && (510..514).contains(&y) { [9; 4] } else if x == 2047 && (1024..1026).contains(&y) { [7; 4] } else { [1, 2, 3, 255] };
            assert_eq!(p, is, "{x},{y}");
        }
        // Wider than a strip should be: a row of tiles all the same. And nothing at all.
        let Decoded::Strips(64, strips) = Painter::blank(65535, 65).done() else { panic!("strips") };
        assert_eq!(strips.len(), 2);
        assert_eq!(Painter::blank(0, 5).done(), Decoded::Pixels(vec![]));
        assert_eq!(Painter::blank(5, 0).done(), Decoded::Pixels(vec![]));
    }
}
