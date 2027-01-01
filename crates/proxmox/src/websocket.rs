//! RFC 6455 as its client: the greeting, and the frames either way. Binary frames hold the
//! bytes of a stream here: where one ends and the next begins says nothing.
use openssl::hash::{hash, MessageDigest};

/// What a greeting's answer is made of (section 1.3).
const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

const CLOSE: u8 = 8;
const PING: u8 = 9;
const PONG: u8 = 10;

/// A new greeting's key.
pub fn key() -> Result<String, openssl::error::ErrorStack> {
    let mut random = [0u8; 16];
    openssl::rand::rand_bytes(&mut random)?;
    Ok(openssl::base64::encode_block(&random))
}

/// What a server that speaks WebSocket answers to `key`.
pub fn accept(key: &str) -> String {
    hash(MessageDigest::sha1(), format!("{key}{GUID}").as_bytes()).map(|h| openssl::base64::encode_block(&h)).unwrap_or_default()
}

/// A frame of ours with `payload`, onto `out`: whole, and masked as a client's must be.
fn frame(opcode: u8, payload: &[u8], mask: [u8; 4], out: &mut Vec<u8>) {
    out.reserve(payload.len() + 14);
    out.push(0x80 | opcode);
    match payload.len() {
        n @ 0..=125 => out.push(0x80 | n as u8),
        n @ 126..=0xFFFF => {
            out.push(0x80 | 126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(0x80 | 127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    out.extend_from_slice(&mask);
    out.extend(payload.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
}

fn mask() -> Result<[u8; 4], String> {
    let mut m = [0u8; 4];
    openssl::rand::rand_bytes(&mut m).map_err(|e| e.to_string())?;
    Ok(m)
}

/// A binary frame with `payload`, onto `out`.
pub fn binary(payload: &[u8], out: &mut Vec<u8>) -> Result<(), String> {
    frame(2, payload, mask()?, out);
    Ok(())
}

/// The frame that says we are going, in good order (1000).
pub fn close(out: &mut Vec<u8>) -> Result<(), String> {
    frame(CLOSE, &1000u16.to_be_bytes(), mask()?, out);
    Ok(())
}

/// The server's frames, taken apart as they come.
#[derive(Default)]
pub struct Frames {
    /// A frame's head, or a control frame's payload, as far as it came.
    part: Vec<u8>,
    /// What is still to come of a data frame's payload.
    left: u64,
    /// A message goes on in the next data frame.
    within: bool,
    /// The server said it is going.
    pub closed: bool,
}

impl Frames {
    /// Take `bytes`, as they came. The stream's bytes in them go onto `data`, and what must
    /// be answered onto `answers`. An error ends the connection.
    pub fn take(&mut self, mut bytes: &[u8], data: &mut Vec<u8>, answers: &mut Vec<u8>) -> Result<(), String> {
        while !self.closed {
            if self.left > 0 {
                let n = usize::try_from(self.left).unwrap_or(usize::MAX).min(bytes.len());
                data.extend_from_slice(&bytes[..n]);
                bytes = &bytes[n..];
                self.left -= n as u64;
                if self.left > 0 {
                    break;
                }
            }
            // A head is two bytes, or four or ten: as its second says.
            let Some((head, whole)) = self.whole(&mut bytes, 2).and_then(|()| {
                let head = match self.part[1] & 0x7F {
                    126 => 4,
                    127 => 10,
                    _ => 2,
                };
                self.whole(&mut bytes, head)?;
                Some((head, self.part[0] & 0x80 != 0))
            }) else {
                break;
            };
            let opcode = self.part[0] & 0x0F;
            if self.part[0] & 0x70 != 0 {
                return Err("a WebSocket frame with an extension nobody asked for".into());
            }
            if self.part[1] & 0x80 != 0 {
                return Err("a masked WebSocket frame, which only a client sends".into());
            }
            let size = match head {
                2 => u64::from(self.part[1]),
                4 => u64::from(u16::from_be_bytes([self.part[2], self.part[3]])),
                _ => u64::from_be_bytes(self.part[2..10].try_into().expect("eight bytes")),
            };
            match opcode {
                0 if self.within => (self.left, self.within) = (size, !whole),
                1 | 2 if !self.within => (self.left, self.within) = (size, !whole),
                CLOSE | PING | PONG if whole && size <= 125 => {
                    if self.whole(&mut bytes, head + size as usize).is_none() {
                        break;
                    }
                    match opcode {
                        PING => frame(PONG, &self.part[head..], mask()?, answers),
                        CLOSE => {
                            self.closed = true;
                            close(answers)?;
                        }
                        _ => {}
                    }
                }
                _ => return Err("a WebSocket frame out of its place".into()),
            }
            if size > i64::MAX as u64 {
                return Err("a WebSocket frame that is too long".into());
            }
            self.part.clear();
        }
        Ok(())
    }

    /// Fill `part` up to `size` bytes from `bytes`: nothing if they don't suffice.
    fn whole(&mut self, bytes: &mut &[u8], size: usize) -> Option<()> {
        let n = size.saturating_sub(self.part.len()).min(bytes.len());
        self.part.extend_from_slice(&bytes[..n]);
        *bytes = &bytes[n..];
        (self.part.len() >= size).then_some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_greetings_answer_is_the_rfcs() {
        assert_eq!(accept("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
        assert_eq!(key().unwrap().len(), 24);
        assert_ne!(key().unwrap(), key().unwrap());
    }

    /// Our frames as the RFC's example has them (section 5.7), and their three sizes.
    #[test]
    fn our_frames_are_masked() {
        let mut out = Vec::new();
        frame(1, b"Hello", [0x37, 0xfa, 0x21, 0x3d], &mut out);
        assert_eq!(out, [0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58]);
        for (size, head) in [(125, vec![0x82, 0xFD]), (126, vec![0x82, 0xFE, 0, 126]), (65535, vec![0x82, 0xFE, 0xFF, 0xFF]), (65536, vec![0x82, 0xFF, 0, 0, 0, 0, 0, 1, 0, 0])] {
            out.clear();
            binary(&vec![7; size], &mut out).unwrap();
            assert_eq!((&out[..head.len()], out.len()), (&head[..], head.len() + 4 + size));
        }
    }

    /// What comes of `bytes`, the same however they are cut.
    fn took(bytes: &[u8]) -> (Result<(), String>, Vec<u8>, usize, bool) {
        let run = |cut: usize| {
            let (mut f, mut data, mut answers, mut done) = (Frames::default(), Vec::new(), Vec::new(), Ok(()));
            for piece in bytes.chunks(cut) {
                done = f.take(piece, &mut data, &mut answers);
                if done.is_err() {
                    break;
                }
            }
            (done, data, answers.len(), f.closed)
        };
        let whole = run(usize::MAX);
        for cut in [1, 2, 3, 5] {
            assert_eq!(run(cut), whole, "cut in {cut}");
        }
        whole
    }

    #[test]
    fn the_servers_frames_are_a_stream() {
        let ok = |data: &[u8], answers, closed| (Ok(()), data.to_vec(), answers, closed);
        assert_eq!(took(&[0x82, 3, 1, 2, 3, 0x82, 0, 0x81, 1, 4]), ok(&[1, 2, 3, 4], 0, false));
        // A message in parts, with a ping between them, which is answered (6 bytes and its 2).
        assert_eq!(took(&[0x02, 1, 1, 0x89, 2, 9, 9, 0x00, 1, 2, 0x80, 1, 3]), ok(&[1, 2, 3], 8, false));
        let mut long = vec![0x82, 126, 1, 0];
        long.extend([5; 256]);
        long.extend([0x8A, 0]);
        assert_eq!(took(&long), ok(&[5; 256], 0, false));
        let mut long = vec![0x82, 127, 0, 0, 0, 0, 0, 1, 0, 1];
        long.extend(vec![6; 65537]);
        assert_eq!(took(&long), ok(&vec![6; 65537], 0, false));
        // The end, said and answered; nothing after it counts.
        assert_eq!(took(&[0x82, 1, 1, 0x88, 2, 3, 0xE8, 0x82, 1, 2]), ok(&[1], 8, true));
    }

    #[test]
    fn a_frame_the_rfc_forbids_ends_it() {
        for bad in [
            &[0xC2, 0][..],                                     // an extension's bit
            &[0x82, 0x81, 0, 0, 0, 0, 0],                       // masked
            &[0x80, 1, 1],                                      // the rest of nothing
            &[0x02, 0, 0x82, 0],                                // a message within another
            &[0x09, 0],                                         // a ping in parts
            &[0x89, 126, 0, 126],                               // and one too long
            &[0x83, 0],                                         // a kind there is none of
            &[0x82, 127, 255, 255, 255, 255, 255, 255, 255, 255], // no such length
        ] {
            assert!(took(bad).0.is_err(), "{bad:?}");
        }
    }
}
