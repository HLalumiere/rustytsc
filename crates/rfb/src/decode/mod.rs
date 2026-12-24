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

/// One colour, as the compositor takes it.
pub(crate) type Colour = [u8; 4];

/// What a rectangle decoded to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Decoded {
    /// All of it is one colour.
    Solid(Colour),
    /// Its pixels, rows packed.
    Pixels(Vec<u8>),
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

/// A rectangle's pixels, being painted.
pub(crate) struct Painter {
    pub width: usize,
    pub height: usize,
    pub bgra: Vec<u8>,
}

impl Painter {
    /// `width`×`height` pixels of `colour`.
    pub fn new(width: usize, height: usize, colour: Colour) -> Self {
        Self { width, height, bgra: colour.repeat(width * height) }
    }

    /// `width`×`height` pixels for a decoder that paints every one of them. (Memory the
    /// system has as zeros, for large ones: nothing is written twice.)
    pub fn blank(width: usize, height: usize) -> Self {
        Self { width, height, bgra: vec![0; width * height * 4] }
    }

    /// Fill `w`×`h` at (`x`, `y`). `false`, and nothing drawn, if it isn't inside.
    #[must_use]
    pub fn fill(&mut self, x: usize, y: usize, w: usize, h: usize, colour: Colour) -> bool {
        if x + w > self.width || y + h > self.height {
            return false;
        }
        for row in y..y + h {
            let at = (row * self.width + x) * 4;
            self.bgra[at..at + w * 4].chunks_exact_mut(4).for_each(|p| p.copy_from_slice(&colour));
        }
        true
    }

    /// Copy `w`×`h` pixels (`bgra`, rows packed) to (`x`, `y`), which the caller knows to
    /// be inside.
    pub fn put(&mut self, x: usize, y: usize, w: usize, h: usize, bgra: &[u8]) {
        for row in 0..h {
            let at = ((y + row) * self.width + x) * 4;
            self.bgra[at..at + w * 4].copy_from_slice(&bgra[row * w * 4..(row + 1) * w * 4]);
        }
    }
}
