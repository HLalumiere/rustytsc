//! The handshake: versions, the security type, the two Init messages (RFC 6143, 7.1 and
//! 7.3).
use crate::error::{protocol, Error, Result};
use crate::pixel::PixelFormat;
use crate::wire::{shown, Wire};
use std::io::{Read, Write};

/// The protocol versions there are (RFC 6143, 7.1.1). They differ in the handshake only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Version {
    V3_3,
    V3_7,
    V3_8,
}

impl Version {
    /// The version to answer a server's ProtocolVersion with: the highest of ours that
    /// isn't above the server's. Versions between the published ones are 3.3 (RFC 6143,
    /// 7.1.1: they don't have 3.7's handshake); a server above 3.8 gets 3.8.
    pub fn answer(server: &[u8; 12]) -> Result<Version> {
        let digits = |b: &[u8]| -> Option<u32> {
            b.iter().all(u8::is_ascii_digit).then(|| b.iter().fold(0, |n, d| n * 10 + u32::from(d - b'0')))
        };
        let parsed = (&server[..4] == b"RFB " && server[7] == b'.' && server[11] == b'\n')
            .then(|| Some((digits(&server[4..7])?, digits(&server[8..11])?)))
            .flatten();
        let Some((major, minor)) = parsed else {
            return protocol(format!("it isn't an RFB server (it began with {:?})", String::from_utf8_lossy(server)));
        };
        match (major, minor) {
            (0..=2, _) | (3, 0..=2) => protocol(format!("its RFB version, {major}.{minor}, is older than 3.3")),
            (3, 3..=6) => Ok(Version::V3_3),
            (3, 7) => Ok(Version::V3_7),
            _ => Ok(Version::V3_8),
        }
    }

    /// Its ProtocolVersion message.
    pub fn bytes(self) -> &'static [u8; 12] {
        match self {
            Version::V3_3 => b"RFB 003.003\n",
            Version::V3_7 => b"RFB 003.007\n",
            Version::V3_8 => b"RFB 003.008\n",
        }
    }
}

/// Security types (RFC 6143, 7.2 and 8.1.2; the community specification for the rest).
pub mod security {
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
}

/// What the connection's settings say about the handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// ClientInit's shared flag (RFC 6143, 7.3.1): leave the server's other clients
    /// connected (true), or ask to be the only one.
    pub shared: bool,
    /// Security type None may be used: no sign-in and no encryption. Off unless the
    /// connection's file says so.
    pub allow_none: bool,
}

/// What ServerInit says (RFC 6143, 7.3.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInit {
    pub width: u16,
    pub height: u16,
    /// The server's own pixel format: read, never used (see [`PixelFormat::BGRX`]).
    pub format: PixelFormat,
    /// The desktop's name, for the window's title.
    pub name: String,
}

/// The handshake's outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handshake {
    pub version: Version,
    /// The security type used ([`security`]).
    pub security: u8,
    pub init: ServerInit,
}

/// A text of the server's is kept up to this (its name, a reason).
const TEXT_KEPT: usize = 1024;
/// And refused past this: no server names itself in a megabyte.
const TEXT_MOST: u32 = 1 << 20;

/// A length and that many bytes of text (a refusal's reason, the desktop's name).
fn text<S: Read>(wire: &mut Wire<S>, what: &'static str) -> Result<String> {
    let len = wire.u32(what)?;
    if len > TEXT_MOST {
        return protocol(format!("{len} bytes for {what}"));
    }
    Ok(shown(&wire.text(len as usize, TEXT_KEPT, what)?))
}

/// The server said no, with its reason.
fn refused<S: Read, T>(wire: &mut Wire<S>) -> Result<T> {
    let reason = text(wire, "the reason it refused")?;
    Err(Error::Refused(if reason.is_empty() { "it gave no reason".into() } else { reason }))
}

/// Why none of `offered` can be used: each type with what stands in its way.
fn no_security<T>(offered: &[u8], opts: &Options) -> Result<T> {
    let why = offered
        .iter()
        .map(|&t| match t {
            security::NONE if !opts.allow_none => format!("{}, which this connection's settings don't allow", security::name(t)),
            security::VNC_AUTHENTICATION | security::RA2 | security::RA2NE | security::VENCRYPT | security::APPLE_REMOTE_DESKTOP => {
                format!("{}, which this version of rustytsc can't do yet", security::name(t))
            }
            _ => format!("{}, which rustytsc doesn't do", security::name(t)),
        })
        .collect::<Vec<_>>()
        .join("; ");
    Err(Error::NoSecurity { offered: offered.to_vec(), why: format!("the server offers {why}") })
}

/// The strongest of `offered` that we do and may use.
fn choose(offered: &[u8], opts: &Options) -> Option<u8> {
    (opts.allow_none && offered.contains(&security::NONE)).then_some(security::NONE)
}

/// The whole handshake on a fresh stream, to ServerInit.
pub fn handshake<S: Read + Write>(wire: &mut Wire<S>, opts: &Options) -> Result<Handshake> {
    // 7.1.1: the server's version, ours back.
    let version = Version::answer(&wire.array("its protocol version")?)?;
    wire.send(version.bytes())?;

    // 7.1.2: 3.3's server decides the type; later ones list theirs and we choose.
    let chosen = if version == Version::V3_3 {
        match wire.u32("its security type")? {
            0 => return refused(wire),
            t => {
                let Ok(t) = u8::try_from(t) else { return protocol(format!("a security type of {t}")) };
                if choose(&[t], opts).is_none() {
                    return no_security(&[t], opts);
                }
                t
            }
        }
    } else {
        let count = wire.u8("its security types")?;
        if count == 0 {
            return refused(wire);
        }
        let mut offered = vec![0; usize::from(count)];
        wire.fill(&mut offered, "its security types")?;
        match choose(&offered, opts) {
            Some(t) => {
                wire.send(&[t])?;
                t
            }
            None => return no_security(&offered, opts),
        }
    };

    // 7.1.3: SecurityResult. After None it comes in 3.8 only.
    if chosen != security::NONE || version == Version::V3_8 {
        match wire.u32("whether the sign-in passed")? {
            0 => {}
            // 2: "too many attempts", the community specification's.
            r @ (1 | 2) => {
                if version == Version::V3_8 {
                    return refused(wire);
                }
                return Err(Error::Refused(if r == 2 { "too many attempts".into() } else { "it gave no reason".into() }));
            }
            r => return protocol(format!("a SecurityResult of {r}")),
        }
    }

    // 7.3: ClientInit, ServerInit.
    wire.send(&[u8::from(opts.shared)])?;
    let width = wire.u16("the desktop's size")?;
    let height = wire.u16("the desktop's size")?;
    let format = PixelFormat::parse(&wire.array("its pixel format")?)?;
    let name = text(wire, "the desktop's name")?;
    Ok(Handshake { version, security: chosen, init: ServerInit { width, height, format, name } })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_answered_is_ours_and_never_above_the_servers() {
        for (server, ours) in [
            (b"RFB 003.003\n", Version::V3_3),
            (b"RFB 003.005\n", Version::V3_3),
            (b"RFB 003.006\n", Version::V3_3),
            (b"RFB 003.007\n", Version::V3_7),
            (b"RFB 003.008\n", Version::V3_8),
            (b"RFB 003.889\n", Version::V3_8),
            (b"RFB 004.001\n", Version::V3_8),
            (b"RFB 005.000\n", Version::V3_8),
        ] {
            assert_eq!(Version::answer(server).unwrap(), ours, "{}", String::from_utf8_lossy(server));
        }
    }

    #[test]
    fn what_isnt_an_rfb_version_is_refused() {
        for bad in [b"RFB 003.002\n", b"RFB 002.008\n", b"SSH-2.0-Open", b"RFB 003,008\n", b"RFB 003.008 ", b"RFB 3.8    \n", b"RFB 00a.008\n"] {
            assert!(matches!(Version::answer(bad), Err(Error::Protocol(_))), "{}", String::from_utf8_lossy(bad));
        }
    }

    #[test]
    fn our_version_messages_are_twelve_bytes_as_published() {
        assert_eq!(Version::V3_3.bytes(), b"RFB 003.003\n");
        assert_eq!(Version::V3_7.bytes(), b"RFB 003.007\n");
        assert_eq!(Version::V3_8.bytes(), b"RFB 003.008\n");
    }

    #[test]
    fn none_is_chosen_only_when_the_settings_allow_it() {
        let allow = Options { shared: true, allow_none: true };
        let refuse = Options { shared: true, allow_none: false };
        assert_eq!(choose(&[2, 1], &allow), Some(1));
        assert_eq!(choose(&[2, 1], &refuse), None);
        assert_eq!(choose(&[2, 19], &allow), None);
        match no_security::<()>(&[1, 2, 77], &refuse) {
            Err(Error::NoSecurity { offered, why }) => {
                assert_eq!(offered, [1, 2, 77]);
                assert_eq!(
                    why,
                    "the server offers None (1), which this connection's settings don't allow; VNC authentication (2), \
                     which this version of rustytsc can't do yet; type 77, which rustytsc doesn't do"
                );
            }
            other => panic!("{other:?}"),
        }
    }
}
