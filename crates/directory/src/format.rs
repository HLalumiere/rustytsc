//! The `.rtd` file: a header with key slots, then the encrypted body.
//!
//! ```text
//! magic "RTSCDIR\0" | version u16 LE | directory id (16) | slot count u8
//! each slot: type u8 | params length u16 LE | params | nonce (12) | wrapped data key (32 + 16 tag)
//!    type 1 keyring:  no params; the wrapping key is kept in the Secret Service under the id
//!    type 2 password: salt (16) | m KiB u32 | t u32 | p u32 (Argon2id)
//! body: nonce (12) | AES-256-GCM(data key, JSON, AAD = everything before it)
//! ```
//!
//! Each slot wraps the same data key with the magic, version, id, its type and its
//! parameters as additional data, so a slot can't be moved to another file or have its
//! cost lowered. The body's additional data is the whole header, so any change to it
//! (a slot added, removed or altered, the version, the id) fails to open.

use zeroize::Zeroizing;

use crate::crypto::{self, Cost, KEY_LEN, NONCE_LEN, TAG_LEN};
use crate::Error;

pub const MAGIC: &[u8; 8] = b"RTSCDIR\0";
pub const VERSION: u16 = 1;
const MAX_SLOTS: usize = 8;
const WRAPPED_LEN: usize = KEY_LEN + TAG_LEN;
const TYPE_KEYRING: u8 = 1;
const TYPE_PASSWORD: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotKind {
    /// The wrapping key is 32 random bytes in the desktop keyring.
    Keyring,
    /// The wrapping key is Argon2id(password, salt, cost).
    Password { salt: [u8; 16], cost: Cost },
}

impl SlotKind {
    fn type_byte(&self) -> u8 {
        match self {
            SlotKind::Keyring => TYPE_KEYRING,
            SlotKind::Password { .. } => TYPE_PASSWORD,
        }
    }

    fn params(&self) -> Vec<u8> {
        match self {
            SlotKind::Keyring => Vec::new(),
            SlotKind::Password { salt, cost } => {
                let mut p = salt.to_vec();
                for v in [cost.m_kib, cost.t, cost.p] {
                    p.extend_from_slice(&v.to_le_bytes());
                }
                p
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    pub kind: SlotKind,
    nonce: [u8; NONCE_LEN],
    wrapped: [u8; WRAPPED_LEN],
}

impl Slot {
    /// Wrap `data_key` with `wrapping_key` for the directory `id`.
    pub fn wrap(id: &[u8; 16], kind: SlotKind, wrapping_key: &[u8; KEY_LEN], data_key: &[u8; KEY_LEN]) -> Slot {
        let nonce = crypto::random();
        let sealed = crypto::seal(wrapping_key, &nonce, &slot_aad(id, &kind), data_key);
        Slot { kind, nonce, wrapped: sealed.try_into().expect("a wrapped key is 48 bytes") }
    }

    /// The data key, or `None` if `wrapping_key` is wrong (or the slot was changed).
    pub fn unwrap(&self, id: &[u8; 16], wrapping_key: &[u8; KEY_LEN]) -> Option<Zeroizing<[u8; KEY_LEN]>> {
        let plain = crypto::open(wrapping_key, &self.nonce, &slot_aad(id, &self.kind), &self.wrapped)?;
        let mut key = Zeroizing::new([0u8; KEY_LEN]);
        key.copy_from_slice(plain.get(..KEY_LEN)?);
        (plain.len() == KEY_LEN).then_some(key)
    }
}

fn slot_aad(id: &[u8; 16], kind: &SlotKind) -> Vec<u8> {
    let mut a = MAGIC.to_vec();
    a.extend_from_slice(&VERSION.to_le_bytes());
    a.extend_from_slice(id);
    a.push(kind.type_byte());
    a.extend_from_slice(&kind.params());
    a
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub id: [u8; 16],
    pub slots: Vec<Slot>,
}

impl Header {
    pub fn encode(&self) -> Vec<u8> {
        assert!((1..=MAX_SLOTS).contains(&self.slots.len()), "a directory has 1 to {MAX_SLOTS} key slots");
        let mut out = MAGIC.to_vec();
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&self.id);
        out.push(self.slots.len() as u8);
        for s in &self.slots {
            let params = s.kind.params();
            out.push(s.kind.type_byte());
            out.extend_from_slice(&(params.len() as u16).to_le_bytes());
            out.extend_from_slice(&params);
            out.extend_from_slice(&s.nonce);
            out.extend_from_slice(&s.wrapped);
        }
        out
    }

    pub fn keyring_slot(&self) -> Option<&Slot> {
        self.slots.iter().find(|s| s.kind == SlotKind::Keyring)
    }

    pub fn password_slot(&self) -> Option<&Slot> {
        self.slots.iter().find(|s| matches!(s.kind, SlotKind::Password { .. }))
    }
}

/// A reader that fails with `Truncated` instead of panicking.
struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let s = self.b.get(self.at..self.at.checked_add(n).ok_or(Error::Truncated)?).ok_or(Error::Truncated)?;
        self.at += n;
        Ok(s)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        Ok(self.take(N)?.try_into().expect("took N bytes"))
    }
    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, Error> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.array()?))
    }
}

/// Read the header; the body starts at the returned offset.
pub fn parse_header(bytes: &[u8]) -> Result<(Header, usize), Error> {
    let mut r = Reader { b: bytes, at: 0 };
    if bytes.len() < MAGIC.len() || &bytes[..MAGIC.len()] != MAGIC {
        return Err(Error::NotADirectory);
    }
    r.take(MAGIC.len())?;
    let version = r.u16()?;
    if version != VERSION {
        return Err(Error::UnsupportedVersion(version));
    }
    let id = r.array::<16>()?;
    let count = r.u8()? as usize;
    if !(1..=MAX_SLOTS).contains(&count) {
        return Err(Error::Damaged(format!("{count} key slots")));
    }
    let mut slots = Vec::with_capacity(count);
    for _ in 0..count {
        let ty = r.u8()?;
        let len = r.u16()? as usize;
        let mut p = Reader { b: r.take(len)?, at: 0 };
        let kind = match (ty, len) {
            (TYPE_KEYRING, 0) => SlotKind::Keyring,
            (TYPE_PASSWORD, 28) => {
                let salt = p.array::<16>()?;
                let cost = Cost { m_kib: p.u32()?, t: p.u32()?, p: p.u32()? };
                if !cost.is_sane() {
                    return Err(Error::Damaged(format!("an unreasonable password cost ({cost:?})")));
                }
                SlotKind::Password { salt, cost }
            }
            _ => return Err(Error::Damaged(format!("an unknown key slot (type {ty}, {len} bytes)"))),
        };
        slots.push(Slot { kind, nonce: r.array()?, wrapped: r.array()? });
    }
    Ok((Header { id, slots }, r.at))
}

/// The whole file: header, then the body sealed with `data_key`.
pub fn encode(header: &Header, data_key: &[u8; KEY_LEN], plain: &[u8]) -> Vec<u8> {
    let mut out = header.encode();
    let nonce: [u8; NONCE_LEN] = crypto::random();
    let sealed = crypto::seal(data_key, &nonce, &out, plain);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    out
}

/// The body's plaintext, given the data key and where the body starts.
pub fn decrypt_body(bytes: &[u8], body_at: usize, data_key: &[u8; KEY_LEN]) -> Result<Zeroizing<Vec<u8>>, Error> {
    let body = &bytes[body_at..];
    if body.len() < NONCE_LEN + TAG_LEN {
        return Err(Error::Truncated);
    }
    let nonce: [u8; NONCE_LEN] = body[..NONCE_LEN].try_into().expect("12 bytes");
    crypto::open(data_key, &nonce, &bytes[..body_at], &body[NONCE_LEN..]).ok_or(Error::Tampered)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> (Header, Zeroizing<[u8; 32]>, Zeroizing<[u8; 32]>) {
        let id = crypto::random();
        let data = crypto::new_key();
        let wrap = crypto::new_key();
        let pw = crypto::derive("pw", b"saltsaltsaltsalt", crypto::TEST_COST).unwrap();
        let slots = vec![
            Slot::wrap(&id, SlotKind::Keyring, &wrap, &data),
            Slot::wrap(&id, SlotKind::Password { salt: *b"saltsaltsaltsalt", cost: crypto::TEST_COST }, &pw, &data),
        ];
        (Header { id, slots }, data, wrap)
    }

    #[test]
    fn round_trip() {
        let (h, data, wrap) = sample();
        let file = encode(&h, &data, b"{\"hello\":1}");
        let (back, at) = parse_header(&file).unwrap();
        assert_eq!(back, h);
        let key = back.keyring_slot().unwrap().unwrap(&back.id, &wrap).unwrap();
        assert_eq!(&decrypt_body(&file, at, &key).unwrap()[..], b"{\"hello\":1}");
    }

    #[test]
    fn every_byte_is_protected() {
        let (h, data, _) = sample();
        let file = encode(&h, &data, b"secret settings");
        for i in 0..file.len() {
            let mut bad = file.clone();
            bad[i] ^= 0x40;
            let ok = parse_header(&bad).and_then(|(h2, at)| {
                let key = h2.password_slot().and_then(|s| s.unwrap(&h2.id, &crypto::derive("pw", b"saltsaltsaltsalt", crypto::TEST_COST).unwrap())).ok_or(Error::WrongPassword)?;
                decrypt_body(&bad, at, &key)
            });
            assert!(ok.is_err(), "a change at byte {i} went unnoticed");
        }
    }

    #[test]
    fn truncated_files_fail_cleanly() {
        let (h, data, _) = sample();
        let file = encode(&h, &data, b"body");
        for n in 0..file.len() {
            let r = parse_header(&file[..n]).and_then(|(_, at)| decrypt_body(&file[..n], at, &data));
            assert!(r.is_err(), "{n} bytes");
        }
    }

    #[test]
    fn a_slot_cant_be_moved_to_another_directory() {
        let (h, _, wrap) = sample();
        let other = crypto::random::<16>();
        assert!(h.slots[0].unwrap(&h.id, &wrap).is_some());
        assert!(h.slots[0].unwrap(&other, &wrap).is_none());
    }

    #[test]
    fn unknown_versions_and_slots_are_refused() {
        let (h, data, _) = sample();
        let mut file = encode(&h, &data, b"x");
        file[8] = 2;
        assert!(matches!(parse_header(&file), Err(Error::UnsupportedVersion(2))));
        assert!(matches!(parse_header(b"not a directory at all"), Err(Error::NotADirectory)));
        let mut file = encode(&h, &data, b"x");
        file[27] = 9; // the first slot's type
        assert!(matches!(parse_header(&file), Err(Error::Damaged(_))));
    }
}
