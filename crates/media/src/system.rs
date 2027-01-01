//! The system's FFmpeg, whichever version of it is there, loaded when the program runs: for
//! the AppImage (feature `system-ffmpeg`), which has no H.264 of its own. It takes the place
//! of the bindings the other packages are built with, under the same names.
//!
//! Each version keeps its fields at other places; the few used here are in [`LAYOUTS`].
//! What is the same in all of them is written out below, and `scripts/ffmpeg-layouts.sh`,
//! which makes the table, checks that it is. FFmpeg promises that neither changes within a
//! version of its libraries.

use std::ffi::{c_char, c_int, c_void};
use std::sync::OnceLock;

use super::layouts::{Layout, LAYOUTS};

// Structures nothing is read of but through the table, or at all.
#[repr(C)]
pub struct AVCodecContext(u8);
#[repr(C)]
pub struct AVCodec(u8);
#[repr(C)]
pub struct AVDictionary(u8);
#[repr(C)]
pub struct AVHWFramesContext(u8);
#[repr(C)]
pub struct AVHWDeviceContext(u8);

// The beginnings that are the same in every version. (libavutil and libavcodec make them:
// ours is never the size of one.)
#[repr(C)]
pub struct AVFrame {
    pub data: [*mut u8; 8],
    pub linesize: [c_int; 8],
    pub extended_data: *mut *mut u8,
    pub width: c_int,
    pub height: c_int,
    pub nb_samples: c_int,
    pub format: c_int,
}

#[repr(C)]
pub struct AVPacket {
    pub buf: *mut AVBufferRef,
    pub pts: i64,
    pub dts: i64,
    pub data: *mut u8,
    pub size: c_int,
}

#[repr(C)]
pub struct AVBufferRef {
    pub buffer: *mut c_void,
    pub data: *mut u8,
    pub size: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AVDRMObjectDescriptor {
    pub fd: c_int,
    pub size: usize,
    pub format_modifier: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AVDRMPlaneDescriptor {
    pub object_index: c_int,
    pub offset: isize,
    pub pitch: isize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AVDRMLayerDescriptor {
    pub format: u32,
    pub nb_planes: c_int,
    pub planes: [AVDRMPlaneDescriptor; 4],
}

#[repr(C)]
pub struct AVDRMFrameDescriptor {
    pub nb_objects: c_int,
    pub objects: [AVDRMObjectDescriptor; 4],
    pub nb_layers: c_int,
    pub layers: [AVDRMLayerDescriptor; 4],
}

#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct AVPixelFormat(pub c_int);

impl AVPixelFormat {
    pub const AV_PIX_FMT_NONE: Self = Self(-1);
    pub const AV_PIX_FMT_YUV420P: Self = Self(0);
    pub const AV_PIX_FMT_YUV444P: Self = Self(5);
    pub const AV_PIX_FMT_YUVJ420P: Self = Self(12);
    pub const AV_PIX_FMT_YUVJ444P: Self = Self(14);
    pub const AV_PIX_FMT_NV12: Self = Self(23);
    pub const AV_PIX_FMT_VAAPI: Self = Self(44);
    pub const AV_PIX_FMT_CUDA: Self = Self(117);
}

#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct AVHWDeviceType(pub u32);

impl AVHWDeviceType {
    pub const AV_HWDEVICE_TYPE_CUDA: Self = Self(2);
    pub const AV_HWDEVICE_TYPE_VAAPI: Self = Self(3);
}

#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct AVCodecID(pub u32);

impl AVCodecID {
    pub const AV_CODEC_ID_H264: Self = Self(27);
    pub const AV_CODEC_ID_HEVC: Self = Self(173);
}

pub const AVColorSpace_AVCOL_SPC_BT709: u32 = 1;
pub const AVColorSpace_AVCOL_SPC_BT470BG: u32 = 5;
pub const AVColorSpace_AVCOL_SPC_SMPTE170M: u32 = 6;
pub const AVColorRange_AVCOL_RANGE_JPEG: u32 = 2;
pub const AV_CODEC_FLAG_LOW_DELAY: u32 = 1 << 19;
pub const AV_LOG_FATAL: u32 = 8;

/// `AV_PIX_FMT_DRM_PRIME`.
pub fn drm_prime() -> c_int {
    library().layout.pix_drm_prime
}

/// The type of `AVCodecContext::get_format`.
pub type GetFormat = Option<unsafe extern "C" fn(*mut AVCodecContext, *const AVPixelFormat) -> AVPixelFormat>;

/// Where fields are in a structure of the library's, by [`Layout`].
macro_rules! fields {
    ($module:ident, $of:ident: $($name:ident: $type:ty = $at:ident),* $(,)?) => {
        pub mod $module {
            use super::*;
            $(pub unsafe fn $name(p: *const $of) -> *mut $type {
                p.cast::<u8>().add(library().layout.$at).cast_mut().cast()
            })*
        }
    };
}

fields!(ctx, AVCodecContext:
    opaque: *mut c_void = ctx_opaque,
    flags: c_int = ctx_flags,
    width: c_int = ctx_width,
    height: c_int = ctx_height,
    coded_width: c_int = ctx_coded_width,
    coded_height: c_int = ctx_coded_height,
    get_format: GetFormat = ctx_get_format,
    thread_count: c_int = ctx_thread_count,
    hw_device_ctx: *mut AVBufferRef = ctx_hw_device_ctx,
    extra_hw_frames: c_int = ctx_extra_hw_frames,
    max_pixels: i64 = ctx_max_pixels,
);
fields!(frame, AVFrame:
    color_range: u32 = frame_color_range,
    colorspace: u32 = frame_colorspace,
    hw_frames_ctx: *mut AVBufferRef = frame_hw_frames_ctx,
);
fields!(frames, AVHWFramesContext:
    device_ctx: *mut AVHWDeviceContext = frames_device_ctx,
    sw_format: AVPixelFormat = frames_sw_format,
    width: c_int = frames_width,
    height: c_int = frames_height,
);
fields!(device, AVHWDeviceContext:
    hwctx: *mut c_void = device_hwctx,
);

/// The functions used: a pointer to each in [`Calls`], and one of its name that calls it.
macro_rules! calls {
    ($(fn $name:ident($($arg:ident: $type:ty),*) $(-> $ret:ty)?;)*) => {
        struct Calls {
            $($name: unsafe extern "C" fn($($type),*) $(-> $ret)?,)*
        }
        impl Calls {
            /// Safety: `l` is libavcodec, whose functions, and libavutil's, which it brings,
            /// have these signatures in every version of the table.
            unsafe fn of(l: &libloading::os::unix::Library) -> Result<Self, String> {
                Ok(Self { $($name: *l.get(concat!(stringify!($name), "\0").as_bytes()).map_err(|e| e.to_string())?,)* })
            }
        }
        $(pub unsafe fn $name($($arg: $type),*) $(-> $ret)? {
            (library().calls.$name)($($arg),*)
        })*
    };
}

calls! {
    fn avcodec_version() -> u32;
    fn avutil_version() -> u32;
    fn avcodec_find_decoder(id: AVCodecID) -> *const AVCodec;
    fn avcodec_alloc_context3(codec: *const AVCodec) -> *mut AVCodecContext;
    fn avcodec_open2(ctx: *mut AVCodecContext, codec: *const AVCodec, options: *mut *mut AVDictionary) -> c_int;
    fn avcodec_free_context(ctx: *mut *mut AVCodecContext);
    fn avcodec_send_packet(ctx: *mut AVCodecContext, packet: *const AVPacket) -> c_int;
    fn avcodec_receive_frame(ctx: *mut AVCodecContext, frame: *mut AVFrame) -> c_int;
    fn av_packet_alloc() -> *mut AVPacket;
    fn av_packet_free(packet: *mut *mut AVPacket);
    fn av_frame_alloc() -> *mut AVFrame;
    fn av_frame_clone(frame: *const AVFrame) -> *mut AVFrame;
    fn av_frame_free(frame: *mut *mut AVFrame);
    fn av_frame_unref(frame: *mut AVFrame);
    fn av_frame_get_plane_buffer(frame: *const AVFrame, plane: c_int) -> *mut AVBufferRef;
    fn av_strerror(error: c_int, text: *mut c_char, size: usize) -> c_int;
    fn av_buffer_ref(buffer: *const AVBufferRef) -> *mut AVBufferRef;
    fn av_buffer_unref(buffer: *mut *mut AVBufferRef);
    fn av_hwdevice_ctx_create(device: *mut *mut AVBufferRef, kind: AVHWDeviceType, name: *const c_char, options: *mut AVDictionary, flags: c_int) -> c_int;
    fn av_hwframe_transfer_data(to: *mut AVFrame, from: *const AVFrame, flags: c_int) -> c_int;
    fn av_hwframe_map(to: *mut AVFrame, from: *const AVFrame, flags: c_int) -> c_int;
    fn av_log_set_level(level: c_int);
}

struct Library {
    layout: &'static Layout,
    calls: Calls,
}

static LIBRARY: OnceLock<Result<Library, String>> = OnceLock::new();

/// Loads the library, once. Everything else here is only for after an `Ok` of this.
pub fn ready() -> Result<(), String> {
    LIBRARY.get_or_init(find).as_ref().map(|_| ()).map_err(Clone::clone)
}

fn library() -> &'static Library {
    match LIBRARY.get() {
        Some(Ok(l)) => l,
        _ => unreachable!("FFmpeg is used before ready() said it is there"),
    }
}

/// The newest of the versions we know that is there and works.
fn find() -> Result<Library, String> {
    let mut why = "FFmpeg isn't installed, or not in a version this rustytsc knows".to_string();
    for layout in &LAYOUTS {
        let name = format!("libavcodec.so.{}", layout.avcodec);
        match open(&name, layout) {
            Ok(Some(library)) => return Ok(library),
            Ok(None) => {}
            Err(e) => why = format!("the system's FFmpeg can't be used: {e}"),
        }
    }
    Err(why)
}

/// The library called `name`, of version `layout`; `None` if there is none.
fn open(name: &str, layout: &'static Layout) -> Result<Option<Library>, String> {
    use libloading::os::unix;
    // Its own functions before any of the same name that are here already: the AppImage's
    // FFmpeg for sound is in this process too, and its other libraries, older ones than the
    // system's perhaps. (They have names of their own, or the system's wouldn't be loaded
    // at all: scripts/appimage.sh.)
    let flags = unix::RTLD_NOW | unix::RTLD_LOCAL | libc::RTLD_DEEPBIND;
    // SAFETY: FFmpeg's initialisers, and those of the libraries it brings, set up only
    // themselves.
    let l = match unsafe { unix::Library::open(Some(name), flags) } {
        Ok(l) => l,
        Err(e) => {
            let e = e.to_string();
            return if e.starts_with(&format!("{name}: cannot open shared object file")) { Ok(None) } else { Err(e) };
        }
    };
    // SAFETY: see `Calls::of`; the library stays loaded for good (`forget`, below, at once:
    // unloading one that has made threads or registered handlers is no better).
    unsafe {
        let calls = Calls::of(&l);
        std::mem::forget(l);
        let calls = calls?;
        let is = ((calls.avcodec_version)() >> 16, (calls.avutil_version)() >> 16);
        if is != (layout.avcodec, layout.avutil) {
            return Err(format!("{name} says it is version {}, with libavutil {}", is.0, is.1));
        }
        let codec = (calls.avcodec_find_decoder)(AVCodecID::AV_CODEC_ID_H264);
        if codec.is_null() {
            return Err(format!("{name} has no H.264 decoder"));
        }
        // The fields are where the table says: a new context has these defaults there.
        let mut c = (calls.avcodec_alloc_context3)(codec);
        if c.is_null() {
            return Err("out of memory".into());
        }
        let at = |offset: usize| c.cast::<u8>().add(offset);
        let right = *at(layout.ctx_thread_count).cast::<c_int>() == 1
            && *at(layout.ctx_max_pixels).cast::<i64>() == i64::from(c_int::MAX)
            && *at(layout.ctx_extra_hw_frames).cast::<c_int>() == -1
            && (*at(layout.ctx_get_format).cast::<GetFormat>()).is_some()
            && (*at(layout.ctx_hw_device_ctx).cast::<*mut AVBufferRef>()).is_null()
            && (*at(layout.ctx_coded_width).cast::<c_int>(), *at(layout.ctx_coded_height).cast::<c_int>()) == (0, 0);
        (calls.avcodec_free_context)(&mut c);
        if !right {
            return Err(format!("{name} isn't laid out as FFmpeg's own"));
        }
        Ok(Some(Library { layout, calls }))
    }
}
