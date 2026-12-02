//! Remote audio playback for rustytsc: a [`Player`] takes the session's decoded PCM
//! blocks into a jitter buffer ([`buffer`]) and plays them through PulseAudio from a
//! thread of its own, steady whatever the network does. See docs/PLAN.md, "Audio
//! playback".

pub mod buffer;
mod pulse;

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub use buffer::{Buffer, Config};

/// Default jitter buffer target, in milliseconds.
pub const DEFAULT_TARGET_MS: u32 = 150;
/// PulseAudio's own buffer behind the jitter buffer, in milliseconds.
const DEVICE_MS: u32 = 40;
/// Samples handed to PulseAudio per write, in milliseconds.
const CHUNK_MS: u32 = 10;
/// Silence, in jitter buffer lengths, after which the sound device is released.
const IDLE_BUFFERS: u32 = 4;
/// Never release it after less silence than this, in milliseconds.
const MIN_IDLE_MS: u32 = 250;
/// After a reopen, the device delay measured before the release is reported until the
/// new stream's reaches it, or for this long at most, in milliseconds.
const HOLD_MS: u64 = 250;

/// The device delay to report: `measured`, unless a delay `held` from before a release
/// is larger and the new stream is younger than [`HOLD_MS`]. Clears `held` once it no
/// longer applies.
fn device_delay(measured: u32, held: &mut Option<(u32, Instant)>, now: Instant) -> u32 {
    match *held {
        Some((ms, reopened)) if measured < ms && now < reopened + Duration::from_millis(HOLD_MS) => ms,
        _ => {
            *held = None;
            measured
        }
    }
}

/// How long nothing has to play before the player releases its PulseAudio stream: a few
/// jitter buffer lengths. A sound server with nothing to play can then suspend its sink,
/// which is what resets WSLg's growing delay to Windows (its PulseAudio suspends an idle
/// sink after 5 s). The stream reopens as soon as audio arrives; the buffer primes then
/// anyway, so nothing is lost.
pub fn idle_after_ms(target_ms: u32) -> u32 {
    target_ms.saturating_mul(IDLE_BUFFERS).max(MIN_IDLE_MS)
}

/// With `RUSTYTSC_DEBUG=audio`, say when the sound device is released and reopened.
fn debug(msg: impl FnOnce() -> String) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var("RUSTYTSC_DEBUG").is_ok_and(|v| v.split(',').any(|p| p == "audio"))) {
        eprintln!("{}", msg());
    }
}

/// What playback is doing, for the statistics overlay. Shared with the player.
#[derive(Debug, Default)]
pub struct Stats {
    /// A stream is open.
    pub open: AtomicBool,
    /// Nothing has played for a while: the sound device is released until audio comes.
    pub idle: AtomicBool,
    pub rate: AtomicU32,
    pub channels: AtomicU32,
    pub target_ms: AtomicU32,
    /// Jitter buffer fill.
    pub fill_ms: AtomicU32,
    /// PulseAudio's latency behind it.
    pub device_ms: AtomicU32,
    /// Rate correction in parts per million.
    pub drift_ppm: AtomicI32,
    pub underruns: AtomicU64,
    pub overflows: AtomicU64,
}

struct Shared {
    buffer: Mutex<Buffer>,
    stop: AtomicBool,
    /// Server volume, 0..=0xFFFF per channel (left, right).
    volume: AtomicU32,
    stats: Arc<Stats>,
}

/// One open playback stream. Dropping it stops playback.
pub struct Player {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Player {
    /// Open a stream for `cfg` and start playing (silence until the buffer primes).
    pub fn open(cfg: Config, stats: Arc<Stats>) -> Result<Self, String> {
        if cfg.rate == 0 || cfg.channels == 0 || cfg.rate > 384_000 || cfg.channels > 8 {
            return Err(format!("unsupported audio format: {} Hz, {} channels", cfg.rate, cfg.channels));
        }
        let stream = pulse::Stream::open(cfg.rate, cfg.channels, DEVICE_MS)?;
        stats.rate.store(cfg.rate, Ordering::Relaxed);
        stats.channels.store(u32::from(cfg.channels), Ordering::Relaxed);
        stats.target_ms.store(cfg.target_ms, Ordering::Relaxed);
        stats.open.store(true, Ordering::Relaxed);
        stats.idle.store(false, Ordering::Relaxed);
        let shared = Arc::new(Shared {
            buffer: Mutex::new(Buffer::new(cfg)),
            stop: AtomicBool::new(false),
            volume: AtomicU32::new(u32::MAX),
            stats,
        });
        let s = shared.clone();
        let thread = std::thread::Builder::new()
            .name("audio".into())
            .spawn(move || {
                let frames = (cfg.rate * CHUNK_MS / 1000).max(1) as usize;
                let mut chunk = vec![0i16; frames * usize::from(cfg.channels)];
                let mut stream = Some(stream);
                let idle_ms = idle_after_ms(cfg.target_ms);
                let mut silent_ms = 0u32;
                let mut retry_at: Option<Instant> = None;
                // The device delay before a release, and when the stream reopened: a fresh
                // stream measures low until it fills, and the server times video by it.
                let mut held: Option<(u32, Instant)> = None;
                while !s.stop.load(Ordering::Acquire) {
                    // Nothing queued and nothing playing: silence.
                    let quiet = {
                        let b = s.buffer.lock().unwrap_or_else(PoisonError::into_inner);
                        !b.is_playing() && b.frames() == 0
                    };
                    silent_ms = if quiet { silent_ms.saturating_add(CHUNK_MS) } else { 0 };
                    if stream.is_some() && silent_ms >= idle_ms {
                        stream = None;
                        s.stats.idle.store(true, Ordering::Relaxed);
                        debug(|| format!("audio: sound device released after {idle_ms} ms of silence"));
                    } else if stream.is_none() && !quiet && retry_at.is_none_or(|t| Instant::now() >= t) {
                        // Opened outside the buffer's lock: the session keeps queueing meanwhile.
                        match pulse::Stream::open(cfg.rate, cfg.channels, DEVICE_MS) {
                            Ok(st) => {
                                stream = Some(st);
                                retry_at = None;
                                held = Some((s.stats.device_ms.load(Ordering::Relaxed), Instant::now()));
                                s.stats.idle.store(false, Ordering::Relaxed);
                                debug(|| "audio: sound device reopened".into());
                            }
                            Err(e) => {
                                eprintln!("audio: {e}; trying again in a second");
                                retry_at = Some(Instant::now() + Duration::from_secs(1));
                            }
                        }
                    }
                    {
                        // Pulled even without a device, so the buffer keeps time (and drops
                        // what can't be played).
                        let mut b = s.buffer.lock().unwrap_or_else(PoisonError::into_inner);
                        b.pull(&mut chunk);
                        let c = b.counters();
                        s.stats.fill_ms.store(b.fill_ms(), Ordering::Relaxed);
                        s.stats.drift_ppm.store(b.drift_ppm(), Ordering::Relaxed);
                        s.stats.underruns.store(c.underruns, Ordering::Relaxed);
                        s.stats.overflows.store(c.overflows, Ordering::Relaxed);
                    }
                    let Some(stream) = &mut stream else {
                        std::thread::sleep(Duration::from_millis(u64::from(CHUNK_MS)));
                        continue;
                    };
                    apply_volume(&mut chunk, cfg.channels, s.volume.load(Ordering::Relaxed));
                    if let Err(e) = stream.write(&chunk) {
                        eprintln!("audio: {e}; playback stops");
                        break;
                    }
                    let measured = (stream.latency_us() / 1000) as u32;
                    s.stats.device_ms.store(device_delay(measured, &mut held, Instant::now()), Ordering::Relaxed);
                }
                s.stats.open.store(false, Ordering::Relaxed);
            })
            .map_err(|e| format!("audio thread: {e}"))?;
        Ok(Self { shared, thread: Some(thread) })
    }

    /// Queue decoded samples (interleaved 16-bit). Returns how long until they are heard,
    /// in milliseconds (for the server's audio/video sync).
    pub fn play(&self, samples: &[i16]) -> u32 {
        let mut b = self.shared.buffer.lock().unwrap_or_else(PoisonError::into_inner);
        b.push(samples);
        b.fill_ms() + self.shared.stats.device_ms.load(Ordering::Relaxed)
    }

    /// The server closed the stream: what is queued plays out, and the silence after it
    /// isn't an underrun.
    pub fn end(&self) {
        self.shared.buffer.lock().unwrap_or_else(PoisonError::into_inner).end();
    }

    /// The format this player was opened for.
    pub fn config(&self) -> Config {
        self.shared.buffer.lock().unwrap_or_else(PoisonError::into_inner).config()
    }

    /// The server's volume: `left` and `right`, 0..=0xFFFF.
    pub fn set_volume(&self, left: u16, right: u16) {
        self.shared.volume.store(u32::from(left) | (u32::from(right) << 16), Ordering::Relaxed);
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Scale by the server's volume (`left | right << 16`); a mono stream takes the left.
fn apply_volume(samples: &mut [i16], channels: u16, volume: u32) {
    if volume == u32::MAX {
        return;
    }
    let gain = [volume & 0xFFFF, volume >> 16].map(|v| v as i32);
    for (k, s) in samples.iter_mut().enumerate() {
        let c = if channels >= 2 { (k % usize::from(channels)).min(1) } else { 0 };
        *s = ((i32::from(*s) * gain[c]) / 0xFFFF) as i16;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_scales_each_side() {
        let mut s = [1000i16, 1000, -2000, -2000];
        apply_volume(&mut s, 2, 0xFFFF | (0x7FFF << 16));
        assert_eq!(s, [1000, 499, -2000, -999]);
        let mut m = [1000i16];
        apply_volume(&mut m, 1, 0);
        assert_eq!(m, [0]);
    }

    #[test]
    fn plays_silence_through_pulseaudio_when_a_server_runs() {
        // Only where a sound server is reachable (WSLg, desktops); CI has none.
        let Ok(p) = Player::open(Config { rate: 48_000, channels: 2, target_ms: 50 }, Arc::default()) else {
            eprintln!("no PulseAudio server; skipped");
            return;
        };
        let latency = p.play(&vec![0i16; 2 * 4800]);
        assert!(latency >= 50, "{latency}");
        std::thread::sleep(std::time::Duration::from_millis(150));
        drop(p);
    }

    #[test]
    fn a_fresh_stream_reports_the_delay_from_before_the_release() {
        let t = Instant::now();
        let mut held = Some((140, t));
        // Lower readings while the new stream fills: the old delay stands.
        assert_eq!(device_delay(20, &mut held, t + Duration::from_millis(10)), 140);
        assert!(held.is_some());
        // The new stream reaches it: its own figure from then on.
        assert_eq!(device_delay(150, &mut held, t + Duration::from_millis(60)), 150);
        assert_eq!(held, None);
        assert_eq!(device_delay(30, &mut held, t + Duration::from_millis(70)), 30);
        // Or the hold runs out (the sink's delay really did drop, after a suspend).
        let mut held = Some((1300, t));
        assert_eq!(device_delay(140, &mut held, t + Duration::from_millis(HOLD_MS + 1)), 140);
        assert_eq!(held, None);
    }

    #[test]
    fn idle_comes_after_a_few_buffer_lengths() {
        assert_eq!(idle_after_ms(150), 600);
        assert_eq!(idle_after_ms(400), 1600);
        assert_eq!(idle_after_ms(20), MIN_IDLE_MS);
    }

    #[test]
    fn releases_the_device_when_quiet_and_reopens_for_audio() {
        let stats = Arc::new(Stats::default());
        let Ok(p) = Player::open(Config { rate: 48_000, channels: 2, target_ms: 50 }, stats.clone()) else {
            eprintln!("no PulseAudio server; skipped");
            return;
        };
        let wait_for = |idle: bool| {
            let start = Instant::now();
            while stats.idle.load(Ordering::Relaxed) != idle {
                assert!(start.elapsed() < Duration::from_secs(3), "idle never became {idle}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        // Nothing queued: released after MIN_IDLE_MS (50 ms × 4 is less). The device
        // delay measured while it played is kept, not reset.
        wait_for(true);
        assert!(stats.open.load(Ordering::Relaxed));
        assert!(stats.device_ms.load(Ordering::Relaxed) > 0, "device delay dropped to 0");
        // 100 ms of sound: reopened, played, then released again.
        p.play(&vec![0i16; 2 * 4800]);
        wait_for(false);
        wait_for(true);
    }
}
