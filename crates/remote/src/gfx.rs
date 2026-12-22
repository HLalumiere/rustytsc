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
            Self::UploadYuv { yuv, .. } => yuv.len(),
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
}
