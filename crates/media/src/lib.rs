//! Video decoding for rustytsc. For now one thing: H.264 to YUV 4:2:0 planes through
//! libavcodec (software), for the GPU graphics pipeline, which converts YUV to RGB in a
//! shader. Hardware decoding (VA-API, NVDEC) comes later behind the same API.

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code)]

mod sys {
    include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
}

/// libavcodec reads up to this many bytes past a packet's end (AV_INPUT_BUFFER_PADDING_SIZE).
const PADDING: usize = 64;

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
    frame: *mut sys::AVFrame,
    packet: *mut sys::AVPacket,
    /// The input copied with zeroed padding after it, as libavcodec requires.
    input: Vec<u8>,
}

// The decoder is used from one thread at a time (the graphics channel's).
unsafe impl Send for H264Decoder {}

impl H264Decoder {
    /// A software H.264 decoder. Errors say which step failed.
    pub fn new() -> Result<Self, String> {
        unsafe {
            let codec = sys::avcodec_find_decoder(sys::AVCodecID::AV_CODEC_ID_H264);
            if codec.is_null() {
                return Err("libavcodec has no H.264 decoder".into());
            }
            let ctx = sys::avcodec_alloc_context3(codec);
            if ctx.is_null() {
                return Err("avcodec_alloc_context3 failed".into());
            }
            // One frame out per frame in: RDP sends no B-frames, and the server waits for
            // each frame's acknowledgement.
            (*ctx).flags |= sys::AV_CODEC_FLAG_LOW_DELAY as i32;
            (*ctx).thread_count = 1;
            let mut d = Self { ctx, frame: sys::av_frame_alloc(), packet: sys::av_packet_alloc(), input: Vec::new() };
            if d.frame.is_null() || d.packet.is_null() {
                return Err("out of memory".into());
            }
            let rc = sys::avcodec_open2(d.ctx, codec, std::ptr::null_mut());
            if rc < 0 {
                return Err(format!("avcodec_open2: {}", error(rc)));
            }
            d.input.reserve(64 * 1024);
            Ok(d)
        }
    }

    /// Decode one access unit. `Ok(None)` if it produced no picture yet.
    pub fn decode(&mut self, data: &[u8]) -> Result<Option<Picture<'_>>, String> {
        if data.is_empty() || data.len() > i32::MAX as usize - PADDING {
            return Err("bad H.264 packet size".into());
        }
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
            if rc < 0 {
                // EAGAIN: needs more input; anything else is a decode error.
                return if rc == -11 { Ok(None) } else { Err(format!("avcodec_receive_frame: {}", error(rc))) };
            }
            let f = &*self.frame;
            use sys::AVPixelFormat as P;
            let fmt = f.format;
            if fmt != P::AV_PIX_FMT_YUV420P as i32 && fmt != P::AV_PIX_FMT_YUVJ420P as i32 {
                return Err(format!("unexpected pixel format {fmt}"));
            }
            if f.width <= 0 || f.height <= 0 || f.linesize[0] < f.width || f.linesize[1] < (f.width + 1) / 2 || f.linesize[2] < (f.width + 1) / 2 {
                return Err("bad picture layout".into());
            }
            let (w, h) = (f.width as usize, f.height as usize);
            let ch = h.div_ceil(2);
            let plane = |i: usize, rows: usize| std::slice::from_raw_parts(f.data[i], f.linesize[i] as usize * rows);
            Ok(Some(Picture {
                width: w as u32,
                height: h as u32,
                planes: [plane(0, h), plane(1, ch), plane(2, ch)],
                strides: [f.linesize[0] as u32, f.linesize[1] as u32, f.linesize[2] as u32],
            }))
        }
    }
}

impl Drop for H264Decoder {
    fn drop(&mut self) {
        unsafe {
            sys::av_packet_free(&mut self.packet);
            sys::av_frame_free(&mut self.frame);
            sys::avcodec_free_context(&mut self.ctx);
        }
    }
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
        let mut d = H264Decoder::new().expect("H.264 decoder");
        assert!(d.decode(&[]).is_err());
        // Not a valid stream: either an error or no picture, never a panic.
        let r = d.decode(&[0, 0, 0, 1, 0x65, 0xFF, 0x00, 0x12]);
        assert!(!matches!(r, Ok(Some(_))));
    }
}
