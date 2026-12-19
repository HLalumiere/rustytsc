//! Remote audio: the session's [`freerdp::AudioOutput`], playing through the `audio`
//! crate's jitter buffer and PulseAudio player. Statistics go to the overlay.

use std::sync::Arc;

use audio::{Config, Player, Stats};

/// One sound channel's output (rdpsnd's thread).
pub struct Output {
    target_ms: u32,
    stats: Arc<Stats>,
    player: Option<Player>,
}

impl Output {
    pub fn new(target_ms: u32, stats: Arc<Stats>) -> Self {
        Self { target_ms, stats, player: None }
    }
}

impl freerdp::AudioOutput for Output {
    /// Keeps the open player when the format is the same (the server reopens often).
    fn open(&mut self, rate: u32, channels: u16) -> bool {
        let cfg = Config { rate, channels, target_ms: self.target_ms };
        if self.player.as_ref().is_some_and(|p| p.config() == cfg) {
            return true;
        }
        self.player = None;
        match Player::open(cfg, self.stats.clone()) {
            Ok(p) => {
                eprintln!("audio: {rate} Hz, {channels} channel(s), buffer up to {} ms, through {}", self.target_ms, p.output_name());
                self.player = Some(p);
                true
            }
            Err(e) => {
                eprintln!("audio: {e}");
                false
            }
        }
    }

    fn play(&mut self, samples: &[i16]) -> u32 {
        self.player.as_ref().map_or(0, |p| p.play(samples))
    }

    fn set_volume(&mut self, left: u16, right: u16) {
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
