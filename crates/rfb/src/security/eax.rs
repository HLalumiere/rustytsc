//! AES-128 in EAX mode (Bellare, Rogaway and Wagner, "The EAX Mode of Operation"), which
//! the RSA-AES security types frame their messages with, and the stream of such
//! messages. OpenSSL has no EAX: it is put together here from its AES, as the paper
//! does, from CTR and OMAC (CMAC, RFC 4493).
use openssl::symm::{Cipher, Crypter, Mode};
use std::io::{self, ErrorKind, Read, Write};
use zeroize::Zeroizing;

pub(crate) type Key = Zeroizing<[u8; 16]>;

/// AES in counter mode from `counter`: the same to encrypt and to decrypt.
fn ctr(key: &[u8; 16], counter: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let mut c = Crypter::new(Cipher::aes_128_ctr(), Mode::Encrypt, key, Some(counter)).expect("OpenSSL has AES");
    let mut out = vec![0; data.len() + 16];
    let n = c.update(data, &mut out).expect("AES");
    let n = n + c.finalize(&mut out[n..]).expect("AES");
    out.truncate(n);
    out
}

/// AES itself, a block at a time: what CMAC is made of.
struct Blocks(Crypter);

impl Blocks {
    fn new(key: &[u8; 16]) -> Self {
        let mut c = Crypter::new(Cipher::aes_128_ecb(), Mode::Encrypt, key, None).expect("OpenSSL has AES");
        c.pad(false);
        Self(c)
    }
    fn encrypt(&mut self, block: &[u8; 16]) -> [u8; 16] {
        let mut out = [0; 32];
        let n = self.0.update(block, &mut out).expect("AES");
        assert_eq!(n, 16, "AES gives a block for a block");
        out[..16].try_into().expect("a block")
    }
}

/// RFC 4493's doubling in GF(2^128).
fn double(block: [u8; 16]) -> [u8; 16] {
    let mut out = (u128::from_be_bytes(block) << 1).to_be_bytes();
    if block[0] & 0x80 != 0 {
        out[15] ^= 0x87;
    }
    out
}

/// CMAC (RFC 4493) of `first` followed by `rest`: CBC-MAC over the message, its last
/// block mixed with a subkey (and padded, if it isn't whole).
fn cmac(key: &[u8; 16], first: &[u8], rest: &[u8]) -> [u8; 16] {
    let mut aes = Blocks::new(key);
    let k1 = double(aes.encrypt(&[0; 16]));
    let mut m = [first, rest].concat();
    let subkey = if !m.is_empty() && m.len() % 16 == 0 {
        k1
    } else {
        m.push(0x80);
        m.resize(m.len().div_ceil(16) * 16, 0);
        double(k1)
    };
    let last = m.len() - 16;
    m[last..].iter_mut().zip(subkey).for_each(|(b, k)| *b ^= k);
    // Each block mixed into the one before, encrypted: the last is the MAC.
    let mut mac = [0; 16];
    for block in m.chunks_exact(16) {
        mac.iter_mut().zip(block).for_each(|(a, b)| *a ^= b);
        mac = aes.encrypt(&mac);
    }
    mac
}

/// The paper's OMAC with its number `t`: CMAC of a block holding `t`, then the data.
fn omac(key: &[u8; 16], t: u8, data: &[u8]) -> [u8; 16] {
    let mut first = [0; 16];
    first[15] = t;
    cmac(key, &first, data)
}

/// Encrypt (or, being CTR, decrypt) `data`, and the tag of `cipher` (the encrypted side).
fn eax(key: &[u8; 16], nonce: &[u8; 16], header: &[u8], data: &[u8], encrypting: bool) -> (Vec<u8>, [u8; 16]) {
    let n = omac(key, 0, nonce);
    let h = omac(key, 1, header);
    let out = ctr(key, &n, data);
    let c = omac(key, 2, if encrypting { &out } else { data });
    (out, std::array::from_fn(|i| n[i] ^ h[i] ^ c[i]))
}

/// `plain` encrypted, and its tag.
pub(crate) fn seal(key: &[u8; 16], nonce: &[u8; 16], header: &[u8], plain: &[u8]) -> (Vec<u8>, [u8; 16]) {
    eax(key, nonce, header, plain, true)
}

/// `cipher` decrypted, if `tag` is its tag.
pub(crate) fn open(key: &[u8; 16], nonce: &[u8; 16], header: &[u8], cipher: &[u8], tag: &[u8; 16]) -> Option<Vec<u8>> {
    let (plain, right) = eax(key, nonce, header, cipher, false);
    openssl::memcmp::eq(&right, tag).then_some(plain)
}

/// The most bytes we put in one message: what TigerVNC's reader takes.
const MOST: usize = 8192;

/// A stream of EAX messages (the community specification, "RSA-AES Security Type"): a
/// length of two bytes, which the tag covers too, that many encrypted bytes, and a tag of
/// 16. The nonce is the message's number in its direction, from zero, as 16 bytes with
/// the lowest first. Messages are no RFB messages: only a way to cut the stream.
pub struct AesStream<S> {
    inner: S,
    sending: Key,
    receiving: Key,
    sent: u128,
    received: u128,
    /// Decrypted bytes not read yet.
    plain: Vec<u8>,
    at: usize,
}

impl<S> AesStream<S> {
    /// Decrypted bytes not read yet.
    pub(crate) fn pending(&self) -> usize {
        self.plain.len() - self.at
    }
    pub(crate) fn new(inner: S, sending: Key, receiving: Key) -> Self {
        Self { inner, sending, receiving, sent: 0, received: 0, plain: Vec::new(), at: 0 }
    }
    pub(crate) fn get_ref(&self) -> &S {
        &self.inner
    }

    /// The stream underneath again, if nothing decrypted is left unread (the types
    /// that encrypt the sign-in alone).
    pub(crate) fn into_inner(self) -> Option<S> {
        (self.at == self.plain.len()).then_some(self.inner)
    }
}

impl<S: Read> Read for AesStream<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.at == self.plain.len() {
            // The end between two messages is the stream's end; inside one, an error.
            let mut length = [0u8; 2];
            match self.inner.read(&mut length[..1])? {
                0 => return Ok(0),
                _ => self.inner.read_exact(&mut length[1..])?,
            }
            let mut message = vec![0; usize::from(u16::from_be_bytes(length)) + 16];
            self.inner.read_exact(&mut message)?;
            let (cipher, tag) = message.split_at(message.len() - 16);
            let nonce = self.received.to_le_bytes();
            let Some(plain) = open(&self.receiving, &nonce, &length, cipher, tag.try_into().expect("16 bytes")) else {
                return Err(io::Error::new(ErrorKind::InvalidData, "an encrypted message that doesn't pass its check"));
            };
            self.received += 1;
            (self.plain, self.at) = (plain, 0);
        }
        let n = buf.len().min(self.plain.len() - self.at);
        buf[..n].copy_from_slice(&self.plain[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

impl<S: Write> Write for AesStream<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        for part in buf.chunks(MOST) {
            let length = (part.len() as u16).to_be_bytes();
            let (cipher, tag) = seal(&self.sending, &self.sent.to_le_bytes(), &length, part);
            self.sent += 1;
            self.inner.write_all(&[&length[..], &cipher, &tag].concat())?;
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }
    fn block(s: &str) -> [u8; 16] {
        hex(s).try_into().unwrap()
    }

    #[test]
    fn cmac_gives_rfc_4493s_examples() {
        let key = block("2b7e151628aed2a6abf7158809cf4f3c");
        assert_eq!(cmac(&key, &[], &[]), block("bb1d6929e95937287fa37d129b756746"));
        assert_eq!(cmac(&key, &hex("6bc1bee22e409f96e93d7e117393172a"), &[]), block("070a16b46b4d4144f79bdd9dd04a287c"));
        let forty = hex("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e5130c81c46a35ce411");
        assert_eq!(cmac(&key, &forty[..7], &forty[7..]), block("dfa66747de9ae63030ca32611497c827"));
    }

    #[test]
    fn eax_gives_the_papers_test_vectors() {
        // Key, nonce, header, message, and the cipher text with its tag after it.
        for (key, nonce, header, message, sealed) in [
            ("233952dee4d5ed5f9b9c6d6ff80ff478", "62ec67f9c3a4a407fcb2a8c49031a8b3", "6bfb914fd07eae6b", "", "e037830e8389f27b025a2d6527e79d01"),
            ("91945d3f4dcbee0bf45ef52255f095a4", "becaf043b0a23d843194ba972c66debd", "fa3bfd4806eb53fa", "f7fb", "19dd5c4c9331049d0bdab0277408f67967e5"),
            (
                "01f74ad64077f2e704c0f60ada3dd523",
                "70c3db4f0d26368400a10ed05d2bff5e",
                "234a3463c1264ac6",
                "1a47cb4933",
                "d851d5bae03a59f238a23e39199dc9266626c40f80",
            ),
        ] {
            let (key, nonce, header, message, sealed) = (block(key), block(nonce), hex(header), hex(message), hex(sealed));
            let (cipher, tag) = seal(&key, &nonce, &header, &message);
            assert_eq!([&cipher[..], &tag].concat(), sealed);
            assert_eq!(open(&key, &nonce, &header, &cipher, &tag), Some(message));
            // One bit off anywhere, and nothing is given back.
            let mut wrong = tag;
            wrong[3] ^= 1;
            assert_eq!(open(&key, &nonce, &header, &cipher, &wrong), None);
            assert_eq!(open(&key, &nonce, b"other", &cipher, &tag), None);
        }
    }

    #[test]
    fn a_stream_of_messages_comes_out_as_it_went_in() {
        let (a, b) = (Zeroizing::new([1; 16]), Zeroizing::new([2; 16]));
        let mut wire = Vec::new();
        let mut out = AesStream::new(&mut wire, a.clone(), b.clone());
        let long: Vec<u8> = (0..20_000u32).map(|i| i as u8).collect();
        out.write_all(b"hello").unwrap();
        out.write_all(&long).unwrap();
        // "hello" is 2 + 5 + 16 bytes; 20000 bytes are three messages of at most 8192.
        assert_eq!(wire.len(), 23 + 20_000 + 3 * 18);
        assert_eq!(&wire[..2], [0, 5]);
        assert_ne!(&wire[2..7], b"hello");

        // Read with the keys the other way round.
        let mut back = AesStream::new(&wire[..], b.clone(), a.clone());
        let mut hello = [0; 5];
        back.read_exact(&mut hello).unwrap();
        let mut rest = Vec::new();
        back.read_to_end(&mut rest).unwrap();
        assert_eq!((&hello, rest), (b"hello", long));

        // A message changed, moved or cut short ends the stream with an error.
        let mut changed = wire.clone();
        changed[4] ^= 0x40;
        let mut sink = Vec::new();
        assert_eq!(AesStream::new(&changed[..], b.clone(), a.clone()).read_to_end(&mut sink).unwrap_err().kind(), ErrorKind::InvalidData);
        let moved = [&wire[23..], &wire[..23]].concat();
        assert_eq!(AesStream::new(&moved[..], b.clone(), a.clone()).read_to_end(&mut sink).unwrap_err().kind(), ErrorKind::InvalidData);
        let cut = &wire[..wire.len() - 1];
        assert_eq!(AesStream::new(cut, b, a).read_to_end(&mut sink).unwrap_err().kind(), ErrorKind::UnexpectedEof);
    }
}
