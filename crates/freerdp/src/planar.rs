//! Planar decoders sized to the pictures they get, not to the desktop.
//!
//! FreeRDP gives each planar decoder scratch for a whole desktop, 18 bytes a pixel, and a
//! session has two (classic bitmaps and the graphics pipeline): 130 MB at 2560×1440. The
//! server sends planar pictures as tiles, so [`Fit`] keeps a decoder at the largest
//! picture it has had to take and grows it on demand. Callers decode at (0, 0) of a
//! destination that starts at the picture (FreeRDP's scratch is addressed by the
//! destination position).

use std::sync::{OnceLock, PoisonError};

use crate::session::{guard, state};
use crate::sys;

/// Growth step, so slightly larger pictures don't each reallocate.
const STEP: u32 = 64;
/// Largest picture side (the graphics pipeline's largest surface side), and most pixels
/// the decoder is sized for (18 bytes each).
const MAX_SIDE: u32 = 32768;
const MAX_PIXELS: u64 = 8192 * 8192;

/// The size a planar decoder was last given by us.
#[derive(Default)]
pub(crate) struct Fit {
    /// The decoder sized (FreeRDP makes a new one, desktop-sized, on each connection).
    planar: usize,
    width: u32,
    height: u32,
}

impl Fit {
    /// Free `planar`'s scratch; [`Fit::fit`] grows it back on use.
    ///
    /// # Safety
    /// `planar` must be null or a live planar decoder nothing else is using.
    pub(crate) unsafe fn shrink(&mut self, planar: *mut sys::BITMAP_PLANAR_CONTEXT) {
        if !planar.is_null() && sys::freerdp_bitmap_planar_context_reset(planar, 0, 0) != 0 {
            *self = Self { planar: planar as usize, width: 0, height: 0 };
        }
    }

    /// Forget the size: FreeRDP is about to size the decoder anew (to the desktop, after a
    /// desktop resize), so the next [`Fit::fit`] cuts it down again.
    pub(crate) fn forget(&mut self) {
        *self = Self::default();
    }

    /// Make `planar` able to decode a `width`×`height` picture at (0, 0). False if it
    /// can't (no memory, or past [`MAX_SIDE`] or [`MAX_PIXELS`]).
    ///
    /// # Safety
    /// As for [`Fit::shrink`].
    pub(crate) unsafe fn fit(&mut self, planar: *mut sys::BITMAP_PLANAR_CONTEXT, width: u32, height: u32) -> bool {
        if planar.is_null() || width > MAX_SIDE || height > MAX_SIDE {
            return false;
        }
        let known = self.planar == planar as usize;
        if known && width <= self.width && height <= self.height {
            return true;
        }
        // One we haven't sized yet (desktop-sized by FreeRDP) is cut down to the picture.
        let (w, h) = if known { (width.max(self.width), height.max(self.height)) } else { (width, height) };
        let (Some(w), Some(h)) = (w.checked_next_multiple_of(STEP), h.checked_next_multiple_of(STEP)) else {
            return false;
        };
        if u64::from(w) * u64::from(h) > MAX_PIXELS {
            return false;
        }
        if sys::freerdp_bitmap_planar_context_reset(planar, w, h) == 0 {
            *self = Self::default();
            return false;
        }
        *self = Self { planar: planar as usize, width: w, height: h };
        if !known {
            trim(); // the desktop-sized scratch just freed
        }
        true
    }
}

/// Give memory freed in bulk back to the system. FreeRDP's desktop-sized buffers come
/// and go before [`Fit::shrink`] and on each graphics reset; once glibc has seen blocks
/// that size freed, it keeps later ones of that size in its heap, held after they are
/// freed too (56 MB measured at 2560×1440). Cheap enough for rare events.
pub(crate) fn trim() {
    #[cfg(target_env = "gnu")]
    {
        extern "C" {
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        // SAFETY: glibc's own, safe from any thread.
        unsafe {
            malloc_trim(0);
        }
    }
}

/// GDI's bitmap decoder, which [`decompress`] calls after sizing the planar decoder.
static GDI_DECOMPRESS: OnceLock<sys::pBitmap_Decompress> = OnceLock::new();

/// Put [`decompress`] in front of GDI's bitmap decoder and free the classic planar
/// decoder's desktop-sized scratch. Call after `gdi_init`, on each post-connect.
///
/// # Safety
/// `ctx` must be the live, connected context, on the session thread.
pub(crate) unsafe fn hook_bitmaps(ctx: *mut sys::rdpContext) {
    let g = (*ctx).graphics;
    if g.is_null() || (*g).Bitmap_Prototype.is_null() {
        return;
    }
    let proto = &mut *(*g).Bitmap_Prototype;
    let ours = decompress as *const () as usize;
    if proto.Decompress.map(|f| f as usize) != Some(ours) {
        let gdi = *GDI_DECOMPRESS.get_or_init(|| proto.Decompress);
        // Only in front of the decoder we know (GDI's is the same on every connection).
        if gdi.map(|f| f as usize) != proto.Decompress.map(|f| f as usize) {
            return;
        }
        proto.Decompress = Some(decompress);
    }
    let codecs = (*ctx).codecs;
    if !codecs.is_null() {
        state(ctx).planar.lock().unwrap_or_else(PoisonError::into_inner).shrink((*codecs).planar);
        trim();
    }
}

/// A classic bitmap: size the planar decoder for it if planar is what GDI will use
/// (compressed 32-bit, not RemoteFX or NSCodec), then decode it with GDI. One larger
/// than the desktop is refused, as FreeRDP's desktop-sized decoder did.
unsafe extern "C" fn decompress(
    ctx: *mut sys::rdpContext,
    bitmap: *mut sys::rdpBitmap,
    data: *const u8,
    width: u32,
    height: u32,
    bpp: u32,
    length: u32,
    compressed: sys::BOOL,
    codec_id: u32,
) -> sys::BOOL {
    guard(0, || {
        use sys::FreeRDP_Settings_Keys_UInt32 as U;
        use sys::RDP_CODEC_ID as Id;
        let other = [Id::RDP_CODEC_ID_REMOTEFX, Id::RDP_CODEC_ID_IMAGE_REMOTEFX, Id::RDP_CODEC_ID_NSCODEC];
        if compressed != 0 && bpp == 32 && !other.contains(&codec_id) && !ctx.is_null() && !(*ctx).codecs.is_null() {
            let s = (*ctx).settings;
            let desktop = (sys::freerdp_settings_get_uint32(s, U::FreeRDP_DesktopWidth), sys::freerdp_settings_get_uint32(s, U::FreeRDP_DesktopHeight));
            if !within(width, height, desktop) {
                return 0;
            }
            let mut fit = state(ctx).planar.lock().unwrap_or_else(PoisonError::into_inner);
            if !fit.fit((*(*ctx).codecs).planar, width, height) {
                return 0;
            }
        }
        match GDI_DECOMPRESS.get().copied().flatten() {
            Some(gdi) => gdi(ctx, bitmap, data, width, height, bpp, length, compressed, codec_id),
            None => 0,
        }
    })
}

/// True if a `width`×`height` picture fits a decoder FreeRDP sized to `desktop` (which
/// it rounds up to 4).
fn within(width: u32, height: u32, desktop: (u32, u32)) -> bool {
    let round = |v: u32| v.checked_next_multiple_of(4).unwrap_or(u32::MAX);
    width <= round(desktop.0) && height <= round(desktop.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_past_the_desktop_are_refused() {
        assert!(within(64, 64, (1366, 768)));
        assert!(within(1368, 768, (1366, 768)));
        assert!(!within(1369, 64, (1366, 768)));
        assert!(!within(64, 769, (1366, 768)));
        assert!(!within(16384, 16384, (2560, 1440)));
    }

    /// A real decoder: grows by steps, never shrinks on smaller pictures, refuses sizes
    /// past u32, and takes over a decoder it didn't size.
    #[test]
    fn fits_by_steps() {
        unsafe {
            let p = sys::freerdp_bitmap_planar_context_new(0, 2560, 1440);
            assert!(!p.is_null());
            let mut f = Fit::default();
            assert!(f.fit(p, 10, 70));
            assert_eq!((f.width, f.height), (64, 128));
            assert!(f.fit(p, 64, 20));
            assert_eq!((f.width, f.height), (64, 128));
            assert!(f.fit(p, 65, 20));
            assert_eq!((f.width, f.height), (128, 128));
            assert!(!f.fit(p, u32::MAX, 1));
            assert!(!f.fit(p, MAX_SIDE + 1, 1));
            assert!(!f.fit(p, 1, 40000));
            assert!(!f.fit(p, 9000, 9000), "too many pixels");
            assert_eq!((f.width, f.height), (128, 128));
            f.shrink(p);
            assert_eq!((f.width, f.height), (0, 0));
            let mut g = Fit { planar: 1, width: 4096, height: 4096 };
            assert!(g.fit(p, 1, 1));
            assert_eq!((g.width, g.height), (64, 64));
            sys::freerdp_bitmap_planar_context_free(p);
        }
    }

    /// A picture decoded at (0, 0) of a destination moved to it comes out whole, deep in
    /// a desktop-sized destination, with a decoder only as big as the picture (raw and RLE).
    #[test]
    fn decodes_into_a_moved_destination() {
        extern "C" {
            #[link_name = "free"]
            fn libc_free(p: *mut std::ffi::c_void);
        }
        const BGRA32: u32 = crate::session::PIXEL_FORMAT_BGRA32;
        let (w, h) = (37u32, 21u32);
        let picture: Vec<u8> = (0..w * h).flat_map(|i| [(i * 7) as u8, (i * 13) as u8, (i / 5) as u8, 0xFF]).collect();
        for flags in [0, sys::PLANAR_FORMAT_HEADER_RLE | sys::PLANAR_FORMAT_HEADER_NA] {
            unsafe {
                let enc = sys::freerdp_bitmap_planar_context_new(flags, w, h);
                let mut size = 0u32;
                let data = sys::freerdp_bitmap_compress_planar(enc, picture.as_ptr(), BGRA32, w, h, w * 4, std::ptr::null_mut(), &mut size);
                assert!(!data.is_null());
                let dec = sys::freerdp_bitmap_planar_context_new(0, 2560, 1440);
                let mut fit = Fit::default();
                assert!(fit.fit(dec, w, h));
                let (stride, x, y) = (2560 * 4usize, 2500usize, 1400usize);
                let mut dst = vec![0u8; stride * 1440];
                let at = dst.as_mut_ptr().add(y * stride + x * 4);
                let ok = sys::freerdp_bitmap_decompress_planar(dec, data, size, w, h, at, BGRA32, stride as u32, 0, 0, w, h, 0);
                assert!(ok != 0, "flags {flags:#x}");
                // The encoder writes classic bitmaps' bottom-up rows; the graphics
                // pipeline decodes without flipping (as here), so they come out reversed.
                for row in 0..h as usize {
                    let got = &dst[(y + row) * stride + x * 4..][..w as usize * 4];
                    let want = &picture[(h as usize - 1 - row) * w as usize * 4..][..w as usize * 4];
                    assert_eq!(got, want, "flags {flags:#x} row {row}");
                }
                // Nothing written outside the picture.
                let inside = |i: usize| (y..y + h as usize).contains(&(i / stride)) && (x * 4..(x + w as usize) * 4).contains(&(i % stride));
                assert!(dst.iter().enumerate().all(|(i, &b)| b == 0 || inside(i)), "flags {flags:#x}");
                libc_free(data.cast());
                sys::freerdp_bitmap_planar_context_free(enc);
                sys::freerdp_bitmap_planar_context_free(dec);
            }
        }
    }
}
