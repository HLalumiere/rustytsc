//! zlib streams that last as long as the connection (ZRLE has one, Tight four): each
//! rectangle brings the stream's next bytes, and what they inflate to is read only as
//! far as the rectangle needs, so a few bytes that would inflate to gigabytes cost
//! nothing.
use crate::error::{protocol, Result};
use flate2::{Decompress, FlushDecompress, Status};
use std::io::{self, ErrorKind, Read};

/// How much is inflated at once for a reader that takes a few bytes at a time: a call
/// of zlib for each would cost far more than what it gives.
const AHEAD: usize = 16 * 1024;

/// One zlib stream.
pub(crate) struct Inflater {
    z: Decompress,
    /// [`AHEAD`] bytes of room, once something small was read.
    ahead: Vec<u8>,
}

impl Default for Inflater {
    fn default() -> Self {
        Self { z: Decompress::new(true), ahead: Vec::new() }
    }
}

impl Inflater {
    /// Begin a new stream (Tight's begin anew on the server's word).
    pub fn reset(&mut self) {
        self.z.reset(true);
    }

    /// The stream's next compressed bytes, to read what they inflate to.
    pub fn reading<'a>(&'a mut self, compressed: &'a [u8]) -> Inflating<'a> {
        Inflating { z: &mut self.z, input: compressed, ahead: &mut self.ahead, at: 0, end: 0 }
    }
}

/// A rectangle's part of a zlib stream, being inflated.
pub(crate) struct Inflating<'a> {
    z: &'a mut Decompress,
    input: &'a [u8],
    /// Inflated and not read yet: from `at` to `end`.
    ahead: &'a mut Vec<u8>,
    at: usize,
    end: usize,
}

fn bad(text: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, text)
}

impl Inflating<'_> {
    /// One call of zlib: how much it wrote to `buf`.
    fn step(&mut self, buf: &mut [u8]) -> io::Result<(usize, Status)> {
        let (read, written) = (self.z.total_in(), self.z.total_out());
        let status = self.z.decompress(self.input, buf, FlushDecompress::None).map_err(|_| bad("compressed data that zlib can't read"))?;
        self.input = &self.input[(self.z.total_in() - read) as usize..];
        Ok(((self.z.total_out() - written) as usize, status))
    }

    /// The next bytes the stream inflates to, as many as zlib gives at once. Never 0 for
    /// a buffer with room.
    fn inflate(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let before = self.input.len();
            match self.step(buf)? {
                (n @ 1.., _) => return Ok(n),
                (0, Status::StreamEnd) => return Err(bad("a zlib stream that ends, where it lasts as long as the connection")),
                (0, _) if self.input.is_empty() || self.input.len() == before => return Err(bad("compressed data that ends before its rectangle does")),
                (0, _) => {}
            }
        }
    }

    /// The rectangle is read: its remaining compressed bytes (the end of a block, a
    /// flush) are given to the stream, and must hold no more data.
    pub fn finish(mut self) -> Result<()> {
        if self.at < self.end {
            return protocol("more compressed data than its rectangle holds");
        }
        let mut more = [0u8; 64];
        loop {
            let before = self.input.len();
            match self.step(&mut more) {
                Err(e) => return protocol(e.to_string()),
                Ok((1.., _)) => return protocol("more compressed data than its rectangle holds"),
                Ok((0, _)) if self.input.is_empty() => return Ok(()),
                Ok((0, _)) if self.input.len() == before => return protocol("compressed data that zlib can't read"),
                Ok((0, _)) => {}
            }
        }
    }
}

impl Read for Inflating<'_> {
    /// Never 0 for a buffer with room: compressed bytes that run out before the
    /// rectangle does are an error, the server's.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.at == self.end {
            // As much as there is room for ahead, or more: straight to its place.
            if buf.len() >= AHEAD {
                return self.inflate(buf);
            }
            let mut ahead = std::mem::take(self.ahead);
            ahead.resize(AHEAD, 0);
            let inflated = self.inflate(&mut ahead);
            *self.ahead = ahead;
            (self.at, self.end) = (0, inflated?);
        }
        let n = buf.len().min(self.end - self.at);
        buf[..n].copy_from_slice(&self.ahead[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compress, Compression, FlushCompress};

    /// `data` as the next bytes of a server's stream, flushed.
    fn deflate(z: &mut Compress, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() + 64);
        z.compress_vec(data, &mut out, FlushCompress::Sync).unwrap();
        out
    }

    #[test]
    fn one_stream_serves_rectangle_after_rectangle() {
        let mut server = Compress::new(Compression::default(), true);
        let mut ours = Inflater::default();
        // The second part repeats the first: it only inflates with the first's history.
        let first: Vec<u8> = (0..2000u32).map(|i| (i * 7 % 251) as u8).collect();
        for part in [&first[..], &first[..], b"and a third"] {
            let compressed = deflate(&mut server, part);
            let mut reading = ours.reading(&compressed);
            let mut back = vec![0; part.len()];
            reading.read_exact(&mut back).unwrap();
            assert_eq!(back, part);
            reading.finish().unwrap();
        }
    }

    #[test]
    fn what_the_rectangle_doesnt_need_isnt_inflated() {
        // A megabyte of zeros in a kilobyte: we read four bytes of it (a little more is
        // inflated with them), and are told of the rest.
        let mut server = Compress::new(Compression::default(), true);
        let compressed = deflate(&mut server, &vec![0; 1 << 20]);
        assert!(compressed.len() < 2000);
        let mut ours = Inflater::default();
        let mut reading = ours.reading(&compressed);
        reading.read_exact(&mut [0; 4]).unwrap();
        assert_eq!(reading.z.total_out(), AHEAD as u64);
        assert_eq!(reading.finish().unwrap_err().to_string(), "the server didn't follow the RFB protocol: more compressed data than its rectangle holds");
    }

    #[test]
    fn a_rectangle_is_read_in_pieces_of_any_size() {
        let mut server = Compress::new(Compression::default(), true);
        let mut ours = Inflater::default();
        let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251 * (i % 241)) as u8).collect();
        // Small ones, large ones, and small ones again, across the ends of what is
        // inflated ahead; and the stream is in step for the next rectangle, one byte short
        // of which is told too.
        for pieces in [vec![1; 100], vec![3, AHEAD - 1, 5, AHEAD, 7, AHEAD * 3, 11], vec![AHEAD * 2, 1, AHEAD - 2, 2]] {
            let whole: usize = pieces.iter().sum();
            let compressed = deflate(&mut server, &data[..whole]);
            let mut reading = ours.reading(&compressed);
            let mut back = Vec::new();
            for piece in pieces {
                let from = back.len();
                back.resize(from + piece, 0);
                reading.read_exact(&mut back[from..]).unwrap();
            }
            assert_eq!(back, data[..whole]);
            reading.finish().unwrap();
        }
        let compressed = deflate(&mut server, &data[..10]);
        let mut reading = ours.reading(&compressed);
        reading.read_exact(&mut [0; 9]).unwrap();
        assert!(reading.finish().is_err());
    }

    #[test]
    fn short_and_broken_data_are_errors_not_ends() {
        let mut server = Compress::new(Compression::default(), true);
        let compressed = deflate(&mut server, b"twelve bytes");
        let mut ours = Inflater::default();
        let mut reading = ours.reading(&compressed);
        let error = reading.read_exact(&mut [0; 13]).unwrap_err();
        assert_eq!((error.kind(), error.to_string().as_str()), (ErrorKind::InvalidData, "compressed data that ends before its rectangle does"));

        let mut ours = Inflater::default();
        let error = ours.reading(&[0xde, 0xad, 0xbe, 0xef, 1, 2, 3]).read_exact(&mut [0; 1]).unwrap_err();
        assert_eq!(error.to_string(), "compressed data that zlib can't read");
    }
}
