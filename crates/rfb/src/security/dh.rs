//! Diffie-Hellman authentication (security type 30; the community specification,
//! "Diffie-Hellman Authentication"), which Apple Remote Desktop and macOS Screen Sharing
//! sign in with: a name and a password under AES, the key from a Diffie-Hellman exchange.
//!
//! It keeps the password from someone who only listens. Nothing vouches for the server,
//! and the session after it isn't encrypted.
use super::{Ask, DIFFIE_HELLMAN};
use crate::error::{protocol, Error, Result};
use crate::wire::Wire;
use openssl::bn::{BigNum, BigNumContext, MsbOption};
use openssl::md::Md;
use openssl::md_ctx::MdCtx;
use openssl::symm::{Cipher, Crypter, Mode};
use std::io::{Read, Write};
use zeroize::Zeroizing;

/// The primes taken, in bytes: 1024 bits (what macOS sends) to 8192.
pub const KEY_BYTES: std::ops::RangeInclusive<usize> = 128..=1024;
/// A name or a password fills a field of 64 bytes with its end marked: 63 of its own.
pub const MOST: usize = 63;

fn bn<T>(r: std::result::Result<T, openssl::error::ErrorStack>) -> T {
    r.expect("OpenSSL's big numbers")
}

/// The key of the exchange: MD5 of the shared secret, at the prime's length.
pub(crate) fn key(shared: &BigNum, size: usize) -> Zeroizing<[u8; 16]> {
    let bytes = Zeroizing::new(bn(shared.to_vec_padded(size as i32)));
    // (Straight into its place: `openssl::hash::hash` leaves a copy behind.)
    let mut key = Zeroizing::new([0; 16]);
    let mut md5 = MdCtx::new().expect("OpenSSL's digest context");
    let done = md5.digest_init(Md::md5()).and_then(|()| md5.digest_update(&bytes)).and_then(|()| md5.digest_final(&mut key[..]));
    assert_eq!(done.expect("OpenSSL has MD5"), key.len());
    key
}

/// AES-128 over whole blocks, each on its own (ECB), either way.
pub(crate) fn aes_blocks(key: &[u8; 16], data: &[u8], mode: Mode) -> Vec<u8> {
    let mut c = Crypter::new(Cipher::aes_128_ecb(), mode, key, None).expect("OpenSSL has AES");
    c.pad(false);
    let mut out = vec![0; data.len() + 16];
    let n = c.update(data, &mut out).expect("AES");
    let n = n + c.finalize(&mut out[n..]).expect("AES");
    out.truncate(n);
    out
}

/// The exchange, up to (not with) its SecurityResult.
pub(crate) fn run<S: Read + Write>(wire: &mut Wire<S>, ask: &mut dyn Ask) -> Result<()> {
    let generator = wire.u16("its Diffie-Hellman numbers")?;
    let size = usize::from(wire.u16("its Diffie-Hellman numbers")?);
    if !KEY_BYTES.contains(&size) {
        return protocol(format!("a Diffie-Hellman prime of {} bits ({} to {} are taken)", size * 8, KEY_BYTES.start() * 8, KEY_BYTES.end() * 8));
    }
    let (mut prime, mut public) = (vec![0; size], vec![0; size]);
    wire.fill(&mut prime, "its Diffie-Hellman numbers")?;
    wire.fill(&mut public, "its Diffie-Hellman numbers")?;
    let (p, g, theirs) = (bn(BigNum::from_slice(&prime)), bn(BigNum::from_u32(generator.into())), bn(BigNum::from_slice(&public)));
    // A prime of the size it says, and numbers that are no trap: 0, 1 and p - 1 make a
    // secret anyone knows.
    let one = bn(BigNum::from_u32(1));
    let mut top = bn(BigNum::new());
    bn(top.checked_sub(&p, &one));
    if p.num_bits() as usize != size * 8 || !p.is_bit_set(0) {
        return protocol(format!("a Diffie-Hellman prime that isn't one of {} bits", size * 8));
    }
    if g <= one || g >= top || theirs <= one || theirs >= top {
        return protocol("Diffie-Hellman numbers that give the secret away");
    }

    let credentials = ask.credentials(DIFFIE_HELLMAN, true).ok_or(Error::Cancelled)?;
    let name = credentials.username.as_deref().unwrap_or_default().as_bytes();
    let password = credentials.password.as_deref().unwrap_or_default().as_bytes();
    if name.len() > MOST || password.len() > MOST {
        return Err(Error::Credentials(format!("this server's sign-in carries {MOST} bytes of each")));
    }

    // Our half, and the secret.
    let mut ctx = bn(BigNumContext::new());
    let mut secret = bn(BigNum::new_secure());
    bn(secret.rand(size as i32 * 8, MsbOption::MAYBE_ZERO, false));
    let (mut ours, mut shared) = (bn(BigNum::new()), bn(BigNum::new_secure()));
    bn(ours.mod_exp(&g, &secret, &p, &mut ctx));
    bn(shared.mod_exp(&theirs, &secret, &p, &mut ctx));

    // Two fields of 64 bytes, random but for the name and the password and a zero after
    // each, under AES with that key; then our half, at the prime's length.
    let mut fields = Zeroizing::new([0u8; 128]);
    openssl::rand::rand_bytes(&mut fields[..]).expect("OpenSSL's random generator");
    for (field, text) in [(0, name), (64, password)] {
        fields[field..field + text.len()].copy_from_slice(text);
        fields[field + text.len()] = 0;
    }
    let sealed = aes_blocks(&key(&shared, size), &fields[..], Mode::Encrypt);
    wire.send(&[&sealed[..], &bn(ours.to_vec_padded(size as i32))].concat())
}
