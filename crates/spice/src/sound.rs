//! Sound, as the library passes it on: the machine's to play here, and this computer's
//! microphone to the machine.

/// `SPICE_AUDIO_FMT_S16`: interleaved signed 16-bit samples, the one format there is.
/// (Opus and CELT are the library's to decode, and to encode.)
const S16: i32 = 1;
/// The most samples taken in one piece: a second at the highest rate, in stereo.
const MAX_SAMPLES: usize = 384_000;
/// How much of the microphone's sound may wait for the connection's thread, in
/// milliseconds: more is dropped, as it would come too late.
pub(crate) const MAX_WAITING_MS: usize = 500;

/// The machine's sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound<'a> {
    /// It plays from now on, in this format.
    Begin(Format),
    /// Interleaved samples, whole frames.
    Data(&'a [i16]),
    /// It plays no more; what came before is still to be heard.
    End,
    /// How loud the machine wants it, left and right, as a factor of 65535.
    Volume(u16, u16),
}

/// 16-bit samples, so many a second, for so many channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub rate: u32,
    pub channels: u16,
}

impl Format {
    /// What a start signal says, if it is something that can be played and recorded.
    pub(crate) fn of(format: i32, channels: i32, rate: i32) -> Option<Self> {
        let (rate, channels) = (u32::try_from(rate).ok()?, u16::try_from(channels).ok()?);
        (format == S16 && (8_000..=192_000).contains(&rate) && (1..=2).contains(&channels)).then_some(Self { rate, channels })
    }

    /// Of `count` samples, those that make whole frames and aren't too many.
    pub(crate) fn whole(self, count: usize) -> usize {
        let count = count.min(MAX_SAMPLES);
        count - count % usize::from(self.channels)
    }
}

/// The factor a volume of the machine's stands for, of 65535. Its scale is the one volume
/// controls have (virt-viewer hands it to PulseAudio as it is): the cube of it is the
/// amplitude's.
fn factor(volume: u16) -> u16 {
    let v = f64::from(volume) / 65535.0;
    (v * v * v * 65535.0).round() as u16
}

/// How loud left and right are to be: the machine's volume a channel (none said: full),
/// and whether it is muted.
pub(crate) fn loudness(volume: &[u16], muted: bool) -> (u16, u16) {
    if muted {
        return (0, 0);
    }
    let left = volume.first().map_or(u16::MAX, |v| factor(*v));
    (left, volume.get(1).map_or(left, |v| factor(*v)))
}

/// `samples` made as loud as `loudness` says, a channel each in turn.
pub(crate) fn scale(samples: &mut [i16], channels: u16, (left, right): (u16, u16)) {
    if (left, right) == (u16::MAX, u16::MAX) {
        return;
    }
    let by = |s: &mut i16, f: u16| *s = (i32::from(*s) * i32::from(f) / 65535) as i16;
    if channels == 2 {
        for [l, r] in samples.as_chunks_mut::<2>().0 {
            by(l, left);
            by(r, right);
        }
    } else {
        samples.iter_mut().for_each(|s| by(s, left));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_formats_that_can_be_played_are_taken() {
        assert_eq!(Format::of(1, 2, 48_000), Some(Format { rate: 48_000, channels: 2 }));
        assert_eq!(Format::of(1, 1, 44_100), Some(Format { rate: 44_100, channels: 1 }));
        for (format, channels, rate) in [(0, 2, 48_000), (2, 2, 48_000), (1, 0, 48_000), (1, 3, 48_000), (1, -1, 48_000), (1, 2, 0), (1, 2, -1), (1, 2, i32::MAX)] {
            assert_eq!(Format::of(format, channels, rate), None, "{format} {channels} {rate}");
        }
        let stereo = Format { rate: 48_000, channels: 2 };
        assert_eq!((stereo.whole(0), stereo.whole(5), stereo.whole(6), stereo.whole(usize::MAX)), (0, 4, 6, MAX_SAMPLES));
    }

    #[test]
    fn the_machines_volume_is_a_volume_controls() {
        assert_eq!(loudness(&[], false), (65535, 65535));
        assert_eq!(loudness(&[65535, 0], false), (65535, 0));
        // Half way is an eighth of the amplitude (-18 dB), as PulseAudio has it.
        assert_eq!(loudness(&[32768], false), (8192, 8192));
        assert_eq!(loudness(&[65535, 65535], true), (0, 0));
    }

    #[test]
    fn a_volume_is_applied_a_channel_each() {
        let made = |channels, by| {
            let mut s = [1000, -1000, i16::MIN, i16::MAX];
            scale(&mut s, channels, by);
            s
        };
        assert_eq!(made(2, (65535, 65535)), [1000, -1000, i16::MIN, i16::MAX]);
        assert_eq!(made(2, (65535, 0)), [1000, 0, i16::MIN, 0]);
        assert_eq!(made(1, (32768, 0)), [500, -500, -16384, 16383]);
    }
}
