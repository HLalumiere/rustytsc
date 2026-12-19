//! Server pointer (cursor) shapes: FreeRDP's rdpPointer callbacks decode each shape to
//! BGRA and hand it to [`Handler::pointer`](crate::Handler::pointer) by id.
//!
//! **Thread:** these run on the session thread (pointer updates arrive with ordinary
//! updates), and `Free` also runs while the context is being freed.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::handler::{PointerImage, PointerUpdate};
use crate::session::{guard, state, PIXEL_FORMAT_BGRA32};
use crate::sys;

/// Largest shape decoded, per side. MS-RDPBCGR allows 384×384 for large pointers.
const MAX_SIDE: u32 = 384;

/// FreeRDP allocates `size` bytes per pointer and copies the prototype into them, so
/// the id lives right after the C struct.
#[repr(C)]
struct RsPointer {
    base: sys::rdpPointer,
    id: u64,
}

/// Ids are unique per process, so a handler can keep them across reconnects.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Install the pointer callbacks. Call after `gdi_init` (which supplies the palette).
///
/// # Safety
/// `ctx` must be a live context whose state is set, on the session thread.
pub(crate) unsafe fn register(ctx: *mut sys::rdpContext) {
    let mut proto: sys::rdpPointer = std::mem::zeroed();
    proto.size = std::mem::size_of::<RsPointer>();
    proto.New = Some(pointer_new);
    proto.Free = Some(pointer_free);
    proto.Set = Some(pointer_set);
    proto.SetNull = Some(pointer_set_null);
    proto.SetDefault = Some(pointer_set_default);
    proto.SetPosition = Some(pointer_set_position);
    sys::graphics_register_pointer((*ctx).graphics, &proto);
}

/// A new shape from the server: give it an id and pass the decoded image on.
unsafe extern "C" fn pointer_new(ctx: *mut sys::rdpContext, pointer: *mut sys::rdpPointer) -> sys::BOOL {
    guard(0, || {
        let p = &mut *(pointer as *mut RsPointer);
        p.id = next_id();
        let b = &p.base;
        let slice = |d: *const u8, n: u32| if d.is_null() || n == 0 { &[][..] } else { std::slice::from_raw_parts(d, n as usize) };
        let shape = Shape {
            width: b.width,
            height: b.height,
            hotspot: (b.xPos, b.yPos),
            xor_bpp: b.xorBpp,
            xor: slice(b.xorMaskData, b.lengthXorMask),
            and: slice(b.andMaskData, b.lengthAndMask),
        };
        new_shape(ctx, p.id, &shape);
        1
    })
}

/// A new id for a shape. Ids are unique per process.
pub(crate) fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// A pointer shape as Windows sends it (MS-RDPBCGR's TS_POINTERATTRIBUTE, on the main
/// channel or the mouse cursor channel): XOR and AND masks, rows padded to 2 bytes.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Shape<'a> {
    pub width: u32,
    pub height: u32,
    pub hotspot: (u32, u32),
    pub xor_bpp: u32,
    pub xor: &'a [u8],
    pub and: &'a [u8],
}

/// Decode `shape` to BGRA and pass it on as shape `id`. Shapes that are empty, too large
/// or fail to decode are passed with an empty image (the handler shows nothing for them)
/// rather than failing the session.
///
/// # Safety
/// `ctx` must be a live context whose state is set.
pub(crate) unsafe fn new_shape(ctx: *mut sys::rdpContext, id: u64, shape: &Shape<'_>) {
    let (w, h) = (shape.width, shape.height);
    let mut bgra = Vec::new();
    if w > 0 && h > 0 && w <= MAX_SIDE && h <= MAX_SIDE && !(*ctx).gdi.is_null() {
        bgra = vec![0u8; (w * h * 4) as usize];
        let ok = sys::freerdp_image_copy_from_pointer_data(
            bgra.as_mut_ptr(),
            PIXEL_FORMAT_BGRA32,
            w * 4,
            0,
            0,
            w,
            h,
            if shape.xor.is_empty() { std::ptr::null() } else { shape.xor.as_ptr() },
            shape.xor.len() as u32,
            if shape.and.is_empty() { std::ptr::null() } else { shape.and.as_ptr() },
            shape.and.len() as u32,
            shape.xor_bpp,
            &(*(*ctx).gdi).palette,
        );
        if ok == 0 {
            bgra.clear();
        } else if !shape.and.is_empty() {
            solid_inverted(&mut bgra, w, h, shape.and, shape.xor_bpp != 1);
        }
    }
    let (width, height) = if bgra.is_empty() { (0, 0) } else { (w, h) };
    let image = PointerImage {
        width,
        height,
        hotspot_x: shape.hotspot.0.min(width.saturating_sub(1)),
        hotspot_y: shape.hotspot.1.min(height.saturating_sub(1)),
        bgra: &bgra,
        source: crate::PointerSource { width: w, height: h, xor_bpp: shape.xor_bpp, xor_len: shape.xor.len() as u32, and_len: shape.and.len() as u32 },
    };
    state(ctx).handler().pointer(PointerUpdate::New { id, image });
}

/// FreeRDP dropped a shape (cache eviction or shutdown).
unsafe extern "C" fn pointer_free(ctx: *mut sys::rdpContext, pointer: *mut sys::rdpPointer) {
    guard((), || {
        let id = (*(pointer as *mut RsPointer)).id;
        if id != 0 {
            state(ctx).handler().pointer(PointerUpdate::Free { id });
        }
    })
}

/// Show a shape created earlier.
unsafe extern "C" fn pointer_set(ctx: *mut sys::rdpContext, pointer: *mut sys::rdpPointer) -> sys::BOOL {
    guard(0, || {
        let id = (*(pointer as *mut RsPointer)).id;
        state(ctx).handler().pointer(PointerUpdate::Set { id });
        1
    })
}

/// Hide the pointer.
unsafe extern "C" fn pointer_set_null(ctx: *mut sys::rdpContext) -> sys::BOOL {
    guard(0, || {
        state(ctx).handler().pointer(PointerUpdate::Hidden);
        1
    })
}

/// Back to the system's default arrow.
unsafe extern "C" fn pointer_set_default(ctx: *mut sys::rdpContext) -> sys::BOOL {
    guard(0, || {
        state(ctx).handler().pointer(PointerUpdate::Default);
        1
    })
}

/// The server moved the pointer (framebuffer pixels).
unsafe extern "C" fn pointer_set_position(ctx: *mut sys::rdpContext, x: u32, y: u32) -> sys::BOOL {
    guard(0, || {
        state(ctx).handler().pointer(PointerUpdate::Position { x, y });
        1
    })
}

/// Windows draws "inverted" pointer pixels (AND bit set, XOR white) as the inverse of
/// what is under them; classic text cursors (an I-beam) are made only of them. FreeRDP
/// can't, and decodes each as black or white by position: a 1-pixel caret becomes a
/// dotted line that fades to grey when scaled. Wayland can't invert either, so draw them
/// solid black with a 1-pixel white outline (as desktop text cursors are), visible on
/// any background. `and` is the AND mask, 1 bit per pixel, rows padded to 2 bytes and
/// bottom-up when `flip` (as FreeRDP reads it). Shapes without such pixels are kept.
fn solid_inverted(bgra: &mut [u8], w: u32, h: u32, and: &[u8], flip: bool) {
    let (w, h) = (w as usize, h as usize);
    let step = w.div_ceil(8).next_multiple_of(2);
    if step * h > and.len() || bgra.len() != w * h * 4 {
        return;
    }
    let and_bit = |x: usize, y: usize| {
        let row = if flip { h - 1 - y } else { y };
        and[row * step + x / 8] & (0x80 >> (x % 8)) != 0
    };
    // Inverted: AND set and FreeRDP's opaque black or white in its pattern.
    let inverted: Vec<bool> = (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            let px = &bgra[i * 4..i * 4 + 4];
            let fill = if (x + y) & 1 == 1 { 0 } else { 255 };
            and_bit(x, y) && px == [fill, fill, fill, 255]
        })
        .collect();
    if !inverted.contains(&true) {
        return;
    }
    let near = |x: usize, y: usize| {
        (y.saturating_sub(1)..=(y + 1).min(h - 1)).any(|ny| (x.saturating_sub(1)..=(x + 1).min(w - 1)).any(|nx| inverted[ny * w + nx]))
    };
    for i in 0..w * h {
        let (x, y) = (i % w, i / w);
        let px = &mut bgra[i * 4..i * 4 + 4];
        if inverted[i] {
            px.copy_from_slice(&[0, 0, 0, 255]);
        } else if px[3] == 0 && near(x, y) {
            px.copy_from_slice(&[255, 255, 255, 255]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::solid_inverted;

    /// A shape from characters (`.` transparent, `#` black, `o` white), and back.
    fn shape(rows: &[&str]) -> Vec<u8> {
        rows.iter()
            .flat_map(|r| r.chars())
            .flat_map(|c| match c {
                '#' => [0, 0, 0, 255],
                'o' => [255, 255, 255, 255],
                _ => [0, 0, 0, 0],
            })
            .collect()
    }

    fn chars(bgra: &[u8], w: usize) -> Vec<String> {
        bgra.chunks(w * 4)
            .map(|r| {
                r.chunks(4)
                    .map(|p| match p {
                        [0, 0, 0, 255] => '#',
                        [255, 255, 255, 255] => 'o',
                        [_, _, _, 0] => '.',
                        _ => '?',
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn inverted_pixels_become_black_with_a_white_outline() {
        // A 1-pixel stem at x = 2 of a 5×4 shape, as FreeRDP decodes it (white where
        // x + y is even). AND mask rows: 2 bytes each, top-down (1 bpp: no flip).
        let mut bgra = shape(&["..o..", "..#..", "..o..", "....."]);
        let and = [0x20, 0, 0x20, 0, 0x20, 0, 0, 0];
        solid_inverted(&mut bgra, 5, 4, &and, false);
        assert_eq!(chars(&bgra, 5), [".o#o.", ".o#o.", ".o#o.", ".ooo."]);
        // Bottom-up rows (24 and 32 bpp): the same stem.
        let mut bgra = shape(&["..o..", "..#..", "..o..", "....."]);
        let and = [0, 0, 0x20, 0, 0x20, 0, 0x20, 0];
        solid_inverted(&mut bgra, 5, 4, &and, true);
        assert_eq!(chars(&bgra, 5), [".o#o.", ".o#o.", ".o#o.", ".ooo."]);
    }

    #[test]
    fn ordinary_shapes_are_kept() {
        // Black and white without the AND bit: real colours, left alone.
        let rows = ["#o#..", "o#o..", ".....", "....."];
        let mut bgra = shape(&rows);
        solid_inverted(&mut bgra, 5, 4, &[0; 8], false);
        assert_eq!(chars(&bgra, 5), rows);
        // A mask too short: nothing done.
        let mut bgra = shape(&["..o..", "..#..", "..o..", "....."]);
        solid_inverted(&mut bgra, 5, 4, &[0x20, 0], false);
        assert_eq!(chars(&bgra, 5), ["..o..", "..#..", "..o..", "....."]);
    }
}
