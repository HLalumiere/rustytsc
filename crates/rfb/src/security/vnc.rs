//! VNC authentication (RFC 6143, 7.2.2): the server's 16 random bytes come back
//! encrypted with DES, the password the key.
use super::Ask;
use crate::error::{Error, Result};
use crate::wire::Wire;
use openssl::symm::{Cipher, Crypter, Mode};
use std::io::{Read, Write};

/// The exchange, on whatever carries it (the plain stream, or VeNCrypt's TLS). The
/// password is asked for as security type `security`'s.
pub(crate) fn authenticate<S: Read + Write>(wire: &mut Wire<S>, security: u8, ask: &mut dyn Ask) -> Result<()> {
    let challenge: [u8; 16] = wire.array("its challenge")?;
    let credentials = ask.credentials(security, false).ok_or(Error::Cancelled)?;
    let password = credentials.password.as_deref().unwrap_or_default();
    wire.send(&response(password.as_bytes(), &challenge))
}

/// The answer to a challenge: its two blocks, each encrypted with DES in ECB mode. The
/// key is the password's first eight bytes (zeros after a shorter one), each with its
/// bits in reverse order: the RFC doesn't say so, every server does it (the community
/// specification notes it under "VNC Authentication").
///
/// DES alone is in OpenSSL 3's legacy provider, which may not be there; triple DES with
/// the same key three times is DES, and is always there.
pub(crate) fn response(password: &[u8], challenge: &[u8; 16]) -> [u8; 16] {
    let mut key = zeroize::Zeroizing::new([0u8; 24]);
    for (k, p) in key.iter_mut().zip(password.iter().take(8)) {
        *k = p.reverse_bits();
    }
    let (first, rest) = key.split_at_mut(8);
    rest[..8].copy_from_slice(first);
    rest[8..].copy_from_slice(first);
    let mut des = Crypter::new(Cipher::des_ede3(), Mode::Encrypt, &key[..], None).expect("OpenSSL has triple DES");
    des.pad(false);
    let mut out = [0u8; 16 + 8];
    let n = des.update(challenge, &mut out).expect("two blocks of DES");
    let n = n + des.finalize(&mut out[n..]).expect("two blocks of DES");
    assert_eq!(n, 16);
    out[..16].try_into().expect("16 bytes")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_response_is_des_with_the_keys_bits_reversed() {
        // FIPS 81's example: the key 01 23 45 67 89 ab cd ef turns "Now is the time "
        // into 3fa40e8a984d4815 6a271787ab8883f9. A VNC password whose bytes are that
        // key's with their bits reversed must give the same.
        let password = [0x80, 0xc4, 0xa2, 0xe6, 0x91, 0xd5, 0xb3, 0xf7];
        let answer = response(&password, b"Now is the time ");
        assert_eq!(answer, [0x3f, 0xa4, 0x0e, 0x8a, 0x98, 0x4d, 0x48, 0x15, 0x6a, 0x27, 0x17, 0x87, 0xab, 0x88, 0x83, 0xf9]);
        // A ninth character changes nothing, a shorter password is padded with zeros.
        let mut longer = password.to_vec();
        longer.push(b'x');
        assert_eq!(response(&longer, b"Now is the time "), answer);
        assert_eq!(response(b"abc", &[7; 16]), response(b"abc\0\0\0\0\0", &[7; 16]));
        assert_ne!(response(b"abc", &[7; 16]), response(b"abd", &[7; 16]));
    }
}
