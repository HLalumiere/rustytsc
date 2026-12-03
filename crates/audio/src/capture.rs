//! `RUSTYTSC_DEBUG=audio`: the first seconds of sound in each stream written to WAV files,
//! once as the server sent it and once as it went to the sound server, to see (and hear)
//! where a sound problem comes from. Recording starts at the first audible sample (the
//! server may send silence for a long time first), with half a second before it.

use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

/// Seconds kept per stream.
pub const SECONDS: u32 = 10;
/// Milliseconds kept from before the first audible sample.
const PRE_MS: u32 = 500;
/// A sample louder than this starts the recording (about -54 dBFS).
const AUDIBLE: i16 = 64;

/// Interleaved 16-bit samples collected for one WAV file.
pub struct Capture {
    path: PathBuf,
    rate: u32,
    channels: u16,
    max: usize,
    data: Vec<i16>,
    /// Before the first audible sample: the last [`PRE_MS`], then `None` once started.
    pre: Option<VecDeque<i16>>,
    written: bool,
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
        Self { path, rate, channels, max, data: Vec::new(), pre: Some(VecDeque::new()), written: false }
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
                    pre.extend(samples);
                    let over = pre.len().saturating_sub(keep);
                    pre.drain(..over);
                    return;
                }
                Some(at) => {
                    // Start at a whole frame.
                    let at = at - at % usize::from(self.channels);
                    pre.extend(&samples[..at]);
                    let over = pre.len().saturating_sub(keep);
                    self.data.extend(pre.iter().skip(over));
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

    fn write(&mut self) {
        self.written = true;
        match self.save() {
            Ok(()) => eprintln!("audio: captured {:.1} s to {}", self.seconds(), self.path.display()),
            Err(e) => eprintln!("audio: couldn't write {}: {e}", self.path.display()),
        }
    }

    fn seconds(&self) -> f64 {
        self.data.len() as f64 / f64::from(self.rate) / f64::from(self.channels)
    }

    /// A new file only (never through a link someone left at the name, in a shared
    /// temporary directory), readable by us alone: it holds the session's sound.
    fn save(&self) -> std::io::Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&self.path)?;
        let mut f = std::io::BufWriter::new(file);
        f.write_all(&wav_header(self.rate, self.channels, self.data.len()))?;
        for s in &self.data {
            f.write_all(&s.to_le_bytes())?;
        }
        f.flush()
    }
}

impl Drop for Capture {
    /// A stream shorter than [`SECONDS`] is written when it closes.
    fn drop(&mut self) {
        if !self.written && !self.data.is_empty() {
            self.write();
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

    #[test]
    fn writes_a_wav_once_full_or_dropped() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("rustytsc-capture-test-{}.wav", std::process::id()));
        let mut c = Capture::new(path.clone(), 10, 2);
        c.add(&[0; 40]); // silence: only the last 0.5 s (5 frames) is kept
        c.add(&[1000; 150]);
        c.add(&[2000; 100]); // only 40 more fit (10 Hz × 2 ch × 10 s = 200)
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
