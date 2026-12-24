//! Bytes in and out: RFB's integers are big-endian (RFC 6143, 7), and a message's length
//! follows from its fields alone.
use crate::error::{Error, Result};
use std::io::{ErrorKind, Read, Write};

/// The stream, read and written a field at a time. Reads say what they were reading, for
/// the message when the server hangs up in the middle.
pub struct Wire<S> {
    stream: S,
}

impl<S> Wire<S> {
    pub fn new(stream: S) -> Self {
        Self { stream }
    }
}

impl<S> Wire<S> {
    /// The stream itself: a security type wraps it.
    pub(crate) fn stream_mut(&mut self) -> &mut S {
        &mut self.stream
    }
    pub(crate) fn stream(&self) -> &S {
        &self.stream
    }
    pub(crate) fn into_inner(self) -> S {
        self.stream
    }
}

impl<S: Read> Wire<S> {
    /// Exactly `buf.len()` bytes. The stream's end is [`Error::Closed`] with `what`.
    pub fn fill(&mut self, buf: &mut [u8], what: &'static str) -> Result<()> {
        self.stream.read_exact(buf).map_err(|e| match e.kind() {
            ErrorKind::UnexpectedEof => Error::Closed(what),
            _ => failed(e),
        })
    }
    pub fn array<const N: usize>(&mut self, what: &'static str) -> Result<[u8; N]> {
        let mut b = [0; N];
        self.fill(&mut b, what)?;
        Ok(b)
    }
    pub fn u8(&mut self, what: &'static str) -> Result<u8> {
        Ok(self.array::<1>(what)?[0])
    }
    pub fn u16(&mut self, what: &'static str) -> Result<u16> {
        Ok(u16::from_be_bytes(self.array(what)?))
    }
    pub fn u32(&mut self, what: &'static str) -> Result<u32> {
        Ok(u32::from_be_bytes(self.array(what)?))
    }
    pub fn i32(&mut self, what: &'static str) -> Result<i32> {
        Ok(i32::from_be_bytes(self.array(what)?))
    }
    /// One byte, or `None` when the stream ended before it: the one place a server may
    /// hang up without breaking a message (between two of them).
    pub fn first_u8(&mut self) -> Result<Option<u8>> {
        let mut b = [0];
        loop {
            return match self.stream.read(&mut b) {
                Ok(0) => Ok(None),
                Ok(_) => Ok(Some(b[0])),
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => Err(failed(e)),
            };
        }
    }
    /// `len` bytes of which the first `keep` are returned and the rest read and dropped:
    /// a text whose length the server chose. Memory follows what arrived, not what the
    /// length claims.
    pub fn text(&mut self, len: usize, keep: usize, what: &'static str) -> Result<Vec<u8>> {
        let kept = keep.min(len);
        let mut out = Vec::new();
        while out.len() < kept {
            // Room for a middling one at once, then for as much again as has come.
            let from = out.len();
            out.resize(kept.min((from * 2).max(64 * 1024)), 0);
            self.fill(&mut out[from..], what)?;
        }
        let mut left = len - kept;
        let mut chunk = [0u8; 4096];
        while left > 0 {
            let n = left.min(chunk.len());
            self.fill(&mut chunk[..n], what)?;
            left -= n;
        }
        Ok(out)
    }
}

impl<S: Write> Wire<S> {
    /// A whole message, sent at once.
    pub fn send(&mut self, message: &[u8]) -> Result<()> {
        self.stream.write_all(message)?;
        self.stream.flush()?;
        Ok(())
    }
}

/// A read's error. Bytes the stream itself refused (an encrypted message that fails its
/// check) are the server's doing, not the network's.
fn failed(e: std::io::Error) -> Error {
    match e.kind() {
        ErrorKind::InvalidData => Error::Protocol(e.to_string()),
        _ => Error::Io(e),
    }
}

/// A server's text (its name, a refusal's reason): UTF-8 where it is, else Latin-1, the
/// older servers' encoding; control characters dropped, since it is shown as it comes.
pub fn shown(bytes: &[u8]) -> String {
    let text = match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    };
    text.chars().filter(|c| !c.is_control()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_are_big_endian() {
        let mut w = Wire::new(&[0x12, 0x34, 0x56, 0x78, 0xff, 0xff, 0xff, 0x21, 0x00, 0x07][..]);
        assert_eq!(w.u16("a").unwrap(), 0x1234);
        assert_eq!(w.u16("b").unwrap(), 0x5678);
        assert_eq!(w.i32("c").unwrap(), -223);
        assert_eq!(w.u16("d").unwrap(), 7);
    }

    #[test]
    fn the_end_in_a_field_says_what_was_being_read() {
        let mut w = Wire::new(&[1, 2, 3][..]);
        match w.u32("the desktop's size") {
            Err(Error::Closed(what)) => assert_eq!(what, "the desktop's size"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_end_between_messages_is_no_error() {
        let mut w = Wire::new(&[9][..]);
        assert_eq!(w.first_u8().unwrap(), Some(9));
        assert_eq!(w.first_u8().unwrap(), None);
    }

    #[test]
    fn a_long_text_is_read_whole_and_kept_in_part() {
        let data: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).chain([0xAA]).collect();
        let mut w = Wire::new(&data[..]);
        let kept = w.text(10_000, 16, "a text").unwrap();
        assert_eq!(kept, &data[..16]);
        // What follows the text is still in step.
        assert_eq!(w.u8("next").unwrap(), 0xAA);
        // A length the stream doesn't have ends cleanly, with nothing allocated for it.
        let mut w = Wire::new(&data[..100]);
        assert!(matches!(w.text(u32::MAX as usize, 64, "a text"), Err(Error::Closed("a text"))));
        let mut w = Wire::new(&data[..100]);
        assert!(matches!(w.text(u32::MAX as usize, u32::MAX as usize, "a text"), Err(Error::Closed("a text"))));
        // Kept whole, however the bytes come, and what follows is in step.
        struct Dribble<'a>(&'a [u8]);
        impl Read for Dribble<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = buf.len().min(7);
                self.0.read(&mut buf[..n])
            }
        }
        let mut w = Wire::new(Dribble(&data));
        assert_eq!(w.text(10_000, 10_000, "a text").unwrap(), &data[..10_000]);
        assert_eq!(w.u8("next").unwrap(), 0xAA);
    }

    #[test]
    fn texts_are_utf8_or_latin1_without_control_characters() {
        assert_eq!(shown("bureau é".as_bytes()), "bureau é");
        assert_eq!(shown(&[b'c', b'a', b'f', 0xE9]), "café");
        assert_eq!(shown(b"two\nlines\x1b[31m"), "twolines[31m");
    }
}
