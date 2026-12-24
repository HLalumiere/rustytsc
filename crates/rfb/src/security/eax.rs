//! AES-128 in EAX mode (Bellare, Rogaway and Wagner, "The EAX Mode of Operation"), which
//! the RSA-AES security types frame their messages with, and the stream of such
//! messages. OpenSSL has no EAX: it is put together here from its AES, as the paper
//! does, from CTR and OMAC (CMAC, RFC 4493).
use openssl::cipher::Cipher;
use openssl::cipher_ctx::CipherCtx;
use std::io::{self, ErrorKind, Read, Write};
use zeroize::Zeroizing;

pub(crate) type Key = Zeroizing<[u8; 16]>;

/// RFC 4493's doubling in GF(2^128).
fn double(block: &[u8; 16]) -> Key {
    let mut out = Zeroizing::new((u128::from_be_bytes(*block) << 1).to_be_bytes());
    if block[0] & 0x80 != 0 {
        out[15] ^= 0x87;
    }
    out
}

/// `data` through `cipher` from `iv` on, in place of what `out` held: as many bytes as
/// `data` has (whole blocks of it, for CBC). Its room is kept from call to call.
fn run(cipher: &mut CipherCtx, iv: &[u8; 16], data: &[u8], out: &mut Vec<u8>) {
    cipher.encrypt_init(None, None, Some(iv)).expect("AES");
    // (A block more than it needs: OpenSSL asks for the room.)
    out.resize(data.len() + 16, 0);
    let n = cipher.cipher_update(data, Some(out)).expect("AES");
    assert_eq!(n, data.len(), "AES gives as much as it takes");
    out.truncate(n);
}

/// AES-EAX with one key: what follows from the key is worked out once.
pub(crate) struct Eax {
    /// AES itself, a block at a time.
    aes: CipherCtx,
    ctr: CipherCtx,
    cbc: CipherCtx,
    /// CMAC's subkeys, for a last block that is whole and for one that is padded.
    whole: Key,
    padded: Key,
    /// CMAC's state after a first block that holds 0, 1 or 2: where the paper's OMAC
    /// with that number begins.
    begun: [Key; 3],
    /// Room for CBC's output, of which only the last block is wanted.
    chain: Vec<u8>,
}

impl Eax {
    pub(crate) fn new(key: &[u8; 16]) -> Self {
        let cipher = |kind| {
            let mut c = CipherCtx::new().expect("OpenSSL's cipher context");
            // (`run` sets where each message starts from.)
            c.encrypt_init(Some(kind), Some(key), None).expect("OpenSSL has AES");
            c.set_padding(false);
            c
        };
        let nothing = || Zeroizing::new([0; 16]);
        let mut eax = Self {
            aes: cipher(Cipher::aes_128_ecb()),
            ctr: cipher(Cipher::aes_128_ctr()),
            cbc: cipher(Cipher::aes_128_cbc()),
            whole: nothing(),
            padded: nothing(),
            begun: [nothing(), nothing(), nothing()],
            chain: Vec::new(),
        };
        eax.whole = double(&eax.aes(&[0; 16]));
        eax.padded = double(&eax.whole);
        for t in 0..3 {
            let mut first = [0; 16];
            first[15] = t;
            eax.begun[usize::from(t)] = eax.aes(&first);
        }
        eax
    }

    /// AES of one block.
    fn aes(&mut self, block: &[u8; 16]) -> Key {
        // (A block more than it needs: OpenSSL asks for the room.)
        let mut out = Zeroizing::new([0; 32]);
        let n = self.aes.cipher_update(block, Some(&mut out[..])).expect("AES");
        assert_eq!(n, 16, "AES gives a block for a block");
        Zeroizing::new(*out.first_chunk().expect("a block"))
    }

    /// The last block of `data` (whole blocks, one at the least) in CBC from `iv` on.
    fn block(&mut self, iv: &[u8; 16], data: &[u8]) -> [u8; 16] {
        run(&mut self.cbc, iv, data, &mut self.chain);
        *self.chain.last_chunk().expect("a block")
    }

    /// CMAC (RFC 4493) from `state` on: CBC-MAC over `data`, its last block mixed with a
    /// subkey (and padded, if it isn't whole).
    fn cmac(&mut self, state: &[u8; 16], data: &[u8]) -> [u8; 16] {
        let (before, end) = data.split_at(data.len().saturating_sub(1) / 16 * 16);
        let mut last = [0; 16];
        last[..end.len()].copy_from_slice(end);
        let subkey = if end.len() == 16 {
            &self.whole
        } else {
            last[end.len()] = 0x80;
            &self.padded
        };
        last.iter_mut().zip(subkey.iter()).for_each(|(b, k)| *b ^= k);
        let state = if before.is_empty() { *state } else { self.block(state, before) };
        self.block(&state, &last)
    }

    /// The paper's OMAC with its number `t`: CMAC of a block holding `t`, then the data.
    fn omac(&mut self, t: u8, data: &[u8]) -> [u8; 16] {
        if data.is_empty() {
            // The block that holds `t` is the last, and whole.
            let mut only = self.whole.clone();
            only[15] ^= t;
            return *self.aes(&only);
        }
        let state = self.begun[usize::from(t)].clone();
        self.cmac(&state, data)
    }

    /// The counter to encrypt from, and the tag but for the encrypted bytes' part of it.
    fn begin(&mut self, nonce: &[u8; 16], header: &[u8]) -> ([u8; 16], [u8; 16]) {
        let (n, h) = (self.omac(0, nonce), self.omac(1, header));
        (n, std::array::from_fn(|i| n[i] ^ h[i]))
    }

    /// `plain` encrypted into `cipher`, in place of what it held; returns its tag.
    pub(crate) fn seal(&mut self, nonce: &[u8; 16], header: &[u8], plain: &[u8], cipher: &mut Vec<u8>) -> [u8; 16] {
        let (counter, tag) = self.begin(nonce, header);
        run(&mut self.ctr, &counter, plain, cipher);
        let c = self.omac(2, cipher);
        std::array::from_fn(|i| tag[i] ^ c[i])
    }

    /// `cipher` decrypted into `plain`, in place of what it held, if `tag` is its tag;
    /// else `false`, and nothing is decrypted.
    #[must_use]
    pub(crate) fn open(&mut self, nonce: &[u8; 16], header: &[u8], cipher: &[u8], tag: &[u8; 16], plain: &mut Vec<u8>) -> bool {
        plain.clear();
        let (counter, right) = self.begin(nonce, header);
        let c = self.omac(2, cipher);
        let right: [u8; 16] = std::array::from_fn(|i| right[i] ^ c[i]);
        if !openssl::memcmp::eq(&right, tag) {
            return false;
        }
        run(&mut self.ctr, &counter, cipher, plain);
        true
    }
}

/// The most bytes we put in one message: what TigerVNC's reader takes.
const MOST: usize = 8192;

/// A stream of EAX messages (the community specification, "RSA-AES Security Type"): a
/// length of two bytes, which the tag covers too, that many encrypted bytes, and a tag of
/// 16. The nonce is the message's number in its direction, from zero, as 16 bytes with
/// the lowest first. Messages are no RFB messages: only a way to cut the stream.
pub struct AesStream<S> {
    inner: S,
    sending: Eax,
    receiving: Eax,
    sent: u128,
    received: u128,
    /// The message decrypted last, read as far as `at`.
    plain: Vec<u8>,
    at: usize,
    /// Room for a message as it came, or as it goes.
    message: Vec<u8>,
}

impl<S> AesStream<S> {
    /// Decrypted bytes not read yet.
    pub(crate) fn pending(&self) -> usize {
        self.plain.len() - self.at
    }
    pub(crate) fn new(inner: S, sending: Key, receiving: Key) -> Self {
        Self { inner, sending: Eax::new(&sending), receiving: Eax::new(&receiving), sent: 0, received: 0, plain: Vec::new(), at: 0, message: Vec::new() }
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
            self.message.resize(usize::from(u16::from_be_bytes(length)) + 16, 0);
            self.inner.read_exact(&mut self.message)?;
            let (cipher, tag) = self.message.split_last_chunk().expect("16 bytes at the least");
            let nonce = self.received.to_le_bytes();
            self.at = 0;
            if !self.receiving.open(&nonce, &length, cipher, tag, &mut self.plain) {
                return Err(io::Error::new(ErrorKind::InvalidData, "an encrypted message that doesn't pass its check"));
            }
            self.received += 1;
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
            let tag = self.sending.seal(&self.sent.to_le_bytes(), &length, part, &mut self.message);
            self.sent += 1;
            // In one write: the length before it, the tag after.
            self.message.splice(..0, length);
            self.message.extend_from_slice(&tag);
            self.inner.write_all(&self.message)?;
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
        let mut eax = Eax::new(&key);
        let mut cmac = |data: &[u8]| eax.cmac(&[0; 16], data);
        assert_eq!(cmac(&[]), block("bb1d6929e95937287fa37d129b756746"));
        assert_eq!(cmac(&hex("6bc1bee22e409f96e93d7e117393172a")), block("070a16b46b4d4144f79bdd9dd04a287c"));
        let forty = hex("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e5130c81c46a35ce411");
        assert_eq!(cmac(&forty), block("dfa66747de9ae63030ca32611497c827"));
        let four = hex("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e5130c81c46a35ce411e5fbc1191a0a52eff69f2445df4f9b17ad2b417be66c3710");
        assert_eq!(cmac(&four), block("51f0bebf7e3b9d92fc49741779363cfe"));
    }

    #[test]
    fn eax_gives_the_papers_test_vectors() {
        // Key, nonce, header, message, and the cipher text with its tag after it.
        for (key, nonce, header, message, sealed) in [
            ("233952dee4d5ed5f9b9c6d6ff80ff478", "62ec67f9c3a4a407fcb2a8c49031a8b3", "6bfb914fd07eae6b", "", "e037830e8389f27b025a2d6527e79d01"),
            ("91945d3f4dcbee0bf45ef52255f095a4", "becaf043b0a23d843194ba972c66debd", "fa3bfd4806eb53fa", "f7fb", "19dd5c4c9331049d0bdab0277408f67967e5"),
            // (Its last vector: a message past one block.)
            (
                "8395fcf1e95bebd697bd010bc766aac3",
                "22e7add93cfc6393c57ec0b3c17d6b44",
                "126735fcc320d25a",
                "ca40d7446e545ffaed3bd12a740a659ffbbb3ceab7",
                "cb8920f87a6c75cff39627b56e3ed197c552d295a7cfc46afc253b4652b1af3795b124ab6e",
            ),
            (
                "01f74ad64077f2e704c0f60ada3dd523",
                "70c3db4f0d26368400a10ed05d2bff5e",
                "234a3463c1264ac6",
                "1a47cb4933",
                "d851d5bae03a59f238a23e39199dc9266626c40f80",
            ),
        ] {
            let (key, nonce, header, message, sealed) = (block(key), block(nonce), hex(header), hex(message), hex(sealed));
            let mut eax = Eax::new(&key);
            // (What the room held before is gone.)
            let (mut cipher, mut plain) = (vec![9; 50], vec![9; 50]);
            let tag = eax.seal(&nonce, &header, &message, &mut cipher);
            assert_eq!([&cipher[..], &tag].concat(), sealed);
            assert!(eax.open(&nonce, &header, &cipher, &tag, &mut plain));
            assert_eq!(plain, message);
            // One bit off anywhere, and nothing is given back.
            let mut wrong = tag;
            wrong[3] ^= 1;
            assert!(!eax.open(&nonce, &header, &cipher, &wrong, &mut plain));
            assert!(plain.is_empty());
            assert!(!eax.open(&nonce, b"other", &cipher, &tag, &mut plain));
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
