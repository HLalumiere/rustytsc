//! QEMU's audio (the community specification's "QEMU Audio Client Message" and "QEMU
//! Audio Server Message"): a virtual machine's sound, as samples, in the stream its
//! picture comes in.
//!
//! A client that can take sound says so with a pseudo-encoding ([`crate::encoding::QEMU_AUDIO`]),
//! and a server that has sound answers with a rectangle of it. The client then names
//! the samples' format and asks for the sound; the server says when a stream begins and
//! ends, and sends its samples between the two. Here the sound is asked for where
//! [`crate::Options::audio`] names a format, as soon as the server says it has sound,
//! and once: QEMU says so again after every SetEncodings.
//!
//! The samples are 16 bits wide and signed, the one format asked for. The text doesn't
//! say which byte of a sample comes first: QEMU sends the low one (`big_endian = false`
//! in its `ui/vnc.c`), whatever the pixels' order, and so they are read here.

/// The most samples a second that are asked for: QEMU ends the connection of a client
/// that names more.
pub const MAX_RATE: u32 = 48_000;

/// The most bytes of samples one message may hold: 1 MiB, more than five seconds of
/// the largest format. The text has no limit, and a length is the server's to choose.
pub const MAX_DATA: usize = 1 << 20;

/// "sample-format" 3: 16 bits, signed.
pub(crate) const S16: u8 = 3;

/// The sound asked of a server: 16-bit signed samples, `rate` a second for each of
/// `channels`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub rate: u32,
    /// 1 or 2: the text has no others.
    pub channels: u8,
}

impl Format {
    /// 48 kHz in stereo: what sound servers here run at, and the most QEMU gives.
    pub const STEREO: Self = Self { rate: MAX_RATE, channels: 2 };

    /// One the protocol and QEMU take.
    pub fn valid(self) -> bool {
        (1..=2).contains(&self.channels) && (1..=MAX_RATE).contains(&self.rate)
    }

    /// The bytes of one sample for every channel.
    pub(crate) fn frame(self) -> usize {
        2 * usize::from(self.channels)
    }
}

/// What a server with sound says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Audio {
    /// The server has sound, and has just been asked for it, in this format.
    Asked(Format),
    /// A stream of sound begins.
    Begin,
    /// Samples, the channels' in turn. (They may come without a [`Begin`](Self::Begin)
    /// before them: the text has it sent "when an audio stream begins", which a client
    /// that joins in the middle of one hasn't seen.)
    Data(Vec<i16>),
    /// The stream has ended.
    End,
}

/// A data message's bytes as samples, low byte first.
pub(crate) fn samples(bytes: &[u8]) -> Vec<i16> {
    bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_are_the_protocols_and_samples_are_read_low_byte_first() {
        assert!(Format::STEREO.valid() && Format { rate: 8000, channels: 1 }.valid());
        assert!(!Format { rate: 48_001, channels: 2 }.valid());
        assert!(!Format { rate: 0, channels: 2 }.valid());
        assert!(!Format { rate: 44_100, channels: 0 }.valid() && !Format { rate: 44_100, channels: 3 }.valid());
        assert_eq!((Format::STEREO.frame(), Format { rate: 8000, channels: 1 }.frame()), (4, 2));
        assert_eq!(samples(&[0x01, 0x00, 0xff, 0xff, 0x00, 0x80, 0xff, 0x7f]), [1, -1, i16::MIN, i16::MAX]);
    }
}
