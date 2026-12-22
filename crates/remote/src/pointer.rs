//! The remote pointer: its shapes and where the server put it.

/// A decoded server pointer shape: BGRA32 with straight (not premultiplied) alpha,
/// `width * height * 4` bytes, rows tightly packed. Empty (0×0) if the shape couldn't
/// be decoded. The hotspot lies inside the image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointerImage<'a> {
    pub width: u32,
    pub height: u32,
    pub hotspot_x: u32,
    pub hotspot_y: u32,
    pub bgra: &'a [u8],
    /// What the server sent, for diagnosis (decoded or not).
    pub source: PointerSource,
}

/// A pointer shape as the server sent it: its size, colour depth and mask lengths.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PointerSource {
    pub width: u32,
    pub height: u32,
    pub xor_bpp: u32,
    pub xor_len: u32,
    pub and_len: u32,
}

/// Pointer changes from the server. Shapes are created once (`New`) and then shown by
/// id (`Set`) any number of times until `Free`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerUpdate<'a> {
    New { id: u64, image: PointerImage<'a> },
    Free { id: u64 },
    Set { id: u64 },
    Hidden,
    Default,
    /// The server moved the pointer (framebuffer pixels).
    Position { x: u32, y: u32 },
}
