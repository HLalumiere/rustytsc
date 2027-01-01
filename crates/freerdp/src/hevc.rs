//! HEVC's names in the graphics pipeline and in FreeRDP's settings. FreeRDP's own headers have
//! them only from 3.34 on, and where it was built with HEVC, as ours is (`WITH_GFX_AZURE`; cfg
//! `freerdp_hevc`). A system's FreeRDP may be older or built without: then none is offered, and
//! none of it ever comes.

use crate::sys;

/// The versions of the graphics pipeline that Microsoft hasn't written down. The second is the
/// first with HEVC, the last the one with full colour in it.
pub const VERSION_111: u32 = 0x000B_0101;
pub const VERSION_112: u32 = 0x000B_0200;
pub const VERSION_115: u32 = 0x000B_0500;
/// Their places in `GfxCapsFilter`, counted as rdpgfx does (`GFX_CAPS_FROM_10`).
#[cfg(freerdp_hevc)]
const FILTER: u32 = 0b1111 << 11;

/// Flags of those: HEVC, and with full colour.
pub const ENABLE: u32 = 0x400;
pub const FULL_COLOUR: u32 = 0x2000;

/// Codecs of a surface command.
pub const HEVC420: u32 = 0x10;
pub const HEVC444: u32 = 0x12;

/// FreeRDP's flags for its own decoders of the two.
pub const DECODERS: u32 = 0x6000;

/// RDPGFX_HEVC_BITMAP_STREAM: what rdpgfx hands on with such a command.
#[repr(C)]
pub struct Stream {
    pub meta: sys::RDPGFX_H264_METABLOCK,
    pub nal_sizes_length: u32,
    pub nal_sizes: *mut u32,
    pub attributes: i16,
    pub length: u32,
    pub data: *mut u8,
}

/// Whether the settings want HEVC, and full colour in it.
///
/// # Safety
/// `settings` is valid.
pub unsafe fn wanted(settings: *const sys::rdpSettings) -> (bool, bool) {
    #[cfg(freerdp_hevc)]
    {
        use sys::FreeRDP_Settings_Keys_Bool as B;
        let on = |key| sys::freerdp_settings_get_bool(settings, key) != 0;
        (on(B::FreeRDP_GfxCodecHEVC), on(B::FreeRDP_GfxCodecHEVC444))
    }
    #[cfg(not(freerdp_hevc))]
    {
        let _ = settings;
        (false, false)
    }
}

/// Have the settings want it, or not, and full colour where it is wanted. False if FreeRDP refused.
///
/// # Safety
/// `settings` is valid.
pub unsafe fn want(settings: *mut sys::rdpSettings, on: bool, full: bool) -> bool {
    #[cfg(freerdp_hevc)]
    {
        use sys::FreeRDP_Settings_Keys_Bool as B;
        [(B::FreeRDP_GfxCodecHEVC, on), (B::FreeRDP_GfxCodecHEVC444, full)].into_iter().all(|(key, on)| sys::freerdp_settings_set_bool(settings, key, on.into()) != 0)
    }
    #[cfg(not(freerdp_hevc))]
    {
        let _ = (settings, on, full);
        true
    }
}

/// Have rdpgfx neither offer those versions nor take a server's word for one: it compares what a
/// server confirms with what its settings allow, and not with what was sent. Without HEVC in
/// FreeRDP there is nothing to refuse, and with other codecs in it other versions may have these
/// places.
///
/// # Safety
/// `settings` is valid.
pub unsafe fn refuse(settings: *mut sys::rdpSettings) {
    #[cfg(freerdp_hevc)]
    {
        use sys::FreeRDP_Settings_Keys_UInt32 as U;
        let filter = sys::freerdp_settings_get_uint32(settings, U::FreeRDP_GfxCapsFilter);
        sys::freerdp_settings_set_uint32(settings, U::FreeRDP_GfxCapsFilter, filter | FILTER);
    }
    #[cfg(not(freerdp_hevc))]
    let _ = settings;
}

#[cfg(all(test, freerdp_hevc))]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    /// Refused, rdpgfx leaves those versions out (and takes none of them from a server), and the
    /// others stay.
    #[test]
    fn what_is_refused_is_filtered() {
        let mut s = crate::Settings::new().unwrap();
        s.apply_client_defaults().unwrap();
        let p = s.as_ptr();
        // SAFETY: our own settings.
        unsafe {
            use sys::FreeRDP_Settings_Keys_UInt32 as U;
            assert_eq!(wanted(p), (false, true), "off unless it is asked for, and then with full colour");
            sys::freerdp_settings_set_uint32(p, U::FreeRDP_GfxCapsFilter, 0b100);
            refuse(p);
            // (rdpgfx counts 8.0, 8.1, 10.0, 10.1 to 10.7 with 10.6's two, and then these four.)
            assert_eq!(sys::freerdp_settings_get_uint32(p, U::FreeRDP_GfxCapsFilter), 0b0111_1000_0000_0100);
            assert!(want(p, true, false));
            assert_eq!(wanted(p), (true, false));
        }
    }

    /// What is written out here is what FreeRDP's headers say.
    #[test]
    fn the_names_are_freerdps() {
        use sys::{FreeRDP_CodecFlags as D, RDPGFX_CAPS_FLAG as F, RDPGFX_CAPVERSION as V, RDPGFX_CODECID as C};
        assert_eq!((VERSION_111, VERSION_112, VERSION_115), (V::RDPGFX_CAPVERSION_111, V::RDPGFX_CAPVERSION_112, V::RDPGFX_CAPVERSION_115));
        assert_eq!((ENABLE, FULL_COLOUR), (F::RDPGFX_CAPS_FLAG_HEVC_ENABLE, F::RDPGFX_CAPS_FLAG_HEVC_I444));
        assert_eq!((HEVC420, HEVC444), (C::RDPGFX_CODECID_HEVC420, C::RDPGFX_CODECID_HEVC444));
        assert_eq!(DECODERS, D::FREERDP_CODEC_HEVC_I420 | D::FREERDP_CODEC_HEVC_I444);
        type Theirs = sys::RDPGFX_HEVC_BITMAP_STREAM;
        assert_eq!((size_of::<Stream>(), offset_of!(Stream, length), offset_of!(Stream, data)), (size_of::<Theirs>(), offset_of!(Theirs, length), offset_of!(Theirs, data)));
        assert_eq!(offset_of!(Stream, meta), offset_of!(Theirs, meta));
    }
}
