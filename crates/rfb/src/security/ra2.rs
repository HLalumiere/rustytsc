//! The RSA-AES security types (5 and 6, "RA2" and "RA2ne"; the community specification,
//! "RSA-AES Security Type"): the two sides exchange RSA keys and a random number each,
//! and from there every message is AES-EAX. Type 5 keeps that up for the whole session;
//! type 6 for the sign-in alone.
//!
//! Nothing vouches for the server's key but the user, the first time (and the session's
//! memory of it after): it goes to [`Ask::server_key`] before our own key is sent.
use super::eax::Key;
use super::{Ask, RA2NE};
use crate::error::{protocol, Error, Result};
use crate::handshake::Options;
use crate::stream::Stream;
use crate::wire::Wire;
use openssl::bn::BigNum;
use openssl::rsa::{Padding, Rsa};
use std::io::{Read, Write};
use zeroize::Zeroizing;

/// The RSA keys taken, in bits: below, too weak; above, a server wasting our time.
pub const KEY_BITS: std::ops::RangeInclusive<u32> = 1024..=8192;
/// Our own key's size.
const OUR_BITS: u32 = 2048;

/// A server's RSA key, for the user to judge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerKey {
    /// The name we connected to.
    pub host: String,
    pub bits: u32,
    /// The SHA-1 and SHA-256 fingerprints, as `aa:bb:…`, of the key as the server sent
    /// it: its length in bits (four bytes), its modulus, its exponent.
    pub sha1: String,
    pub sha256: String,
}

fn colons(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":")
}

fn ssl<T>(r: std::result::Result<T, openssl::error::ErrorStack>, what: &str) -> Result<T> {
    r.or_else(|e| protocol(format!("{what} ({e})")))
}

/// A public key as its message: the length in bits, the modulus, the exponent as long.
pub(crate) fn key_message(bits: u32, n: &[u8], e: &[u8]) -> Vec<u8> {
    [&bits.to_be_bytes()[..], n, e].concat()
}

/// The two session keys, ours to send with first: the first 16 bytes of SHA-1 over the
/// two random numbers, the receiver's first.
pub(crate) fn session_keys(server_random: &[u8; 16], client_random: &[u8; 16]) -> (Key, Key) {
    let half = |a: &[u8; 16], b: &[u8; 16]| {
        let mut both = Zeroizing::new([0; 32]);
        both[..16].copy_from_slice(a);
        both[16..].copy_from_slice(b);
        let digest = Zeroizing::new(openssl::sha::sha1(&both[..]));
        let mut key = Zeroizing::new([0; 16]);
        key.copy_from_slice(&digest[..16]);
        key
    };
    (half(server_random, client_random), half(client_random, server_random))
}

/// The exchange, up to (not with) its SecurityResult, which type 5 sends encrypted.
pub(crate) fn run<S: Read + Write>(wire: &mut Wire<Stream<S>>, security: u8, opts: &Options, ask: &mut dyn Ask) -> Result<()> {
    // The server's key, and the user's word on it.
    let bits = wire.u32("its RSA key")?;
    if !KEY_BITS.contains(&bits) {
        return protocol(format!("an RSA key of {bits} bits ({} to {} are taken)", KEY_BITS.start(), KEY_BITS.end()));
    }
    let size = bits.div_ceil(8) as usize;
    let (mut n, mut e) = (vec![0; size], vec![0; size]);
    wire.fill(&mut n, "its RSA key")?;
    wire.fill(&mut e, "its RSA key")?;
    let theirs = key_message(bits, &n, &e);
    let (modulus, exponent) = (ssl(BigNum::from_slice(&n), "its RSA key")?, ssl(BigNum::from_slice(&e), "its RSA key")?);
    if modulus.num_bits() as u32 != bits {
        return protocol(format!("an RSA key said to be of {bits} bits whose modulus has {}", modulus.num_bits()));
    }
    let server = ssl(Rsa::from_public_components(modulus, exponent), "its RSA key")?;
    let shown = ServerKey {
        host: opts.host.clone(),
        bits,
        sha1: colons(&openssl::sha::sha1(&theirs)),
        sha256: colons(&openssl::sha::sha256(&theirs)),
    };
    if !ask.server_key(&shown) {
        return Err(Error::KeyUntrusted);
    }

    // Our key, made for this connection, and our random number under the server's.
    let ours = Rsa::generate(OUR_BITS).expect("OpenSSL makes RSA keys");
    let our_size = (OUR_BITS / 8) as usize;
    let mine = key_message(
        OUR_BITS,
        &ours.n().to_vec_padded(our_size as i32).expect("the modulus"),
        &ours.e().to_vec_padded(our_size as i32).expect("the exponent"),
    );
    let mut client_random = Zeroizing::new([0u8; 16]);
    openssl::rand::rand_bytes(&mut client_random[..]).expect("OpenSSL's random generator");
    let mut sealed = vec![0; size];
    let length = ssl(server.public_encrypt(&client_random[..], &mut sealed, Padding::PKCS1), "its RSA key doesn't encrypt")?;
    wire.send(&[&mine[..], &(length as u16).to_be_bytes(), &sealed[..length]].concat())?;

    // The server's random number, under ours.
    let length = usize::from(wire.u16("its random number")?);
    if length != our_size {
        return protocol(format!("a random number in {length} bytes, where our key makes {our_size}"));
    }
    let mut sealed = vec![0; length];
    wire.fill(&mut sealed, "its random number")?;
    let mut opened = Zeroizing::new(vec![0; our_size]);
    let server_random: Zeroizing<[u8; 16]> = match ours.private_decrypt(&sealed, &mut opened, Padding::PKCS1) {
        Ok(16) => Zeroizing::new(opened[..16].try_into().expect("16 bytes")),
        _ => return protocol("a random number that our key doesn't open to 16 bytes"),
    };

    // From here, AES-EAX.
    let (sending, receiving) = session_keys(&server_random, &client_random);
    wire.stream_mut().start_aes(sending, receiving)?;
    sign_in(wire, security, &mine, &theirs, ask)
}

/// What follows the exchange of keys, each side's (`mine`, `theirs`) as its message: the
/// proofs, and the sign-in itself.
pub(crate) fn sign_in<S: Read + Write>(wire: &mut Wire<Stream<S>>, security: u8, mine: &[u8], theirs: &[u8], ask: &mut dyn Ask) -> Result<()> {
    // Each side proves it holds its key: a hash of both, its own first.
    wire.send(&openssl::sha::sha1(&[mine, theirs].concat()))?;
    let proof: [u8; 20] = wire.array("its proof of its key")?;
    if !openssl::memcmp::eq(&proof, &openssl::sha::sha1(&[theirs, mine].concat())) {
        return protocol("a proof of its key that isn't one");
    }

    // What the server wants, and it: each with its length in one byte.
    let named = match wire.u8("what the sign-in needs")? {
        1 => true,
        2 => false,
        n => return protocol(format!("a sign-in of kind {n}, where 1 is a name and a password and 2 a password")),
    };
    let credentials = ask.credentials(security, named).ok_or(Error::Cancelled)?;
    let name = if named { credentials.username.as_deref().unwrap_or_default().as_bytes() } else { &[] };
    let password = credentials.password.as_deref().unwrap_or_default().as_bytes();
    if name.len() > 255 || password.len() > 255 {
        return Err(Error::Credentials("this server's sign-in carries 255 bytes of each".into()));
    }
    let mut m = Zeroizing::new(Vec::with_capacity(2 + name.len() + password.len()));
    m.push(name.len() as u8);
    m.extend_from_slice(name);
    m.push(password.len() as u8);
    m.extend_from_slice(password);
    wire.send(&m)?;

    if security == RA2NE {
        wire.stream_mut().end_aes()?;
    }
    Ok(())
}
