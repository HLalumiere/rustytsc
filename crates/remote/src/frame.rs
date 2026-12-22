//! The desktop's picture, drawn by the module on the CPU.

use crate::Rect;

/// A view of the desktop's picture after a paint (RDP: the GDI primary surface). The
/// buffer is BGRA32 (B, G, R, A bytes) and is only valid during the callback.
pub struct Frame<'a> {
    pub data: &'a [u8],
    pub stride: usize,
    pub width: u32,
    pub height: u32,
    /// Changed regions since the previous frame. Empty means nothing visible changed.
    pub damage: &'a [Rect],
    /// How long the module took over this paint batch (decoding it), if known.
    pub decode: Option<std::time::Duration>,
}
