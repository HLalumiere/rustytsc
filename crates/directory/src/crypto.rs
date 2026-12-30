//! The primitives: AES-256-GCM, random bytes, SHA-256 (OpenSSL) and Argon2id.

use openssl::symm::{decrypt_aead, encrypt_aead, Cipher};
use zeroize::Zeroizing;

pub const KEY_LEN: usize = 32;
pub const NONCE_LEN: usize = 12;
pub const TAG_LEN: usize = 16;

/// `N` random bytes from OpenSSL's CSPRNG.
pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    openssl::rand::rand_bytes(&mut b).expect("OpenSSL's random generator failed");
    b
}

/// A fresh random key, wiped when dropped.
pub fn new_key() -> Zeroizing<[u8; KEY_LEN]> {
    let mut k = Zeroizing::new([0u8; KEY_LEN]);
    openssl::rand::rand_bytes(&mut k[..]).expect("OpenSSL's random generator failed");
    k
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    openssl::sha::sha256(data)
}

/// Encrypt and authenticate `plain` and `aad`: the ciphertext followed by the tag.
pub fn seal(key: &[u8; KEY_LEN], nonce: &[u8; NONCE_LEN], aad: &[u8], plain: &[u8]) -> Vec<u8> {
    let mut tag = [0u8; TAG_LEN];
    let mut out = encrypt_aead(Cipher::aes_256_gcm(), key, Some(nonce), aad, plain, &mut tag).expect("AES-256-GCM encryption failed");
    out.extend_from_slice(&tag);
    out
}

/// Decrypt what `seal` made, or `None` if the key is wrong or anything was changed.
pub fn open(key: &[u8; KEY_LEN], nonce: &[u8; NONCE_LEN], aad: &[u8], sealed: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    if sealed.len() < TAG_LEN {
        return None;
    }
    let (ct, tag) = sealed.split_at(sealed.len() - TAG_LEN);
    decrypt_aead(Cipher::aes_256_gcm(), key, Some(nonce), aad, ct, tag).ok().map(Zeroizing::new)
}

/// Argon2id's cost: memory in KiB, passes, lanes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cost {
    pub m_kib: u32,
    pub t: u32,
    pub p: u32,
}

impl Cost {
    /// The plan's cost: 64 MiB, 3 passes, 1 lane.
    pub const DEFAULT: Cost = Cost { m_kib: 64 * 1024, t: 3, p: 1 };
    /// The most a file may ask for (1 GiB, 16 passes, 8 lanes), so a crafted file can't
    /// make opening take forever or exhaust memory.
    pub fn is_sane(&self) -> bool {
        (8..=1024 * 1024).contains(&self.m_kib) && (1..=16).contains(&self.t) && (1..=8).contains(&self.p) && self.m_kib >= 8 * self.p
    }
}

/// The key a password gives, with this salt and cost.
pub fn derive(password: &str, salt: &[u8], cost: Cost) -> Result<Zeroizing<[u8; KEY_LEN]>, String> {
    use argon2::{Algorithm, Argon2, Params, Version};
    let params = Params::new(cost.m_kib, cost.t, cost.p, Some(KEY_LEN)).map_err(|e| e.to_string())?;
    let mut out = Zeroizing::new([0u8; KEY_LEN]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params).hash_password_into(password.as_bytes(), salt, &mut out[..]).map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(test)]
pub(crate) const TEST_COST: Cost = Cost { m_kib: 64, t: 1, p: 1 };

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    /// The GCM specification's test case 16 (AES-256, with additional data).
    #[test]
    fn aes_gcm_known_answer() {
        let key: [u8; 32] = hex("feffe9928665731c6d6a8f9467308308feffe9928665731c6d6a8f9467308308").try_into().unwrap();
        let iv: [u8; 12] = hex("cafebabefacedbaddecaf888").try_into().unwrap();
        let p = hex("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39");
        let a = hex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
        let c = hex("522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662");
        let t = hex("76fc6ece0f4e1768cddf8853bb2d551b");
        let sealed = seal(&key, &iv, &a, &p);
        assert_eq!(sealed, [c, t].concat());
        assert_eq!(&open(&key, &iv, &a, &sealed).unwrap()[..], &p[..]);
    }

    #[test]
    fn any_change_fails_to_open() {
        let key = new_key();
        let nonce = random::<12>();
        let sealed = seal(&key, &nonce, b"header", b"secret");
        for i in 0..sealed.len() {
            let mut bad = sealed.clone();
            bad[i] ^= 1;
            assert!(open(&key, &nonce, b"header", &bad).is_none(), "byte {i}");
        }
        assert!(open(&key, &nonce, b"headeR", &sealed).is_none());
        assert!(open(&new_key(), &nonce, b"header", &sealed).is_none());
        assert!(open(&key, &nonce, b"header", &sealed[..10]).is_none());
    }

    #[test]
    fn a_password_gives_the_same_key_only_with_the_same_salt_and_cost() {
        let a = derive("hunter2", b"0123456789abcdef", TEST_COST).unwrap();
        assert_eq!(a, derive("hunter2", b"0123456789abcdef", TEST_COST).unwrap());
        assert_ne!(a, derive("hunter3", b"0123456789abcdef", TEST_COST).unwrap());
        assert_ne!(a, derive("hunter2", b"0123456789abcdeF", TEST_COST).unwrap());
        assert_ne!(a, derive("hunter2", b"0123456789abcdef", Cost { t: 2, ..TEST_COST }).unwrap());
    }

    /// What OpenSSL's own Argon2id gives, so a file saved with one version of the crate
    /// opens with the next: `openssl kdf -keylen 32 -kdfopt pass:hunter2 -kdfopt
    /// salt:0123456789abcdef -kdfopt memcost:1024 -kdfopt iter:3 -kdfopt lanes:1 ARGON2ID`.
    #[test]
    fn argon2id_known_answers() {
        let key = |t, p| derive("hunter2", b"0123456789abcdef", Cost { m_kib: 1024, t, p }).unwrap().to_vec();
        assert_eq!(key(3, 1), hex("9a8c558f12b99d39b4f28b24d32073da7697e95d4c863372c339890f58a6723c"));
        assert_eq!(key(2, 4), hex("25ce68feea60dde5dbe360efa16494126777e5013e245ddecea13152c959c3ad"));
    }

    #[test]
    fn costs_a_file_could_ask_for() {
        assert!(Cost::DEFAULT.is_sane());
        assert!(TEST_COST.is_sane());
        assert!(!Cost { m_kib: 4 * 1024 * 1024, ..Cost::DEFAULT }.is_sane());
        assert!(!Cost { t: 0, ..Cost::DEFAULT }.is_sane());
        assert!(!Cost { p: 100, ..Cost::DEFAULT }.is_sane());
    }
}
