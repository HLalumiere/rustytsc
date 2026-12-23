//! The remote picture as steps for the GPU: surfaces and cache slots are textures, and
//! the desktop is composited from them. A protocol module turns what its server sends
//! into [`GfxOp`]s (RDP: each graphics pipeline PDU, MS-RDPEGFX) and hands them on a
//! [`GfxFrame`] at a time. The module checks everything the server sent first: the ops
//! it hands on name surfaces that exist and rectangles that lie inside them.

use crate::Rect;

/// Most bytes batched before they go out, even mid-frame (as [`GfxOp::bytes`] counts
/// them: pixels, fill rectangles and copy points, plus the ops themselves). A frame's ops
/// are held until the frame ends, and a server that never ends it (or packs a frame with
/// updates that decompress to far more than they cost on the wire) would otherwise grow
/// the batch without bound. Splitting a frame only shows it in two parts.
pub const MAX_BATCH_BYTES: usize = 64 << 20;

/// How [`GfxOp::UploadPlanes`] holds a picture: its brightness for every pixel, and its
/// two colour values for every pixel or for every second one, as JPEG and video keep
/// them. The GPU fills in the colours between and converts; so does [`Planes::to_bgra`],
/// by the same arithmetic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Planes {
    /// Pixels to one colour sample across: 1 or 2.
    pub across: u8,
    /// And down: 1 or 2. (4:4:4 is 1 and 1, 4:2:2 is 2 and 1, 4:2:0 is 2 and 2.)
    pub down: u8,
    pub colours: Colours,
}

/// What the three values of a pixel mean.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Colours {
    /// JPEG's (JFIF): ITU-R BT.601's weights, every value from 0 to 255, a colour
    /// sample in the middle of the pixels it is for.
    Jpeg,
    /// Video's (H.264): BT.709's weights (`hd`) or BT.601's; brightness from 16 to 235
    /// and colour from 16 to 240, unless `full`; a colour sample for two pixels across
    /// stands on the left one, not between them.
    Video { hd: bool, full: bool },
}

impl Planes {
    /// Both steps are 1 or 2.
    pub fn valid(&self) -> bool {
        matches!((self.across, self.down), (1 | 2, 1 | 2))
    }

    /// The size of each colour plane for a picture of `width`×`height`.
    pub fn chroma(&self, width: usize, height: usize) -> (usize, usize) {
        (width.div_ceil(usize::from(self.across.max(1))), height.div_ceil(usize::from(self.down.max(1))))
    }

    /// Bytes of the three planes of a picture of `width`×`height`.
    pub fn bytes(&self, width: usize, height: usize) -> usize {
        let (cw, ch) = self.chroma(width, height);
        width * height + 2 * cw * ch
    }

    /// The conversion: red, green and blue (0 to 1) are `matrix` × (the three values,
    /// each over 255, less `offset`). The matrix by columns, as GLSL's `mat3` takes it.
    pub fn conversion(&self) -> ([f32; 9], [f32; 3]) {
        // The weights of red and blue in brightness (green's is the rest), and whether
        // the values use their whole range.
        let (kr, kb, full) = match self.colours {
            Colours::Jpeg => (0.299_f32, 0.114_f32, true),
            Colours::Video { hd: false, full } => (0.299, 0.114, full),
            Colours::Video { hd: true, full } => (0.2126, 0.0722, full),
        };
        let kg = 1.0 - kr - kb;
        // Video's narrower ranges, stretched to the whole: 219 steps of brightness from
        // 16, 224 of colour around 128.
        let (luma, chroma, black) = if full { (1.0, 1.0, 0.0) } else { (255.0 / 219.0, 255.0 / 224.0, 16.0 / 255.0) };
        let (to_red, to_blue) = ((2.0 - 2.0 * kr) * chroma, (2.0 - 2.0 * kb) * chroma);
        let matrix = [luma, luma, luma, 0.0, -kb * to_blue / kg, to_blue, to_red, -kr * to_red / kg, 0.0];
        (matrix, [black, 128.0 / 255.0, 128.0 / 255.0])
    }

    /// How far right of the middle of its pixels a colour sample stands, in samples:
    /// a quarter where video halves the colours across, else nothing.
    pub fn shift(&self) -> f32 {
        if matches!(self.colours, Colours::Video { .. }) && self.across == 2 {
            0.25
        } else {
            0.0
        }
    }

    /// The picture as BGRA, as the GPU makes it (to a rounding): a colour between two
    /// samples is their mean by distance, and at the picture's edge the last sample's.
    /// `None`: the planes aren't those of a `width`×`height` picture.
    pub fn to_bgra(&self, width: usize, height: usize, yuv: &[u8]) -> Option<Vec<u8>> {
        if !self.valid() || width == 0 || height == 0 || yuv.len() != self.bytes(width, height) {
            return None;
        }
        let (cw, ch) = self.chroma(width, height);
        let (y, rest) = yuv.split_at(width * height);
        let (u, v) = rest.split_at(cw * ch);
        let (m, offset) = self.conversion();
        // Where a pixel's middle lies among the samples of a plane: the two it is
        // between, and how far from the first.
        let place = |at: usize, step: u8, count: usize, shift: f32| {
            let p = ((at as f32 + 0.5) / f32::from(step) - 0.5 + shift).clamp(0.0, (count - 1) as f32);
            let first = p.floor() as usize;
            (first, (first + 1).min(count - 1), p - first as f32)
        };
        let columns: Vec<_> = (0..width).map(|x| place(x, self.across, cw, self.shift())).collect();
        let mut bgra = Vec::with_capacity(width * height * 4);
        for row in 0..height {
            let (top, bottom, down) = place(row, self.down, ch, 0.0);
            for (x, &(left, right, across)) in columns.iter().enumerate() {
                let sample = |plane: &[u8]| {
                    let at = |r: usize, c: usize| f32::from(plane[r * cw + c]);
                    let (a, b) = (at(top, left) + (at(top, right) - at(top, left)) * across, at(bottom, left) + (at(bottom, right) - at(bottom, left)) * across);
                    (a + (b - a) * down) / 255.0
                };
                let yuv = [f32::from(y[row * width + x]) / 255.0 - offset[0], sample(u) - offset[1], sample(v) - offset[2]];
                let colour = |c: usize| ((m[c] * yuv[0] + m[3 + c] * yuv[1] + m[6 + c] * yuv[2]).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                bgra.extend_from_slice(&[colour(2), colour(1), colour(0), 0xff]);
            }
        }
        Some(bgra)
    }
}

/// One step for the GPU, in the order the server sent them. Rectangles are in surface
/// coordinates and already checked against the surface.
#[derive(Debug, Clone, PartialEq)]
pub enum GfxOp {
    /// The desktop is now `width`×`height`; every surface is filled white (as RDP's GDI
    /// does).
    Reset { width: u32, height: u32 },
    /// A new surface (white), `width`×`height` (RDP: rounded up to 16, as GDI does).
    /// `alpha`: its pixels have an alpha channel (ARGB; RemoteApp's layered windows).
    Create { id: u16, width: u32, height: u32, alpha: bool },
    Delete { id: u16 },
    /// Show the surface's top-left `width`×`height` at (`x`, `y`) on the desktop, scaled
    /// to `target` (the same size unless the server asked for scaling).
    Map { id: u16, x: i32, y: i32, width: u32, height: u32, target: (u32, u32) },
    /// RemoteApp: the surface's top-left `width`×`height` is the picture of remote
    /// window `window` (RDP's `RailEvent`s name it), scaled to `target`.
    MapWindow { id: u16, window: u64, width: u32, height: u32, target: (u32, u32) },
    /// New pixels: `bgra` holds `rect.width`×`rect.height` BGRA pixels, rows packed.
    Upload { id: u16, rect: Rect, bgra: Vec<u8> },
    /// New pixels as YUV 4:4:4: `yuv` holds the Y, U and V planes of `rect`, one after
    /// the other, rows packed; the GPU converts them (FreeRDP's YUV to RGB formula).
    /// `filter`: undo AVC444's chroma averaging as FreeRDP does (not for AVC420).
    UploadYuv { id: u16, rect: Rect, yuv: Vec<u8>, filter: bool },
    /// New pixels as a picture's own planes: `yuv` holds the brightness of every pixel
    /// of `rect`, then the two colour planes at the size `planes` gives them
    /// ([`Planes::chroma`]), rows packed. The GPU fills in and converts. (Not
    /// [`GfxOp::UploadYuv`]'s arithmetic, which is FreeRDP's to the bit.)
    UploadPlanes { id: u16, rect: Rect, yuv: Vec<u8>, planes: Planes },
    /// Fill `rects` with one colour (B, G, R, A; A is 255 on surfaces without alpha).
    Fill { id: u16, rects: Vec<Rect>, bgra: [u8; 4] },
    /// New alpha only: `alpha` holds `rect.width`×`rect.height` values, rows packed;
    /// colours stay.
    UploadAlpha { id: u16, rect: Rect, alpha: Vec<u8> },
    /// Copy `rect` of surface `src` to each point of surface `dst` (may be the same).
    Copy { src: u16, dst: u16, rect: Rect, to: Vec<(i32, i32)> },
    /// Keep `rect` of surface `id` in cache slot `slot`.
    ToCache { id: u16, rect: Rect, slot: u16 },
    /// Draw cache slot `slot` (`width`×`height`) at each point of surface `id`.
    FromCache { slot: u16, id: u16, width: u32, height: u32, to: Vec<(i32, i32)> },
    Evict { slot: u16 },
}

impl GfxOp {
    /// Bytes this op holds: the op itself plus its pixels, rectangles or points (what a
    /// queue of ops costs in memory). Every op counts, so a server that streams fills or
    /// copies without ever ending the frame is bounded as one that streams bitmaps is.
    pub fn bytes(&self) -> usize {
        use std::mem::size_of;
        let held = match self {
            Self::Upload { bgra, .. } => bgra.len(),
            Self::UploadAlpha { alpha, .. } => alpha.len(),
            Self::UploadYuv { yuv, .. } | Self::UploadPlanes { yuv, .. } => yuv.len(),
            Self::Fill { rects, .. } => rects.len() * size_of::<Rect>(),
            Self::Copy { to, .. } | Self::FromCache { to, .. } => to.len() * size_of::<(i32, i32)>(),
            Self::Reset { .. }
            | Self::Create { .. }
            | Self::Delete { .. }
            | Self::Map { .. }
            | Self::MapWindow { .. }
            | Self::ToCache { .. }
            | Self::Evict { .. } => 0,
        };
        size_of::<Self>() + held
    }
}

/// The ops of one server frame (or of updates outside any frame, or the first part of a
/// frame past [`MAX_BATCH_BYTES`]).
#[derive(Debug, Default)]
pub struct GfxFrame {
    pub ops: Vec<GfxOp>,
    /// The server frame these ops end; acknowledge it to the module once it is on screen
    /// (RDP: `SessionHandle::ack_gfx_frame`). `None` for updates outside a frame.
    pub frame_id: Option<u32>,
    /// When the server's frame began to arrive (before any decoding), to time it to the
    /// screen. `None` outside a frame.
    pub started: Option<std::time::Instant>,
    /// With these ops the server's frame has drawn the whole desktop anew: nothing of an
    /// earlier picture is left, whatever the new one looks like. Said by a module that
    /// knows; one that doesn't leaves it to the session to judge from the ops.
    pub whole: bool,
}

impl GfxFrame {
    /// Bytes the frame's ops hold (see [`GfxOp::bytes`]).
    pub fn bytes(&self) -> usize {
        self.ops.iter().map(GfxOp::bytes).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_op_counts_toward_the_batch_limit() {
        use std::mem::size_of;
        let op = size_of::<GfxOp>();
        let r = Rect { x: 0, y: 0, width: 4, height: 4 };
        // Ops that hold nothing besides themselves.
        for o in [
            GfxOp::Reset { width: 800, height: 600 },
            GfxOp::Create { id: 1, width: 64, height: 64, alpha: false },
            GfxOp::Delete { id: 1 },
            GfxOp::Map { id: 1, x: 0, y: 0, width: 64, height: 64, target: (64, 64) },
            GfxOp::MapWindow { id: 1, window: 7, width: 64, height: 64, target: (64, 64) },
            GfxOp::ToCache { id: 1, rect: r, slot: 2 },
            GfxOp::Evict { slot: 2 },
        ] {
            assert_eq!(o.bytes(), op, "{o:?}");
        }
        // Pixels, as before.
        assert_eq!(GfxOp::Upload { id: 1, rect: r, bgra: vec![0; 64] }.bytes(), op + 64);
        assert_eq!(GfxOp::UploadAlpha { id: 1, rect: r, alpha: vec![0; 16] }.bytes(), op + 16);
        assert_eq!(GfxOp::UploadYuv { id: 1, rect: r, yuv: vec![0; 48], filter: false }.bytes(), op + 48);
        let planes = Planes { across: 2, down: 2, colours: Colours::Jpeg };
        assert_eq!(GfxOp::UploadPlanes { id: 1, rect: r, yuv: vec![0; 24], planes }.bytes(), op + 24);
        // Fill rectangles and copy points: a server can send 65535 of them per PDU.
        assert_eq!(size_of::<Rect>(), 16);
        assert_eq!(GfxOp::Fill { id: 1, rects: vec![r; 3], bgra: [0; 4] }.bytes(), op + 3 * 16);
        assert_eq!(GfxOp::Copy { src: 1, dst: 1, rect: r, to: vec![(0, 0); 5] }.bytes(), op + 5 * 8);
        assert_eq!(GfxOp::FromCache { slot: 2, id: 1, width: 4, height: 4, to: vec![(0, 0); 7] }.bytes(), op + 7 * 8);
        // A frame (and so the session's queue) counts them too.
        let frame = GfxFrame {
            ops: vec![GfxOp::Fill { id: 1, rects: vec![r; 65535], bgra: [0; 4] }, GfxOp::Delete { id: 1 }],
            frame_id: None,
            started: None,
            whole: false,
        };
        assert_eq!(frame.bytes(), 2 * op + 65535 * 16);
    }

    #[test]
    fn planes_have_the_sizes_of_their_kind() {
        let kind = |across, down| Planes { across, down, colours: Colours::Jpeg };
        assert_eq!(kind(1, 1).chroma(5, 3), (5, 3));
        assert_eq!(kind(2, 1).chroma(5, 3), (3, 3));
        assert_eq!(kind(2, 2).chroma(5, 3), (3, 2));
        assert_eq!(kind(2, 2).bytes(5, 3), 15 + 12);
        assert!(kind(1, 2).valid() && !kind(0, 1).valid() && !kind(4, 1).valid());
        // Not this picture's planes: nothing is made of them.
        assert_eq!(kind(2, 2).to_bgra(5, 3, &[0; 26]), None);
        assert_eq!(kind(3, 1).to_bgra(3, 1, &[0; 5]), None);
        assert_eq!(kind(1, 1).to_bgra(0, 4, &[]), None);
    }

    #[test]
    fn planes_become_the_colours_jpeg_means() {
        let whole = Planes { across: 1, down: 1, colours: Colours::Jpeg };
        let one = |y: u8, u: u8, v: u8| whole.to_bgra(1, 1, &[y, u, v]).unwrap();
        // Grey is grey at every brightness, to the bit.
        for y in 0..=255 {
            assert_eq!(one(y, 128, 128), [y, y, y, 255]);
        }
        // What JFIF makes of pure red, green and blue, back again (as B, G, R): within
        // one, the values having been rounded on the way there.
        for (yuv, bgr) in [([76, 85, 255], [0, 0, 255]), ([150, 44, 21], [0, 255, 0]), ([29, 255, 107], [255, 0, 0])] {
            let ours = one(yuv[0], yuv[1], yuv[2]);
            assert!((0..3).all(|c| ours[c].abs_diff(bgr[c]) <= 1) && ours[3] == 255, "{yuv:?}: {ours:?}");
        }
        // JFIF's formulas, every value: never more than a rounding away.
        for y in (0..=255).step_by(5) {
            for u in (0..=255).step_by(15) {
                for v in (0..=255).step_by(15) {
                    let (yf, d, e) = (f64::from(y), f64::from(u) - 128.0, f64::from(v) - 128.0);
                    let exact = [yf + 1.772 * d, yf - 0.344_136 * d - 0.714_136 * e, yf + 1.402 * e].map(|c| c.clamp(0.0, 255.0));
                    let ours = one(y as u8, u as u8, v as u8);
                    for c in 0..3 {
                        assert!((f64::from(ours[c]) - exact[c]).abs() <= 0.51, "{y},{u},{v}: {ours:?}, exactly {exact:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn planes_become_the_colours_video_means() {
        let kind = |hd, full| Planes { across: 1, down: 1, colours: Colours::Video { hd, full } };
        let one = |k: Planes, yuv: [u8; 3]| k.to_bgra(1, 1, &yuv).unwrap();
        let near = |ours: Vec<u8>, bgr: [u8; 3]| (0..3).all(|c| ours[c].abs_diff(bgr[c]) <= 2) && ours[3] == 255;
        for hd in [false, true] {
            // Video's black and white are 16 and 235; below and above are no darker
            // and no brighter. With the whole range, 0 and 255.
            assert_eq!(one(kind(hd, false), [16, 128, 128]), [0, 0, 0, 255]);
            assert_eq!(one(kind(hd, false), [235, 128, 128]), [255, 255, 255, 255]);
            assert_eq!(one(kind(hd, false), [0, 128, 128]), [0, 0, 0, 255]);
            assert_eq!(one(kind(hd, false), [126, 128, 128]), [128, 128, 128, 255]);
            assert_eq!(one(kind(hd, true), [126, 128, 128]), [126, 126, 126, 255]);
        }
        // Pure red, green and blue as each standard writes them (the published
        // figures), back again.
        for (hd, yuv, bgr) in [
            (false, [81, 90, 240], [0, 0, 255]),
            (false, [145, 54, 34], [0, 255, 0]),
            (false, [41, 240, 110], [255, 0, 0]),
            (true, [63, 102, 240], [0, 0, 255]),
            (true, [173, 42, 26], [0, 255, 0]),
            (true, [32, 240, 118], [255, 0, 0]),
        ] {
            assert!(near(one(kind(hd, false), yuv), bgr), "hd {hd} {yuv:?}: {:?}", one(kind(hd, false), yuv));
        }
        // The two standards differ: the same values are not the same colour.
        assert_ne!(one(kind(false, false), [81, 90, 240]), one(kind(true, false), [81, 90, 240]));
        // With the whole range and BT.601's weights, video's colours are JPEG's.
        assert_eq!(kind(false, true).conversion(), Planes { across: 1, down: 1, colours: Colours::Jpeg }.conversion());
    }

    #[test]
    fn a_colour_between_two_samples_is_their_mean_by_distance() {
        // 4:2:0, four pixels by two: grey everywhere, one colour sample per two by two.
        // The first is blue-ish (U high), the second neutral.
        let kind = Planes { across: 2, down: 2, colours: Colours::Jpeg };
        let yuv = [[128; 8].as_slice(), &[228, 128], &[128, 128]].concat();
        let bgra = kind.to_bgra(4, 2, &yuv).unwrap();
        let blue: Vec<u8> = bgra.chunks_exact(4).map(|p| p[0]).collect();
        // U as the pixels see it: 228 (the edge), 203 and 153 (three parts to one, and
        // one to three), 128 (the edge); both rows alike. Blue is 128 + 1.772 (U - 128).
        let expect = |u: f32| (128.0 + 1.772 * (u - 128.0)).clamp(0.0, 255.0).round() as u8;
        assert_eq!(blue[..4], [expect(228.0), expect(203.0), expect(153.0), expect(128.0)]);
        assert_eq!(blue[..4], blue[4..]);
        // Video's samples stand on the left pixel of their two: the first pixel has the
        // first sample's colour whole, the second is halfway to the next. Down, they
        // stand between their two rows, as JPEG's do.
        let video = Planes { across: 2, down: 2, colours: Colours::Video { hd: false, full: true } };
        assert_eq!((video.shift(), kind.shift(), Planes { across: 1, ..video }.shift()), (0.25, 0.0, 0.0));
        let blue: Vec<u8> = video.to_bgra(4, 2, &yuv).unwrap().chunks_exact(4).map(|p| p[0]).collect();
        assert_eq!(blue[..4], [expect(228.0), expect(178.0), expect(128.0), expect(128.0)]);
        assert_eq!(blue[..4], blue[4..]);
        // An odd width: the last column has a sample of its own.
        let yuv = [[128; 3].as_slice(), &[128, 228], &[128, 128]].concat();
        let odd = Planes { across: 2, down: 1, colours: Colours::Jpeg }.to_bgra(3, 1, &yuv).unwrap();
        assert_eq!(odd[8], expect(228.0));
    }
}
