//! Remote audio: the session's [`freerdp::AudioOutput`], playing through the `audio`
//! crate's jitter buffer and PulseAudio player. Statistics go to the overlay.

use std::sync::Arc;
use std::time::{Duration, Instant};

use audio::{Config, Player, Stats};

/// An output that stopped (the sound server went away) is reopened at most this often.
const RETRY: Duration = Duration::from_secs(2);

/// One sound channel's output (rdpsnd's thread).
pub struct Output {
    target_ms: u32,
    stats: Arc<Stats>,
    player: Option<Player>,
    /// The format last asked for, to reopen it when the output stops.
    cfg: Option<Config>,
    volume: Option<(u16, u16)>,
    /// When a player was last opened, or PulseAudio last tried for it.
    tried: Option<Instant>,
    /// Reopening failed: say so once, not at every try.
    failing: bool,
}

impl Output {
    pub fn new(target_ms: u32, stats: Arc<Stats>) -> Self {
        Self { target_ms, stats, player: None, cfg: None, volume: None, tried: None, failing: false }
    }

    /// Open a player for `cfg` in place of the one there.
    fn start(&mut self, cfg: Config) -> Result<(), String> {
        self.player = None;
        self.tried = Some(Instant::now());
        let p = Player::open(cfg, self.stats.clone())?;
        eprintln!("audio: {} Hz, {} channel(s), buffer up to {} ms, through {}", cfg.rate, cfg.channels, self.target_ms, p.output_name());
        if let Some((l, r)) = self.volume {
            p.set_volume(l, r);
        }
        self.player = Some(p);
        self.failing = false;
        Ok(())
    }

    /// The player stopped for good, or reopening it failed: try again, not too often.
    fn reopen(&mut self) {
        if self.player.take().is_some() {
            eprintln!("audio: the output stopped; reopening it");
        }
        let Some(cfg) = self.cfg else { return };
        if due(self.tried, Instant::now()) {
            self.try_start(cfg);
        }
    }

    /// [`Self::start`], saying once that it fails.
    fn try_start(&mut self, cfg: Config) {
        if let Err(e) = self.start(cfg) {
            if !self.failing {
                eprintln!("audio: {e}; trying again every {} s", RETRY.as_secs());
            }
            self.failing = true;
        }
    }
}

/// Whether reopening may be tried again, last tried at `tried`.
fn due(tried: Option<Instant>, now: Instant) -> bool {
    tried.is_none_or(|t| now.saturating_duration_since(t) >= RETRY)
}

/// What [`Output::play`] does first.
#[derive(Debug, PartialEq, Eq)]
enum Next {
    Keep,
    /// No player, or it stopped for good ([`Output::reopen`] paces itself).
    Reopen,
    /// The player plays into a PipeWire stream no sink takes: try PulseAudio again.
    TryPulse,
}

/// [`Next`] for a player that is `(alive, wants_pulse)`, if any; `due`: may retry now.
fn next(player: Option<(bool, bool)>, due: bool) -> Next {
    match player {
        None | Some((false, _)) => Next::Reopen,
        Some((true, true)) if due => Next::TryPulse,
        Some(_) => Next::Keep,
    }
}

/// What [`Output::open`] does.
#[derive(Debug, PartialEq, Eq)]
enum OnOpen {
    Keep,
    /// The player plays another format: open the new one now.
    Start,
    /// No player, or it stopped for good: [`Output::reopen`], which paces itself.
    Reopen,
}

/// [`OnOpen`] for a player that is `(same_format, alive)`, if any.
fn on_open(player: Option<(bool, bool)>) -> OnOpen {
    match player {
        Some((true, true)) => OnOpen::Keep,
        Some((false, true)) => OnOpen::Start,
        None | Some((_, false)) => OnOpen::Reopen,
    }
}

impl freerdp::AudioOutput for Output {
    /// Keeps the open player when the format is the same (the server reopens often) and
    /// it still plays. Says yes even when no output opens, so that rdpsnd stays open and
    /// [`Self::play`] tries again now and then, rather than at every sound.
    fn open(&mut self, rate: u32, channels: u16) -> bool {
        let cfg = Config { rate, channels, target_ms: self.target_ms };
        self.cfg = Some(cfg);
        match on_open(self.player.as_ref().map(|p| (p.config() == cfg, p.is_alive()))) {
            OnOpen::Keep => {}
            OnOpen::Start => self.try_start(cfg),
            OnOpen::Reopen => self.reopen(),
        }
        true
    }

    fn play(&mut self, samples: &[i16]) -> u32 {
        let state = self.player.as_ref().map(|p| (p.is_alive(), p.wants_pulse()));
        match next(state, due(self.tried, Instant::now())) {
            Next::Keep => {}
            Next::Reopen => self.reopen(),
            Next::TryPulse => {
                self.tried = Some(Instant::now());
                if self.player.as_mut().is_some_and(|p| p.try_pulse().is_ok()) {
                    eprintln!("audio: PulseAudio answers; through PulseAudio");
                }
            }
        }
        self.player.as_ref().map_or(0, |p| p.play(samples))
    }

    fn set_volume(&mut self, left: u16, right: u16) {
        self.volume = Some((left, right));
        if let Some(p) = &self.player {
            p.set_volume(left, right);
        }
    }

    /// The player stays open (playing out what is queued, then silence) for the next
    /// sound.
    fn close(&mut self) {
        if let Some(p) = &self.player {
            p.end();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stopped_output_is_retried_now_and_then() {
        let now = Instant::now();
        assert!(due(None, now));
        assert!(!due(Some(now), now + RETRY / 2));
        assert!(due(Some(now), now + RETRY));
        // A clock that seems to go back doesn't retry at once.
        assert!(!due(Some(now + RETRY), now));
    }

    #[test]
    fn opening_again_keeps_a_live_player_and_paces_a_dead_one() {
        assert_eq!(on_open(Some((true, true))), OnOpen::Keep);
        assert_eq!(on_open(Some((false, true))), OnOpen::Start);
        assert_eq!(on_open(Some((true, false))), OnOpen::Reopen);
        assert_eq!(on_open(Some((false, false))), OnOpen::Reopen);
        assert_eq!(on_open(None), OnOpen::Reopen);
    }

    #[test]
    fn a_stream_no_sink_plays_gives_way_to_pulseaudio_now_and_then() {
        assert_eq!(next(None, false), Next::Reopen);
        assert_eq!(next(Some((false, true)), false), Next::Reopen);
        assert_eq!(next(Some((true, false)), true), Next::Keep);
        assert_eq!(next(Some((true, true)), false), Next::Keep);
        assert_eq!(next(Some((true, true)), true), Next::TryPulse);
    }
}
