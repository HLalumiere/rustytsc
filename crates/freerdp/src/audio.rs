//! Our own rdpsnd playback device. FreeRDP's rdpsnd channel still negotiates formats,
//! decodes them (AAC, MP3, ...) into PCM and answers the server; the device it plays
//! through is ours, named `rustytsc`, and hands the PCM to the handler's
//! [`AudioOutput`] (the session's jitter buffer and player).
//!
//! FreeRDP finds devices by name through its add-in provider; [`install`] puts ours in
//! front of FreeRDP's static table (see [`crate::addins`]) and asks for `rdpsnd` with
//! `sys:rustytsc`.

use std::ffi::CStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::session::{guard, state};
use crate::sys;

/// The device name rdpsnd is asked for.
pub(crate) const DEVICE: &CStr = c"rustytsc";
const WAVE_FORMAT_PCM: u16 = 1;
const OK: u32 = 0;
const ERROR_INTERNAL_ERROR: u32 = 1359;

/// Where decoded remote audio goes (rdpsnd's thread).
pub trait AudioOutput: Send {
    /// Start (or restart) playback of 16-bit PCM at `rate` with `channels`.
    fn open(&mut self, rate: u32, channels: u16) -> bool;
    /// Queue interleaved samples; returns milliseconds until they are heard.
    fn play(&mut self, samples: &[i16]) -> u32;
    /// The server's volume, 0..=0xFFFF per side.
    fn set_volume(&mut self, left: u16, right: u16);
    /// The server stopped playing: its Close (noted ahead of the blocks before it, which
    /// may still come), or rdpsnd closing the device to open it again.
    fn close(&mut self);
}

/// The device as rdpsnd sees it: FreeRDP's struct first, so its pointer is ours.
#[repr(C)]
struct Device {
    base: sys::rdpsndDevicePlugin,
    output: Box<dyn AudioOutput>,
    /// The format playing (rate, channels), if open.
    open: Option<(u32, u16)>,
    volume: u32,
    /// The server format last asked about (rdpsnd asks right before opening for it), and
    /// the one last reported, to say once which the server sends.
    asked: Option<(u16, u32, u16, u32)>,
    told: Option<(u16, u32, u16, u32)>,
    /// The server's Close PDUs counted so far (FreeRDP's rdpsnd doesn't pass them on:
    /// see [`crate::sndclose`]), and the count the output was last told of.
    closes: Arc<AtomicU64>,
    closes_told: u64,
}

/// What rdpsnd's `latency` gets beyond the player's target, in milliseconds (issue #27).
/// rdpsnd uses it only when it opens the device (ours ignores it) and in its overrun
/// check, which drops a block once the server is more than twice a block plus the larger
/// of `latency` and 200 ms ahead of the client's clock since the stream began. That
/// clock (CLOCK_MONOTONIC_RAW) isn't corrected by NTP, so a server whose clock runs fast
/// gets there in continuous playback, though our player follows the server's clock and
/// caps what it holds itself. With the target plus 2 s (2150 ms for the default 150), a
/// block is dropped once the server is 2170 ms ahead rather than 220: a server 100 ppm
/// fast loses its first after about 6 hours of unbroken playback instead of 37 minutes
/// (0.3 % fast: 12 minutes instead of 73 seconds).
const OVERRUN_SLACK_MS: u32 = 2000;

/// Before the channels load (pre-connect): with playback on, have rdpsnd (static and
/// dynamic) play through our device with a `latency` of `target_ms` plus
/// [`OVERRUN_SLACK_MS`], unless the settings already name rdpsnd's arguments. Returns
/// false if FreeRDP refuses.
///
/// # Safety
/// `settings` must be the live settings of a context being connected.
pub(crate) unsafe fn install(settings: *mut sys::rdpSettings, target_ms: u32, quality: u16) -> bool {
    use sys::FreeRDP_Settings_Keys_Bool as B;
    if sys::freerdp_settings_get_bool(settings, B::FreeRDP_AudioPlayback) == 0 {
        return true;
    }
    crate::addins::register();
    let latency = std::ffi::CString::new(format!("latency:{}", target_ms.saturating_add(OVERRUN_SLACK_MS))).expect("no NUL");
    // rdpsnd tells the server this quality mode; left alone it says "high" whatever the
    // file asked for.
    let quality = std::ffi::CString::new(format!("quality:{}", quality.min(2))).expect("no NUL");
    let args = [c"rdpsnd".as_ptr(), c"sys:rustytsc".as_ptr(), latency.as_ptr(), quality.as_ptr()];
    // Each adds only if no rdpsnd entry exists yet (so a user's own arguments win).
    sys::freerdp_client_add_static_channel(settings, args.len(), args.as_ptr()) != 0
        && sys::freerdp_client_add_dynamic_channel(settings, args.len(), args.as_ptr()) != 0
}

/// rdpsnd loads the device: make one around the handler's output and register it.
pub(crate) unsafe extern "C" fn device_entry(ep: sys::PFREERDP_RDPSND_DEVICE_ENTRY_POINTS) -> u32 {
    guard(ERROR_INTERNAL_ERROR, || {
        let Some(ep) = ep.as_ref() else { return ERROR_INTERNAL_ERROR };
        let (Some(register), false) = (ep.pRegisterRdpsndDevice, ep.rdpsnd.is_null()) else { return ERROR_INTERNAL_ERROR };
        let ctx = sys::freerdp_rdpsnd_get_context(ep.rdpsnd);
        if ctx.is_null() {
            return ERROR_INTERNAL_ERROR;
        }
        let Some(output) = state(ctx).handler().audio_output() else { return ERROR_INTERNAL_ERROR };
        let mut base: sys::rdpsndDevicePlugin = std::mem::zeroed();
        base.FormatSupported = Some(format_supported);
        base.Open = Some(open);
        base.GetVolume = Some(get_volume);
        base.SetVolume = Some(set_volume);
        base.PlayEx = Some(play_ex);
        base.Close = Some(close);
        base.Free = Some(free);
        let closes = state(ctx).sound_close.closes();
        let closes_told = closes.load(Ordering::Acquire);
        let dev = Box::into_raw(Box::new(Device { base, output, open: None, volume: u32::MAX, asked: None, told: None, closes, closes_told }));
        // rdpsnd owns it from here and calls Free.
        register(ep.rdpsnd, dev.cast());
        OK
    })
}

unsafe fn device<'a>(d: *mut sys::rdpsndDevicePlugin) -> Option<&'a mut Device> {
    (d as *mut Device).as_mut()
}

/// 16-bit PCM plays as is; anything else FreeRDP decodes to 16-bit PCM for us.
fn is_pcm16(f: &sys::AUDIO_FORMAT) -> bool {
    f.wFormatTag == WAVE_FORMAT_PCM && f.wBitsPerSample == 16 && (1..=8).contains(&f.nChannels) && (1..=384_000).contains(&f.nSamplesPerSec)
}

unsafe extern "C" fn format_supported(d: *mut sys::rdpsndDevicePlugin, f: *const sys::AUDIO_FORMAT) -> sys::BOOL {
    guard(0, || {
        let Some(f) = f.as_ref() else { return 0 };
        if let Some(dev) = device(d) {
            dev.asked = Some((f.wFormatTag, f.nSamplesPerSec, f.nChannels, f.nAvgBytesPerSec));
        }
        is_pcm16(f) as sys::BOOL
    })
}

/// Open for `f`'s rate and channels (PCM after decoding), unless already open for them.
unsafe fn ensure_open(dev: &mut Device, f: &sys::AUDIO_FORMAT) -> bool {
    let want = (f.nSamplesPerSec, f.nChannels);
    if dev.open == Some(want) {
        return true;
    }
    if want.0 == 0 || want.1 == 0 || want.1 > 8 {
        return false;
    }
    let ok = dev.output.open(want.0, want.1);
    dev.open = ok.then_some(want);
    // A Close before this opening ended what played before it.
    dev.closes_told = dev.closes.load(Ordering::Acquire);
    if ok && dev.volume != u32::MAX {
        dev.output.set_volume(dev.volume as u16, (dev.volume >> 16) as u16);
    }
    ok
}

unsafe extern "C" fn open(d: *mut sys::rdpsndDevicePlugin, f: *const sys::AUDIO_FORMAT, _latency: u32) -> sys::BOOL {
    guard(0, || match (device(d), f.as_ref()) {
        (Some(dev), Some(f)) => {
            if dev.asked != dev.told {
                if let Some((tag, rate, ch, bytes)) = dev.asked {
                    let name = std::ffi::CStr::from_ptr(sys::audio_format_get_tag_string(tag)).to_string_lossy();
                    eprintln!("audio: the server sends {name}, {rate} Hz, {ch} channel(s), {} kbit/s", bytes * 8 / 1000);
                }
                dev.told = dev.asked;
            }
            ensure_open(dev, f) as sys::BOOL
        }
        _ => 0,
    })
}

/// Tell the output of a Close noted since it was last told (before the block that comes
/// with this call: the end must be known when the buffer refills after running dry).
fn tell_closes(dev: &mut Device) {
    let closes = dev.closes.load(Ordering::Acquire);
    if closes != dev.closes_told {
        dev.closes_told = closes;
        if dev.open.is_some() {
            dev.output.close();
        }
    }
}

unsafe extern "C" fn play_ex(d: *mut sys::rdpsndDevicePlugin, f: *const sys::AUDIO_FORMAT, data: *const u8, size: usize) -> u32 {
    guard(0, || {
        let (Some(dev), Some(f)) = (device(d), f.as_ref()) else { return 0 };
        tell_closes(dev);
        if data.is_null() || size < 2 || !ensure_open(dev, f) {
            return 0;
        }
        // 16-bit little-endian samples; copied out, since FreeRDP's buffer needn't be
        // aligned for i16.
        let bytes = std::slice::from_raw_parts(data, size);
        let samples: Vec<i16> = bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        dev.output.play(&samples)
    })
}

unsafe extern "C" fn get_volume(d: *mut sys::rdpsndDevicePlugin) -> u32 {
    device(d).map_or(u32::MAX, |dev| dev.volume)
}

unsafe extern "C" fn set_volume(d: *mut sys::rdpsndDevicePlugin, value: u32) -> sys::BOOL {
    guard(0, || {
        let Some(dev) = device(d) else { return 0 };
        dev.volume = value;
        if dev.open.is_some() {
            dev.output.set_volume(value as u16, (value >> 16) as u16);
        }
        1
    })
}

unsafe extern "C" fn close(d: *mut sys::rdpsndDevicePlugin) {
    guard((), || {
        if let Some(dev) = device(d) {
            dev.output.close();
            dev.open = None;
        }
    })
}

unsafe extern "C" fn free(d: *mut sys::rdpsndDevicePlugin) {
    guard((), || {
        if !d.is_null() {
            drop(Box::from_raw(d as *mut Device));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_struct_starts_with_freerdps() {
        assert_eq!(std::mem::offset_of!(Device, base), 0);
    }

    #[test]
    fn the_channel_asks_for_the_files_sound_quality() {
        fn args(a: *const sys::ADDIN_ARGV) -> Vec<String> {
            assert!(!a.is_null());
            let a = unsafe { &*a };
            (0..a.argc as usize).map(|i| unsafe { std::ffi::CStr::from_ptr(*a.argv.add(i)) }.to_string_lossy().into_owned()).collect()
        }
        let s = crate::Settings::new().unwrap();
        let p = s.as_ptr();
        unsafe {
            assert_ne!(sys::freerdp_settings_set_bool(p, sys::FreeRDP_Settings_Keys_Bool::FreeRDP_AudioPlayback, 1), 0);
            assert!(install(p, 150, 0));
            let want = ["rdpsnd", "sys:rustytsc", "latency:2150", "quality:0"];
            assert_eq!(args(sys::freerdp_static_channel_collection_find(p, c"rdpsnd".as_ptr())), want);
            assert_eq!(args(sys::freerdp_dynamic_channel_collection_find(p, c"rdpsnd".as_ptr())), want);
        }
    }

    /// What an output was told, in order.
    #[derive(Clone, Default)]
    struct Told(Arc<std::sync::Mutex<Vec<String>>>);

    impl AudioOutput for Told {
        fn open(&mut self, rate: u32, channels: u16) -> bool {
            self.0.lock().unwrap().push(format!("open {rate} {channels}"));
            true
        }
        fn play(&mut self, samples: &[i16]) -> u32 {
            self.0.lock().unwrap().push(format!("play {}", samples.len()));
            0
        }
        fn set_volume(&mut self, _: u16, _: u16) {}
        fn close(&mut self) {
            self.0.lock().unwrap().push("close".into());
        }
    }

    /// Issue #26: a Close noted on the channel reaches the output before the next block,
    /// once, and only while it is open; one from before an opening doesn't.
    #[test]
    fn a_noted_close_reaches_the_output_before_the_next_block() {
        let told = Told::default();
        let closes = Arc::new(AtomicU64::new(3));
        let mut dev = Box::new(Device {
            base: unsafe { std::mem::zeroed() },
            output: Box::new(told.clone()),
            open: None,
            volume: u32::MAX,
            asked: None,
            told: None,
            closes: closes.clone(),
            closes_told: 3,
        });
        let d = (&mut *dev as *mut Device).cast::<sys::rdpsndDevicePlugin>();
        let mut f: sys::AUDIO_FORMAT = unsafe { std::mem::zeroed() };
        f.wFormatTag = WAVE_FORMAT_PCM;
        f.wBitsPerSample = 16;
        f.nChannels = 2;
        f.nSamplesPerSec = 48_000;
        let block = [0u8; 16];
        let play = || unsafe { play_ex(d, &f, block.as_ptr(), block.len()) };
        closes.fetch_add(1, Ordering::AcqRel); // before the first opening: nothing to end
        play();
        play();
        closes.fetch_add(1, Ordering::AcqRel);
        play();
        play();
        assert_eq!(*told.0.lock().unwrap(), ["open 48000 2", "play 8", "play 8", "close", "play 8", "play 8"]);
    }

    #[test]
    fn only_16_bit_pcm_plays_undecoded() {
        let mut f: sys::AUDIO_FORMAT = unsafe { std::mem::zeroed() };
        f.wFormatTag = WAVE_FORMAT_PCM;
        f.wBitsPerSample = 16;
        f.nChannels = 2;
        f.nSamplesPerSec = 48_000;
        assert!(is_pcm16(&f));
        f.wBitsPerSample = 8;
        assert!(!is_pcm16(&f));
        f.wBitsPerSample = 16;
        f.wFormatTag = 0x1610; // AAC: FreeRDP decodes it first
        assert!(!is_pcm16(&f));
    }
}
