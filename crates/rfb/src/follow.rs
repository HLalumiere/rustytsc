//! The picture's quality, following the link.
//!
//! Where the connection leaves the quality to us ([`crate::Options::follow`]), the
//! pictures are exact as long as they arrive in time, and JPEG (inside Tight) of a lower
//! and lower quality as they take longer: the levels of [`RUNGS`], sent again with
//! SetEncodings when they change ([`crate::Connection::levels`]).
//!
//! **What is measured** is how long each update takes to arrive: the time spent waiting
//! for its bytes once its first has come. Our own work on it doesn't count, nor the wait
//! for an update to begin: a still screen isn't a slow link. Only updates of
//! [`EVIDENCE`] bytes or more say anything, and not the whole picture we asked for
//! ourselves (at the start, after a change of size, or to have it exact again): it is
//! no ordinary update. Nor what the server made before it heard of a change of levels:
//! the session says when that is over.
//!
//! **What is decided**, a window at a time ([`WINDOW`]):
//! - The slowest update took longer than [`SLOW`]: down, to the best rung at which it
//!   would have come within [`AIM`], going by what each rung's pictures weigh.
//! - A step down is a trial. If the next updates don't arrive sooner for their pixels,
//!   it isn't the link that is slow, or the server makes nothing of the levels: the step
//!   is taken back, and none is tried again for [`REST`].
//! - The slowest would have come within [`EASY`] on a better rung, some windows on end:
//!   up, to that rung. Here an update's time is all of it, from its first byte to its
//!   last, our own work included: where we are the slow ones, the wait says too little
//!   of what a heavier picture would take. Back at exact, the whole picture is asked for
//!   again, so that nothing that came as JPEG stays.
//! - No update of that size in a window: nothing is known, and nothing changes.
use std::fmt;
use std::time::{Duration, Instant};

/// How long updates are watched before anything is decided.
pub const WINDOW: Duration = Duration::from_secs(1);
/// The least an update weighs, in bytes, for its time to say something of the link.
pub const EVIDENCE: u64 = 16 * 1024;
/// An update that took longer than this to arrive is slow: a dozen a second couldn't.
pub const SLOW: Duration = Duration::from_millis(80);
/// What a step down aims for.
pub const AIM: Duration = Duration::from_millis(40);
/// What the slowest update must stay under on a better rung, for a step up to it.
pub const EASY: Duration = Duration::from_millis(30);
/// After a step down that brought nothing: how long before another is tried.
pub const REST: Duration = Duration::from_secs(60);
/// The windows on end that must allow a step up before it is taken, at first; twice as
/// many after each step up that had to be taken back, to [`MOST_PATIENCE`].
pub const PATIENCE: u32 = 3;
pub const MOST_PATIENCE: u32 = 48;
/// A step down has brought something when an update's pixels take this share of the
/// time they took before, or less.
const GAIN: f64 = 0.8;

/// What is asked of the server for its pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Levels {
    /// JPEG's quality inside Tight, 0 (the lowest) to 9. `None`: no JPEG, every picture
    /// exact.
    pub jpeg: Option<u8>,
    /// The compression level, 0 to 9. `None`: the server's own.
    pub compress: Option<u8>,
}

impl fmt::Display for Levels {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.jpeg {
            None => f.write_str("exact")?,
            Some(q) => write!(f, "JPEG {q}")?,
        }
        match self.compress {
            None => Ok(()),
            Some(l) => write!(f, ", compression {l}"),
        }
    }
}

/// The rungs, the best first. The compression goes up only where the link is slow
/// enough for the server's time not to matter (against TigerVNC, level 6 takes a fifth
/// off what isn't JPEG, and the levels above it little more).
pub const RUNGS: [Levels; 6] = [
    Levels { jpeg: None, compress: None },
    Levels { jpeg: Some(8), compress: None },
    Levels { jpeg: Some(6), compress: None },
    Levels { jpeg: Some(4), compress: Some(6) },
    Levels { jpeg: Some(2), compress: Some(6) },
    Levels { jpeg: Some(0), compress: Some(6) },
];
/// About what a picture of many colours weighs on each rung, the exact one being 1
/// (measured against TigerVNC). It only says how far a step goes: what comes of the
/// step is measured.
const WEIGHT: [f64; 6] = [1.0, 0.33, 0.22, 0.13, 0.10, 0.07];

/// Why the levels changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// Updates took too long to arrive.
    Slow,
    /// They would arrive in time on this better rung too.
    Quick,
    /// The step down brought nothing, and is taken back.
    NoGain,
}

/// A change of levels, to send.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
    pub levels: Levels,
    pub why: Why,
    /// How long the window's slowest update took to arrive: the wait for its bytes
    /// (for a step up: all of its time).
    pub slowest: Duration,
    /// The whole picture is to be asked for again: it is exact from here.
    pub refresh: bool,
}

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ms = self.slowest.as_millis();
        match self.why {
            Why::Slow => write!(f, "{}: the slowest update took {ms} ms to arrive", self.levels),
            Why::Quick => write!(f, "{}: the slowest update took {ms} ms to arrive, and has time for more", self.levels),
            Why::NoGain => write!(f, "{} again: lower didn't bring the updates sooner ({ms} ms)", self.levels),
        }
    }
}

struct Trial {
    /// The rung before the step.
    from: usize,
    /// Seconds an update's pixel took to arrive there.
    per_pixel: f64,
}

/// The rung we are on, and what the updates of this window said.
pub struct Follow {
    window: Duration,
    /// A compression level the connection's file fixed: ours aren't used.
    compress: Option<u8>,
    rung: usize,
    began: Instant,
    /// The longest wait for an update's bytes, and the longest an update took in all.
    slowest: Option<(Duration, Duration)>,
    waited: Duration,
    pixels: u64,
    calm: u32,
    reach: usize,
    patience: u32,
    /// The last step was one up.
    rose: bool,
    trial: Option<Trial>,
    rest_until: Option<Instant>,
    /// Bits a second, of the updates we had to wait for.
    rate: Option<f64>,
}

impl Follow {
    /// On the best rung, watching windows of `window`. `compress`: the level the
    /// connection's file fixed, if it did.
    pub fn new(window: Duration, compress: Option<u8>, now: Instant) -> Self {
        Self {
            window,
            compress,
            rung: 0,
            began: now,
            slowest: None,
            waited: Duration::ZERO,
            pixels: 0,
            calm: 0,
            reach: 0,
            patience: PATIENCE,
            rose: false,
            trial: None,
            rest_until: None,
            rate: None,
        }
    }

    /// What is asked for now.
    pub fn levels(&self) -> Levels {
        Levels { jpeg: RUNGS[self.rung].jpeg, compress: self.compress.or(RUNGS[self.rung].compress) }
    }

    /// The link's speed in kbit/s, as the updates we waited for arrived; `None` until
    /// one took long enough to tell.
    pub fn kbps(&self) -> Option<u32> {
        self.rate.map(|r| (r / 1000.0).round().max(1.0) as u32)
    }

    /// A whole update came, for the link's speed alone: its bytes, how long it took
    /// from its first byte to its last, and how long of that we waited for bytes.
    pub fn measure(&mut self, bytes: u64, took: Duration, waited: Duration) {
        // Bytes that were there as we came for them say nothing of the link's speed:
        // only an update we mostly waited for does.
        if bytes >= EVIDENCE && waited >= Duration::from_millis(20) && waited * 2 >= took {
            let sample = bytes as f64 * 8.0 / took.as_secs_f64();
            self.rate = Some(self.rate.map_or(sample, |old| old + (sample - old) / 4.0));
        }
    }

    /// A whole update came, to judge the levels by: its bytes, its rectangles' pixels,
    /// how long it took from its first byte to its last, and how long of that we waited
    /// for bytes.
    pub fn update(&mut self, bytes: u64, pixels: u64, took: Duration, waited: Duration) {
        if bytes < EVIDENCE {
            return;
        }
        let took = took.max(waited);
        self.slowest = Some(self.slowest.map_or((waited, took), |s| (s.0.max(waited), s.1.max(took))));
        self.waited += waited;
        self.pixels += pixels;
    }

    /// At a window's end, whether the levels change. To call often.
    pub fn decide(&mut self, now: Instant) -> Option<Step> {
        if now.saturating_duration_since(self.began) < self.window {
            return None;
        }
        self.began = now;
        let (waited, pixels) = (std::mem::take(&mut self.waited), std::mem::take(&mut self.pixels));
        let (slowest, longest) = self.slowest.take()?;
        let per_pixel = waited.as_secs_f64() / pixels.max(1) as f64;
        let on = |rung: usize, from: usize| slowest.mul_f64(WEIGHT[rung] / WEIGHT[from]);

        if let Some(trial) = self.trial.take() {
            if per_pixel > trial.per_pixel * GAIN {
                self.rung = trial.from;
                (self.calm, self.rose) = (0, false);
                self.rest_until = Some(now + REST);
                return Some(self.step(Why::NoGain, slowest));
            }
        }
        if slowest > SLOW {
            self.calm = 0;
            let resting = self.rest_until.is_some_and(|until| now < until);
            if self.rung + 1 == RUNGS.len() || resting {
                return None;
            }
            let from = self.rung;
            self.rung = (from + 1..RUNGS.len()).find(|rung| on(*rung, from) <= AIM).unwrap_or(RUNGS.len() - 1);
            // A step up that didn't hold: the next one waits longer.
            if std::mem::take(&mut self.rose) {
                self.patience = (self.patience * 2).min(MOST_PATIENCE);
            }
            self.trial = Some(Trial { from, per_pixel });
            return Some(self.step(Why::Slow, slowest));
        }
        // The best rung this window would allow; of several windows, the least of them.
        let Some(reach) = (0..self.rung).find(|rung| longest.mul_f64(WEIGHT[*rung] / WEIGHT[self.rung]) <= EASY) else {
            self.calm = 0;
            return None;
        };
        self.reach = if self.calm == 0 { reach } else { self.reach.max(reach) };
        self.calm += 1;
        if self.calm < self.patience {
            return None;
        }
        // (The step up before this one held.)
        if self.rose {
            self.patience = PATIENCE;
        }
        (self.rung, self.calm, self.rose) = (self.reach, 0, true);
        Some(self.step(Why::Quick, longest))
    }

    fn step(&self, why: Why, slowest: Duration) -> Step {
        Step { levels: self.levels(), why, slowest, refresh: self.rung == 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);
    const BIG: u64 = 200_000;
    const PIXELS: u64 = 1_000_000;

    /// A follower, and the clock its windows go by.
    struct Bench {
        follow: Follow,
        now: Instant,
    }
    impl Bench {
        fn new(compress: Option<u8>) -> Self {
            let now = Instant::now();
            Self { follow: Follow::new(WINDOW, compress, now), now }
        }
        /// A window in which the slowest update of `bytes` took `ms` to arrive.
        fn window_of(&mut self, bytes: u64, ms: u32) -> Option<Step> {
            self.follow.update(bytes, PIXELS, MS * ms, MS * ms);
            self.now += WINDOW;
            self.follow.decide(self.now)
        }
        fn window(&mut self, ms: u32) -> Option<Step> {
            self.window_of(BIG, ms)
        }
        fn quiet(&mut self) -> Option<Step> {
            self.now += WINDOW;
            self.follow.decide(self.now)
        }
        fn jpeg(&self) -> Option<u8> {
            self.follow.levels().jpeg
        }
    }

    #[test]
    fn exact_while_updates_arrive_in_time() {
        let mut b = Bench::new(None);
        for ms in [0, 5, 40, 80] {
            assert_eq!(b.window(ms), None, "{ms} ms");
        }
        assert_eq!(b.follow.levels(), Levels { jpeg: None, compress: None });
    }

    #[test]
    fn nothing_is_decided_before_the_windows_end_or_without_an_update_of_some_size() {
        let mut b = Bench::new(None);
        b.follow.update(BIG, PIXELS, MS * 500, MS * 500);
        assert_eq!(b.follow.decide(b.now + WINDOW - MS), None);
        // A small update that took long: the server thinking, not the link.
        let mut b = Bench::new(None);
        assert_eq!(b.window_of(EVIDENCE - 1, 500), None);
        assert_eq!(b.quiet(), None);
        assert_eq!(b.jpeg(), None);
    }

    #[test]
    fn a_slow_update_steps_down_as_far_as_its_time_says() {
        // 100 ms: a third of it is within the aim.
        let mut b = Bench::new(None);
        let step = b.window(100).unwrap();
        assert_eq!((step.levels, step.why, step.slowest, step.refresh), (RUNGS[1], Why::Slow, MS * 100, false));
        assert_eq!(step.to_string(), "JPEG 8: the slowest update took 100 ms to arrive");
        // 300 ms: 0.13 of it is; the compression goes up there too.
        let mut b = Bench::new(None);
        assert_eq!(b.window(300).unwrap().levels, Levels { jpeg: Some(4), compress: Some(6) });
        assert_eq!(b.follow.levels().to_string(), "JPEG 4, compression 6");
        // Two seconds: the lowest rung, though it isn't enough.
        let mut b = Bench::new(None);
        assert_eq!(b.window(2000).unwrap().levels, RUNGS[5]);
        // And from there no further.
        assert_eq!(b.window(140), None);
        assert_eq!(b.window(500), None);
    }

    #[test]
    fn the_files_compression_level_stays() {
        let mut b = Bench::new(Some(2));
        assert_eq!(b.follow.levels(), Levels { jpeg: None, compress: Some(2) });
        assert_eq!(b.window(2000).unwrap().levels, Levels { jpeg: Some(0), compress: Some(2) });
    }

    #[test]
    fn a_step_down_that_brings_nothing_is_taken_back_and_not_tried_for_a_while() {
        let mut b = Bench::new(None);
        assert_eq!(b.window(300).unwrap().levels.jpeg, Some(4));
        // Windows without an update of some size leave the trial open.
        assert_eq!(b.quiet(), None);
        // The same pixels took as long: not the link.
        let step = b.window(290).unwrap();
        assert_eq!((step.levels, step.why, step.refresh), (RUNGS[0], Why::NoGain, true));
        assert_eq!(step.to_string(), "exact again: lower didn't bring the updates sooner (290 ms)");
        // Slow still, and nothing is tried for a minute.
        for _ in 0..59 {
            assert_eq!(b.window(300), None);
        }
        assert_eq!(b.window(300).unwrap().why, Why::Slow);
    }

    #[test]
    fn a_step_down_that_helps_stays_and_goes_on_if_it_must() {
        let mut b = Bench::new(None);
        assert_eq!(b.window(200).unwrap().levels.jpeg, Some(4));
        // Less than half the time: the link it was. Not yet in time: further.
        let step = b.window(90).unwrap();
        assert_eq!((step.levels.jpeg, step.why), (Some(0), Why::Slow));
        // In time now, with nothing to spare: it stays.
        for _ in 0..10 {
            assert_eq!(b.window(36), None);
        }
        assert_eq!(b.jpeg(), Some(0));
        // A little sooner isn't the link's doing: a fifth less time, at the least.
        let mut b = Bench::new(None);
        b.window(100);
        assert_eq!(b.window(81).unwrap().why, Why::NoGain);
    }

    #[test]
    fn up_after_some_windows_that_all_allow_it_to_the_least_of_them() {
        let mut b = Bench::new(None);
        b.window(2000);
        assert_eq!(b.jpeg(), Some(0));
        // 4 ms on the lowest rung: 57 ms exact, 19 ms at JPEG 8. One window says less.
        // (The first is the trial's too: the pixels came much sooner.)
        assert_eq!(b.window(4), None);
        assert_eq!(b.window(8), None);
        // (No update of some size: no word either way.)
        assert_eq!(b.quiet(), None);
        let step = b.window(4).unwrap();
        assert_eq!((step.levels, step.why, step.refresh), (RUNGS[2], Why::Quick, false));
        assert_eq!(step.to_string(), "JPEG 6: the slowest update took 4 ms to arrive, and has time for more");
        // A window that doesn't allow it starts the count again.
        assert_eq!(b.window(5), None);
        assert_eq!(b.window(5), None);
        assert_eq!(b.window(25), None);
        assert_eq!(b.window(5), None);
        assert_eq!(b.window(5), None);
        // Back at exact: the whole picture again.
        let step = b.window(5).unwrap();
        assert_eq!((step.levels, step.refresh), (RUNGS[0], true));
        assert_eq!(b.window(1500).unwrap().why, Why::Slow);
    }

    #[test]
    fn a_step_up_goes_by_all_of_an_updates_time_and_a_step_down_by_the_wait_alone() {
        // 100 ms of our own work on an update whose bytes were there: no slow link.
        let mut b = Bench::new(None);
        for _ in 0..5 {
            b.follow.update(BIG, PIXELS, MS * 100, MS * 2);
            assert_eq!(b.quiet(), None);
        }
        // Down; then updates we hardly wait for, and take 20 ms over: no time for more.
        b.window(100);
        assert_eq!(b.jpeg(), Some(8));
        for _ in 0..10 {
            b.follow.update(BIG, PIXELS, MS * 20, MS);
            assert_eq!(b.quiet(), None);
        }
        // 9 ms in all: time for exact.
        b.follow.update(BIG, PIXELS, MS * 9, MS);
        b.quiet();
        b.follow.update(BIG, PIXELS, MS * 9, MS);
        b.quiet();
        b.follow.update(BIG, PIXELS, MS * 9, MS);
        let step = b.quiet().unwrap();
        assert_eq!((step.levels, step.why, step.slowest), (RUNGS[0], Why::Quick, MS * 9));
    }

    #[test]
    fn a_step_up_that_had_to_be_taken_back_makes_the_next_one_wait_longer() {
        let mut b = Bench::new(None);
        b.window(100);
        assert_eq!(b.jpeg(), Some(8));
        assert_eq!(b.window(9), None);
        // Up after three windows, and slow there.
        let ups = |b: &mut Bench| (1..).find(|_| b.window(9).is_some()).unwrap();
        assert_eq!(ups(&mut b), 2);
        assert_eq!(b.jpeg(), None);
        assert_eq!(b.window(100).unwrap().levels.jpeg, Some(8));
        // (The trial's window allows the step up too: it counts.)
        assert_eq!(ups(&mut b), 6);
        assert_eq!(b.window(100).unwrap().levels.jpeg, Some(8));
        assert_eq!(ups(&mut b), 12);
    }

    #[test]
    fn the_links_speed_is_that_of_the_updates_we_waited_for() {
        let mut b = Bench::new(None);
        assert_eq!(b.follow.kbps(), None);
        // There already, or mostly: nothing to tell. Nor does a small one.
        b.follow.measure(BIG, MS * 2, MS * 2);
        b.follow.measure(BIG, MS * 800, MS * 300);
        b.follow.measure(EVIDENCE - 1, MS * 800, MS * 800);
        assert_eq!(b.follow.kbps(), None);
        // 200 000 bytes in 800 ms, most of it waited for: 2 Mbit/s.
        b.follow.measure(BIG, MS * 800, MS * 700);
        assert_eq!(b.follow.kbps(), Some(2000));
        // Smoothed: a quarter of each new one.
        b.follow.measure(BIG, MS * 400, MS * 400);
        assert_eq!(b.follow.kbps(), Some(2500));
    }
}
