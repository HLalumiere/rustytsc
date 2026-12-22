//! The security types (RFC 6143, 7.2; the community specification for the rest): which
//! we take, strongest first, and each one's exchange.
use crate::error::{protocol, Error, Result};
use crate::handshake::Options;
use crate::stream::{Certificate, Stream};
use crate::wire::Wire;
use remote::Credentials;
use std::io::{Read, Write};

pub mod vencrypt;
pub(crate) mod vnc;

pub const NONE: u8 = 1;
pub const VNC_AUTHENTICATION: u8 = 2;
pub const RA2: u8 = 5;
pub const RA2NE: u8 = 6;
pub const VENCRYPT: u8 = 19;
pub const APPLE_REMOTE_DESKTOP: u8 = 30;

/// A type's name, for messages.
pub fn name(t: u8) -> String {
    match t {
        NONE => "None (1)".into(),
        VNC_AUTHENTICATION => "VNC authentication (2)".into(),
        RA2 => "RA2 (5)".into(),
        RA2NE => "RA2ne (6)".into(),
        16 => "Tight (16)".into(),
        17 => "Ultra (17)".into(),
        18 => "TLS (18)".into(),
        VENCRYPT => "VeNCrypt (19)".into(),
        20 => "SASL (20)".into(),
        APPLE_REMOTE_DESKTOP => "Apple Remote Desktop (30)".into(),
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
}

/// How a sign-in went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Signed {
    /// VeNCrypt's type within ([`vencrypt`]).
    pub subtype: Option<u32>,
}

/// Whether we do a type at all.
fn done(t: u8) -> bool {
    matches!(t, NONE | VNC_AUTHENTICATION | VENCRYPT)
}

/// The strongest of `offered` that we do and may use: the order of the plan's list
/// (VeNCrypt, RA2, RA2ne, Apple Remote Desktop, VNC authentication, None).
pub(crate) fn choose(offered: &[u8], allow_none: bool) -> Option<u8> {
    [VENCRYPT, RA2, RA2NE, APPLE_REMOTE_DESKTOP, VNC_AUTHENTICATION, NONE]
        .into_iter()
        .find(|&t| offered.contains(&t) && done(t) && (t != NONE || allow_none))
}

/// Why none of `offered` can be used: each type with what stands in its way.
pub(crate) fn none_usable<T>(offered: &[u8], allow_none: bool) -> Result<T> {
    let why = offered
        .iter()
        .map(|&t| match t {
            NONE if !allow_none => format!("{}, which this connection's settings don't allow", name(t)),
            RA2 | RA2NE | APPLE_REMOTE_DESKTOP => format!("{}, which this version of rustytsc can't do yet", name(t)),
            _ => format!("{}, which rustytsc doesn't do", name(t)),
        })
        .collect::<Vec<_>>()
        .join("; ");
    Err(Error::NoSecurity { offered: offered.iter().map(|&t| u32::from(t)).collect(), why: format!("the server offers {why}") })
}

/// The exchange of type `chosen`, up to (not with) its SecurityResult.
pub(crate) fn run<S: Read + Write>(wire: &mut Wire<Stream<S>>, chosen: u8, opts: &Options, ask: &mut dyn Ask) -> Result<Signed> {
    let subtype = match chosen {
        NONE => None,
        VNC_AUTHENTICATION => {
            vnc::authenticate(wire, VNC_AUTHENTICATION, ask)?;
            None
        }
        VENCRYPT => Some(vencrypt::run(wire, opts, ask)?),
        other => return protocol(format!("security type {other} chosen, which we don't do")),
    };
    Ok(Signed { subtype })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_strongest_type_we_do_is_chosen() {
        assert_eq!(choose(&[1, 2, 19], true), Some(VENCRYPT));
        assert_eq!(choose(&[1, 2], true), Some(VNC_AUTHENTICATION));
        assert_eq!(choose(&[2, 1], false), Some(VNC_AUTHENTICATION));
        assert_eq!(choose(&[1], true), Some(NONE));
        assert_eq!(choose(&[1], false), None);
        assert_eq!(choose(&[16, 129], true), None);
    }

    #[test]
    fn what_stands_in_the_way_of_each_type_is_said() {
        match none_usable::<()>(&[1, 5, 77], false) {
            Err(Error::NoSecurity { offered, why }) => {
                assert_eq!(offered, [1, 5, 77]);
                assert_eq!(
                    why,
                    "the server offers None (1), which this connection's settings don't allow; RA2 (5), which this \
                     version of rustytsc can't do yet; type 77, which rustytsc doesn't do"
                );
            }
            other => panic!("{other:?}"),
        }
    }
}
