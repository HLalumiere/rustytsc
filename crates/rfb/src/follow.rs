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
//! [`EVIDENCE`] bytes or more say that a link is slow (in a smaller one, a wait is as
//! likely the server's own time). The whole picture we asked for ourselves (at the
//! start, after a change of size, or when the quality went up) isn't judged: it is no
//! ordinary update. Nor is what the server made before it heard of a change of levels:
//! the session says when that is over. And on a JPEG rung, an update with no JPEG in it
//! (text) doesn't say that the link is slow for the rung: no lower one would make it
//! lighter. Nor does one that weighs for its pixels more than half of what the exact ones
//! did, as a rule: it is a server's repair of what it sent as JPEG (TigerVNC makes them
//! of JPEG's best quality, or exact). But what the exact ones weighed is known of the one
//! window that led to the step down, and what is on screen may be heavier now (a film,
//! after a page of text): where such updates bring most of the pixels, two windows on
//! end, they are the picture itself, and count.
//!
//! **What is decided**, a window at a time ([`WINDOW`]):
//! - The slowest update took longer than [`SLOW`]: down, to the best rung at which it
//!   would have come within [`AIM`], going by what each rung's pictures weigh.
//! - A step down is a trial. If the next updates don't arrive sooner for their pixels,
//!   it isn't the link that is slow, or the server makes nothing of the levels: the step
//!   is taken back, and none is tried again for [`REST`]. All the updates count here,
//!   whatever their size, once there are pixels enough to tell: a server's own exact
//!   repair of what it sent as JPEG (TigerVNC's) weighs what it did before, and alone
//!   would say that nothing was gained.
//! - Every update of a window would have come within [`EASY`] on a better rung, some
//!   windows on end: up, to that rung. Here an update's time is all of it, from its
//!   first byte to its last, our own work on it included, and updates of any size count:
//!   what is on screen now arrives in time, so it may as well be better. When something
//!   heavy comes again, a window later the quality is down again.
//! - Where it is our own work that takes the time, the wait says too little of what a
//!   heavier picture would take: its bytes were there as we came for them, and how much
//!   sooner they could have come can't be told. Then one rung up is tried, after
//!   [`UNSURE`] times as many windows.
//! - A step up that was soon followed by one down (within [`UNSURE`] times as long as was
//!   waited for it) makes the next wait twice as many windows; one that held longer, or
//!   was followed by another, makes it as short as at first.
//! - With a step up the whole picture is asked for again, so that nothing stays as it
//!   came on the worse rung. So a rung is gone up to only where that picture would come
//!   within [`REFRESH`], as far as the link's speed is known.
//! - No update in a window: nothing is known, and nothing changes.
//!
//! **Without zlib.** On the best rung, a picture that moves is mostly zlib to unpack,
//! for the server to pack as well. Where the link has the room, the same exact pictures
//! are asked for in a lighter way ([`Light`]): at compression level 0 (two to six times
//! the bytes, for a quarter to two thirds of our processor time), or where that is too
//! much, as Hextile (a film's bytes nearly double, for half the time). It is tried where
//! [`HEAVY`] bytes a second or more came through zlib, some windows on end, and no
//! update was waited for longer than [`EASY`] ([`Why::Room`]). What comes of it is
//! measured: once updates take more of a window to arrive than its [`Light::most`], or
//! one is waited for longer than [`AIM`], the next lighter for the link is asked for, at
//! the last the compressed one ([`Why::Full`]). The next try then waits twice as many
//! windows, unless this one had held. A compression level or an encoding that the
//! connection's file fixed stays, and H.264 isn't touched.
//!
//! **The link's speed** is that of the updates we mostly waited for. One that came
//! sooner than that speed allows, counted from a moment the socket was empty, raises it:
//! such an update says that the link is no slower, and nothing else of it.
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
/// What every update must stay under on a better rung, for a step up to it.
pub const EASY: Duration = Duration::from_millis(30);
/// The longest the whole picture may take to come when it is asked for again.
pub const REFRESH: Duration = Duration::from_millis(500);
/// After a step down that brought nothing: how long before another is tried.
pub const REST: Duration = Duration::from_secs(60);
/// The windows on end that must allow a step up before it is taken, at first; twice as
/// many after each step up that had to be taken back, to [`MOST_PATIENCE`].
pub const PATIENCE: u32 = 3;
pub const MOST_PATIENCE: u32 = 48;
/// How many times as many windows, where only the wait for an update's bytes allows the
/// step up, and not all of its time.
pub const UNSURE: u32 = 4;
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
    /// Hextile is asked for before the other encodings.
    pub hextile: bool,
}

impl fmt::Display for Levels {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.jpeg {
            None => f.write_str("exact")?,
            Some(q) => write!(f, "JPEG {q}")?,
        }
        if let Some(l) = self.compress {
            write!(f, ", compression {l}")?;
        }
        f.write_str(if self.hextile { ", as Hextile" } else { "" })
    }
}

/// The rungs, the best first. The compression goes up only where the link is slow
/// enough for the server's time not to matter (against TigerVNC, level 6 takes a fifth
/// off what isn't JPEG, and the levels above it little more).
pub const RUNGS: [Levels; 6] = [
    Levels { jpeg: None, compress: None, hextile: false },
    Levels { jpeg: Some(8), compress: None, hextile: false },
    Levels { jpeg: Some(6), compress: None, hextile: false },
    Levels { jpeg: Some(4), compress: Some(6), hextile: false },
    Levels { jpeg: Some(2), compress: Some(6), hextile: false },
    Levels { jpeg: Some(0), compress: Some(6), hextile: false },
];
/// About what a picture of many colours weighs on each rung, the exact one being 1
/// (measured against TigerVNC). It only says how far a step goes: what comes of the
/// step is measured.
const WEIGHT: [f64; 6] = [1.0, 0.33, 0.22, 0.13, 0.10, 0.07];

/// The best rung without zlib: the same pictures, and little or nothing to unpack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Light {
    /// Compression level 0.
    Plain,
    /// Hextile: more to do than for the plain ones, and fewer bytes.
    Hextile,
}

impl Light {
    pub const fn levels(self) -> Levels {
        match self {
            Light::Plain => Levels { jpeg: None, compress: Some(0), hextile: false },
            Light::Hextile => Levels { jpeg: None, compress: None, hextile: true },
        }
    }
    /// The most of a window that its updates may take to arrive.
    pub const fn most(self) -> f64 {
        match self {
            Light::Plain => 0.5,
            Light::Hextile => 0.9,
        }
    }
}

/// The least that comes in a second for its unpacking to be worth saving, in bytes.
pub const HEAVY: u64 = 1 << 20;
/// The most windows between two tries of something lighter.
const MOST_LIGHT_PATIENCE: u32 = 600;

/// Why the levels changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// Updates took too long to arrive.
    Slow,
    /// They would arrive in time on this better rung too.
    Quick,
    /// Their bytes were there as we came for them: one rung up, to see.
    Try,
    /// The step down brought nothing, and is taken back.
    NoGain,
    /// Much comes through zlib, and in good time: the same without.
    Room,
    /// Without zlib it takes too much of the link.
    Full,
}

/// A change of levels, to send.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
    pub levels: Levels,
    pub why: Why,
    /// What the step goes by. Down: the longest wait for an update's bytes in the
    /// window. Up: the longest an update took in all; to try, the longest wait.
    pub slowest: Duration,
    /// The whole picture is to be asked for again: the quality went up.
    pub refresh: bool,
}

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ms = self.slowest.as_millis();
        match self.why {
            Why::Slow => write!(f, "{}: the slowest update took {ms} ms to arrive", self.levels),
            Why::Quick => write!(f, "{}: the longest update took {ms} ms, and has time for more", self.levels),
            Why::Try => write!(f, "{}, to see: no update's bytes were waited for longer than {ms} ms", self.levels),
            Why::NoGain => write!(f, "{} again: lower didn't bring the updates sooner ({ms} ms)", self.levels),
            Why::Room => write!(f, "{}: the link has room for what is lighter to unpack", self.levels),
            Why::Full => write!(f, "{}: what was lighter to unpack kept the link busy (the slowest update took {ms} ms)", self.levels),
        }
    }
}

struct Trial {
    /// The rung before the step.
    from: usize,
    /// Seconds an update's pixel took to arrive there, and the pixels that said so.
    per_pixel: f64,
    pixels: u64,
}

/// The rung we are on, and what the updates of this window said.
pub struct Follow {
    window: Duration,
    /// A compression level the connection's file fixed: ours aren't used.
    compress: Option<u8>,
    rung: usize,
    /// On the best rung, without zlib: how, and since when.
    light: Option<(Light, Instant)>,
    /// Whether it may be: the connection's file fixed neither level nor encoding.
    may_light: bool,
    /// The windows on end that allowed the next lighter one, and how many it takes.
    roomy: u32,
    light_patience: u32,
    /// Of this window's bytes, the ones that came through zlib.
    zlib: u64,
    /// Of all the updates of this window: their bytes, and the time they took from
    /// their first byte to their last.
    bytes: u64,
    busy: Duration,
    began: Instant,
    /// Of the updates of some size: the longest wait for one's bytes.
    slowest: Option<Duration>,
    /// On a JPEG rung, of those with JPEG too heavy for the rung: the longest wait, and
    /// their pixels. And the windows on end in which they brought most of the picture.
    dense_ones: (Duration, u64),
    dense_windows: u32,
    /// Of the updates of some size on the exact rung: their bytes and pixels.
    heavy: (u64, u64),
    /// Bytes a pixel, as the exact updates weighed that were too slow.
    dense: Option<f64>,
    /// Of all the updates: the waits for their bytes together, and their pixels.
    waited: Duration,
    pixels: u64,
    /// Of all the updates: the longest one took from its first byte to its last, and
    /// the longest wait for one's bytes.
    longest: Option<(Duration, Duration)>,
    /// The windows on end that allowed a step up by all of an update's time, and the
    /// least rung they allowed.
    sure: (u32, usize),
    /// The windows on end that allowed one rung up by the wait alone.
    hope: u32,
    patience: u32,
    /// The last step was one up, at this time.
    rose: Option<Instant>,
    trial: Option<Trial>,
    rest_until: Option<Instant>,
    /// The link's speed, in bits a second.
    rate: Option<f64>,
    /// What the whole picture would weigh exact, by the last one that came.
    whole: Option<f64>,
}

impl Follow {
    /// On the best rung, watching windows of `window`. `compress`: the level the
    /// connection's file fixed, if it did.
    pub fn new(window: Duration, compress: Option<u8>, now: Instant) -> Self {
        Self {
            window,
            compress,
            rung: 0,
            light: None,
            may_light: compress.is_none(),
            roomy: 0,
            light_patience: PATIENCE,
            zlib: 0,
            bytes: 0,
            busy: Duration::ZERO,
            began: now,
            slowest: None,
            dense_ones: (Duration::ZERO, 0),
            dense_windows: 0,
            heavy: (0, 0),
            dense: None,
            waited: Duration::ZERO,
            pixels: 0,
            longest: None,
            sure: (0, 0),
            hope: 0,
            patience: PATIENCE,
            rose: None,
            trial: None,
            rest_until: None,
            rate: None,
            whole: None,
        }
    }

    /// The connection's file fixed the encoding: it stays.
    pub fn fixed_encoding(self, fixed: bool) -> Self {
        Self { may_light: self.may_light && !fixed, ..self }
    }

    /// These bytes of an update came through zlib.
    pub fn inflated(&mut self, bytes: u64) {
        self.zlib += bytes;
    }

    /// What is asked for now.
    pub fn levels(&self) -> Levels {
        if let Some((light, _)) = self.light {
            return light.levels();
        }
        Levels { compress: self.compress.or(RUNGS[self.rung].compress), ..RUNGS[self.rung] }
    }

    /// The link's speed in kbit/s, as far as updates have told; `None` until one has.
    pub fn kbps(&self) -> Option<u32> {
        self.rate.map(|r| (r / 1000.0).round().max(1.0) as u32)
    }

    /// A whole update came, for the link's speed: its bytes, how long it took from its
    /// first byte to its last, and how long of that we waited for bytes. `fresh`: the
    /// time since its first byte came to a socket that had been empty, where that is so
    /// (every byte of the update came in that time).
    pub fn measure(&mut self, bytes: u64, took: Duration, waited: Duration, fresh: Option<Duration>) {
        if bytes < EVIDENCE {
            return;
        }
        let speed = |time: Duration| bytes as f64 * 8.0 / time.max(Duration::from_millis(1)).as_secs_f64();
        let toward = |old: Option<f64>, new: f64| Some(old.map_or(new, |old| old + (new - old) / 4.0));
        if waited >= Duration::from_millis(20) && waited * 2 >= took {
            // Mostly waited for: it came at the link's speed.
            self.rate = toward(self.rate, speed(took));
        } else if let Some(time) = fresh {
            // The link is no slower than this one came, and may be much faster.
            if self.rate.is_none_or(|old| speed(time) > old) {
                self.rate = toward(self.rate, speed(time));
            }
        }
    }

    /// The whole picture came in this many bytes: about what asking for it again costs.
    /// `jpeg`: with JPEG in it, of the rung we are on. (Without, it came exact whatever
    /// the rung: during a repair, or from a server that sent no JPEG for it.)
    pub fn whole(&mut self, bytes: u64, jpeg: bool) {
        self.whole = Some(bytes as f64 / if jpeg { WEIGHT[self.rung] } else { WEIGHT[0] });
    }

    /// A whole update came, to judge the levels by: its bytes, its rectangles' pixels,
    /// whether it had JPEG in it, how long it took from its first byte to its last, and
    /// how long of that we waited for bytes.
    pub fn update(&mut self, bytes: u64, pixels: u64, jpeg: bool, took: Duration, waited: Duration) {
        let took = took.max(waited);
        self.longest = Some(self.longest.map_or((took, waited), |l| (l.0.max(took), l.1.max(waited))));
        self.waited += waited;
        self.pixels += pixels;
        self.bytes += bytes;
        self.busy += took;
        if bytes < EVIDENCE {
            return;
        }
        if self.rung == 0 {
            self.heavy = (self.heavy.0 + bytes, self.heavy.1 + pixels);
        }
        // (On a JPEG rung, what has no JPEG in it says nothing of the rung, and what is
        // as heavy as the exact ones were only where it is most of the picture.)
        if self.rung == 0 || jpeg && self.dense.is_none_or(|dense| bytes as f64 <= dense / 2.0 * pixels as f64) {
            self.slowest = Some(self.slowest.map_or(waited, |s| s.max(waited)));
        } else if jpeg {
            self.dense_ones = (self.dense_ones.0.max(waited), self.dense_ones.1 + pixels);
        }
    }

    /// Whether the whole picture, asked for again on this rung, would come within
    /// [`REFRESH`], as far as its weight and the link's speed are known.
    fn near(&self, rung: usize) -> bool {
        match (self.whole, self.rate) {
            (Some(bytes), Some(rate)) => bytes * WEIGHT[rung] * 8.0 / rate <= REFRESH.as_secs_f64(),
            _ => true,
        }
    }

    /// The best rung above ours on which an update that took this long here would come
    /// within [`EASY`].
    fn reach(&self, time: Duration) -> Option<usize> {
        (0..self.rung).find(|rung| time.mul_f64(WEIGHT[*rung] / WEIGHT[self.rung]) <= EASY && self.near(*rung))
    }

    /// At a window's end, whether the levels change. To call often.
    pub fn decide(&mut self, now: Instant) -> Option<Step> {
        if now.saturating_duration_since(self.began) < self.window {
            return None;
        }
        self.began = now;
        let (waited, pixels, mut slowest) = (std::mem::take(&mut self.waited), std::mem::take(&mut self.pixels), self.slowest.take());
        let (heavy, dense_ones) = (std::mem::take(&mut self.heavy), std::mem::take(&mut self.dense_ones));
        let (bytes, zlib, busy) = (std::mem::take(&mut self.bytes), std::mem::take(&mut self.zlib), std::mem::take(&mut self.busy));
        // No update at all: nothing is known.
        let (took, wait) = self.longest.take()?;
        if let Some((light, since)) = self.light {
            if busy > self.window.mul_f64(light.most()) || slowest.is_some_and(|slowest| slowest > AIM) {
                // (From Hextile, the try that failed was counted with the plain one's.)
                if light == Light::Plain {
                    let held = now.saturating_duration_since(since) > self.window * self.light_patience * UNSURE;
                    self.light_patience = if held { PATIENCE } else { (self.light_patience * 2).min(MOST_LIGHT_PATIENCE) };
                }
                self.light = (light == Light::Plain).then_some((Light::Hextile, now));
                self.roomy = 0;
                return Some(self.step(Why::Full, took));
            }
        }
        // (What is lighter already goes on only while it comes in time.)
        if self.rung == 0 && self.may_light && self.light.is_none_or(|(light, _)| light == Light::Hextile) {
            let much = (if self.light.is_some() { bytes } else { zlib }) as f64 >= HEAVY as f64 * self.window.as_secs_f64();
            self.roomy = if much && wait <= EASY { self.roomy + 1 } else { 0 };
            if self.roomy >= self.light_patience {
                (self.light, self.roomy) = (Some((Light::Plain, now)), 0);
                // (Trials and steps before this one are over.)
                (self.sure, self.hope, self.trial, self.dense_windows) = ((0, 0), 0, None, 0);
                return Some(self.step(Why::Room, wait));
            }
        }
        if self.light.is_some() {
            return None;
        }

        self.dense_windows = if dense_ones.1 * 2 > pixels { self.dense_windows + 1 } else { 0 };
        if self.dense_windows > 1 {
            slowest = slowest.max(Some(dense_ones.0));
        }

        // A trial is over with the first window that has pixels enough to tell.
        let per_pixel = waited.as_secs_f64() / pixels.max(1) as f64;
        if let Some(trial) = self.trial.take_if(|trial| pixels >= trial.pixels / 4) {
            if per_pixel > trial.per_pixel * GAIN {
                self.rung = trial.from;
                (self.sure, self.hope, self.rose, self.dense_windows) = ((0, 0), 0, None, 0);
                self.rest_until = Some(now + REST);
                return Some(self.step(Why::NoGain, wait));
            }
        }
        if let Some(slowest) = slowest {
            if slowest > SLOW {
                (self.sure, self.hope) = ((0, 0), 0);
                let resting = self.rest_until.is_some_and(|until| now < until);
                if self.rung + 1 == RUNGS.len() || resting {
                    return None;
                }
                let from = self.rung;
                if from == 0 && heavy.1 > 0 {
                    self.dense = Some(heavy.0 as f64 / heavy.1 as f64);
                }
                self.rung = (from + 1..RUNGS.len()).find(|rung| slowest.mul_f64(WEIGHT[*rung] / WEIGHT[from]) <= AIM).unwrap_or(RUNGS.len() - 1);
                self.dense_windows = 0;
                // A step up that didn't hold: the next one waits longer. One that did
                // was right, and what is slow now is something else.
                if let Some(rose) = self.rose.take() {
                    let held = now.saturating_duration_since(rose) > self.window * self.patience * UNSURE;
                    self.patience = if held { PATIENCE } else { (self.patience * 2).min(MOST_PATIENCE) };
                }
                self.trial = Some(Trial { from, per_pixel, pixels });
                return Some(self.step(Why::Slow, slowest));
            }
        }
        // The best rung this window allows; of several windows, the least of them.
        self.sure = match self.reach(took) {
            Some(rung) if self.sure.0 > 0 => (self.sure.0 + 1, self.sure.1.max(rung)),
            Some(rung) => (1, rung),
            None => (0, 0),
        };
        // And by the wait alone: the next rung.
        let next = self.rung.checked_sub(1).filter(|rung| self.reach(wait).is_some_and(|reach| reach <= *rung));
        self.hope = if next.is_some() { self.hope + 1 } else { 0 };
        let (rung, why, by) = match next {
            _ if self.sure.0 >= self.patience => (self.sure.1, Why::Quick, took),
            Some(rung) if self.hope >= self.patience * UNSURE => (rung, Why::Try, wait),
            _ => return None,
        };
        // (The step up before this one held.)
        if self.rose.is_some() {
            self.patience = PATIENCE;
        }
        // (A trial still open is over: the updates since were all small.)
        (self.rung, self.sure, self.hope, self.rose, self.trial) = (rung, (0, 0), 0, Some(now), None);
        Some(self.step(why, by))
    }

    fn step(&self, why: Why, slowest: Duration) -> Step {
        Step { levels: self.levels(), why, slowest, refresh: !matches!(why, Why::Slow | Why::Room | Why::Full) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);
    /// What a picture of [`PIXELS`] weighs exact.
    const BIG: u64 = 400_000;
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
            self.follow.update(bytes, PIXELS, true, MS * ms, MS * ms);
            self.quiet()
        }
        /// What that picture weighs on the rung we are on.
        fn big(&self) -> u64 {
            (BIG as f64 * WEIGHT[self.follow.rung]) as u64
        }
        fn window(&mut self, ms: u32) -> Option<Step> {
            self.window_of(self.big(), ms)
        }
        /// A window in which a small update of few pixels took `ms` to arrive.
        fn small(&mut self, ms: u32) -> Option<Step> {
            self.follow.update(3000, PIXELS / 100, true, MS * ms, MS * ms);
            self.quiet()
        }
        /// A window in which an update took `took` ms, `waited` of them for its bytes.
        fn busy(&mut self, took: u32, waited: u32) -> Option<Step> {
            self.follow.update(self.big(), PIXELS, true, MS * took, MS * waited);
            self.quiet()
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
        assert_eq!(b.follow.levels(), Levels { jpeg: None, compress: None, hextile: false });
    }

    #[test]
    fn nothing_is_decided_before_the_windows_end_or_without_an_update_of_some_size() {
        let mut b = Bench::new(None);
        b.follow.update(BIG, PIXELS, true, MS * 500, MS * 500);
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
        assert_eq!(b.window(300).unwrap().levels, Levels { jpeg: Some(4), compress: Some(6), hextile: false });
        assert_eq!(b.follow.levels().to_string(), "JPEG 4, compression 6");
        // Two seconds: the lowest rung, though it isn't enough.
        let mut b = Bench::new(None);
        assert_eq!(b.window(2000).unwrap().levels, RUNGS[5]);
        // And from there no further.
        assert_eq!(b.window(140), None);
        assert_eq!(b.window(500), None);
    }

    /// A window of 30 updates of `bytes` in all, through zlib, each `took` ms, `waited`
    /// of them for its bytes.
    fn film(b: &mut Bench, bytes: u64, took: u32, waited: u32) -> Option<Step> {
        for _ in 0..30 {
            b.follow.inflated(bytes / 30);
            b.follow.update(bytes / 30, PIXELS, false, MS * took, MS * waited);
        }
        b.quiet()
    }
    const MANY: u64 = 40 << 20;

    #[test]
    fn much_that_comes_in_good_time_comes_without_zlib() {
        let mut b = Bench::new(None);
        assert_eq!(film(&mut b, MANY, 9, 4), None);
        assert_eq!(film(&mut b, MANY, 9, 4), None);
        // The same pictures: none is asked for again.
        let step = film(&mut b, MANY, 9, 4).unwrap();
        assert_eq!((step.levels, step.why, step.refresh), (Light::Plain.levels(), Why::Room, false));
        assert_eq!(step.to_string(), "exact, compression 0: the link has room for what is lighter to unpack");
        // It stays, through windows with little or nothing in them too.
        for _ in 0..60 {
            assert_eq!(film(&mut b, 100 << 20, 5, 4), None);
            assert_eq!(b.quiet(), None);
            assert_eq!(b.small(2), None);
        }
        // One late update is enough: Hextile, then compressed, and slow still, JPEG.
        let step = b.window(100).unwrap();
        assert_eq!((step.levels, step.why, step.refresh), (Light::Hextile.levels(), Why::Full, false));
        assert_eq!(step.to_string(), "exact, as Hextile: what was lighter to unpack kept the link busy (the slowest update took 100 ms)");
        let step = b.window(100).unwrap();
        assert_eq!((step.levels, step.why, step.refresh), (RUNGS[0], Why::Full, false));
        assert_eq!(b.window(100).unwrap().levels.jpeg, Some(8));
    }

    #[test]
    fn hextile_where_the_plain_ones_dont_fit_and_those_tried_less_and_less() {
        let mut b = Bench::new(None);
        let ups = |b: &mut Bench| (1..).find(|_| film(b, MANY, 20, 15).is_some()).unwrap();
        for windows in [3, 6, 12, 24, 48, 96, 192, 384, 600, 600] {
            assert_eq!(ups(&mut b), windows);
            assert_eq!(b.follow.levels(), Light::Plain.levels());
            // 30 of 17 ms: over half of the time, though none is late. As Hextile, 30 of
            // 20 ms may be.
            assert_eq!(film(&mut b, 100 << 20, 17, 17).unwrap().why, Why::Full);
            assert_eq!(b.follow.levels(), Light::Hextile.levels());
        }
        // One that held: the next comes as soon as the first.
        assert_eq!(ups(&mut b), 600);
        for _ in 0..=600 * UNSURE {
            assert_eq!(film(&mut b, 100 << 20, 5, 4), None);
        }
        assert_eq!(film(&mut b, 100 << 20, 17, 17).unwrap().why, Why::Full);
        assert_eq!(ups(&mut b), 3);
    }

    #[test]
    fn a_link_without_the_room_has_it_compressed() {
        let mut b = Bench::new(None);
        for windows in [3, 6, 12, 24] {
            assert_eq!((1..).find(|_| film(&mut b, MANY, 20, 15).is_some()), Some(windows));
            assert_eq!(film(&mut b, 100 << 20, 17, 17).unwrap().levels, Light::Hextile.levels());
            // 30 of 31 ms are more than nine tenths.
            assert_eq!(film(&mut b, 80 << 20, 31, 31).unwrap().levels, RUNGS[0]);
        }
    }

    #[test]
    fn little_or_late_or_fixed_or_not_through_zlib_or_as_jpeg_stays_as_it_is() {
        let mut b = Bench::new(None);
        for _ in 0..60 {
            assert_eq!(film(&mut b, HEAVY - 30, 2, 1), None);
            assert_eq!(film(&mut b, MANY, 33, 31), None);
            // H.264, say.
            assert_eq!(b.window_of(MANY, 2), None);
        }
        assert_eq!(b.follow.levels(), RUNGS[0]);
        let mut named = Bench::new(None);
        named.follow = named.follow.fixed_encoding(true);
        for mut b in [Bench::new(Some(2)), named] {
            for _ in 0..60 {
                assert_eq!(film(&mut b, MANY, 9, 4), None);
            }
        }
        // From a JPEG rung, up to exact first.
        let mut b = Bench::new(None);
        b.window(100);
        let step = (0..9).find_map(|_| film(&mut b, 4 << 20, 3, 1)).unwrap();
        assert_eq!((step.levels, step.why), (RUNGS[0], Why::Quick));
    }

    #[test]
    fn the_files_compression_level_stays() {
        let mut b = Bench::new(Some(2));
        assert_eq!(b.follow.levels(), Levels { jpeg: None, compress: Some(2), hextile: false });
        assert_eq!(b.window(2000).unwrap().levels, Levels { jpeg: Some(0), compress: Some(2), hextile: false });
    }

    #[test]
    fn a_step_down_that_brings_nothing_is_taken_back_and_not_tried_for_a_while() {
        let mut b = Bench::new(None);
        assert_eq!(b.window(300).unwrap().levels.jpeg, Some(4));
        // Windows without an update, or with too few pixels to tell, leave the trial
        // open.
        assert_eq!(b.quiet(), None);
        assert_eq!(b.small(40), None);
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
    fn a_servers_exact_repairs_of_its_jpeg_dont_say_that_nothing_was_gained() {
        // As against TigerVNC through 4 Mbit/s: a moving picture of 76 800 pixels, exact
        // in a quarter of a second.
        let mut b = Bench::new(None);
        b.follow.update(130_000, 76_800, true, MS * 260, MS * 253);
        assert_eq!(b.quiet().unwrap().levels.jpeg, Some(4));
        // As JPEG its updates are under the size that says anything of the link. What is
        // over it are the server's repairs of what stood still, exact: as heavy for
        // their pixels as before. All of them together came much sooner.
        for _ in 0..3 {
            for _ in 0..6 {
                b.follow.update(15_500, 76_800, true, MS * 32, MS * 23);
            }
            b.follow.update(39_000, 19_908, true, MS * 78, MS * 73);
            assert_eq!(b.quiet(), None);
        }
        // Nor does a repair that took long say that the link is slow for this rung: no
        // lower one would make it lighter.
        for _ in 0..3 {
            b.follow.update(15_500, 76_800, true, MS * 32, MS * 23);
            b.follow.update(60_000, 30_000, true, MS * 125, MS * 120);
            assert_eq!(b.quiet(), None);
        }
        assert_eq!(b.jpeg(), Some(4));
        // An update that is JPEG, for what it weighs, does.
        b.follow.update(60_000, 300_000, true, MS * 125, MS * 120);
        let step = b.quiet().unwrap();
        assert_eq!((step.levels.jpeg, step.why), (Some(0), Why::Slow));
    }

    #[test]
    fn a_film_after_a_light_page_takes_the_quality_further_down() {
        // A page of text scrolled on a slow link: light, and slow all the same. As JPEG
        // it comes sooner.
        let mut b = Bench::new(None);
        b.follow.update(40_000, 300_000, false, MS * 100, MS * 100);
        assert_eq!(b.quiet().unwrap().levels.jpeg, Some(8));
        b.follow.update(18_000, 300_000, true, MS * 45, MS * 45);
        assert_eq!(b.quiet(), None);
        // Then a film: as JPEG it weighs more than the page did exact. One window of it
        // may be the server's repairs; two are what is on screen.
        b.follow.update(120_000, 300_000, true, MS * 300, MS * 300);
        assert_eq!(b.quiet(), None);
        b.follow.update(120_000, 300_000, true, MS * 300, MS * 300);
        let step = b.quiet().unwrap();
        assert_eq!((step.levels.jpeg, step.why, step.slowest), (Some(0), Why::Slow, MS * 300));
        // With no JPEG in them no lower rung would make them lighter, however light.
        let mut b = Bench::new(None);
        assert_eq!(b.window(100).unwrap().levels.jpeg, Some(8));
        assert_eq!(b.window(40), None);
        for _ in 0..5 {
            b.follow.update(120_000, 300_000, false, MS * 300, MS * 300);
            b.follow.update(20_000, 300_000, false, MS * 100, MS * 100);
            assert_eq!(b.quiet(), None);
        }
    }

    #[test]
    fn a_server_that_makes_nothing_of_the_levels_is_left_at_exact() {
        // As heavy as before, as slow as before: back, and what it sends on the way
        // doesn't take the quality further down.
        let mut b = Bench::new(None);
        assert_eq!(b.window_of(BIG, 100).unwrap().levels.jpeg, Some(8));
        let step = b.window_of(BIG, 100).unwrap();
        assert_eq!((step.levels, step.why), (RUNGS[0], Why::NoGain));
    }

    #[test]
    fn a_step_down_that_helps_stays_and_goes_on_if_it_must() {
        let mut b = Bench::new(None);
        assert_eq!(b.window(200).unwrap().levels.jpeg, Some(4));
        // Less than half the time: the link it was. Not yet in time: further.
        let step = b.window(90).unwrap();
        assert_eq!((step.levels.jpeg, step.why), (Some(0), Why::Slow));
        // In time now, with nothing to spare: it stays.
        for _ in 0..60 {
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
        // (No update: no word either way.)
        assert_eq!(b.quiet(), None);
        // Up: the whole picture again, on the better rung.
        let step = b.window(4).unwrap();
        assert_eq!((step.levels, step.why, step.slowest, step.refresh), (RUNGS[2], Why::Quick, MS * 4, true));
        assert_eq!(step.to_string(), "JPEG 6: the longest update took 4 ms, and has time for more");
        // A window that doesn't allow it starts the count again.
        assert_eq!(b.window(5), None);
        assert_eq!(b.window(5), None);
        assert_eq!(b.window(25), None);
        assert_eq!(b.window(5), None);
        assert_eq!(b.window(5), None);
        let step = b.window(5).unwrap();
        assert_eq!((step.levels, step.refresh), (RUNGS[0], true));
        assert_eq!(b.window(1500).unwrap().why, Why::Slow);
    }

    #[test]
    fn where_we_are_the_slow_ones_one_rung_up_is_tried_after_many_more_windows() {
        // 100 ms of our own work on an update whose bytes were there: no slow link.
        let mut b = Bench::new(None);
        for _ in 0..5 {
            assert_eq!(b.busy(100, 2), None);
        }
        // Down, two rungs. Then updates we hardly wait for, and take 25 ms over: by all
        // of their time there is none for more. By the wait there is, how much isn't
        // known: after twelve windows and not three, and one rung.
        assert_eq!(b.window(150).unwrap().levels.jpeg, Some(6));
        for window in 1..12 {
            assert_eq!(b.busy(25, 1), None, "window {window}");
        }
        let step = b.busy(25, 1).unwrap();
        assert_eq!((step.levels, step.why, step.slowest, step.refresh), (RUNGS[1], Why::Try, MS, true));
        assert_eq!(step.to_string(), "JPEG 8, to see: no update's bytes were waited for longer than 1 ms");
        // A window in which the wait doesn't allow it either starts that count again.
        for _ in 0..11 {
            assert_eq!(b.busy(25, 1), None);
        }
        assert_eq!(b.busy(25, 12), None);
        for _ in 0..11 {
            assert_eq!(b.busy(25, 1), None);
        }
        assert_eq!(b.busy(25, 1).unwrap().levels, RUNGS[0]);
        // 9 ms in all on a rung: time for exact for sure, after three.
        let mut b = Bench::new(None);
        b.window(100);
        assert_eq!(b.busy(9, 1), None);
        assert_eq!(b.busy(9, 1), None);
        let step = b.busy(9, 1).unwrap();
        assert_eq!((step.levels, step.why, step.slowest), (RUNGS[0], Why::Quick, MS * 9));
    }

    #[test]
    fn small_updates_in_time_bring_the_quality_back_and_never_take_it_down() {
        let mut b = Bench::new(None);
        // A small one that took long: the server thinking. Nothing to go down for.
        assert_eq!(b.small(500), None);
        assert_eq!(b.window(300).unwrap().levels.jpeg, Some(4));
        // Nor is it a reason to go up.
        assert_eq!(b.small(500), None);
        // Small ones in time, three windows on end: what is on screen may be better.
        // (The trial is over with it: too few pixels came since the step to tell.)
        assert_eq!(b.small(2), None);
        assert_eq!(b.small(2), None);
        let step = b.small(2).unwrap();
        assert_eq!((step.levels, step.why, step.refresh), (RUNGS[0], Why::Quick, true));
        assert_eq!(b.window(60), None);
    }

    #[test]
    fn up_only_as_far_as_the_whole_picture_would_come_soon() {
        let mut b = Bench::new(None);
        // 700 kB of picture, exact, and a link of 2 Mbit/s: 2.8 s to have it again,
        // 0.9 s at JPEG 8, 0.36 s at JPEG 4.
        b.follow.whole(700_000, true);
        b.follow.measure(200_000, MS * 800, MS * 800, None);
        assert_eq!(b.window(2000).unwrap().levels.jpeg, Some(0));
        // In time, with time for anything: up, to JPEG 4 and no further.
        assert_eq!(b.window_of(3000, 1), None);
        assert_eq!(b.window_of(3000, 1), None);
        let step = b.window_of(3000, 1).unwrap();
        assert_eq!((step.levels, step.refresh), (RUNGS[3], true));
        // The picture that came for it, 100 kB, says about what it weighs now.
        b.follow.whole(100_000, true);
        for _ in 0..60 {
            assert_eq!(b.window_of(3000, 1), None);
        }
        // An update that came sooner than such a link could bring it: the link is
        // faster now, 41.5 Mbit/s at the least, and exact is near (0.15 s).
        b.follow.measure(200_000, MS * 30, Duration::ZERO, Some(MS * 10));
        assert_eq!(b.follow.kbps(), Some(41_500));
        assert_eq!(b.window_of(3000, 1), None);
        assert_eq!(b.window_of(3000, 1), None);
        let step = b.window_of(3000, 1).unwrap();
        assert_eq!((step.levels, step.refresh), (RUNGS[0], true));
    }

    #[test]
    fn a_picture_that_came_exact_on_a_jpeg_rung_weighs_what_it_weighs() {
        let mut b = Bench::new(None);
        b.follow.measure(200_000, MS * 800, MS * 800, None);
        assert_eq!(b.window(2000).unwrap().levels.jpeg, Some(0));
        // 100 kB with no JPEG in it, on the lowest rung: 0.4 s to have it again exact.
        // (As JPEG 0 it would be a picture of 1.4 MB.)
        b.follow.whole(100_000, false);
        assert_eq!(b.window_of(3000, 1), None);
        assert_eq!(b.window_of(3000, 1), None);
        assert_eq!(b.window_of(3000, 1).unwrap().levels, RUNGS[0]);
    }

    #[test]
    fn a_step_up_that_held_doesnt_make_the_next_one_wait_longer() {
        let mut b = Bench::new(None);
        // Six times: something heavy, and once it is over up again after three windows,
        // however often that has been so. The better rung held for a while each time.
        for _ in 0..6 {
            assert_eq!(b.window(100).unwrap().levels.jpeg, Some(8));
            let ups = (1..).find(|_| b.window(9).is_some()).unwrap();
            assert_eq!((ups, b.jpeg()), (3, None));
            for _ in 0..PATIENCE * UNSURE {
                assert_eq!(b.window(20), None);
            }
        }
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
        // Two steps up on end: the first held, and the count is as at first.
        let mut b = Bench::new(None);
        b.window(2000);
        let ups = |b: &mut Bench| (1..).find(|_| b.window(4).is_some()).unwrap();
        assert_eq!(ups(&mut b), 3);
        assert_eq!(b.window(1000).unwrap().why, Why::Slow);
        assert_eq!(ups(&mut b), 6);
        assert_eq!(b.jpeg(), Some(8));
        assert_eq!((1..).find(|_| b.window(5).is_some()), Some(6));
        assert_eq!(b.jpeg(), None);
        b.window(100);
        assert_eq!((1..).find(|_| b.window(9).is_some()), Some(6));
    }

    #[test]
    fn the_links_speed_is_that_of_the_updates_we_waited_for() {
        let mut b = Bench::new(None);
        assert_eq!(b.follow.kbps(), None);
        // There already, or mostly: nothing to tell. Nor does a small one.
        b.follow.measure(200_000, MS * 2, MS * 2, None);
        b.follow.measure(200_000, MS * 800, MS * 300, None);
        b.follow.measure(EVIDENCE - 1, MS * 800, MS * 800, Some(MS * 800));
        assert_eq!(b.follow.kbps(), None);
        // 200 000 bytes in 800 ms, most of it waited for: 2 Mbit/s.
        b.follow.measure(200_000, MS * 800, MS * 700, None);
        assert_eq!(b.follow.kbps(), Some(2000));
        // Smoothed: a quarter of each new one.
        b.follow.measure(200_000, MS * 400, MS * 400, Some(MS * 400));
        assert_eq!(b.follow.kbps(), Some(2500));
        // One whose bytes were there says nothing, however soon we were done with it:
        // they may have been long in coming.
        b.follow.measure(200_000, MS * 10, Duration::ZERO, None);
        assert_eq!(b.follow.kbps(), Some(2500));
        // One that came after the socket was empty says the link is no slower than it
        // came: more, never less.
        b.follow.measure(200_000, MS * 1600, MS * 100, Some(MS * 1700));
        assert_eq!(b.follow.kbps(), Some(2500));
        b.follow.measure(200_000, MS * 100, Duration::ZERO, Some(MS * 100));
        assert_eq!(b.follow.kbps(), Some(5875));
        // And is the first word where there was none.
        let mut b = Bench::new(None);
        b.follow.measure(200_000, MS * 100, Duration::ZERO, Some(MS * 100));
        assert_eq!(b.follow.kbps(), Some(16_000));
    }
}
