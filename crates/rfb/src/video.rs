//! H.264, for the Open H.264 encoding (the community specification): the decoders are
//! the caller's to bring. This crate reads the rectangles and keeps their contexts
//! ([`crate::Options::video`]); what turns a stream into pictures stands behind
//! [`Decoder`], so the crate has no codec of its own and nothing but Rust in it.

/// A decoded picture: its brightness, a byte a pixel, rows packed; then its two colour
/// planes, each a sample for two pixels across and two down (a half rounded up for an
/// odd size), rows packed: what [`remote::GfxOp::UploadPlanes`] takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub yuv: Vec<u8>,
    /// What the stream says of its colours ([`remote::Colours::Video`]).
    pub colours: remote::Colours,
}

/// The decoder of one context: one stream of H.264, from its first key frame on.
pub trait Decoder: Send {
    /// The data of one rectangle: one or more whole frames, glued together in a row
    /// (an Annex B byte stream). All of them are decoded; the picture after the last is
    /// the answer, cut at its right and bottom to `width`×`height` where it is larger
    /// (H.264's pictures come in sixteens). `Ok(None)`: the frames gave no picture.
    /// `Err`: they couldn't be decoded, and why.
    fn decode(&mut self, data: &[u8], width: u32, height: u32) -> Result<Option<Frame>, String>;
}

/// Opens a decoder for a context whose rectangle is `width`×`height` pixels, or says
/// why there is none.
#[derive(Clone, Copy)]
pub struct Video(pub fn(width: u32, height: u32) -> Result<Box<dyn Decoder>, String>);

impl PartialEq for Video {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::fn_addr_eq(self.0, other.0)
    }
}
impl Eq for Video {}

impl std::fmt::Debug for Video {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Video")
    }
}

/// A stand-in for a codec, for the tests, the fuzzer and the recorded streams: none of
/// them should need a real one to reach what this crate does with a rectangle.
#[cfg(any(test, feature = "testserver"))]
pub mod fake {
    use super::{Decoder, Frame, Video};

    /// "Frames" of four bytes each, a letter and three values:
    /// - `K y u v`: a key frame, the picture all of one colour;
    /// - `D y u v`: the picture before with each value moved by that much (it wraps);
    ///   without a key frame before it, an error;
    /// - `N`: a frame that gives no picture;
    /// - `S`: the picture before, at half the size each way (a server shouldn't);
    /// - `B`: the picture before, in whole sixteens and not cut (a decoder mustn't);
    /// - anything else, and a frame that isn't whole: an error.
    ///
    /// Its colours are BT.601's over the whole range: with `u` and `v` 128, the grey `y`.
    pub const FAKE: Video = Video(|_, _| Ok(Box::new(Fake::default())));

    /// A context for which no decoder opens.
    pub const NONE: Video = Video(|_, _| Err("no decoder at all".into()));

    #[derive(Default)]
    struct Fake {
        colour: Option<[u8; 3]>,
    }

    impl Decoder for Fake {
        fn decode(&mut self, data: &[u8], width: u32, height: u32) -> Result<Option<Frame>, String> {
            if !data.len().is_multiple_of(4) {
                return Err("half a frame".into());
            }
            let mut size = None;
            for frame in data.chunks_exact(4) {
                let (kind, y, u, v) = (frame[0], frame[1], frame[2], frame[3]);
                size = match kind {
                    b'K' => {
                        self.colour = Some([y, u, v]);
                        Some((width, height))
                    }
                    b'D' => {
                        let c = self.colour.as_mut().ok_or("a frame that needs the one before, and none came")?;
                        *c = [c[0].wrapping_add(y), c[1].wrapping_add(u), c[2].wrapping_add(v)];
                        Some((width, height))
                    }
                    b'N' => size,
                    b'S' if self.colour.is_some() => Some((width.div_ceil(2), height.div_ceil(2))),
                    b'B' if self.colour.is_some() => Some((width.div_ceil(16) * 16, height.div_ceil(16) * 16)),
                    other => return Err(format!("no frame begins with {other}")),
                };
            }
            let (Some((width, height)), Some([y, u, v])) = (size, self.colour) else { return Ok(None) };
            let (luma, chroma) = ((width * height) as usize, (width.div_ceil(2) * height.div_ceil(2)) as usize);
            let yuv = [vec![y; luma], vec![u; chroma], vec![v; chroma]].concat();
            Ok(Some(Frame { width, height, yuv, colours: remote::Colours::Video { hd: false, full: true } }))
        }
    }
}
