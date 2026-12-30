//! Remote audio playback for rustytsc: a [`Player`] takes the session's decoded PCM
//! blocks into a jitter buffer ([`buffer`]) and plays them, steady whatever the network
//! does, through PipeWire's own API where it runs ([`pipewire`]), else through
//! PulseAudio from a thread of its own. See docs/PLAN.md, "Audio playback". A [`Recorder`]
//! gives a session the microphone.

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
mod record;
mod ring;

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Instant;

use capture::Capture;

pub use buffer::{Buffer, Config};
pub use record::Recorder;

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
    stop: AtomicBool,
    /// Server volume, 0..=0xFFFF per channel (left, right).
    volume: AtomicU32,
    pub(crate) stats: Arc<Stats>,
    /// `--debug=audio`: the samples as they arrive.
    input: Mutex<Option<Capture>>,
    /// [`Player::play`] found no room for a block: the feed is a whole queue behind, and
    /// drops what it holds when it next runs ([`Buffer::overflowed`]).
    overflow: AtomicBool,
    /// Samples taken from the queue that have since been played or cut, as of the last
    /// fill: what was queued less this is what waits to be heard.
    gone: AtomicU64,
}

/// What [`Player`] queues for the feed, in order.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Event {
    /// A block of this many samples (whole frames), in the sample queue.
    Block(usize),
    /// The server closed the stream ([`Buffer::end`]).
    #[default]
    End,
}

/// Room for this many events: blocks under a quarter of a millisecond long would be
/// needed to fill it before the samples' queue ([`buffer::QUEUE_MS`]).
const EVENTS: usize = 4096;
/// Room for this many `--debug=audio` lines not printed yet.
const LOG_LINES: usize = 64;

/// The player's end of the queues to the feed.
struct Queue {
    samples: ring::Producer<i16>,
    events: ring::Producer<Event>,
}

impl Queue {
    /// Queue a block of whole frames, or nothing if it doesn't fit: false then.
    fn put(&mut self, block: &[i16]) -> bool {
        if self.samples.free() < block.len() || self.events.free() == 0 {
            return false;
        }
        // The samples first: the feed takes a block's samples once it sees its event.
        self.samples.push_slice(block) && self.events.push(Event::Block(block.len()))
    }
}

/// What playback is doing, as `--debug=audio` logs it: taken on the thread that plays,
/// printed by another (see [`Feed::fill`]).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Snapshot {
    /// Since the feed started, in milliseconds.
    ms: u64,
    playing: bool,
    fill_ms: u32,
    target_ms: u32,
    counters: buffer::Counters,
    device_ms: u32,
}

impl Snapshot {
    fn line(&self) -> String {
        format!(
            "audio: {} ms: {}, buffer {} of {} ms, {} underrun(s), {} overflow(s), device {} ms",
            self.ms,
            if self.playing { "playing" } else { "priming" },
            self.fill_ms,
            self.target_ms,
            self.counters.underruns,
            self.counters.overflows,
            self.device_ms
        )
    }
}

/// What fills each block for the sound card, on whichever thread the output plays from.
/// It owns the jitter buffer: [`Player::play`] never touches it, but queues its blocks
/// through [`ring`]s, so the thread that plays (PipeWire's real-time one) never waits for
/// the session's.
pub(crate) struct Feed {
    cfg: Config,
    opened: Instant,
    was_playing: bool,
    last: buffer::Counters,
    buffer: Buffer,
    samples: ring::Consumer<i16>,
    events: ring::Consumer<Event>,
    /// `--debug=audio`: what to log, for the thread that prints it.
    log: Option<ring::Producer<Snapshot>>,
    /// `--debug=audio`: the samples as they are played.
    output: Option<Capture>,
}

/// The player's queue and the feed at its other end, around a new jitter buffer.
fn queue(cfg: Config, log: Option<ring::Producer<Snapshot>>, output: Option<Capture>) -> (Queue, Feed) {
    let buffer = Buffer::new(cfg);
    // A second of sound, a long stall of the thread that plays: a burst up to that long
    // still reaches the buffer whole, and is cut back to its target the same way. More
    // waiting between two fills is dropped with all that waits (an overflow). The buffer
    // makes its room for a block that long.
    let (samples_in, samples) = ring::ring(buffer.queue_frames() * usize::from(cfg.channels));
    let (events_in, events) = ring::ring(EVENTS);
    let feed = Feed { cfg, opened: Instant::now(), was_playing: false, last: buffer::Counters::default(), buffer, samples, events, log, output };
    (Queue { samples: samples_in, events: events_in }, feed)
}

impl Feed {
    /// Start over as a new output's feed: its time, and what is logged, from now; no
    /// capture. What is queued and the buffer stay.
    fn restart(&mut self) {
        self.opened = Instant::now();
        self.was_playing = false;
        self.last = buffer::Counters::default();
        self.output = None;
    }

    /// Bring in what the player queued since the last fill, in its order.
    fn take_queued(&mut self, s: &Shared) {
        let Self { buffer, samples, events, .. } = self;
        let flood = s.overflow.swap(false, Ordering::Acquire);
        while let Some(e) = events.pop() {
            match e {
                Event::Block(n) if flood => samples.skip(n),
                Event::Block(n) => samples.pop_slices(n, |a, b| buffer.push_parts(a, b)),
                Event::End => buffer.end(),
            }
        }
        if flood {
            buffer.overflowed();
        }
    }

    /// The next `out.len()` samples from the jitter buffer, at the server's volume;
    /// statistics updated. Neither waits nor allocates.
    pub(crate) fn fill(&mut self, s: &Shared, out: &mut [i16]) {
        self.take_queued(s);
        let b = &mut self.buffer;
        let wait = s.stats.picture_ms.load(Ordering::Relaxed).max(s.stats.hold_ms.load(Ordering::Relaxed));
        b.set_align_ms(wait.saturating_sub(s.stats.device_ms.load(Ordering::Relaxed)));
        b.pull(out);
        let c = b.counters();
        if let Some(log) = &mut self.log {
            if b.is_playing() != self.was_playing || c != self.last {
                // Printed by the player's thread for it: writing to stderr here could wait.
                log.push(Snapshot {
                    ms: self.opened.elapsed().as_millis() as u64,
                    playing: b.is_playing(),
                    fill_ms: b.fill_ms(),
                    target_ms: b.target_ms(),
                    counters: c,
                    device_ms: s.stats.device_ms.load(Ordering::Relaxed),
                });
                (self.was_playing, self.last) = (b.is_playing(), c);
            }
        }
        s.stats.fill_ms.store(b.fill_ms(), Ordering::Relaxed);
        s.stats.target_ms.store(b.target_ms(), Ordering::Relaxed);
        s.stats.drift_ppm.store(b.drift_ppm(), Ordering::Relaxed);
        s.stats.underruns.store(c.underruns, Ordering::Relaxed);
        s.stats.overflows.store(c.overflows, Ordering::Relaxed);
        s.stats.trimmed_ms.store(b.trimmed_ms(), Ordering::Relaxed);
        let held = (b.frames() * usize::from(self.cfg.channels)) as u64;
        s.gone.store(self.samples.read().saturating_sub(held), Ordering::Release);
        apply_volume(out, self.cfg.channels, s.volume.load(Ordering::Relaxed));
        if let Some(o) = &mut self.output {
            o.add(out);
        }
    }
}

/// `--debug=audio`: print what the feed logs until it is gone, from a thread of its own.
fn logger(mut log: ring::Consumer<Snapshot>) -> Option<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("audio-log".into())
        .spawn(move || loop {
            // Closed first, then what is left: nothing logged before the feed went is lost.
            let closed = log.is_closed();
            while let Some(s) = log.pop() {
                eprintln!("{}", s.line());
            }
            if closed {
                break;
            }
            std::thread::park_timeout(std::time::Duration::from_millis(50));
        })
        .ok()
}

/// Where a channel is heard, as each sound server numbers it.
pub(crate) struct Speaker {
    /// PipeWire's `SPA_AUDIO_CHANNEL_*`.
    pub(crate) spa: u32,
    /// PulseAudio's `PA_CHANNEL_POSITION_*`.
    pub(crate) pulse: i32,
}

/// The speakers of a stream with `channels`, in the order Windows sends their samples
/// (its usual layout for each count: 5.1 is front left and right, centre, the low
/// frequencies, rear left and right). None for a count no player takes.
pub(crate) fn speakers(channels: u32) -> &'static [Speaker] {
    const fn at(spa: u32, pulse: i32) -> Speaker {
        Speaker { spa, pulse }
    }
    const FL: Speaker = at(3, 1);
    const FR: Speaker = at(4, 2);
    const FC: Speaker = at(5, 3);
    const LFE: Speaker = at(6, 7);
    const RL: Speaker = at(12, 5);
    const RR: Speaker = at(13, 6);
    const RC: Speaker = at(11, 4);
    const SL: Speaker = at(7, 10);
    const SR: Speaker = at(8, 11);
    match channels {
        1 => const { &[at(2, 0)] }, // mono
        2 => const { &[FL, FR] },
        3 => const { &[FL, FR, FC] },
        4 => const { &[FL, FR, RL, RR] },
        5 => const { &[FL, FR, FC, RL, RR] },
        6 => const { &[FL, FR, FC, LFE, RL, RR] },
        7 => const { &[FL, FR, FC, LFE, RC, SL, SR] },
        8 => const { &[FL, FR, FC, LFE, RL, RR, SL, SR] },
        _ => &[],
    }
}

/// How long a player that closes waits for the thread writing to PulseAudio: a write
/// returns within milliseconds, unless the sound server has stopped taking sound.
const PULSE_END: std::time::Duration = std::time::Duration::from_millis(500);

/// The thread writing to PulseAudio.
struct PulseThread {
    thread: JoinHandle<()>,
    /// Nothing is ever sent: it closes as the thread ends.
    ended: Receiver<()>,
}

impl PulseThread {
    /// Wait for the thread, told to stop, for at most `within`. False if it hangs in a
    /// write to a sound server that no longer answers: it is then left to end by itself,
    /// for the caller (the session's thread) must not hang with it.
    fn finish(self, within: std::time::Duration) -> bool {
        if self.ended.recv_timeout(within) == Err(RecvTimeoutError::Timeout) {
            return false;
        }
        let _ = self.thread.join();
        true
    }
}

/// Where the sound goes.
enum Output {
    PipeWire(pipewire::Stream),
    Pulse(PulseThread),
}

/// One open playback stream. Dropping it stops playback.
pub struct Player {
    shared: Arc<Shared>,
    cfg: Config,
    /// Only the session's thread takes this lock; the thread that plays never does.
    queue: Mutex<Queue>,
    output: Option<Output>,
    /// The PipeWire stream was kept only because PulseAudio failed while nothing played
    /// it: PulseAudio is worth trying again until a sink takes the stream.
    unlinked: bool,
    /// `--debug=audio`: the thread printing what the feed logs.
    logger: Option<JoinHandle<()>>,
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
        let (input, output, log, logger) = if debug_on() {
            let (i, o) = Capture::pair(cfg.rate, cfg.channels);
            let (log, printed) = ring::ring(LOG_LINES);
            (Some(i), Some(o), Some(log), logger(printed))
        } else {
            (None, None, None, None)
        };
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            volume: AtomicU32::new(u32::MAX),
            stats,
            input: Mutex::new(input),
            overflow: AtomicBool::new(false),
            gone: AtomicU64::new(0),
        });
        // One feed, handed on to whichever output plays (with the debug capture).
        let (queue, feed) = queue(cfg, log, output);
        let pipewire = |feed| pipewire::Stream::open(shared.clone(), feed, cfg.rate, cfg.channels);
        let note = |e: &str| {
            if debug_on() {
                eprintln!("audio: {e}");
            }
        };
        let pulse = |feed| -> Result<Output, String> {
            let (t, give) = Self::pulse(&shared, cfg)?;
            let _ = give.send(feed);
            Ok(Output::Pulse(t))
        };
        let choice = std::env::var(OUTPUT_ENV).unwrap_or_default();
        // The bool: an unlinked PipeWire stream kept because PulseAudio failed.
        let (output, unlinked) = match choice.as_str() {
            "pulse" => (pulse(feed)?, false),
            "pipewire" => match pipewire(feed).map_err(|(e, _)| e)? {
                pipewire::Opened::Playing(s) | pipewire::Opened::Unlinked(s) => (Output::PipeWire(s), false),
            },
            _ if PULSE_FIRST.load(Ordering::Relaxed) => match Self::pulse(&shared, cfg) {
                Ok((t, give)) => {
                    let _ = give.send(feed);
                    (Output::Pulse(t), false)
                }
                Err(e) => {
                    note(&format!("{e}; through PipeWire"));
                    match pipewire(feed).map_err(|(e, _)| e)? {
                        pipewire::Opened::Playing(s) => (Output::PipeWire(s), false),
                        pipewire::Opened::Unlinked(s) => (Output::PipeWire(s), true),
                    }
                }
            },
            _ => match pipewire(feed) {
                Ok(pipewire::Opened::Playing(s)) => (Output::PipeWire(s), false),
                // Most likely PipeWire runs beside the real sound server (for video, or
                // with no audio device); PulseAudio may reach it. If not, keep the stream.
                Ok(pipewire::Opened::Unlinked(s)) => match Self::pulse(&shared, cfg) {
                    Ok((t, give)) => {
                        note("PipeWire has no sink for the stream; through PulseAudio");
                        // The stream is gone before the feed moves: one reader at a time.
                        let _ = give.send(s.into_feed());
                        PULSE_FIRST.store(true, Ordering::Relaxed);
                        (Output::Pulse(t), false)
                    }
                    Err(e) => {
                        note(&format!("PipeWire has no sink for the stream yet ({e}); through PipeWire"));
                        (Output::PipeWire(s), true)
                    }
                },
                Err((e, feed)) => {
                    note(&format!("{e}; through PulseAudio"));
                    (pulse(*feed)?, false)
                }
            },
        };
        shared.stats.open.store(true, Ordering::Relaxed);
        Ok(Self { shared, cfg, queue: Mutex::new(queue), output: Some(output), unlinked, logger })
    }

    /// True while the sound goes into a PipeWire stream no sink plays, kept only because
    /// PulseAudio failed: [`Self::try_pulse`] may do better.
    pub fn wants_pulse(&self) -> bool {
        self.unlinked && matches!(&self.output, Some(Output::PipeWire(s)) if !s.is_streaming())
    }

    /// Move to PulseAudio from a PipeWire stream no sink plays, keeping what is queued.
    /// On failure the PipeWire stream stays.
    pub fn try_pulse(&mut self) -> Result<(), String> {
        if !matches!(self.output, Some(Output::PipeWire(_))) {
            return Err("not playing through PipeWire".into());
        }
        let (t, give) = Self::pulse(&self.shared, self.cfg)?;
        if let Some(Output::PipeWire(s)) = self.output.take() {
            // The stream is gone before the feed moves: one reader at a time.
            let mut feed = s.into_feed();
            feed.restart();
            let _ = give.send(feed);
        }
        self.output = Some(Output::Pulse(t));
        self.unlinked = false;
        PULSE_FIRST.store(true, Ordering::Relaxed);
        self.shared.stats.open.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// The PulseAudio stream and the thread that writes to it, which plays once it is
    /// sent its feed. Made before it has the feed, so that if either fails, the caller
    /// still has it.
    fn pulse(shared: &Arc<Shared>, cfg: Config) -> Result<(PulseThread, SyncSender<Feed>), String> {
        let stream = pulse::Stream::open(cfg.rate, cfg.channels, DEVICE_MS)?;
        let s = shared.clone();
        let (give, feed) = sync_channel::<Feed>(1);
        let (running, ended) = sync_channel::<()>(0);
        let thread = std::thread::Builder::new()
            .name("audio".into())
            .spawn(move || {
                // Dropped after the stream, so it closes once all is done.
                let _running = running;
                let mut stream = stream;
                let Ok(mut feed) = feed.recv() else { return };
                let frames = (cfg.rate * CHUNK_MS / 1000).max(1) as usize;
                let mut chunk = vec![0i16; frames * usize::from(cfg.channels)];
                let mut delay = DelayFilter::default();
                while !s.stop.load(Ordering::Acquire) {
                    feed.fill(&s, &mut chunk);
                    let written = stream.write(&chunk);
                    // The player is gone, perhaps for long (see `PulseThread::finish`):
                    // the statistics may be another's by now.
                    if s.stop.load(Ordering::Acquire) {
                        return;
                    }
                    if let Err(e) = written {
                        eprintln!("audio: {e}; playback stops");
                        break;
                    }
                    if let Some(measured) = stream.latency_ms() {
                        s.stats.device_ms.store(delay.update(measured, CHUNK_MS * 1000), Ordering::Relaxed);
                    }
                }
                s.stats.open.store(false, Ordering::Relaxed);
            })
            .map_err(|e| format!("audio thread: {e}"))?;
        Ok((PulseThread { thread, ended }, give))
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
        let ch = usize::from(self.cfg.channels);
        let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        // A trailing partial frame is dropped here, as the buffer would.
        if !q.put(&samples[..samples.len() - samples.len() % ch]) {
            self.shared.overflow.store(true, Ordering::Release);
        }
        let waiting = q.samples.written().saturating_sub(self.shared.gone.load(Ordering::Acquire));
        (waiting / ch as u64 * 1000 / u64::from(self.cfg.rate)) as u32 + self.shared.stats.device_ms.load(Ordering::Relaxed)
    }

    /// The server closed the stream: what is queued plays out, and the silence after it
    /// isn't an underrun.
    pub fn end(&self) {
        if !self.queue.lock().unwrap_or_else(PoisonError::into_inner).events.push(Event::End) {
            self.shared.overflow.store(true, Ordering::Release);
        }
    }

    /// False once the output stopped for good (the sound server went away): what is
    /// queued is never heard, and a new player is needed.
    pub fn is_alive(&self) -> bool {
        match &self.output {
            Some(Output::Pulse(t)) => !t.thread.is_finished(),
            Some(Output::PipeWire(s)) => s.is_alive(),
            None => false,
        }
    }

    /// The format this player was opened for.
    pub fn config(&self) -> Config {
        self.cfg
    }

    /// The server's volume: `left` and `right`, 0..=0xFFFF.
    pub fn set_volume(&self, left: u16, right: u16) {
        self.shared.volume.store(u32::from(left) | (u32::from(right) << 16), Ordering::Relaxed);
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        let ended = match self.output.take() {
            Some(Output::Pulse(t)) => t.finish(PULSE_END),
            Some(Output::PipeWire(s)) => {
                drop(s);
                true
            }
            None => true,
        };
        self.shared.stats.open.store(false, Ordering::Relaxed);
        if !ended {
            eprintln!("audio: PulseAudio doesn't answer; its stream is left to close by itself");
            return;
        }
        // The feed is gone with its output: the log thread prints what is left and ends.
        if let Some(t) = self.logger.take() {
            t.thread().unpark();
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
        let _ = COUNT.try_with(|c| c.update(|n| n + 1));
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

    fn shared() -> Shared {
        Shared {
            stop: AtomicBool::new(false),
            volume: AtomicU32::new(u32::MAX),
            stats: Arc::default(),
            input: Mutex::new(None),
            overflow: AtomicBool::new(false),
            gone: AtomicU64::new(0),
        }
    }

    /// What runs on PipeWire's real-time thread for each buffer, Feed::fill (taking in
    /// what the player queued, the jitter buffer's pull, its trims, running dry and
    /// starting again, the volume, the debug log) and the delay filter, allocates nothing.
    #[test]
    fn feeding_the_sound_card_allocates_nothing() {
        let cfg = Config { rate: 48_000, channels: 2, target_ms: 200 };
        let s = Shared { volume: AtomicU32::new(0x8000 | (0x9000 << 16)), ..shared() };
        let (log, mut printed) = ring::ring(LOG_LINES);
        let (mut q, mut feed) = queue(cfg, Some(log), None);
        let mut delay = DelayFilter::default();
        let mut out = vec![0i16; 2 * 1024];
        let tone = |n: usize, at: usize| -> Vec<i16> {
            (at..at + n).flat_map(|i| [(6000.0 * (i as f64 * 0.03).sin()) as i16; 2]).collect()
        };
        let (mut at, mut allocations) = (0, 0);
        // More than the target to start with, and the target comes down on the steady
        // feed after it: whole periods are cut.
        assert!(q.put(&tone(24_000, 0)));
        for k in 0..3_000 {
            // Under half a second without sound now and then: it runs dry and starts
            // again (an underrun).
            if k % 1_000 < 980 {
                assert!(q.put(&tone(1024, at)));
                at += 1024;
            }
            // A burst as long as the whole queue, once: the buffer cuts it back.
            if k == 2_500 {
                let room = q.samples.free() / 2;
                assert!(q.put(&tone(room, at)));
                at += room;
            }
            if k % 700 == 0 {
                q.events.push(Event::End);
            }
            allocations += alloc_count::allocations(|| {
                feed.fill(&s, &mut out);
                s.stats.device_ms.store(delay.update(30 + k % 7, 21_333), Ordering::Relaxed);
            });
            while printed.pop().is_some() {}
        }
        let b = &feed.buffer;
        assert!(b.trimmed_ms() > 0 && b.counters().underruns > 0 && b.counters().overflows > 0, "{} ms cut, {:?}", b.trimmed_ms(), b.counters());
        assert_eq!(allocations, 0);
        // The count does see an allocation.
        assert_eq!(alloc_count::allocations(|| drop(std::hint::black_box(Vec::<u8>::with_capacity(64)))), 1);
    }

    /// The jitter buffer behind the queue does what it did when the player pushed into
    /// it directly: the same sound out, and the same counts, block for block.
    #[test]
    fn the_queue_keeps_the_buffers_behaviour() {
        for channels in [1u16, 2] {
            let cfg = Config { rate: 8_000, channels, target_ms: 100 };
            let ch = usize::from(channels);
            let s = shared();
            let (mut q, mut feed) = queue(cfg, None, None);
            let mut direct = Buffer::new(cfg);
            let (mut z, mut n) = (7u64, 0i16);
            let (mut got, mut want) = (vec![0i16; 4096], vec![0i16; 4096]);
            for step in 0..20_000 {
                z = z.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                // Between two pulls: no block, one, or a burst of them, now and then a
                // Close among them, and now and then a long gap (it runs dry).
                let blocks = if step % 400 < 30 { 0 } else { [0, 1, 1, 1, 2, 3, 9][(z >> 60) as usize % 7] };
                for b in 0..blocks {
                    let frames = 20 + ((z >> (20 + 4 * b)) % 160) as usize;
                    let block: Vec<i16> = (0..frames * ch).map(|_| { n = n.wrapping_add(37); n }).collect();
                    assert!(q.put(&block));
                    direct.push(&block);
                    if (z >> 40) % 23 == 0 {
                        q.events.push(Event::End);
                        direct.end();
                    }
                }
                let wait = ((z >> 30) % 4) as u32 * 60;
                s.stats.picture_ms.store(wait, Ordering::Relaxed);
                let frames = [80, 160, 171, 256][(z >> 50) as usize % 4];
                feed.fill(&s, &mut got[..frames * ch]);
                direct.set_align_ms(wait);
                direct.pull(&mut want[..frames * ch]);
                assert_eq!(got[..frames * ch], want[..frames * ch], "{channels} channel(s), step {step}");
                assert_eq!(feed.buffer.counters(), direct.counters());
                assert_eq!(feed.buffer.target_ms(), direct.target_ms());
            }
            assert!(direct.counters().underruns > 0 && direct.counters().overflows > 0 && direct.trimmed_ms() > 0, "{:?}", direct.counters());
        }
    }

    /// The player says how long until a block is heard, from what waits in its queue and
    /// in the buffer; a block that finds no room (the feed stopped taking them) is dropped
    /// with everything before it.
    #[test]
    fn a_full_queue_drops_what_is_waiting() {
        let cfg = Config { rate: 1_000, channels: 2, target_ms: 100 };
        let s = shared();
        let (mut q, mut feed) = queue(cfg, None, None);
        let fill = |q: &Queue, s: &Shared| (q.samples.written() - s.gone.load(Ordering::Acquire)) / 2;
        assert!(q.put(&[1; 2 * 150]));
        assert_eq!(fill(&q, &s), 150);
        let mut out = [0i16; 2 * 20];
        feed.fill(&s, &mut out);
        assert_eq!((fill(&q, &s) as usize, feed.buffer.frames()), (130, 130));
        // Nothing taken for a long while: the queue fills, the next block finds no room.
        while q.put(&[2; 2 * 100]) {}
        s.overflow.store(true, Ordering::Release);
        feed.fill(&s, &mut out);
        assert_eq!(feed.buffer.counters().overflows, 1);
        assert_eq!((feed.samples.len(), feed.buffer.frames(), fill(&q, &s)), (0, 0, 0));
        // It starts again from the next block.
        assert!(q.put(&[3; 2 * 150]));
        feed.fill(&s, &mut out);
        assert!(out[2 * 6..].iter().all(|&v| v == 3) && feed.buffer.is_playing(), "{out:?}");
    }

    /// The player's queue holds a second of sound at any format, not as much as the
    /// buffer may hold (3.2 s): at the largest format accepted that is 6 MB, written when
    /// the queue is made.
    #[test]
    fn the_queue_holds_a_second_at_any_format() {
        for (rate, channels, target_ms) in [(8_000u32, 1u16, 100u32), (48_000, 2, 200), (384_000, 8, 1000)] {
            let (q, feed) = queue(Config { rate, channels, target_ms }, None, None);
            assert_eq!(q.samples.free(), rate as usize * usize::from(channels));
            assert_eq!(feed.buffer.queue_frames(), rate as usize);
        }
    }

    /// `--debug=audio`: the feed logs a change of state for another thread to print, in
    /// the words the log always had.
    #[test]
    fn the_feed_logs_changes_for_another_thread() {
        let cfg = Config { rate: 1_000, channels: 1, target_ms: 50 };
        let s = shared();
        let (log, mut printed) = ring::ring(LOG_LINES);
        let (mut q, mut feed) = queue(cfg, Some(log), None);
        let mut out = [0i16; 10];
        feed.fill(&s, &mut out);
        assert_eq!(printed.pop(), None);
        assert!(q.put(&[1; 60]));
        feed.fill(&s, &mut out);
        let started = printed.pop().unwrap();
        assert!(started.playing && printed.pop().is_none());
        let line = Snapshot { ms: 12, ..started }.line();
        assert_eq!(line, "audio: 12 ms: playing, buffer 50 of 50 ms, 0 underrun(s), 0 overflow(s), device 0 ms");
        for _ in 0..6 {
            feed.fill(&s, &mut out);
        }
        assert!(!printed.pop().unwrap().playing);
        drop(feed);
        assert!(printed.is_closed());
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
    fn a_player_doesnt_hang_with_a_sound_server_that_stopped_taking_sound() {
        let thread = |f: Box<dyn FnOnce() + Send>| {
            let (running, ended) = sync_channel::<()>(0);
            let thread = std::thread::spawn(move || {
                let _running = running;
                f();
            });
            PulseThread { thread, ended }
        };
        // Its write never returns: given up on.
        let (release, held) = sync_channel::<()>(0);
        let stuck = thread(Box::new(move || {
            let _ = held.recv();
        }));
        assert!(!stuck.finish(std::time::Duration::from_millis(20)));
        drop(release);
        // One that ends is waited for, one that panicked too.
        assert!(thread(Box::new(|| ())).finish(std::time::Duration::from_secs(60)));
        assert!(thread(Box::new(|| std::panic::resume_unwind(Box::new(())))).finish(std::time::Duration::from_secs(60)));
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
