//! Video decoding for rustytsc: H.264 to YUV 4:2:0 planes through libavcodec, for the
//! GPU graphics pipeline (which converts YUV to RGB in a shader).
//!
//! Decoding uses the GPU when it can: NVDEC through CUDA (NVIDIA, including WSLg), then
//! VA-API (Intel, AMD), then software. A hardware picture is copied back as NV12 and its
//! interleaved chroma split, so every backend hands out the same three planes.
//! `RUSTYTSC_DECODER=software|cuda|vaapi` picks one (default: the first that works). A
//! decoder whose hardware fails mid-stream switches to software for good.

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code)]

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Once;

mod sys {
    include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
}

use sys::AVPixelFormat as P;

/// libavcodec reads up to this many bytes past a packet's end (AV_INPUT_BUFFER_PADDING_SIZE).
const PADDING: usize = 64;

/// Where decoding happens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Software,
    /// NVDEC through CUDA.
    Cuda,
    Vaapi,
}

impl Backend {
    /// For the statistics overlay.
    pub fn name(self) -> &'static str {
        match self {
            Backend::Software => "software (libavcodec)",
            Backend::Cuda => "GPU (NVDEC/CUDA)",
            Backend::Vaapi => "GPU (VA-API)",
        }
    }

    fn device(self) -> Option<(sys::AVHWDeviceType, P)> {
        match self {
            Backend::Software => None,
            Backend::Cuda => Some((sys::AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA, P::AV_PIX_FMT_CUDA)),
            Backend::Vaapi => Some((sys::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI, P::AV_PIX_FMT_VAAPI)),
        }
    }
}

/// The backend of the latest decoded picture (0: none yet), for the overlay.
static ACTIVE: AtomicU8 = AtomicU8::new(0);

/// The backend that decoded the latest picture, if any.
pub fn active_backend() -> Option<Backend> {
    match ACTIVE.load(Ordering::Relaxed) {
        1 => Some(Backend::Software),
        2 => Some(Backend::Cuda),
        3 => Some(Backend::Vaapi),
        _ => None,
    }
}

/// One decoded picture: 4:2:0 planes Y, U, V. U and V are half size, rounded up. Valid
/// until the next [`H264Decoder::decode`].
pub struct Picture<'a> {
    pub width: u32,
    pub height: u32,
    pub planes: [&'a [u8]; 3],
    pub strides: [u32; 3],
}

/// An H.264 decoder. One per stream (per GFX surface).
pub struct H264Decoder {
    ctx: *mut sys::AVCodecContext,
    /// The hardware device, when one is used.
    device: *mut sys::AVBufferRef,
    frame: *mut sys::AVFrame,
    /// A hardware picture copied back to memory.
    sw: *mut sys::AVFrame,
    packet: *mut sys::AVPacket,
    backend: Backend,
    /// The input copied with zeroed padding after it, as libavcodec requires.
    input: Vec<u8>,
    /// NV12 chroma split into U and V.
    u: Vec<u8>,
    v: Vec<u8>,
}

// The decoder is used from one thread at a time (the graphics channel's).
unsafe impl Send for H264Decoder {}

/// The backends to try, in order (`RUSTYTSC_DECODER` narrows it to one).
fn preference() -> Vec<Backend> {
    match std::env::var("RUSTYTSC_DECODER").as_deref() {
        Ok("software") => vec![Backend::Software],
        Ok("cuda") => vec![Backend::Cuda, Backend::Software],
        Ok("vaapi") => vec![Backend::Vaapi, Backend::Software],
        _ => vec![Backend::Cuda, Backend::Vaapi, Backend::Software],
    }
}

/// Let libavcodec pick the hardware format when it offers it, else its software one.
unsafe extern "C" fn get_format(ctx: *mut sys::AVCodecContext, fmts: *const P) -> P {
    let want = (*ctx).opaque as usize as i32;
    let mut last = P::AV_PIX_FMT_NONE;
    let mut p = fmts;
    while !p.is_null() && *p != P::AV_PIX_FMT_NONE {
        if *p as i32 == want {
            return *p;
        }
        last = *p;
        p = p.add(1);
    }
    last
}

impl H264Decoder {
    /// A decoder on the first backend that opens (see the module docs).
    pub fn new() -> Result<Self, String> {
        static QUIET: Once = Once::new();
        // Probing a missing backend (no libcuda, no VA driver) is expected, not an error.
        QUIET.call_once(|| unsafe { sys::av_log_set_level(sys::AV_LOG_FATAL as i32) });
        let mut why = String::new();
        for b in preference() {
            match Self::open(b) {
                Ok(d) => return Ok(d),
                Err(e) => why = e,
            }
        }
        Err(why)
    }

    /// A decoder on `backend`. Errors say which step failed.
    pub fn open(backend: Backend) -> Result<Self, String> {
        unsafe {
            let codec = sys::avcodec_find_decoder(sys::AVCodecID::AV_CODEC_ID_H264);
            if codec.is_null() {
                return Err("libavcodec has no H.264 decoder".into());
            }
            let ctx = sys::avcodec_alloc_context3(codec);
            if ctx.is_null() {
                return Err("avcodec_alloc_context3 failed".into());
            }
            let mut d = Self {
                ctx,
                device: std::ptr::null_mut(),
                frame: sys::av_frame_alloc(),
                sw: sys::av_frame_alloc(),
                packet: sys::av_packet_alloc(),
                backend,
                input: Vec::with_capacity(64 * 1024),
                u: Vec::new(),
                v: Vec::new(),
            };
            if d.frame.is_null() || d.sw.is_null() || d.packet.is_null() {
                return Err("out of memory".into());
            }
            // One frame out per frame in: RDP sends no B-frames, and the server waits for
            // each frame's acknowledgement.
            (*ctx).flags |= sys::AV_CODEC_FLAG_LOW_DELAY as i32;
            (*ctx).thread_count = 1;
            if let Some((kind, fmt)) = backend.device() {
                let rc = sys::av_hwdevice_ctx_create(&mut d.device, kind, std::ptr::null(), std::ptr::null_mut(), 0);
                if rc < 0 {
                    return Err(format!("{}: no device ({})", backend.name(), error(rc)));
                }
                (*ctx).hw_device_ctx = sys::av_buffer_ref(d.device);
                (*ctx).opaque = fmt as i32 as usize as *mut std::ffi::c_void;
                (*ctx).get_format = Some(get_format);
            }
            let rc = sys::avcodec_open2(d.ctx, codec, std::ptr::null_mut());
            if rc < 0 {
                return Err(format!("avcodec_open2: {}", error(rc)));
            }
            Ok(d)
        }
    }

    /// Where this decoder works.
    pub fn backend(&self) -> Backend {
        self.backend
    }

    /// Decode one access unit. `Ok(None)` if it produced no picture yet. If hardware
    /// decoding fails, the decoder becomes a software one and tries the unit again.
    pub fn decode(&mut self, data: &[u8]) -> Result<Option<Picture<'_>>, String> {
        if data.is_empty() || data.len() > i32::MAX as usize - PADDING {
            return Err("bad H.264 packet size".into());
        }
        let got = match self.receive(data) {
            Err(e) if self.backend != Backend::Software => {
                eprintln!("H.264 on the {} failed ({e}); decoding in software", self.backend.name());
                *self = Self::open(Backend::Software)?;
                self.receive(data)?
            }
            r => r?,
        };
        if !got {
            return Ok(None);
        }
        ACTIVE.store(
            match self.backend {
                Backend::Software => 1,
                Backend::Cuda => 2,
                Backend::Vaapi => 3,
            },
            Ordering::Relaxed,
        );
        unsafe { self.picture().map(Some) }
    }

    /// Send `data` and take a picture into `frame` (or `sw` for a hardware picture).
    /// True if a picture came out.
    fn receive(&mut self, data: &[u8]) -> Result<bool, String> {
        self.input.clear();
        self.input.extend_from_slice(data);
        self.input.resize(data.len() + PADDING, 0);
        unsafe {
            (*self.packet).data = self.input.as_mut_ptr();
            (*self.packet).size = data.len() as i32;
            let rc = sys::avcodec_send_packet(self.ctx, self.packet);
            (*self.packet).data = std::ptr::null_mut();
            (*self.packet).size = 0;
            if rc < 0 {
                return Err(format!("avcodec_send_packet: {}", error(rc)));
            }
            sys::av_frame_unref(self.frame);
            let rc = sys::avcodec_receive_frame(self.ctx, self.frame);
            if rc == -11 {
                return Ok(false); // EAGAIN: needs more input
            }
            if rc < 0 {
                return Err(format!("avcodec_receive_frame: {}", error(rc)));
            }
            if let Some((_, fmt)) = self.backend.device() {
                if (*self.frame).format == fmt as i32 {
                    sys::av_frame_unref(self.sw);
                    let rc = sys::av_hwframe_transfer_data(self.sw, self.frame, 0);
                    if rc < 0 {
                        return Err(format!("av_hwframe_transfer_data: {}", error(rc)));
                    }
                } else {
                    // libavcodec fell back to software for this stream.
                    sys::av_frame_unref(self.sw);
                }
            }
            Ok(true)
        }
    }

    /// The decoded picture as three planes (NV12 chroma split into U and V).
    unsafe fn picture(&mut self) -> Result<Picture<'_>, String> {
        let hw = !self.sw.is_null() && !(*self.sw).data[0].is_null();
        let f = if hw { &*self.sw } else { &*self.frame };
        if f.width <= 0 || f.height <= 0 || f.linesize[0] < f.width {
            return Err("bad picture layout".into());
        }
        let (w, h) = (f.width as usize, f.height as usize);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let plane = |i: usize, rows: usize| std::slice::from_raw_parts(f.data[i], f.linesize[i] as usize * rows);
        let fmt = f.format;
        if fmt == P::AV_PIX_FMT_YUV420P as i32 || fmt == P::AV_PIX_FMT_YUVJ420P as i32 {
            if f.linesize[1] < cw as i32 || f.linesize[2] < cw as i32 {
                return Err("bad picture layout".into());
            }
            return Ok(Picture {
                width: w as u32,
                height: h as u32,
                planes: [plane(0, h), plane(1, ch), plane(2, ch)],
                strides: [f.linesize[0] as u32, f.linesize[1] as u32, f.linesize[2] as u32],
            });
        }
        if fmt != P::AV_PIX_FMT_NV12 as i32 || f.linesize[1] < (2 * cw) as i32 {
            return Err(format!("unexpected pixel format {fmt}"));
        }
        // NV12: split the interleaved chroma. The planes get half the luma stride (as
        // libavcodec's own 4:2:0 planes do), not just half the width: AVC444v2's combine
        // reads chroma at an offset of a quarter of the (stride-capped) aligned width.
        let uv = plane(1, ch);
        let stride = f.linesize[1] as usize;
        let cs = cw.max((f.linesize[0] as usize).div_ceil(2)) + 16;
        // Plus a little: the combine may read a byte past the last row.
        self.u.resize(cs * ch + 16, 0);
        self.v.resize(cs * ch + 16, 0);
        split_nv12(uv, stride, cw, ch, &mut self.u, &mut self.v, cs);
        Ok(Picture {
            width: w as u32,
            height: h as u32,
            planes: [plane(0, h), &self.u, &self.v],
            strides: [f.linesize[0] as u32, cs as u32, cs as u32],
        })
    }
}

impl Drop for H264Decoder {
    fn drop(&mut self) {
        unsafe {
            sys::av_packet_free(&mut self.packet);
            sys::av_frame_free(&mut self.frame);
            sys::av_frame_free(&mut self.sw);
            sys::avcodec_free_context(&mut self.ctx);
            if !self.device.is_null() {
                sys::av_buffer_unref(&mut self.device);
            }
        }
    }
}

/// Split NV12's interleaved chroma (`ch` rows of `cw` U,V pairs, `stride` apart) into
/// separate U and V planes (rows `cs` apart). This runs twice per AVC444 frame: the
/// byte-indexed loop it replaced was about 7% of the decode thread's time during
/// fullscreen video. On x86-64, SSE2 (always present) splits 16 pairs at a time.
fn split_nv12(uv: &[u8], stride: usize, cw: usize, ch: usize, u: &mut [u8], v: &mut [u8], cs: usize) {
    for y in 0..ch {
        let row = &uv[y * stride..y * stride + 2 * cw];
        let (us, vs) = (&mut u[y * cs..y * cs + cw], &mut v[y * cs..y * cs + cw]);
        #[cfg(target_arch = "x86_64")]
        let done = split_row_sse2(row, us, vs);
        #[cfg(not(target_arch = "x86_64"))]
        let done = 0;
        for ((pair, a), b) in row[2 * done..].chunks_exact(2).zip(us[done..].iter_mut()).zip(vs[done..].iter_mut()) {
            *a = pair[0];
            *b = pair[1];
        }
    }
}

/// Split whole blocks of 16 U,V pairs of `row` into `u` and `v`; returns the pairs done.
#[cfg(target_arch = "x86_64")]
fn split_row_sse2(row: &[u8], u: &mut [u8], v: &mut [u8]) -> usize {
    use std::arch::x86_64::*;
    let blocks = (row.len() / 32).min(u.len() / 16).min(v.len() / 16);
    // Safety: SSE2 is part of x86-64. Every load reads row[32·i .. 32·i + 32] and every
    // store writes u or v[16·i .. 16·i + 16], inside the slices for i < blocks.
    unsafe {
        let low = _mm_set1_epi16(0x00FF);
        for i in 0..blocks {
            let a = _mm_loadu_si128(row.as_ptr().add(32 * i).cast());
            let b = _mm_loadu_si128(row.as_ptr().add(32 * i + 16).cast());
            // Each 16-bit lane is one pair: U in the low byte, V in the high byte.
            let us = _mm_packus_epi16(_mm_and_si128(a, low), _mm_and_si128(b, low));
            let vs = _mm_packus_epi16(_mm_srli_epi16(a, 8), _mm_srli_epi16(b, 8));
            _mm_storeu_si128(u.as_mut_ptr().add(16 * i).cast(), us);
            _mm_storeu_si128(v.as_mut_ptr().add(16 * i).cast(), vs);
        }
    }
    blocks * 16
}

/// libavcodec's message for error `rc`.
fn error(rc: i32) -> String {
    let mut buf = [0 as std::ffi::c_char; 128];
    unsafe {
        sys::av_strerror(rc, buf.as_mut_ptr(), buf.len());
        std::ffi::CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoder_opens_and_rejects_garbage() {
        let mut d = H264Decoder::open(Backend::Software).expect("H.264 decoder");
        assert!(d.decode(&[]).is_err());
        // Not a valid stream: either an error or no picture, never a panic.
        let r = d.decode(&[0, 0, 0, 1, 0x65, 0xFF, 0x00, 0x12]);
        assert!(!matches!(r, Ok(Some(_))));
    }

    /// The byte-indexed split this replaced, kept as the reference.
    fn split_reference(uv: &[u8], stride: usize, cw: usize, ch: usize, u: &mut [u8], v: &mut [u8], cs: usize) {
        for y in 0..ch {
            let row = &uv[y * stride..y * stride + 2 * cw];
            for (x, pair) in row.chunks_exact(2).enumerate() {
                u[y * cs + x] = pair[0];
                v[y * cs + x] = pair[1];
            }
        }
    }

    #[test]
    fn nv12_split_matches_the_reference() {
        // Odd sizes, padding in both strides.
        let (cw, ch, stride, cs) = (37, 5, 80, 41);
        let uv: Vec<u8> = (0..stride * ch).map(|i| (i * 7 + 3) as u8).collect();
        let (mut u1, mut v1) = (vec![0xAA; cs * ch], vec![0xAA; cs * ch]);
        let (mut u2, mut v2) = (u1.clone(), v1.clone());
        split_nv12(&uv, stride, cw, ch, &mut u1, &mut v1, cs);
        split_reference(&uv, stride, cw, ch, &mut u2, &mut v2, cs);
        assert_eq!((u1, v1), (u2, v2));
    }

    /// `cargo test --release -p media split_speed -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn split_speed() {
        let (cw, ch) = (800, 450); // a 1600×900 picture
        let (stride, cs) = (2 * cw + 64, cw + 48);
        let uv = vec![7u8; stride * ch];
        let (mut u, mut v) = (vec![0; cs * ch], vec![0; cs * ch]);
        let time = |f: &mut dyn FnMut()| {
            let t = std::time::Instant::now();
            for _ in 0..500 {
                f();
            }
            t.elapsed().as_secs_f64() * 1e3 / 500.0
        };
        let new = time(&mut || { split_nv12(std::hint::black_box(&uv), stride, cw, ch, &mut u, &mut v, cs); std::hint::black_box((&u, &v)); });
        let old = time(&mut || { split_reference(std::hint::black_box(&uv), stride, cw, ch, &mut u, &mut v, cs); std::hint::black_box((&u, &v)); });
        println!("split of a 1600x900 picture: {new:.3} ms (was {old:.3} ms)");
    }

    #[test]
    fn automatic_choice_always_opens() {
        // Some backend always works: software at worst.
        assert!(H264Decoder::new().is_ok());
    }
}
