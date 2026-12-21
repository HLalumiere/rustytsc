//! Remote audio playback for rustytsc: a [`Player`] takes the session's decoded PCM
//! blocks into a jitter buffer ([`buffer`]) and plays them, steady whatever the network
//! does, through PipeWire's own API where it runs ([`pipewire`]), else through
//! PulseAudio from a thread of its own. See docs/PLAN.md, "Audio playback".

/// `eprintln!` as one write a line. std's writes a line in pieces (stderr is unbuffered),
/// so a line could be split by another process writing to the same log: the app and its
/// sessions share one with `--session-output=inherit`, and the live test runner reads it.
/// Defined ahead of the modules, it takes the place of std's in all of this crate.
macro_rules! eprintln {
    () => {
        eprintln!("")
    };
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let mut line = format!($($arg)*);
        line.push('\n');
        let _ = std::io::stderr().lock().write_all(line.as_bytes());
    }};
}

pub mod buffer;
mod capture;
mod pipewire;
mod pulse;

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Instant;

use capture::Capture;

pub use buffer::{Buffer, Config};

/// Default jitter buffer target, in milliseconds.
pub const DEFAULT_TARGET_MS: u32 = 150;
/// PulseAudio's own buffer behind the jitter buffer, in milliseconds.
const DEVICE_MS: u32 = 40;
/// Samples handed to PulseAudio per write, in milliseconds.
const CHUNK_MS: u32 = 10;
/// `RUSTYTSC_AUDIO_OUTPUT=pulse` (or `pipewire`) picks the output; by default PipeWire
/// if a sink plays its stream, else PulseAudio.
const OUTPUT_ENV: &str = "RUSTYTSC_AUDIO_OUTPUT";
/// PipeWire had no sink for a stream and PulseAudio played it: later streams try
/// PulseAudio first (PipeWire's 2 s wait isn't paid again).
static PULSE_FIRST: AtomicBool = AtomicBool::new(false);
/// The device delay is read this often for its median, in milliseconds...
const DELAY_SAMPLE_MS: u32 = 100;
/// ...over this many readings (10 s).
const DELAY_WINDOW: usize = 100;

/// The device delay told to the server: the median of the last 10 s of readings.
///
/// The server times video by it, so a delay that jumps around throws the picture out of
/// step. PulseAudio's figure includes everything behind the sound server, and some of that
/// swings: WSLg's hop to Windows bumps to about 200 ms for a few seconds when sound starts.
/// The median ignores swings shorter than 5 s and follows a lasting change within 5 s.
///
/// It runs on PipeWire's real-time thread, so it allocates nothing: the readings are a
/// ring of fixed size, sorted in a copy on the stack.
#[derive(Debug)]
pub(crate) struct DelayFilter {
    /// The last readings (the first `count` of them until the ring is full), in no order
    /// the median depends on.
    readings: [u32; DELAY_WINDOW],
    count: usize,
    /// Where the next reading goes: the oldest, once the ring is full.
    next: usize,
    /// Microseconds since the last reading was kept (finer than the steps, which can be
    /// under a millisecond).
    since_us: u32,
    median: Option<u32>,
}

impl Default for DelayFilter {
    fn default() -> Self {
        Self { readings: [0; DELAY_WINDOW], count: 0, next: 0, since_us: 0, median: None }
    }
}

impl DelayFilter {
    /// A new reading `dt_us` microseconds after the previous one; returns the delay to
    /// report.
    pub(crate) fn update(&mut self, measured_ms: u32, dt_us: u32) -> u32 {
        self.since_us = self.since_us.saturating_add(dt_us);
        if self.median.is_none() || self.since_us >= DELAY_SAMPLE_MS * 1000 {
            self.since_us = 0;
            self.readings[self.next] = measured_ms;
            self.next = (self.next + 1) % DELAY_WINDOW;
            self.count = (self.count + 1).min(DELAY_WINDOW);
            let mut sorted = self.readings;
            let sorted = &mut sorted[..self.count];
            sorted.sort_unstable();
            self.median = Some(sorted[sorted.len() / 2]);
        }
        self.median.unwrap_or(measured_ms)
    }
}

static DEBUG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Turn on audio debugging (`--debug=audio`): capture each stream's first seconds
/// ([`capture`]) and log when playback starts, runs dry or overflows.
pub fn set_debug(on: bool) {
    DEBUG.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn debug_on() -> bool {
    DEBUG.load(std::sync::atomic::Ordering::Relaxed)
}

/// What playback is doing, for the statistics overlay. Shared with the player.
#[derive(Debug, Default)]
pub struct Stats {
    /// A stream is open.
    pub open: AtomicBool,
    pub rate: AtomicU32,
    pub channels: AtomicU32,
    /// The jitter buffer's target now (it adapts; at most the configured one).
    pub target_ms: AtomicU32,
    /// Jitter buffer fill.
    pub fill_ms: AtomicU32,
    /// The output's delay behind it (the median of the last 10 s: [`DelayFilter`]).
    pub device_ms: AtomicU32,
    /// Rate correction in parts per million.
    pub drift_ppm: AtomicI32,
    pub underruns: AtomicU64,
    pub overflows: AtomicU64,
    /// How long the session's pictures take from arriving to the screen (0: not known).
    /// The sound waits at least as long: the buffer's target stays at or above this less
    /// the device's delay (within the configured most).
    pub picture_ms: AtomicU32,
    /// The least time from arriving to being heard, in milliseconds (`--audio-delay`).
    pub hold_ms: AtomicU32,
    /// Sound cut out to catch up, in milliseconds so far.
    pub trimmed_ms: AtomicU64,
}

pub(crate) struct Shared {
    buffer: Mutex<Buffer>,
    stop: AtomicBool,
    /// Server volume, 0..=0xFFFF per channel (left, right).
    volume: AtomicU32,
    pub(crate) stats: Arc<Stats>,
    /// `--debug=audio`: the samples as they arrive.
    input: Mutex<Option<Capture>>,
}

/// What fills each block for the sound card, on whichever thread the output plays from.
pub(crate) struct Feed {
    cfg: Config,
    opened: Instant,
    was_playing: bool,
    last: buffer::Counters,
    /// `--debug=audio`: the samples as they are played.
    output: Option<Capture>,
}

impl Feed {
    /// The next `out.len()` samples from the jitter buffer, at the server's volume;
    /// statistics updated.
    pub(crate) fn fill(&mut self, s: &Shared, out: &mut [i16]) {
        {
            let mut b = s.buffer.lock().unwrap_or_else(PoisonError::into_inner);
            let wait = s.stats.picture_ms.load(Ordering::Relaxed).max(s.stats.hold_ms.load(Ordering::Relaxed));
            b.set_align_ms(wait.saturating_sub(s.stats.device_ms.load(Ordering::Relaxed)));
            b.pull(out);
            let c = b.counters();
            if debug_on() && (b.is_playing() != self.was_playing || c != self.last) {
                eprintln!(
                    "audio: {} ms: {}, buffer {} of {} ms, {} underrun(s), {} overflow(s), device {} ms",
                    self.opened.elapsed().as_millis(),
                    if b.is_playing() { "playing" } else { "priming" },
                    b.fill_ms(),
                    b.target_ms(),
                    c.underruns,
                    c.overflows,
                    s.stats.device_ms.load(Ordering::Relaxed)
                );
                (self.was_playing, self.last) = (b.is_playing(), c);
            }
            s.stats.fill_ms.store(b.fill_ms(), Ordering::Relaxed);
            s.stats.target_ms.store(b.target_ms(), Ordering::Relaxed);
            s.stats.drift_ppm.store(b.drift_ppm(), Ordering::Relaxed);
            s.stats.underruns.store(c.underruns, Ordering::Relaxed);
            s.stats.overflows.store(c.overflows, Ordering::Relaxed);
            s.stats.trimmed_ms.store(b.trimmed_ms(), Ordering::Relaxed);
        }
        apply_volume(out, self.cfg.channels, s.volume.load(Ordering::Relaxed));
        if let Some(o) = &mut self.output {
            o.add(out);
        }
    }
}

/// Where the sound goes.
enum Output {
    PipeWire(pipewire::Stream),
    /// The thread writing to PulseAudio.
    Pulse(JoinHandle<()>),
}

/// One open playback stream. Dropping it stops playback.
pub struct Player {
    shared: Arc<Shared>,
    output: Option<Output>,
    /// The PipeWire stream was kept only because PulseAudio failed while nothing played
    /// it: PulseAudio is worth trying again until a sink takes the stream.
    unlinked: bool,
}

impl Player {
    /// Open a stream for `cfg` and start playing (silence until the buffer primes).
    pub fn open(cfg: Config, stats: Arc<Stats>) -> Result<Self, String> {
        if cfg.rate == 0 || cfg.channels == 0 || cfg.rate > 384_000 || cfg.channels > 8 {
            return Err(format!("unsupported audio format: {} Hz, {} channels", cfg.rate, cfg.channels));
        }
        stats.rate.store(cfg.rate, Ordering::Relaxed);
        stats.channels.store(u32::from(cfg.channels), Ordering::Relaxed);
        stats.target_ms.store(cfg.target_ms, Ordering::Relaxed);
        stats.device_ms.store(0, Ordering::Relaxed);
        let (input, output) = if debug_on() {
            let (i, o) = Capture::pair(cfg.rate, cfg.channels);
            (Some(i), Some(o))
        } else {
            (None, None)
        };
        let shared = Arc::new(Shared {
            buffer: Mutex::new(Buffer::new(cfg)),
            stop: AtomicBool::new(false),
            volume: AtomicU32::new(u32::MAX),
            stats,
            input: Mutex::new(input),
        });
        // The first output tried gets the debug capture.
        let mut output = output;
        let mut feed = || Feed { cfg, opened: Instant::now(), was_playing: false, last: buffer::Counters::default(), output: output.take() };
        let pipewire = |feed| pipewire::Stream::open(shared.clone(), feed, cfg.rate, cfg.channels);
        let note = |e: &str| {
            if debug_on() {
                eprintln!("audio: {e}");
            }
        };
        let choice = std::env::var(OUTPUT_ENV).unwrap_or_default();
        // The bool: an unlinked PipeWire stream kept because PulseAudio failed.
        let (output, unlinked) = match choice.as_str() {
            "pulse" => (Output::Pulse(Self::pulse(&shared, feed())?), false),
            "pipewire" => match pipewire(feed())? {
                pipewire::Opened::Playing(s) | pipewire::Opened::Unlinked(s) => (Output::PipeWire(s), false),
            },
            _ if PULSE_FIRST.load(Ordering::Relaxed) => match Self::pulse(&shared, feed()) {
                Ok(t) => (Output::Pulse(t), false),
                Err(e) => {
                    note(&format!("{e}; through PipeWire"));
                    match pipewire(feed())? {
                        pipewire::Opened::Playing(s) => (Output::PipeWire(s), false),
                        pipewire::Opened::Unlinked(s) => (Output::PipeWire(s), true),
                    }
                }
            },
            _ => match pipewire(feed()) {
                Ok(pipewire::Opened::Playing(s)) => (Output::PipeWire(s), false),
                // Most likely PipeWire runs beside the real sound server (for video, or
                // with no audio device); PulseAudio may reach it. If not, keep the stream.
                Ok(pipewire::Opened::Unlinked(s)) => match Self::pulse(&shared, feed()) {
                    Ok(t) => {
                        note("PipeWire has no sink for the stream; through PulseAudio");
                        drop(s);
                        PULSE_FIRST.store(true, Ordering::Relaxed);
                        (Output::Pulse(t), false)
                    }
                    Err(e) => {
                        note(&format!("PipeWire has no sink for the stream yet ({e}); through PipeWire"));
                        (Output::PipeWire(s), true)
                    }
                },
                Err(e) => {
                    note(&format!("{e}; through PulseAudio"));
                    (Output::Pulse(Self::pulse(&shared, feed())?), false)
                }
            },
        };
        shared.stats.open.store(true, Ordering::Relaxed);
        Ok(Self { shared, output: Some(output), unlinked })
    }

    /// True while the sound goes into a PipeWire stream no sink plays, kept only because
    /// PulseAudio failed: [`Self::try_pulse`] may do better.
    pub fn wants_pulse(&self) -> bool {
        self.unlinked && matches!(&self.output, Some(Output::PipeWire(s)) if !s.is_streaming())
    }

    /// Move to PulseAudio from a PipeWire stream no sink plays, keeping what is queued.
    /// On failure the PipeWire stream stays.
    pub fn try_pulse(&mut self) -> Result<(), String> {
        let cfg = self.shared.buffer.lock().unwrap_or_else(PoisonError::into_inner).config();
        let feed = Feed { cfg, opened: Instant::now(), was_playing: false, last: buffer::Counters::default(), output: None };
        let t = Self::pulse(&self.shared, feed)?;
        self.output = Some(Output::Pulse(t));
        self.unlinked = false;
        PULSE_FIRST.store(true, Ordering::Relaxed);
        self.shared.stats.open.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// The PulseAudio stream and the thread that writes to it.
    fn pulse(shared: &Arc<Shared>, mut feed: Feed) -> Result<JoinHandle<()>, String> {
        let cfg = feed.cfg;
        let mut stream = pulse::Stream::open(cfg.rate, cfg.channels, DEVICE_MS)?;
        let s = shared.clone();
        std::thread::Builder::new()
            .name("audio".into())
            .spawn(move || {
                let frames = (cfg.rate * CHUNK_MS / 1000).max(1) as usize;
                let mut chunk = vec![0i16; frames * usize::from(cfg.channels)];
                let mut delay = DelayFilter::default();
                while !s.stop.load(Ordering::Acquire) {
                    feed.fill(&s, &mut chunk);
                    if let Err(e) = stream.write(&chunk) {
                        eprintln!("audio: {e}; playback stops");
                        break;
                    }
                    let measured = (stream.latency_us() / 1000) as u32;
                    s.stats.device_ms.store(delay.update(measured, CHUNK_MS * 1000), Ordering::Relaxed);
                }
                s.stats.open.store(false, Ordering::Relaxed);
            })
            .map_err(|e| format!("audio thread: {e}"))
    }

    /// Which output plays the sound: "PipeWire" or "PulseAudio".
    pub fn output_name(&self) -> &'static str {
        match self.output {
            Some(Output::PipeWire(_)) => "PipeWire",
            _ => "PulseAudio",
        }
    }

    /// Queue decoded samples (interleaved 16-bit). Returns how long until they are heard,
    /// in milliseconds (for the server's audio/video sync).
    pub fn play(&self, samples: &[i16]) -> u32 {
        if let Some(c) = self.shared.input.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
            c.add(samples);
        }
        let mut b = self.shared.buffer.lock().unwrap_or_else(PoisonError::into_inner);
        b.push(samples);
        b.fill_ms() + self.shared.stats.device_ms.load(Ordering::Relaxed)
    }

    /// The server closed the stream: what is queued plays out, and the silence after it
    /// isn't an underrun.
    pub fn end(&self) {
        self.shared.buffer.lock().unwrap_or_else(PoisonError::into_inner).end();
    }

    /// False once the output stopped for good (the sound server went away): what is
    /// queued is never heard, and a new player is needed.
    pub fn is_alive(&self) -> bool {
        match &self.output {
            Some(Output::Pulse(t)) => !t.is_finished(),
            Some(Output::PipeWire(s)) => s.is_alive(),
            None => false,
        }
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
        match self.output.take() {
            Some(Output::Pulse(t)) => {
                let _ = t.join();
            }
            Some(Output::PipeWire(s)) => drop(s),
            None => {}
        }
        self.shared.stats.open.store(false, Ordering::Relaxed);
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

/// Counts the allocations a test makes, to show that what runs on PipeWire's real-time
/// thread makes none.
#[cfg(test)]
pub(crate) mod alloc_count {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    /// The system's allocator, counting the allocations (and reallocations) of each
    /// thread: tests run side by side, each counts only its own.
    struct Counting;

    thread_local! {
        static COUNT: Cell<usize> = const { Cell::new(0) };
    }

    fn count() {
        let _ = COUNT.try_with(|c| c.set(c.get() + 1));
    }

    // SAFETY: each call goes on to the system's allocator unchanged.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            count();
            System.alloc(layout)
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            count();
            System.alloc_zeroed(layout)
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            count();
            System.realloc(ptr, layout, new_size)
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            System.dealloc(ptr, layout)
        }
    }

    #[global_allocator]
    static ALLOCATOR: Counting = Counting;

    /// How many allocations `f` makes on this thread.
    pub(crate) fn allocations(f: impl FnOnce()) -> usize {
        let before = COUNT.with(Cell::get);
        f();
        COUNT.with(Cell::get) - before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feed `ms` readings of `value`, one per chunk; the last reported delay.
    fn feed(f: &mut DelayFilter, value: u32, ms: u32) -> u32 {
        (0..ms / CHUNK_MS).map(|_| f.update(value, CHUNK_MS * 1000)).last().unwrap()
    }

    #[test]
    fn the_reported_delay_ignores_swings_and_follows_lasting_changes() {
        let mut f = DelayFilter::default();
        // The first reading counts at once.
        assert_eq!(f.update(60, CHUNK_MS * 1000), 60);
        assert_eq!(feed(&mut f, 60, 10_000), 60);
        // A 4 s jump to 500 ms (WSLg's start-up bump, an enhancer's swing) doesn't show.
        assert_eq!(feed(&mut f, 500, 4_000), 60);
        assert_eq!(feed(&mut f, 60, 6_000), 60);
        // A lasting change is followed within half the window.
        assert_eq!(feed(&mut f, 140, 4_000), 60);
        assert_eq!(feed(&mut f, 140, 1_500), 140);
    }

    /// The median as it was taken before the ring: the window in a queue, sorted in a
    /// new vector each time.
    struct Reference {
        readings: std::collections::VecDeque<u32>,
        since_us: u32,
        median: Option<u32>,
    }

    impl Reference {
        fn update(&mut self, measured_ms: u32, dt_us: u32) -> u32 {
            self.since_us = self.since_us.saturating_add(dt_us);
            if self.median.is_none() || self.since_us >= DELAY_SAMPLE_MS * 1000 {
                self.since_us = 0;
                if self.readings.len() == DELAY_WINDOW {
                    self.readings.pop_front();
                }
                self.readings.push_back(measured_ms);
                let mut sorted: Vec<u32> = self.readings.iter().copied().collect();
                sorted.sort_unstable();
                self.median = Some(sorted[sorted.len() / 2]);
            }
            self.median.unwrap_or(measured_ms)
        }
    }

    #[test]
    fn the_delay_filter_reports_what_it_did_before_its_ring() {
        let mut f = DelayFilter::default();
        let mut r = Reference { readings: Default::default(), since_us: 0, median: None };
        let mut z = 1u64;
        for k in 0..20_000u32 {
            // A wandering delay with jumps, at steps of PipeWire's sizes and PulseAudio's.
            z = z.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            let ms = 20 + (k / 500) % 40 + (z >> 59) as u32 * if k % 3_000 < 400 { 30 } else { 1 };
            let dt = [666, 10_000, 21_333][(z >> 40) as usize % 3];
            assert_eq!(f.update(ms, dt), r.update(ms, dt), "reading {k}");
        }
        assert_eq!(f.count, DELAY_WINDOW);
    }

    /// What runs on PipeWire's real-time thread for each buffer, Feed::fill (the jitter
    /// buffer's pull, its trims, running dry and starting again, the volume) and the delay
    /// filter, allocates nothing.
    #[test]
    fn feeding_the_sound_card_allocates_nothing() {
        let cfg = Config { rate: 48_000, channels: 2, target_ms: 200 };
        let s = Shared {
            buffer: Mutex::new(Buffer::new(cfg)),
            stop: AtomicBool::new(false),
            volume: AtomicU32::new(0x8000 | (0x9000 << 16)),
            stats: Arc::default(),
            input: Mutex::new(None),
        };
        let mut feed = Feed { cfg, opened: Instant::now(), was_playing: false, last: buffer::Counters::default(), output: None };
        let mut delay = DelayFilter::default();
        let mut out = vec![0i16; 2 * 1024];
        let tone = |n: usize, at: usize| -> Vec<i16> {
            (at..at + n).flat_map(|i| [(6000.0 * (i as f64 * 0.03).sin()) as i16; 2]).collect()
        };
        let (mut at, mut allocations) = (0, 0);
        // More than the target to start with, and the target comes down on the steady
        // feed after it: whole periods are cut.
        s.buffer.lock().unwrap().push(&tone(24_000, 0));
        for k in 0..3_000 {
            // Under half a second without sound now and then: it runs dry and starts
            // again (an underrun).
            if k % 1_000 < 980 {
                s.buffer.lock().unwrap().push(&tone(1024, at));
                at += 1024;
            }
            allocations += alloc_count::allocations(|| {
                feed.fill(&s, &mut out);
                s.stats.device_ms.store(delay.update(30 + k % 7, 21_333), Ordering::Relaxed);
            });
        }
        let b = s.buffer.lock().unwrap();
        assert!(b.trimmed_ms() > 0 && b.counters().underruns > 0, "{} ms cut, {:?}", b.trimmed_ms(), b.counters());
        assert_eq!(allocations, 0);
        // The count does see an allocation.
        assert_eq!(alloc_count::allocations(|| drop(std::hint::black_box(Vec::<u8>::with_capacity(64)))), 1);
    }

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
    fn plays_silence_when_a_sound_server_runs() {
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
}
