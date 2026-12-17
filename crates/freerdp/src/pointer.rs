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

/// A new shape from the server: give it an id and pass the decoded image on. Shapes
/// that are empty, too large or fail to decode are passed with an empty image (the
/// handler shows nothing for them) rather than failing the session.
unsafe extern "C" fn pointer_new(ctx: *mut sys::rdpContext, pointer: *mut sys::rdpPointer) -> sys::BOOL {
    guard(0, || {
        let p = &mut *(pointer as *mut RsPointer);
        p.id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let b = &p.base;
        let (w, h) = (b.width, b.height);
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
                b.xorMaskData,
                b.lengthXorMask,
                b.andMaskData,
                b.lengthAndMask,
                b.xorBpp,
                &(*(*ctx).gdi).palette,
            );
            if ok == 0 {
                bgra.clear();
            }
        }
        let (width, height) = if bgra.is_empty() { (0, 0) } else { (w, h) };
        let image = PointerImage {
            width,
            height,
            hotspot_x: b.xPos.min(width.saturating_sub(1)),
            hotspot_y: b.yPos.min(height.saturating_sub(1)),
            bgra: &bgra,
            source: crate::PointerSource { width: w, height: h, xor_bpp: b.xorBpp, xor_len: b.lengthXorMask, and_len: b.lengthAndMask },
        };
        state(ctx).handler().pointer(PointerUpdate::New { id: p.id, image });
        1
    })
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
