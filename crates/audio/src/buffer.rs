//! The jitter buffer between the server's audio blocks and the sound card.
//!
//! Blocks arrive in bursts and with gaps; the card takes samples at its own steady rate,
//! from a clock that drifts slightly against the server's. The buffer:
//!
//! * **primes**: plays silence until it holds the target amount, so a late block doesn't
//!   run it dry at once;
//! * **corrects drift**: the fill level is measured against the target and the rate at
//!   which samples are taken is nudged by at most ±0.5% (inaudible), so over a long
//!   session the buffer neither runs dry nor grows. Nothing is dropped or repeated for it;
//!   samples are interpolated (Catmull-Rom) at the fractional read position;
//! * **fades** instead of clicking: when it runs dry, the last samples fade out and it
//!   primes again (an underrun, counted); playback fades back in once it is full again;
//! * **caps** itself: past [`Buffer::max_frames`] (a server sending far too much), the
//!   oldest audio is dropped back to the target (an overflow, counted);
//! * **adapts** its target to the network: the configured amount is the most it holds
//!   back. It watches how far below its average (over about two seconds) the fill dips
//!   as blocks come late, over the last [`WINDOW_S`] seconds, and aims at half again
//!   the deepest dip plus
//!   [`MARGIN_MS`], no lower than [`MIN_TARGET_MS`], nor than [`Buffer::set_align_ms`]
//!   asks (so the sound waits as long as the pictures do). A deeper dip raises the target at
//!   once, and so does an underrun (by half); a steady feed lowers it a quarter of the
//!   way (at least [`SHRINK_MS_PER_S`]) each second after [`SETTLE_S`] seconds. The excess is then cut out
//!   a pitch period at a time where the sound repeats (or is quiet), as speech and music
//!   mostly do, which isn't heard ([`TRIM_ABOVE_MS`]); drift correction plays out the
//!   rest (at most 5 ms a second, the drift limit). So
//!   sound comes as early as the network allows, without a gap.

use std::collections::VecDeque;

/// Largest correction of the playback rate (0.5%).
pub const MAX_DRIFT: f64 = 0.005;
/// How much sound may still come after the server's Close is noted, in milliseconds,
/// before the stream is taken to go on (a new sound started at once): the end then no
/// longer excuses running dry. The Close may be noted before the last blocks it follows
/// reach the buffer (see [`Buffer::end`]).
pub const END_TAIL_MS: u32 = 500;
/// The lowest target, in milliseconds (or the configured one, if lower).
pub const MIN_TARGET_MS: u32 = 40;
/// Kept above half again the deepest dip, in milliseconds.
pub const MARGIN_MS: u32 = 20;
/// Seconds of dips the target is chosen from; also how long it holds after an underrun.
pub const WINDOW_S: usize = 20;
/// Seconds of dips seen before the target may come down.
pub const SETTLE_S: usize = 5;
/// The fill more than this above the target (now and on average), in milliseconds,
/// and whole pitch periods are cut out of
/// the sound to catch up: one period (2.5 to 15 ms) at a time, at most one cut in
/// [`TRIM_EVERY_MS`], only where it matches the next period closely ([`TRIM_MATCH`]) or
/// the sound is quiet, cross-faded into the next. Like WebRTC's "accelerate": the pitch
/// stays, speech and music run a moment faster.
pub const TRIM_ABOVE_MS: u32 = 30;
/// At most one cut in this much sound played, in milliseconds.
pub const TRIM_EVERY_MS: u32 = 40;
/// How alike (normalized correlation) the period cut and the next must be.
pub const TRIM_MATCH: f32 = 0.9;
/// Below this level (RMS of 16-bit samples, about -54 dBFS) any period may be cut.
const QUIET_RMS: f32 = 64.0;
/// The most [`Buffer::set_align_ms`] holds, in milliseconds.
pub const MAX_ALIGN_MS: u32 = 1000;
/// How much sound the player's queue to the thread that plays holds, in milliseconds:
/// that thread takes what is queued every few milliseconds, so this rides out a long
/// stall of it without holding seconds of sound at every format (at 384 kHz and eight
/// channels each second is 6 MB).
pub(crate) const QUEUE_MS: u32 = 1000;
/// How fast a steady feed lowers the target, at least, in milliseconds a second (it
/// comes a quarter of the way down each second where that is more).
pub const SHRINK_MS_PER_S: u32 = 10;

/// How the buffer is set up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Config {
    pub rate: u32,
    pub channels: u16,
    /// The most held back to ride out the network, in milliseconds: the fill level
    /// aimed at first, and the highest the adaptive target goes.
    pub target_ms: u32,
}

/// What the buffer did so far, for statistics.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Counters {
    pub underruns: u64,
    pub overflows: u64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    /// Waiting to reach the target (silence).
    Priming,
    /// Playing; `fade_in` frames of the fade-in are left.
    Playing { fade_in: usize },
}

/// Interleaved 16-bit samples waiting to be played.
pub struct Buffer {
    cfg: Config,
    /// Frames, interleaved. While playing, frame 0 is the one *before* the read position
    /// (the interpolation needs one frame behind it).
    q: VecDeque<i16>,
    state: State,
    /// Read position in frames from the front of `q` (between 1 and 2 while playing).
    pos: f64,
    /// Frames taken per frame played: 1 ± [`MAX_DRIFT`].
    ratio: f64,
    /// Smoothed fill error (fill / target - 1).
    err: f64,
    counters: Counters,
    /// The server closed the stream (see [`Buffer::end`]): the next time the buffer runs
    /// dry is its end, not an underrun. The frames pushed since, which end it after
    /// [`END_TAIL_MS`].
    ended: Option<usize>,
    /// Frames played since the last push, while priming (a sound shorter than the target
    /// starts once this reaches the target).
    idle: usize,
    /// Ran dry this many frames ago and not refilled yet (an underrun if audio resumes
    /// within a second and the stream was not closed).
    dry: Option<usize>,
    /// The fill level aimed at now, in frames (adapts: see the module's notes).
    target: usize,
    /// The fill level's average over about two seconds, in frames: dips are measured
    /// from it, so drift correction's own slow swings don't count as the network's.
    avg: f64,
    /// The deepest dip below the average in each of the last [`WINDOW_S`] seconds, in frames.
    dips: VecDeque<usize>,
    /// The deepest dip so far this second.
    dip: usize,
    /// Frames played this second.
    counted: usize,
    /// Seconds before the target may come down again (after an underrun).
    hold: usize,
    /// The least the target may be, to keep in step with the pictures, in frames.
    align: usize,
    /// Frames played since the last try at a cut.
    since_trim: usize,
    /// Frames cut out so far to catch up.
    trimmed: u64,
    /// Room for [`Buffer::trim`]'s mono mix and [`best_period`]'s coarse copy of it, made
    /// once: [`Buffer::pull`] runs on PipeWire's real-time thread, where it allocates
    /// nothing.
    mono: Vec<f32>,
    coarse: Vec<f32>,
}

impl Buffer {
    pub fn new(cfg: Config) -> Self {
        assert!(cfg.rate > 0 && cfg.channels > 0, "audio format");
        // Two of the longest periods trim looks at (see `trim`).
        let scratch = 2 * (cfg.rate as usize * 15 / 1000).max(3);
        let mut b = Self {
            cfg,
            q: VecDeque::new(),
            state: State::Priming,
            pos: 1.0,
            ratio: 1.0,
            err: 0.0,
            counters: Counters::default(),
            ended: None,
            idle: 0,
            dry: None,
            target: 0,
            avg: 0.0,
            dips: VecDeque::with_capacity(WINDOW_S),
            dip: 0,
            counted: 0,
            hold: 0,
            align: 0,
            since_trim: 0,
            trimmed: 0,
            mono: Vec::with_capacity(scratch),
            coarse: Vec::with_capacity(scratch),
        };
        b.target = b.ceiling();
        // Pushes come on the thread that plays (the player queues its blocks for it), so
        // the room is made here: the most held, the frames around the read position, and
        // a block as long as the player's queue on top before it is cut.
        b.q.reserve((b.most_frames() + b.queue_frames() + 3) * b.ch());
        b
    }

    pub fn config(&self) -> Config {
        self.cfg
    }

    fn ch(&self) -> usize {
        usize::from(self.cfg.channels)
    }

    fn frames_for_ms(&self, ms: u32) -> usize {
        (u64::from(self.cfg.rate) * u64::from(ms) / 1000) as usize
    }

    /// Frames to fill before playing, and aimed at while playing.
    pub fn target_frames(&self) -> usize {
        self.target
    }

    /// The target now, in milliseconds.
    pub fn target_ms(&self) -> u32 {
        (self.target as u64 * 1000 / u64::from(self.cfg.rate)) as u32
    }

    /// The configured target: the highest the adaptive one goes.
    fn ceiling(&self) -> usize {
        self.frames_for_ms(self.cfg.target_ms).max(1)
    }

    /// The lowest the adaptive target goes.
    fn floor(&self) -> usize {
        self.frames_for_ms(MIN_TARGET_MS.min(self.cfg.target_ms)).max(self.align).max(1)
    }

    /// The highest it goes: the configured target, or what lining up asks if more.
    fn top(&self) -> usize {
        self.ceiling().max(self.align)
    }

    /// Hold at least `ms` of sound (at most [`MAX_ALIGN_MS`]), so it is heard no sooner
    /// than the pictures it goes with are shown. Takes effect within a second; the fill
    /// follows at the drift limit (5 ms a second).
    pub fn set_align_ms(&mut self, ms: u32) {
        self.align = self.frames_for_ms(ms.min(MAX_ALIGN_MS));
    }

    /// Most frames held: three times the highest target plus 200 ms.
    pub fn max_frames(&self) -> usize {
        3 * self.top() + self.frames_for_ms(200)
    }

    /// The most [`Self::max_frames`] can be, whatever lining up asks.
    pub fn most_frames(&self) -> usize {
        3 * self.ceiling().max(self.frames_for_ms(MAX_ALIGN_MS)) + self.frames_for_ms(200)
    }

    /// Frames the player's queue holds ([`QUEUE_MS`]): the longest block it passes on.
    pub(crate) fn queue_frames(&self) -> usize {
        self.frames_for_ms(QUEUE_MS).max(1)
    }

    /// Frames waiting to be played.
    pub fn frames(&self) -> usize {
        let n = self.q.len() / self.ch();
        match self.state {
            State::Priming => n,
            // The frame behind the read position is already played.
            State::Playing { .. } => n.saturating_sub(self.pos.floor() as usize),
        }
    }

    /// Milliseconds waiting to be played.
    pub fn fill_ms(&self) -> u32 {
        (self.frames() as u64 * 1000 / u64::from(self.cfg.rate)) as u32
    }

    /// The current rate correction, in parts per million (positive: playing faster).
    pub fn drift_ppm(&self) -> i32 {
        ((self.ratio - 1.0) * 1e6).round() as i32
    }

    /// Milliseconds cut out so far to catch up ([`TRIM_ABOVE_MS`]).
    pub fn trimmed_ms(&self) -> u64 {
        self.trimmed * 1000 / u64::from(self.cfg.rate)
    }

    pub fn counters(&self) -> Counters {
        self.counters
    }

    pub fn is_playing(&self) -> bool {
        matches!(self.state, State::Playing { .. })
    }

    /// Add samples (interleaved; a trailing partial frame is ignored).
    pub fn push(&mut self, samples: &[i16]) {
        self.push_parts(samples, &[]);
    }

    /// [`Self::push`] for a block that comes in two pieces (where it wraps around the end
    /// of the player's queue): the same as pushing them joined.
    pub(crate) fn push_parts(&mut self, a: &[i16], b: &[i16]) {
        let len = a.len() + b.len();
        let whole = len - len % self.ch();
        if let Some(ago) = self.dry.take() {
            // The server's Close makes this dry spell the sound's end, once.
            if self.ended.take().is_none() && ago < self.cfg.rate as usize {
                self.counters.underruns += 1;
                self.grow();
            }
        }
        if let Some(pushed) = self.ended {
            let pushed = pushed + whole / self.ch();
            self.ended = (pushed <= self.frames_for_ms(END_TAIL_MS)).then_some(pushed);
        }
        self.idle = 0;
        let from_a = whole.min(a.len());
        self.q.extend(&a[..from_a]);
        self.q.extend(&b[..whole - from_a]);
        if self.frames() > self.max_frames() {
            // Back to the target, from the oldest end (the target can be past the cap
            // for a moment, while it follows a lower hold: then nothing goes, and it is
            // no overflow).
            let drop = self.frames().saturating_sub(self.target_frames()) * self.ch();
            if drop > 0 {
                self.q.drain(..drop.min(self.q.len()));
                self.counters.overflows += 1;
            }
        }
        // Room for the frame `pull` puts in front when playback starts, made here (on
        // the session's thread), not there.
        self.q.reserve(self.ch());
    }

    /// The stream ended (the server closed it): play out what is left, and don't count
    /// the next time the buffer runs dry as an underrun. The last blocks before the
    /// Close may still come after this (it can be noted on its way in, ahead of them):
    /// up to [`END_TAIL_MS`] of them. More than that, without running dry, is a new
    /// sound that started at once, and the end no longer counts.
    pub fn end(&mut self) {
        self.ended = Some(0);
    }

    /// Drop everything and prime again (the server stopped or changed format).
    pub fn clear(&mut self) {
        self.q.clear();
        self.state = State::Priming;
        self.pos = 1.0;
    }

    /// The feed fell so far behind that blocks were lost before reaching the buffer:
    /// what it holds is older than they were, so it goes too (an overflow, counted).
    pub(crate) fn overflowed(&mut self) {
        self.clear();
        self.counters.overflows += 1;
    }

    /// Fill `out` (interleaved, whole frames) with what to play next.
    pub fn pull(&mut self, out: &mut [i16]) {
        let ch = self.ch();
        let frames = out.len() / ch;
        if self.state == State::Priming {
            self.idle += frames;
            if let Some(ago) = &mut self.dry {
                *ago += frames;
            }
            let short_sound = self.frames() > 0 && self.idle >= self.target_frames();
            if self.frames() < self.target_frames() && !short_sound {
                out.fill(0);
                return;
            }
            // Start: the first frame doubles as the one behind the read position. Its
            // samples are copied to the front last first: after each copy, the sample
            // before the one copied has moved up to index ch - 1.
            for _ in 0..ch {
                let s = self.q[ch - 1];
                self.q.push_front(s);
            }
            self.pos = 1.0;
            self.err = 0.0;
            self.avg = self.frames() as f64;
            self.state = State::Playing { fade_in: self.frames_for_ms(5) };
        }
        self.steer(frames);
        self.trim(frames);
        let fade_len = self.frames_for_ms(5).max(1);
        for f in 0..frames {
            // Interpolation needs the frames at floor(pos) - 1 ..= floor(pos) + 2.
            let i = self.pos.floor() as usize;
            if (i + 3) * ch > self.q.len() {
                self.run_dry(out, f, fade_len);
                return;
            }
            let t = self.pos - i as f64;
            for c in 0..ch {
                let at = |k: usize| f64::from(self.q[(i - 1 + k) * ch + c]);
                let v = catmull_rom(at(0), at(1), at(2), at(3), t);
                out[f * ch + c] = v.round().clamp(-32768.0, 32767.0) as i16;
            }
            if let State::Playing { fade_in } = &mut self.state {
                if *fade_in > 0 {
                    let g = 1.0 - *fade_in as f64 / fade_len as f64;
                    for s in &mut out[f * ch..(f + 1) * ch] {
                        *s = (f64::from(*s) * g) as i16;
                    }
                    *fade_in -= 1;
                }
            }
            self.pos += self.ratio;
            while self.pos >= 2.0 {
                self.q.drain(..ch);
                self.pos -= 1.0;
            }
        }
        self.observe(frames);
    }

    /// Well above the target: cut a pitch period out of what is about to play, if one
    /// matches the next closely enough or the sound is quiet (see [`TRIM_ABOVE_MS`]).
    fn trim(&mut self, frames: usize) {
        self.since_trim += frames;
        if self.since_trim < self.frames_for_ms(TRIM_EVERY_MS) {
            return;
        }
        // Measured on the fill's average as well as now, so the swing of a bursty feed
        // isn't cut into.
        let level = (self.avg as usize).min(self.frames());
        let excess = level.saturating_sub(self.target + self.frames_for_ms(TRIM_ABOVE_MS));
        let rate = self.cfg.rate as usize;
        let (lo, hi) = ((rate / 400).max(2), (rate * 15 / 1000).max(3));
        if excess < lo {
            return;
        }
        self.since_trim = 0;
        // Leave the frames interpolation reads now (floor(pos) - 1 ..= floor(pos) + 2).
        let start = self.pos.floor() as usize + 3;
        if start + 2 * hi > self.frames() {
            return;
        }
        let ch = self.ch();
        let (q, mono) = (&self.q, &mut self.mono);
        mono.clear();
        mono.extend((0..2 * hi).map(|i| (0..ch).map(|c| f32::from(q[(start + i) * ch + c])).sum::<f32>() / ch as f32));
        let rms = (mono.iter().map(|v| v * v).sum::<f32>() / mono.len() as f32).sqrt();
        let len = if rms < QUIET_RMS {
            hi.min(excess)
        } else {
            match best_period(mono, lo, hi.min(excess), (rate / 8000).max(1), &mut self.coarse) {
                Some((l, c)) if c >= TRIM_MATCH => l,
                _ => return,
            }
        };
        // Cross-fade the period cut into the next, then drop the next's own frames.
        let q = self.q.make_contiguous();
        for i in 0..len {
            let w = (i as f32 + 0.5) / len as f32;
            for c in 0..ch {
                let (a, b) = (f32::from(q[(start + i) * ch + c]), f32::from(q[(start + len + i) * ch + c]));
                q[(start + i) * ch + c] = (a * (1.0 - w) + b * w).round() as i16;
            }
        }
        self.q.drain((start + len) * ch..(start + 2 * len) * ch);
        self.trimmed += len as u64;
    }

    /// After a pull of `frames` while playing: note how far the fill is below its
    /// average, and once a second choose the target again.
    fn observe(&mut self, frames: usize) {
        let now = self.frames() as f64;
        let alpha = (frames as f64 / (2.0 * f64::from(self.cfg.rate))).min(1.0);
        self.avg += alpha * (now - self.avg);
        self.dip = self.dip.max((self.avg - now).max(0.0) as usize);
        self.counted += frames;
        let second = self.cfg.rate as usize;
        while self.counted >= second {
            self.counted -= second;
            self.adapt();
        }
    }

    /// Once a second: the target from the last [`WINDOW_S`] seconds' dips.
    fn adapt(&mut self) {
        if self.dips.len() == WINDOW_S {
            self.dips.pop_front();
        }
        self.dips.push_back(std::mem::take(&mut self.dip));
        self.hold = self.hold.saturating_sub(1);
        let worst = self.dips.iter().copied().max().unwrap_or(0);
        let want = (worst * 3 / 2 + self.frames_for_ms(MARGIN_MS)).clamp(self.floor(), self.top());
        if want > self.target {
            self.target = want;
        } else if self.hold == 0 && self.dips.len() >= SETTLE_S {
            // A quarter of the way down each second, and at least SHRINK_MS_PER_S.
            let gap = self.target - want;
            self.target -= gap.min((gap / 4).max(self.frames_for_ms(SHRINK_MS_PER_S).max(1)));
        }
    }

    /// An underrun: the target goes up by half (and the margin), and stays there for
    /// [`WINDOW_S`] seconds.
    fn grow(&mut self) {
        self.target = (self.target * 3 / 2 + self.frames_for_ms(MARGIN_MS)).min(self.top());
        self.dips.clear();
        self.dip = 0;
        self.counted = 0;
        self.hold = WINDOW_S;
    }

    /// Ran out at frame `at` of `out`: fade out what was just played, silence the rest,
    /// and prime again.
    fn run_dry(&mut self, out: &mut [i16], at: usize, fade_len: usize) {
        let ch = self.ch();
        let n = fade_len.min(at);
        for k in 0..n {
            let g = k as f64 / n as f64; // 0 at the last frame played
            let f = at - n + k;
            for s in &mut out[f * ch..(f + 1) * ch] {
                *s = (f64::from(*s) * (1.0 - g)) as i16;
            }
        }
        out[at * ch..].fill(0);
        // Counted when audio comes back soon (see `push`): a sound that simply ended
        // is no underrun. The few frames left (fewer than three) are dropped.
        self.dry = Some(0);
        self.q.clear();
        self.state = State::Priming;
        self.pos = 1.0;
        self.idle = 0;
    }

    /// Adjust the playback rate from the fill level, once per pull of `frames`. The
    /// error is smoothed over about two seconds, so bursts don't move it.
    fn steer(&mut self, frames: usize) {
        let target = self.target_frames() as f64;
        let e = self.frames() as f64 / target - 1.0;
        let alpha = (frames as f64 / (2.0 * f64::from(self.cfg.rate))).min(1.0);
        self.err += alpha * (e - self.err);
        // Full correction at a quarter of the target off (or more).
        self.ratio = 1.0 + (self.err * 4.0 * MAX_DRIFT).clamp(-MAX_DRIFT, MAX_DRIFT);
    }
}

/// The period `l` in `lo..=hi` (frames) over which `x` repeats best: the normalized
/// correlation of `x[..l]` with `x[l..2l]`, searched on `x` averaged in groups of `step`
/// and then refined around the best (in `coarse`, which keeps its room for the next
/// call). `x` holds at least `2 * hi` frames.
fn best_period(x: &[f32], lo: usize, hi: usize, step: usize, coarse: &mut Vec<f32>) -> Option<(usize, f32)> {
    fn corr(x: &[f32], l: usize) -> f32 {
        let (mut xy, mut xx, mut yy) = (0.0f32, 0.0f32, 0.0f32);
        for i in 0..l {
            let (a, b) = (x[i], x[i + l]);
            xy += a * b;
            xx += a * a;
            yy += b * b;
        }
        if xx > 0.0 && yy > 0.0 {
            xy / (xx * yy).sqrt()
        } else {
            0.0
        }
    }
    if lo > hi {
        return None;
    }
    coarse.clear();
    coarse.extend(x[..2 * hi].chunks(step).map(|c| c.iter().sum::<f32>() / c.len() as f32));
    let coarse = &coarse[..];
    let around = (lo / step..=hi / step).filter(|&l| l > 0 && 2 * l <= coarse.len()).map(|l| (l, corr(coarse, l))).max_by(|a, b| a.1.total_cmp(&b.1))?.0 * step;
    (around.saturating_sub(step).max(lo)..=(around + step).min(hi)).map(|l| (l, corr(x, l))).max_by(|a, b| a.1.total_cmp(&b.1))
}

/// Catmull-Rom interpolation between `p1` and `p2` at `t` (0..1).
fn catmull_rom(p0: f64, p1: f64, p2: f64, p3: f64, t: f64) -> f64 {
    let (t2, t3) = (t * t, t * t * t);
    0.5 * ((2.0 * p1) + (-p0 + p2) * t + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2 + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config { rate: 1000, channels: 2, target_ms: 100 }
    }

    /// `n` stereo frames counting up from `start` (left) and down (right).
    fn ramp(start: i16, n: usize) -> Vec<i16> {
        (0..n).flat_map(|k| [start + k as i16, -(start + k as i16)]).collect()
    }

    #[test]
    fn primes_with_silence_then_plays_in_order() {
        let mut b = Buffer::new(cfg());
        b.push(&ramp(100, 50));
        let mut out = vec![1i16; 20];
        b.pull(&mut out);
        assert!(out.iter().all(|&s| s == 0) && !b.is_playing());
        b.push(&ramp(150, 60)); // 110 frames: past the 100-frame target
        let mut out = vec![0i16; 40];
        b.pull(&mut out);
        assert!(b.is_playing());
        // After the 5-frame fade-in the samples come in order (no drift yet: ratio ~1).
        assert_eq!(&out[10..16], &[105, -105, 106, -106, 107, -107]);
    }

    #[test]
    fn starting_doubles_the_first_frame_whatever_the_channels() {
        for ch in 1..=6u16 {
            let mut b = Buffer::new(Config { rate: 1000, channels: ch, target_ms: 10 });
            let samples: Vec<i16> = (0..20 * ch as i16).collect();
            b.push(&samples);
            b.pull(&mut []);
            assert!(b.is_playing());
            let ch = usize::from(ch);
            let front: Vec<i16> = b.q.iter().take(3 * ch).copied().collect();
            let want: Vec<i16> = samples[..ch].iter().chain(&samples[..2 * ch]).copied().collect();
            assert_eq!(front, want, "{ch} channel(s)");
        }
    }

    /// Every sample played, and what is left waiting, over a feed that bursts, stops and
    /// comes at the wrong speed: as hashed before `best_period` kept each correlation it
    /// worked out. Making this faster may not change a sample.
    #[test]
    fn what_is_played_is_the_same_to_the_bit() {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut note = |v: u64| hash = (hash ^ v).wrapping_mul(0x100_0000_01b3);
        let (mut trimmed, mut underruns, mut overflows) = (0, 0, 0);
        for (rate, channels, quantum) in [(48_000u32, 2u16, 1024usize), (44_100, 1, 441), (22_050, 6, 100)] {
            let mut b = Buffer::new(Config { rate, channels, target_ms: 150 });
            let mut seed = 0x1357_9bdfu32;
            let (mut at, mut out) = (0u64, vec![0i16; quantum * usize::from(channels)]);
            for step in 0..rate as usize * 20 / quantum {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                // Nothing for a while, then several blocks at once; some a little too long.
                let blocks = match step * quantum / (rate as usize / 10) {
                    40..=43 => 0,
                    44 => 3,
                    90..=91 => 8,
                    _ => usize::from(seed >> 28 != 0) + usize::from(seed >> 28 == 1),
                };
                for _ in 0..blocks {
                    let block: Vec<i16> = (0..quantum + usize::from(step % 200 < 40) * quantum / 33)
                        .flat_map(|_| {
                            at += 1;
                            // Triangles (whole numbers: the same on every machine).
                            let wave = |hz: u32, high: i64| {
                                let period = i64::from(rate / hz);
                                ((at as i64 % period - period / 2).abs() * 4 - period) * high / period
                            };
                            (0..channels).map(move |c| (wave(220, 9000) + wave(97 * u32::from(c + 1), 300)) as i16).collect::<Vec<_>>()
                        })
                        .collect();
                    b.push(&block);
                }
                b.pull(&mut out);
                out.iter().for_each(|&s| note(u64::from(s as u16)));
                note(b.frames() as u64);
            }
            trimmed += b.trimmed_ms();
            underruns += b.counters().underruns;
            overflows += b.counters().overflows;
        }
        assert!(trimmed > 0 && underruns > 0 && overflows > 0, "every path taken: {trimmed} ms cut, {underruns} underrun(s), {overflows} overflow(s)");
        assert_eq!(hash, 0xe5e9_6658_ebc0_f4fb, "{hash:#x}");
    }


    /// The pictures' wait ends: the cap falls at once, the target second by second. The
    /// blocks that come meanwhile lose nothing, and aren't counted as if they did.
    #[test]
    fn a_target_above_the_cap_is_no_overflow() {
        let mut b = Buffer::new(cfg());
        b.set_align_ms(900);
        b.push(&ramp(0, 110));
        b.pull(&mut [0; 2 * 10]);
        // A second later the target follows the pictures, and then the fill.
        for _ in 0..100 {
            b.push(&ramp(0, 10));
            b.pull(&mut [0; 2 * 10]);
        }
        assert_eq!(b.target_ms(), 900);
        b.push(&ramp(0, 750));
        b.set_align_ms(0);
        assert!(b.frames() > b.max_frames() && b.frames() < b.target_frames());
        for _ in 0..10 {
            b.push(&ramp(0, 5));
            b.pull(&mut [0; 2 * 5]);
        }
        assert_eq!(b.counters().overflows, 0);
        // More than the target is cut back to it, and counted.
        b.push(&ramp(0, 200));
        assert_eq!((b.counters().overflows, b.frames()), (1, b.target_frames()));
    }

    #[test]
    fn running_dry_fades_counts_and_primes_again() {
        let mut b = Buffer::new(cfg());
        b.push(&vec![10_000; 2 * 100]);
        let mut out = vec![0i16; 2 * 150];
        b.pull(&mut out);
        assert!(!b.is_playing());
        // Faded towards the end of what was played, silent after it.
        let last_played = out.iter().rposition(|&s| s != 0).unwrap();
        assert!(out[last_played].abs() < 10_000 / 2, "{}", out[last_played]);
        assert!(out[2 * 100..].iter().all(|&s| s == 0));
        // Audio coming back within a second: that was an underrun.
        assert_eq!(b.counters().underruns, 0);
        b.pull(&mut out);
        b.push(&[1, 1]);
        assert_eq!(b.counters().underruns, 1);
    }

    #[test]
    fn the_end_of_a_sound_is_no_underrun() {
        // Closed by the server, or quiet for over a second, then a new sound.
        let mut b = Buffer::new(cfg());
        let mut out = vec![0i16; 2 * 150];
        b.push(&vec![5; 2 * 100]);
        b.end();
        b.pull(&mut out);
        b.push(&[1, 1]);
        let mut b2 = Buffer::new(cfg());
        b2.push(&vec![5; 2 * 100]);
        b2.pull(&mut out);
        for _ in 0..8 {
            b2.pull(&mut out); // 1.2 s of silence
        }
        b2.push(&[1, 1]);
        assert_eq!((b.counters().underruns, b2.counters().underruns), (0, 0));
    }

    /// Issue #26: the Close may be noted before the stream's last blocks are pushed.
    /// The dry spell after them is still the end; the next one, with no Close, isn't.
    #[test]
    fn a_close_noted_before_the_last_blocks_still_ends_the_sound() {
        let mut b = Buffer::new(cfg());
        let mut out = vec![0i16; 2 * 150];
        b.push(&vec![5; 2 * 100]);
        b.pull(&mut out[..2 * 50]);
        assert!(b.is_playing());
        b.end();
        b.push(&[5; 2 * 40]); // the last 40 ms, after the Close was noted
        b.pull(&mut out);
        assert!(!b.is_playing());
        b.push(&vec![5; 2 * 100]); // a new sound
        assert_eq!(b.counters().underruns, 0);
        // Its own dry spell, with no Close, is an underrun again.
        b.pull(&mut out);
        b.pull(&mut out);
        b.push(&[1, 1]);
        assert_eq!(b.counters().underruns, 1);
    }

    /// A new sound that starts right after the Close, before the buffer ran dry: once
    /// more than END_TAIL_MS came, a dry spell is an underrun again.
    #[test]
    fn a_sound_right_after_a_close_counts_its_underruns() {
        let mut b = Buffer::new(cfg());
        let mut out = vec![0i16; 2 * 10];
        b.push(&vec![5; 2 * 100]);
        b.end();
        for _ in 0..60 {
            b.pull(&mut out);
            b.push(&[5; 2 * 10]); // 600 ms more, the buffer never dry
        }
        assert!(b.is_playing());
        let mut long = vec![0i16; 2 * 400];
        b.pull(&mut long);
        assert!(!b.is_playing());
        b.push(&[1, 1]);
        assert_eq!(b.counters().underruns, 1);
        // Within END_TAIL_MS, the end still holds.
        let mut b = Buffer::new(cfg());
        b.push(&vec![5; 2 * 100]);
        b.end();
        for _ in 0..40 {
            b.pull(&mut out);
            b.push(&[5; 2 * 10]); // 400 ms
        }
        b.pull(&mut long);
        b.push(&[1, 1]);
        assert_eq!(b.counters().underruns, 0);
    }

    #[test]
    fn a_sound_shorter_than_the_target_still_plays() {
        let mut b = Buffer::new(cfg());
        b.push(&[7_000; 2 * 30]); // 30 ms, target 100 ms
        let mut out = vec![0i16; 2 * 50];
        let mut heard = false;
        for _ in 0..4 {
            b.pull(&mut out);
            heard |= out.iter().any(|&s| s > 3_000);
        }
        assert!(heard);
    }

    #[test]
    fn drift_correction_follows_the_fill_level_within_half_a_percent() {
        let mut b = Buffer::new(cfg());
        b.push(&vec![0; 2 * 400]);
        let mut out = vec![0i16; 2 * 10];
        for _ in 0..200 {
            b.pull(&mut out);
            b.push(&[0; 2 * 10]);
        }
        // Far above the target: plays faster, at most 0.5%.
        assert!(b.drift_ppm() > 0 && b.drift_ppm() <= 5000, "{}", b.drift_ppm());
        let mut b = Buffer::new(cfg());
        b.push(&vec![0; 2 * 100]);
        for _ in 0..50 {
            b.pull(&mut out);
            b.push(&[0; 2 * 9]); // the server sends 10% less than we play
        }
        assert!(b.drift_ppm() < 0 && b.drift_ppm() >= -5000, "{}", b.drift_ppm());
    }

    #[test]
    fn steady_feed_keeps_the_fill_near_the_target() {
        // The server's clock runs 0.3% fast against the card: drift correction absorbs it.
        let mut b = Buffer::new(Config { rate: 48_000, channels: 1, target_ms: 150 });
        let mut out = vec![0i16; 480];
        let mut sent = 0.0f64;
        for k in 0..12_000 {
            // 2 minutes in 10 ms steps.
            let want = (k + 1) as f64 * 480.0 * 1.003;
            let n = (want - sent) as usize;
            b.push(&vec![1000; n]);
            sent += n as f64;
            b.pull(&mut out);
        }
        assert_eq!(b.counters(), Counters::default());
        // A steady feed needs little: the target came down to the floor, and the fill
        // with it.
        assert_eq!(b.target_ms(), MIN_TARGET_MS);
        assert!((35..=60).contains(&b.fill_ms()), "{} ms", b.fill_ms());
    }

    /// Two minutes at 48 kHz mono: every 10 ms a pull of `pull` frames, and the server's
    /// blocks pushed as `send(step)` says (frames to push at 10 ms step `step`).
    fn run(target_ms: u32, pull: usize, send: impl Fn(usize) -> usize) -> Buffer {
        let mut b = Buffer::new(Config { rate: 48_000, channels: 1, target_ms });
        let mut out = vec![0i16; pull];
        for k in 0..12_000 {
            let n = send(k);
            if n > 0 {
                b.push(&vec![1000; n]);
            }
            b.pull(&mut out);
        }
        b
    }

    #[test]
    fn the_target_starts_at_the_setting_and_comes_down_on_a_steady_feed() {
        let b = Buffer::new(Config { rate: 48_000, channels: 2, target_ms: 400 });
        assert_eq!(b.target_ms(), 400);
        let b = run(400, 480, |_| 480);
        assert_eq!(b.counters(), Counters::default());
        assert_eq!(b.target_ms(), MIN_TARGET_MS);
    }

    #[test]
    fn bursts_keep_the_target_above_their_swing() {
        // A 200 ms block every 200 ms: the fill swings 100 ms either side of its average,
        // so the target settles above that swing, well under the 500 ms setting, with no
        // gap in the sound.
        let b = run(500, 480, |k| if k % 20 == 0 { 9600 } else { 0 });
        assert_eq!(b.counters(), Counters::default());
        assert!((120..=250).contains(&b.target_ms()), "{} ms", b.target_ms());
    }

    #[test]
    fn the_sound_cards_pull_size_counts_as_a_dip() {
        // PipeWire on a VM takes about 21 ms at a time; the server sends 10 ms blocks.
        let mut b = Buffer::new(Config { rate: 48_000, channels: 1, target_ms: 400 });
        let mut out = vec![0i16; 1024];
        let mut owed = 0usize;
        for _ in 0..12_000 {
            b.push(&vec![1000; 480]);
            owed += 480;
            while owed >= 1024 {
                b.pull(&mut out);
                owed -= 1024;
            }
        }
        assert_eq!(b.counters(), Counters::default());
        assert!(b.target_ms() >= MIN_TARGET_MS && b.target_ms() <= 100, "{} ms", b.target_ms());
    }

    #[test]
    fn the_target_stays_in_step_with_the_pictures() {
        let mut b = Buffer::new(Config { rate: 48_000, channels: 1, target_ms: 400 });
        let mut out = vec![0i16; 480];
        b.set_align_ms(180);
        for _ in 0..12_000 {
            b.push(&vec![1000; 480]);
            b.pull(&mut out);
        }
        assert_eq!(b.target_ms(), 180);
        assert!((170..=200).contains(&b.fill_ms()), "{} ms", b.fill_ms());
        // Pictures later than the jitter setting: lining up wins, up to a second.
        b.set_align_ms(5000);
        for _ in 0..200 {
            b.push(&vec![1000; 480]);
            b.pull(&mut out);
        }
        assert_eq!(b.target_ms(), MAX_ALIGN_MS);
    }

    /// `seconds` of 44.1 kHz stereo made by `wave` (sample number to value), fed in 10 ms
    /// blocks with a 10 ms pull after each; the output, and the fill and target each second.
    fn feed(target_ms: u32, seconds: usize, wave: impl Fn(usize) -> i16) -> (Buffer, Vec<i16>, Vec<(u32, u32)>) {
        let mut b = Buffer::new(Config { rate: 44_100, channels: 2, target_ms });
        let mut out = vec![0i16; 441 * 2];
        let (mut heard, mut levels, mut n) = (Vec::new(), Vec::new(), 0usize);
        for k in 0..seconds * 100 {
            let block: Vec<i16> = (n..n + 441).flat_map(|i| [wave(i), wave(i)]).collect();
            n += 441;
            b.push(&block);
            b.pull(&mut out);
            heard.extend_from_slice(&out);
            if k % 100 == 99 {
                levels.push((b.fill_ms(), b.target_ms()));
            }
        }
        (b, heard, levels)
    }

    fn sine(i: usize) -> i16 {
        (8000.0 * (2.0 * std::f64::consts::PI * 220.0 * i as f64 / 44_100.0).sin()) as i16
    }

    #[test]
    fn a_tone_catches_up_by_whole_periods_and_stays_smooth() {
        let (b, heard, levels) = feed(400, 60, sine);
        assert_eq!(b.counters(), Counters::default());
        assert!(b.trimmed_ms() > 200, "{} ms cut", b.trimmed_ms());
        // The fill keeps up with the target as it comes down (drift alone: 5 ms a second).
        for (s, &(fill, target)) in levels.iter().enumerate().skip(10) {
            assert!(fill <= target + TRIM_ABOVE_MS + 40, "at {} s: {fill} ms for {target} ms", s + 1);
        }
        // No click: no step between samples steeper than the tone's own (by a margin),
        // after the 5 ms fade-in.
        let steepest = 8000.0 * 2.0 * std::f64::consts::PI * 220.0 / 44_100.0;
        let left: Vec<i16> = heard.iter().step_by(2).copied().collect();
        let start = left.iter().position(|&v| v != 0).unwrap() + 441;
        let worst = left[start..].windows(2).map(|w| (f64::from(w[1]) - f64::from(w[0])).abs()).fold(0.0, f64::max);
        assert!(worst <= steepest * 1.3, "step of {worst} against {steepest:.0}");
    }

    #[test]
    fn noise_isnt_cut_and_quiet_is() {
        // Noise never repeats: only drift correction catches up.
        let noise = |i: usize| {
            // SplitMix64's finalizer: no pattern at any lag.
            let mut z = (i as u64).wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            ((z ^ (z >> 31)) >> 48) as i16 / 4
        };
        let (b, _, _) = feed(400, 20, noise);
        assert_eq!(b.trimmed_ms(), 0);
        // Near silence may be cut anywhere.
        let (b, _, levels) = feed(400, 20, |i| (i % 7) as i16 - 3);
        assert!(b.trimmed_ms() > 0);
        let (fill, target) = levels[levels.len() - 1];
        assert!(fill <= target + TRIM_ABOVE_MS + 40, "{fill} ms for {target} ms");
    }

    #[test]
    fn an_underrun_raises_the_target_and_holds_it() {
        let mut b = run(400, 480, |_| 480);
        assert_eq!(b.target_ms(), MIN_TARGET_MS);
        // The feed stops for 200 ms, then resumes: an underrun.
        let mut out = vec![0i16; 480];
        for _ in 0..20 {
            b.pull(&mut out);
        }
        b.push(&vec![1000; 480]);
        assert_eq!(b.counters().underruns, 1);
        assert_eq!(b.target_ms(), MIN_TARGET_MS * 3 / 2 + MARGIN_MS);
        // Held for the window, steady feed or not.
        for _ in 0..1000 {
            b.push(&vec![1000; 480]);
            b.pull(&mut out);
        }
        assert_eq!(b.target_ms(), MIN_TARGET_MS * 3 / 2 + MARGIN_MS);
    }

    #[test]
    fn a_flood_is_cut_back_to_the_target() {
        let mut b = Buffer::new(cfg());
        b.push(&vec![0; 2 * 1000]);
        assert_eq!(b.counters().overflows, 1);
        assert_eq!(b.frames(), b.target_frames());
    }

    #[test]
    fn interpolation_is_exact_on_samples_and_smooth_between() {
        assert_eq!(catmull_rom(0.0, 1.0, 2.0, 3.0, 0.0), 1.0);
        assert_eq!(catmull_rom(0.0, 1.0, 2.0, 3.0, 1.0), 2.0);
        assert!((catmull_rom(0.0, 1.0, 2.0, 3.0, 0.5) - 1.5).abs() < 1e-9);
    }
}
