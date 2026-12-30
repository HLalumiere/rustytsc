//! PulseAudio through libpulse-simple: a blocking stream out, written from the player's
//! thread, and one in, read from the recorder's. PulseAudio itself is the sound server on WSLg; on PipeWire desktops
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

/// `pa_channel_map`: where each channel is heard.
#[repr(C)]
struct ChannelMap {
    channels: u8,
    map: [c_int; 32],
}

/// The map for a stream of `channels`, or none for one or two, which PulseAudio's default
/// puts right. Its default for more is AIFF's order, not the one Windows sends, and it
/// has none for seven or eight, so the stream wouldn't open.
fn channel_map(channels: u8) -> Option<ChannelMap> {
    let speakers = crate::speakers(channels.into());
    if speakers.len() < 3 {
        return None;
    }
    let mut map = [0; 32];
    for (to, s) in map.iter_mut().zip(speakers) {
        *to = s.pulse;
    }
    Some(ChannelMap { channels, map })
}

#[allow(non_camel_case_types)]
type pa_simple = c_void;

const PA_STREAM_PLAYBACK: c_int = 1;
const PA_STREAM_RECORD: c_int = 2;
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
        map: *const ChannelMap,
        attr: *const BufferAttr,
        error: *mut c_int,
    ) -> *mut pa_simple;
    fn pa_simple_free(s: *mut pa_simple);
    fn pa_simple_write(s: *mut pa_simple, data: *const c_void, bytes: usize, error: *mut c_int) -> c_int;
    fn pa_simple_read(s: *mut pa_simple, data: *mut c_void, bytes: usize, error: *mut c_int) -> c_int;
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
        let map = channel_map(channels);
        let mut err = 0;
        let s = unsafe {
            pa_simple_new(
                std::ptr::null(),
                c"rustytsc".as_ptr(),
                PA_STREAM_PLAYBACK,
                std::ptr::null(),
                c"Remote audio".as_ptr(),
                &spec,
                map.as_ref().map_or(std::ptr::null(), |m| m),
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

    /// How long a sample written now takes to be heard, in milliseconds. `None` if
    /// PulseAudio doesn't say (its connection broke).
    pub fn latency_ms(&mut self) -> Option<u32> {
        let mut err = 0;
        latency_ms(unsafe { pa_simple_get_latency(self.s, &mut err) })
    }
}

/// `pa_simple_get_latency`'s microseconds as milliseconds; all bits set is its failure.
fn latency_ms(us: u64) -> Option<u32> {
    if us == u64::MAX {
        return None;
    }
    Some(u32::try_from(us / 1000).unwrap_or(u32::MAX))
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { pa_simple_free(self.s) };
    }
}

/// One stream from the default microphone.
pub struct Source {
    s: *mut pa_simple,
}

impl Source {
    /// Open a 16-bit stream that comes in pieces of `piece_ms`. For one or two channels.
    pub fn open(rate: u32, channels: u16, piece_ms: u32) -> Result<Self, String> {
        let channels = u8::try_from(channels).map_err(|_| "too many channels".to_string())?;
        let spec = SampleSpec { format: PA_SAMPLE_S16LE, rate, channels };
        let fragsize = u64::from(rate) * u64::from(piece_ms) / 1000 * u64::from(channels) * 2;
        let attr = BufferAttr { maxlength: DEFAULT, tlength: DEFAULT, prebuf: DEFAULT, minreq: DEFAULT, fragsize: fragsize as u32 };
        let mut err = 0;
        // SAFETY: strings and structures that outlive the call; null means the defaults.
        let s = unsafe {
            pa_simple_new(std::ptr::null(), c"rustytsc".as_ptr(), PA_STREAM_RECORD, std::ptr::null(), c"Microphone for the remote computer".as_ptr(), &spec, std::ptr::null(), &attr, &mut err)
        };
        if s.is_null() {
            return Err(format!("PulseAudio: {}", message(err)));
        }
        Ok(Self { s })
    }

    /// Fill `samples`; blocks until as many were recorded.
    pub fn read(&mut self, samples: &mut [i16]) -> Result<(), String> {
        let mut err = 0;
        // SAFETY: our stream, and room for as many bytes as are asked for.
        let rc = unsafe { pa_simple_read(self.s, samples.as_mut_ptr().cast(), std::mem::size_of_val(samples), &mut err) };
        if rc < 0 {
            Err(format!("PulseAudio: {}", message(err)))
        } else {
            Ok(())
        }
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        // SAFETY: opened by `open`, freed once.
        unsafe { pa_simple_free(self.s) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_latency_query_is_no_delay() {
        assert_eq!(latency_ms(u64::MAX), None);
        assert_eq!((latency_ms(0), latency_ms(41_999)), (Some(0), Some(41)));
    }

    #[test]
    fn more_than_two_channels_have_their_places() {
        assert!(channel_map(1).is_none() && channel_map(2).is_none());
        for channels in 3..=8 {
            assert_eq!(channel_map(channels).unwrap().channels, channels);
        }
        // FRONT_LEFT, FRONT_RIGHT, FRONT_CENTER, LFE, REAR_LEFT, REAR_RIGHT, SIDE_LEFT,
        // SIDE_RIGHT (pulse/channelmap.h).
        assert_eq!(channel_map(8).unwrap().map[..9], [1, 2, 3, 7, 5, 6, 10, 11, 0]);
        assert_eq!(std::mem::size_of::<ChannelMap>(), 132);
    }
}
