//! The microphone, for a session that sends it to the remote computer: recorded through
//! PulseAudio's API, which PipeWire desktops serve too (and where FreeRDP records RDP's).

use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use crate::pulse::Source;

/// How much is handed on at once.
const PIECE_MS: u32 = 10;
/// A microphone that can't be opened, or stopped, is tried again this often.
const RETRY: Duration = Duration::from_secs(2);

/// Records from the default microphone, on a thread of its own, until dropped.
pub struct Recorder {
    /// Never sent on: the thread sees it go.
    _running: Sender<()>,
}

impl Recorder {
    /// Give `to` the microphone's sound, 10 ms of interleaved samples at a time, until it
    /// says false. Without a microphone nothing comes; one that appears later is found.
    pub fn start(rate: u32, channels: u16, to: impl FnMut(&[i16]) -> bool + Send + 'static) -> Result<Self, String> {
        if !(8_000..=192_000).contains(&rate) || !(1..=2).contains(&channels) {
            return Err(format!("unsupported format: {rate} Hz, {channels} channels"));
        }
        let (running, stopped) = channel();
        // (Not waited for as the recorder is dropped: it ends with the piece it reads.)
        std::thread::Builder::new().name("microphone".into()).spawn(move || record(rate, channels, &stopped, to)).map_err(|e| e.to_string())?;
        Ok(Self { _running: running })
    }
}

/// Whether the recorder is there still, `wait` from now at the latest.
fn goes_on(stopped: &Receiver<()>, wait: Duration) -> bool {
    stopped.recv_timeout(wait) == Err(RecvTimeoutError::Timeout)
}

fn record(rate: u32, channels: u16, stopped: &Receiver<()>, mut to: impl FnMut(&[i16]) -> bool) {
    let mut piece = vec![0; (rate * PIECE_MS / 1000) as usize * usize::from(channels)];
    let mut failing = false;
    loop {
        let why = match Source::open(rate, channels, PIECE_MS) {
            Ok(mut source) => {
                eprintln!("audio: the microphone is on, at {rate} Hz, {channels} channel(s)");
                failing = false;
                loop {
                    if let Err(e) = source.read(&mut piece) {
                        break e;
                    }
                    if !goes_on(stopped, Duration::ZERO) || !to(&piece) {
                        eprintln!("audio: the microphone is off");
                        return;
                    }
                }
            }
            Err(e) => e,
        };
        if !std::mem::replace(&mut failing, true) {
            eprintln!("audio: no sound from the microphone: {why}; trying again every {} s", RETRY.as_secs());
        }
        if !goes_on(stopped, RETRY) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_formats_a_microphone_has_are_recorded() {
        for (rate, channels) in [(0, 2), (4_000, 1), (48_000, 0), (48_000, 3), (400_000, 2)] {
            assert!(Recorder::start(rate, channels, |_| true).is_err(), "{rate} {channels}");
        }
    }

    #[test]
    fn a_dropped_recorder_is_seen_at_once() {
        let (running, stopped) = channel();
        assert!(goes_on(&stopped, Duration::ZERO));
        drop(running);
        assert!(!goes_on(&stopped, Duration::from_secs(60)));
    }
}
