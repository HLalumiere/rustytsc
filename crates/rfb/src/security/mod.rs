//! The security types (RFC 6143, 7.2; the community specification for the rest): which
//! we take, strongest first, and each one's exchange.
use crate::error::{protocol, Error, Result};
use crate::handshake::{Options, Require};
use crate::stream::Stream;
use ::tls::Certificate;
use crate::wire::Wire;
use remote::Credentials;
use std::io::{Read, Write};

pub mod dh;
pub(crate) mod eax;
pub mod ra2;
pub mod vencrypt;
pub(crate) mod vnc;

pub const NONE: u8 = 1;
pub const VNC_AUTHENTICATION: u8 = 2;
pub const RA2: u8 = 5;
pub const RA2NE: u8 = 6;
pub const VENCRYPT: u8 = 19;
/// Diffie-Hellman authentication: Apple Remote Desktop's and macOS Screen Sharing's.
pub const DIFFIE_HELLMAN: u8 = 30;

/// A type's name, for messages.
pub fn name(t: u8) -> String {
    match t {
        NONE => "None (1)".into(),
        VNC_AUTHENTICATION => "VNC authentication (2)".into(),
        RA2 => "RA2 (5)".into(),
        RA2NE => "RA2ne (6)".into(),
        13 => "RA2r (13)".into(),
        129 => "RA2_256 (129)".into(),
        130 => "RA2ne_256 (130)".into(),
        133 => "RA2r_256 (133)".into(),
        16 => "Tight (16)".into(),
        17 => "Ultra (17)".into(),
        18 => "TLS (18)".into(),
        VENCRYPT => "VeNCrypt (19)".into(),
        20 => "SASL (20)".into(),
        DIFFIE_HELLMAN => "Diffie-Hellman authentication (30)".into(),
        n => format!("type {n}"),
    }
}

/// What a sign-in asks of the crate's caller (the session: its prompts, its keyring and
/// the certificates it has pinned). Every question may be refused; the connection then
/// ends, with nothing of the user's sent.
pub trait Ask {
    /// The password for security type `security`, and the user's name too where `name`
    /// is set. `None`: the user gave up ([`Error::Cancelled`]).
    fn credentials(&mut self, security: u8, name: bool) -> Option<Credentials>;
    /// The server's certificate didn't verify (it is self-signed, or for another name):
    /// go on all the same? Asked before any password is. `false`: [`Error::Untrusted`].
    fn certificate(&mut self, certificate: &Certificate) -> bool;
    /// The server's RSA key (the RSA-AES types), which nothing vouches for: is it the
    /// server's? Asked at every connection, before any password is: remembering a key
    /// that was accepted is the caller's. `false`: [`Error::KeyUntrusted`].
    fn server_key(&mut self, key: &ra2::ServerKey) -> bool;
    /// Security type `security`, as it was settled, leaves the session's bytes as they
    /// are: what is shown and typed can be read, and changed, on the way. (None, VNC
    /// authentication, RA2ne and Diffie-Hellman authentication, which protect the
    /// sign-in at most, and VeNCrypt's types without TLS.) Asked before any password
    /// is, so the caller can say so where it asks for one. `false`: the user gave up
    /// ([`Error::Cancelled`]).
    fn unencrypted(&mut self, security: u8) -> bool {
        let _ = security;
        true
    }
    /// Security type `security`, as it was settled, encrypts the session with a server
    /// that shows nothing of who it is (VeNCrypt's TLS types, which have no
    /// certificate): nobody on the way can read along, and whoever takes the server's
    /// place can read and change everything, the password included where it is sent as
    /// it is (TLSPlain). Asked before any password is. `false`: the user gave up
    /// ([`Error::Cancelled`]).
    fn unchecked(&mut self, security: u8) -> bool {
        let _ = security;
        true
    }
    /// The server turned the sign-in down, in its own words. RFB has no second try on
    /// a connection: `true` makes a new one, where the session can
    /// ([`crate::Session::connect`]), and every question of the sign-in is asked
    /// again on it. `false`: [`Error::SignIn`] ends the session. Asked on a connection
    /// that brings a session back too: what signed it in before isn't kept here.
    fn again(&mut self, why: &str) -> bool {
        let _ = why;
        false
    }
}

/// How a sign-in went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Signed {
    /// VeNCrypt's type within ([`vencrypt`]).
    pub subtype: Option<u32>,
}

/// Whether we do a type at all.
fn done(t: u8) -> bool {
    matches!(t, NONE | VNC_AUTHENTICATION | RA2 | RA2NE | VENCRYPT | DIFFIE_HELLMAN)
}

/// Whether a type can give what the settings ask for: only VeNCrypt (by its type
/// within, settled there) and RA2 encrypt the session, and each shows who the server is
/// or can.
fn meets(t: u8, require: Require) -> bool {
    require == Require::Any || matches!(t, VENCRYPT | RA2)
}

/// The strongest of `offered` that we do and may use: the order of the plan's list
/// (VeNCrypt, RA2, RA2ne, Diffie-Hellman authentication, VNC authentication, None).
/// (One type is taken per connection: a VeNCrypt that then has nothing the settings
/// allow ends it, even beside an RA2 that would have done.)
pub(crate) fn choose(offered: &[u8], allow_none: bool, require: Require) -> Option<u8> {
    [VENCRYPT, RA2, RA2NE, DIFFIE_HELLMAN, VNC_AUTHENTICATION, NONE]
        .into_iter()
        .find(|&t| offered.contains(&t) && done(t) && (t != NONE || allow_none) && meets(t, require))
}

/// What the settings ask for that a type doesn't give, as the end of "X, which ...".
pub(crate) const NOT_ENCRYPTED: &str = "which doesn't encrypt the session, as this connection's settings ask";

/// Why none of `offered` can be used: each type with what stands in its way.
pub(crate) fn none_usable<T>(offered: &[u8], allow_none: bool, require: Require) -> Result<T> {
    let why = offered
        .iter()
        .map(|&t| match t {
            NONE if !allow_none => format!("{}, which this connection's settings don't allow", name(t)),
            t if done(t) && !meets(t, require) => format!("{}, {NOT_ENCRYPTED}", name(t)),
            _ => format!("{}, which rustytsc doesn't do", name(t)),
        })
        .collect::<Vec<_>>()
        .join("; ");
    Err(Error::NoSecurity { offered: offered.iter().map(|&t| u32::from(t)).collect(), why: format!("the server offers {why}") })
}

/// The exchange of type `chosen`, up to (not with) its SecurityResult.
pub(crate) fn run<S: Read + Write>(wire: &mut Wire<Stream<S>>, chosen: u8, opts: &Options, ask: &mut dyn Ask) -> Result<Signed> {
    if matches!(chosen, NONE | VNC_AUTHENTICATION | RA2NE | DIFFIE_HELLMAN) && !ask.unencrypted(chosen) {
        return Err(Error::Cancelled);
    }
    let subtype = match chosen {
        NONE => None,
        VNC_AUTHENTICATION => {
            vnc::authenticate(wire, VNC_AUTHENTICATION, ask)?;
            None
        }
        VENCRYPT => Some(vencrypt::run(wire, opts, ask)?),
        RA2 | RA2NE => {
            ra2::run(wire, chosen, opts, ask)?;
            None
        }
        DIFFIE_HELLMAN => {
            dh::run(wire, ask)?;
            None
        }
        other => return protocol(format!("security type {other} chosen, which we don't do")),
    };
    Ok(Signed { subtype })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_strongest_type_we_do_is_chosen() {
        assert_eq!(choose(&[1, 2, 30, 6, 5, 19], true, Require::Any), Some(VENCRYPT));
        assert_eq!(choose(&[1, 2, 30, 6, 5], true, Require::Any), Some(RA2));
        assert_eq!(choose(&[1, 2, 30, 6], true, Require::Any), Some(RA2NE));
        assert_eq!(choose(&[1, 2, 30], true, Require::Any), Some(DIFFIE_HELLMAN));
        assert_eq!(choose(&[1, 2], true, Require::Any), Some(VNC_AUTHENTICATION));
        assert_eq!(choose(&[2, 1], false, Require::Any), Some(VNC_AUTHENTICATION));
        assert_eq!(choose(&[1], true, Require::Any), Some(NONE));
        assert_eq!(choose(&[1], false, Require::Any), None);
        assert_eq!(choose(&[16, 129], true, Require::Any), None);
    }

    #[test]
    fn the_exchanges_make_the_keys_the_texts_say() {
        let hex = |key: &[u8; 16]| key.iter().map(|b| format!("{b:02x}")).collect::<String>();
        // The first 16 bytes of `sha1sum` over the two numbers, the server's first in
        // the key we send with.
        let (sending, receiving) = ra2::session_keys(&[1; 16], &[2; 16]);
        assert_eq!((hex(&sending), hex(&receiving)), ("ae08162f2a7989e6aeac927c2346c697".into(), "9de59bbcf26b5adee32983762561b933".into()));
        // `md5sum` of the secret, zeros before it to the prime's length.
        let secret = openssl::bn::BigNum::from_u32(0x1234).unwrap();
        assert_eq!(hex(&dh::key(&secret, 128)), "41225cc3857bf56cdf265df9b9ae06bc");
    }

    #[test]
    fn settings_that_ask_for_encryption_leave_the_plain_types_out() {
        for require in [Require::Encrypted, Require::Checked] {
            assert_eq!(choose(&[1, 2, 30, 6, 5, 19], true, require), Some(VENCRYPT));
            assert_eq!(choose(&[1, 2, 30, 6, 5], true, require), Some(RA2));
            assert_eq!(choose(&[1, 2, 30, 6], true, require), None);
        }
        match none_usable::<()>(&[2, 6, 1, 77], false, Require::Encrypted) {
            Err(Error::NoSecurity { why, .. }) => assert_eq!(
                why,
                "the server offers VNC authentication (2), which doesn't encrypt the session, as this connection's settings ask; RA2ne (6), \
                 which doesn't encrypt the session, as this connection's settings ask; None (1), which this connection's settings don't \
                 allow; type 77, which rustytsc doesn't do"
            ),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn what_stands_in_the_way_of_each_type_is_said() {
        match none_usable::<()>(&[1, 129, 77], false, Require::Any) {
            Err(Error::NoSecurity { offered, why }) => {
                assert_eq!(offered, [1, 129, 77]);
                assert_eq!(
                    why,
                    "the server offers None (1), which this connection's settings don't allow; RA2_256 (129), which \
                     rustytsc doesn't do; type 77, which rustytsc doesn't do"
                );
            }
            other => panic!("{other:?}"),
        }
    }
}
