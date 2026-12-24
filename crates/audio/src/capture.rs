//! `--debug=audio`: the first seconds of sound in each stream written to WAV files,
//! once as the server sent it and once as it went to the sound server, to see (and hear)
//! where a sound problem comes from. Recording starts at the first audible sample (the
//! server may send silence for a long time first), with half a second before it.
//!
//! What is played is added from the sound server's real-time callback, so nothing there
//! may wait: the room is made up front, and the file is written by a thread of the
//! capture's own, made with it. Writing 1.7 MB in the callback made PipeWire play a
//! quantum of silence (sound-smoke's G3 heard it on CI).

use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::thread::JoinHandle;

/// Seconds kept per stream.
pub const SECONDS: u32 = 10;
/// Milliseconds kept from before the first audible sample.
const PRE_MS: u32 = 500;
/// A sample louder than this starts the recording (about -54 dBFS).
const AUDIBLE: i16 = 64;

/// Interleaved 16-bit samples collected for one WAV file.
pub struct Capture {
    rate: u32,
    channels: u16,
    max: usize,
    data: Vec<i16>,
    /// Before the first audible sample: the last [`PRE_MS`], then `None` once started.
    pre: Option<VecDeque<i16>>,
    /// Handed to the writer, or never to be (its thread didn't start).
    written: bool,
    /// The thread that writes the file, and how the samples get to it.
    writer: Option<(SyncSender<Vec<i16>>, JoinHandle<()>)>,
}

/// What the writer thread needs to write and name the file.
struct Target {
    path: PathBuf,
    rate: u32,
    channels: u16,
}

impl Capture {
    /// A pair of captures for a new stream: what arrives and what is played. Files go to
    /// the temporary directory as `rustytsc-audio-<pid>-<n>-{in,out}.wav`.
    pub fn pair(rate: u32, channels: u16) -> (Self, Self) {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let base = format!("rustytsc-audio-{}-{n}", std::process::id());
        let make = |side: &str| Self::new(std::env::temp_dir().join(format!("{base}-{side}.wav")), rate, channels);
        (make("in"), make("out"))
    }

    pub fn new(path: PathBuf, rate: u32, channels: u16) -> Self {
        let max = rate as usize * usize::from(channels) * SECONDS as usize;
        let keep = (rate * PRE_MS / 1000) as usize * usize::from(channels);
        // One file's samples at most: the channel holds them without allocating.
        let (tx, rx) = sync_channel::<Vec<i16>>(1);
        let target = Target { path: path.clone(), rate, channels };
        let writer = std::thread::Builder::new().name("audio-capture".into()).spawn(move || {
            if let Ok(data) = rx.recv() {
                target.write(&data);
            }
        });
        let writer = match writer {
            Ok(h) => Some((tx, h)),
            // Nothing may be written from the callback instead: there is no capture.
            Err(e) => {
                eprintln!("audio: no capture to {}: its thread didn't start ({e})", path.display());
                None
            }
        };
        Self {
            rate,
            channels,
            max,
            data: Vec::with_capacity(max),
            // Exactly what is kept: a block's surplus is cut before the block goes in.
            pre: Some(VecDeque::with_capacity(keep)),
            written: writer.is_none(),
            writer,
        }
    }

    /// Add samples; the file is written once [`SECONDS`] are in.
    pub fn add(&mut self, samples: &[i16]) {
        if self.written {
            return;
        }
        let mut samples = samples;
        if let Some(pre) = &mut self.pre {
            let keep = (self.rate * PRE_MS / 1000) as usize * usize::from(self.channels);
            match samples.iter().position(|s| s.unsigned_abs() > AUDIBLE as u16) {
                None => {
                    let new = &samples[samples.len().saturating_sub(keep)..];
                    let over = (pre.len() + new.len()).saturating_sub(keep);
                    pre.drain(..over);
                    pre.extend(new);
                    return;
                }
                Some(at) => {
                    // Start at a whole frame.
                    let at = at - at % usize::from(self.channels);
                    let over = (pre.len() + at).saturating_sub(keep);
                    self.data.extend(pre.iter().chain(&samples[..at]).skip(over));
                    self.pre = None;
                    samples = &samples[at..];
                }
            }
        }
        let take = samples.len().min(self.max - self.data.len());
        self.data.extend_from_slice(&samples[..take]);
        if self.data.len() == self.max {
            self.write();
        }
    }

    /// Hand the samples to the writer thread (without waiting).
    fn write(&mut self) {
        self.written = true;
        if let Some((tx, _)) = &self.writer {
            let _ = tx.try_send(std::mem::take(&mut self.data));
        }
    }
}

impl Target {
    fn write(&self, data: &[i16]) {
        let seconds = data.len() as f64 / f64::from(self.rate) / f64::from(self.channels);
        match self.save(data) {
            Ok(()) => eprintln!("audio: captured {seconds:.1} s to {}", self.path.display()),
            Err(e) => eprintln!("audio: couldn't write {}: {e}", self.path.display()),
        }
    }

    /// A new file only (never through a link someone left at the name, in a shared
    /// temporary directory), readable by us alone: it holds the session's sound.
    fn save(&self, data: &[i16]) -> std::io::Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&self.path)?;
        let mut f = std::io::BufWriter::new(file);
        f.write_all(&wav_header(self.rate, self.channels, data.len()))?;
        for s in data {
            f.write_all(&s.to_le_bytes())?;
        }
        f.flush()
    }
}

impl Drop for Capture {
    /// A stream shorter than [`SECONDS`] is written when it closes; either way the file
    /// is complete when this returns (the stream closes outside the real-time callback).
    fn drop(&mut self) {
        if !self.written && !self.data.is_empty() {
            self.write();
        }
        if let Some((tx, h)) = self.writer.take() {
            drop(tx);
            let _ = h.join();
        }
    }
}

/// A 44-byte header for 16-bit PCM WAV holding `samples` samples.
fn wav_header(rate: u32, channels: u16, samples: usize) -> [u8; 44] {
    let data = (samples * 2) as u32;
    let mut h = [0u8; 44];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36 + data).to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    h[22..24].copy_from_slice(&channels.to_le_bytes());
    h[24..28].copy_from_slice(&rate.to_le_bytes());
    h[28..32].copy_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
    h[32..34].copy_from_slice(&(channels * 2).to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data.to_le_bytes());
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On the real-time thread: adding, up to the block that fills it, allocates nothing,
    /// and the file is written by the capture's own thread, not the caller.
    #[test]
    fn a_full_capture_is_written_off_the_callers_thread() {
        let path = std::env::temp_dir().join(format!("rustytsc-capture-test-{}-rt.wav", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut c = Capture::new(path.clone(), 1000, 2);
        let block = [500i16; 256];
        let (silence, loud) = ([0i16; 256], &block[..]);
        let made = crate::alloc_count::allocations(|| {
            c.add(&silence);
            for _ in 0..80 {
                c.add(loud); // 20,000 samples fill it (1000 Hz × 2 ch × 10 s) by the 79th
            }
        });
        assert_eq!(made, 0, "allocations while adding");
        assert!(c.written);
        drop(c);
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len(), 44 + 2 * 20_000);
        std::fs::remove_file(&path).unwrap();
    }

    /// Blocks of any length: a graph's quantum may be longer than what is kept from
    /// before the first sound (many channels, or a rate far above the graph's).
    #[test]
    fn blocks_longer_than_what_is_kept_allocate_nothing_either() {
        let path = std::env::temp_dir().join(format!("rustytsc-capture-test-{}-long.wav", std::process::id()));
        let _ = std::fs::remove_file(&path);
        // 500 frames of 8 channels are kept: 4000 samples.
        let mut c = Capture::new(path.clone(), 1000, 8);
        let silence: Vec<i16> = (0..40_000).map(|k| (k % 50) as i16).collect();
        let mut last = silence.clone();
        last[39_992..].fill(700);
        let made = crate::alloc_count::allocations(|| {
            c.add(&silence);
            c.add(&silence[..1600]);
            c.add(&last);
        });
        assert_eq!(made, 0, "allocations while adding");
        drop(c);
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let samples: Vec<i16> = bytes[44..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        // The 500 frames before the first loud one, and that one.
        assert_eq!(samples, last[40_000 - 8 - 4000..]);
        // Silence in long and short blocks: the last of it is what is kept.
        let mut c = Capture::new(path.clone(), 1000, 8);
        c.add(&silence);
        c.add(&silence[..1600]);
        c.add(&[900; 8]);
        drop(c);
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let samples: Vec<i16> = bytes[44..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        assert_eq!(samples, [&silence[40_000 - 2400..], &silence[..1600], &[900; 8]].concat());
    }

    #[test]
    fn writes_a_wav_once_full_or_dropped() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("rustytsc-capture-test-{}.wav", std::process::id()));
        let mut c = Capture::new(path.clone(), 10, 2);
        c.add(&[0; 40]); // silence: only the last 0.5 s (5 frames) is kept
        c.add(&[1000; 150]);
        c.add(&[2000; 100]); // only 40 more fit (10 Hz × 2 ch × 10 s = 200)
        c.add(&[3000; 10]); // full: nothing more
        drop(c); // the writer thread is done once it's dropped
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 400);
        assert_eq!(bytes.len(), 44 + 400);
        assert_eq!(i16::from_le_bytes([bytes[44 + 2 * 9], bytes[45 + 2 * 9]]), 0);
        assert_eq!(i16::from_le_bytes([bytes[44 + 2 * 10], bytes[45 + 2 * 10]]), 1000);
        assert_eq!(i16::from_le_bytes([bytes[44 + 2 * 199], bytes[45 + 2 * 199]]), 2000);
        std::fs::remove_file(&path).unwrap();

        let path = dir.join(format!("rustytsc-capture-test-{}-short.wav", std::process::id()));
        let mut c = Capture::new(path.clone(), 10, 2);
        // 0.5 s of near-silence is kept before the first audible sample (10 Hz: 5 frames).
        c.add(&[1; 30]);
        c.add(&[0, 0, 3000, 3000]);
        drop(c);
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len(), 44 + 2 * (10 + 2));
        assert_eq!(i16::from_le_bytes([bytes[44], bytes[45]]), 1);
        assert_eq!(i16::from_le_bytes([bytes[44 + 22], bytes[45 + 22]]), 3000);
        // Ours alone, and never written over: a file already at the name stays as it was.
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let mut c = Capture::new(path.clone(), 10, 2);
        c.add(&[0, 0, 3000, 3000]);
        drop(c);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        std::fs::remove_file(&path).unwrap();
    }
}
