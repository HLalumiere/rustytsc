//! PulseAudio output through libpulse-simple: a blocking stream, written from the
//! player's thread. PulseAudio itself is the sound server on WSLg; on PipeWire desktops
//! `pipewire-pulse` serves the same API.

use std::ffi::{c_char, c_int, c_void, CStr};

#[repr(C)]
struct SampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

#[repr(C)]
struct BufferAttr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}

#[allow(non_camel_case_types)]
type pa_simple = c_void;

const PA_STREAM_PLAYBACK: c_int = 1;
const PA_SAMPLE_S16LE: c_int = 3;
/// "Server default" for a buffer attribute.
const DEFAULT: u32 = u32::MAX;

#[link(name = "pulse-simple")]
#[link(name = "pulse")]
extern "C" {
    fn pa_simple_new(
        server: *const c_char,
        name: *const c_char,
        dir: c_int,
        dev: *const c_char,
        stream_name: *const c_char,
        ss: *const SampleSpec,
        map: *const c_void,
        attr: *const BufferAttr,
        error: *mut c_int,
    ) -> *mut pa_simple;
    fn pa_simple_free(s: *mut pa_simple);
    fn pa_simple_write(s: *mut pa_simple, data: *const c_void, bytes: usize, error: *mut c_int) -> c_int;
    fn pa_simple_get_latency(s: *mut pa_simple, error: *mut c_int) -> u64;
    fn pa_strerror(error: c_int) -> *const c_char;
}

fn message(error: c_int) -> String {
    unsafe {
        let p = pa_strerror(error);
        if p.is_null() {
            format!("error {error}")
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

/// One playback stream.
pub struct Stream {
    s: *mut pa_simple,
}

// libpulse-simple objects may be used from any one thread at a time; ours is owned by
// the player thread once opened.
unsafe impl Send for Stream {}

impl Stream {
    /// Open a 16-bit stream with `latency_ms` of server-side buffer (PulseAudio's own
    /// buffer is kept small: the jitter buffer in front of it does the smoothing).
    pub fn open(rate: u32, channels: u16, latency_ms: u32) -> Result<Self, String> {
        let channels = u8::try_from(channels).map_err(|_| "too many channels".to_string())?;
        let spec = SampleSpec { format: PA_SAMPLE_S16LE, rate, channels };
        let bytes_per_ms = rate as u64 * u64::from(channels) * 2 / 1000;
        let attr = BufferAttr {
            maxlength: DEFAULT,
            tlength: (bytes_per_ms * u64::from(latency_ms)) as u32,
            prebuf: DEFAULT,
            minreq: DEFAULT,
            fragsize: DEFAULT,
        };
        let mut err = 0;
        let s = unsafe {
            pa_simple_new(
                std::ptr::null(),
                c"rustytsc".as_ptr(),
                PA_STREAM_PLAYBACK,
                std::ptr::null(),
                c"Remote audio".as_ptr(),
                &spec,
                std::ptr::null(),
                &attr,
                &mut err,
            )
        };
        if s.is_null() {
            return Err(format!("PulseAudio: {}", message(err)));
        }
        Ok(Self { s })
    }

    /// Write interleaved samples; blocks while PulseAudio's buffer is full.
    pub fn write(&mut self, samples: &[i16]) -> Result<(), String> {
        let mut err = 0;
        let rc = unsafe { pa_simple_write(self.s, samples.as_ptr().cast(), std::mem::size_of_val(samples), &mut err) };
        if rc < 0 {
            Err(format!("PulseAudio: {}", message(err)))
        } else {
            Ok(())
        }
    }

    /// How long a sample written now takes to be heard, in microseconds.
    pub fn latency_us(&mut self) -> u64 {
        let mut err = 0;
        unsafe { pa_simple_get_latency(self.s, &mut err) }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { pa_simple_free(self.s) };
    }
}
