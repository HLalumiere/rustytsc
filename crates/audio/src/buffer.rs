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
//!   once, and so does an underrun (by half); a steady feed lowers it by
//!   [`SHRINK_MS_PER_S`] a second after [`SETTLE_S`] seconds, and drift correction then
//!   plays the excess out (at most 5 ms a second, the drift limit). So
//!   sound comes as early as the network allows, without a gap.

use std::collections::VecDeque;

/// Largest correction of the playback rate (0.5%).
pub const MAX_DRIFT: f64 = 0.005;
/// The lowest target, in milliseconds (or the configured one, if lower).
pub const MIN_TARGET_MS: u32 = 40;
/// Kept above half again the deepest dip, in milliseconds.
pub const MARGIN_MS: u32 = 20;
/// Seconds of dips the target is chosen from; also how long it holds after an underrun.
pub const WINDOW_S: usize = 20;
/// Seconds of dips seen before the target may come down.
pub const SETTLE_S: usize = 5;
/// The most [`Buffer::set_align_ms`] holds, in milliseconds.
pub const MAX_ALIGN_MS: u32 = 1000;
/// How fast a steady feed lowers the target, in milliseconds a second.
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
    /// The server closed the stream: running dry is then its end, not an underrun.
    ended: bool,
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
}

impl Buffer {
    pub fn new(cfg: Config) -> Self {
        assert!(cfg.rate > 0 && cfg.channels > 0, "audio format");
        let mut b = Self {
            cfg,
            q: VecDeque::new(),
            state: State::Priming,
            pos: 1.0,
            ratio: 1.0,
            err: 0.0,
            counters: Counters::default(),
            ended: false,
            idle: 0,
            dry: None,
            target: 0,
            avg: 0.0,
            dips: VecDeque::new(),
            dip: 0,
            counted: 0,
            hold: 0,
            align: 0,
        };
        b.target = b.ceiling();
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

    pub fn counters(&self) -> Counters {
        self.counters
    }

    pub fn is_playing(&self) -> bool {
        matches!(self.state, State::Playing { .. })
    }

    /// Add samples (interleaved; a trailing partial frame is ignored).
    pub fn push(&mut self, samples: &[i16]) {
        let whole = samples.len() - samples.len() % self.ch();
        if let Some(ago) = self.dry.take() {
            if !self.ended && ago < self.cfg.rate as usize {
                self.counters.underruns += 1;
                self.grow();
            }
        }
        self.ended = false;
        self.idle = 0;
        self.q.extend(&samples[..whole]);
        if self.frames() > self.max_frames() {
            // Back to the target, from the oldest end.
            let drop = (self.frames() - self.target_frames()) * self.ch();
            self.q.drain(..drop.min(self.q.len()));
            self.counters.overflows += 1;
        }
    }

    /// The stream ended (the server closed it): play out what is left, and don't count
    /// running dry afterwards as an underrun.
    pub fn end(&mut self) {
        self.ended = true;
    }

    /// Drop everything and prime again (the server stopped or changed format).
    pub fn clear(&mut self) {
        self.q.clear();
        self.state = State::Priming;
        self.pos = 1.0;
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
            // Start: the first frame doubles as the one behind the read position.
            let first: Vec<i16> = self.q.iter().take(ch).copied().collect();
            for &s in first.iter().rev() {
                self.q.push_front(s);
            }
            self.pos = 1.0;
            self.err = 0.0;
            self.avg = self.frames() as f64;
            self.state = State::Playing { fade_in: self.frames_for_ms(5) };
        }
        self.steer(frames);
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
            self.target -= (self.target - want).min(self.frames_for_ms(SHRINK_MS_PER_S).max(1));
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
