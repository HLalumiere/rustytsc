//! The handshake: versions, the security type, the two Init messages (RFC 6143, 7.1 and
//! 7.3).
use crate::error::{protocol, Error, Result};
use crate::pixel::PixelFormat;
use crate::security::{self, Ask};
use crate::stream::Stream;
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

/// What a connection asks of the security type it signs in with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Require {
    /// Whatever the server offers that we do: the user is told what it leaves open.
    #[default]
    Any,
    /// The session is encrypted: TLS (VeNCrypt's types that have it) or RA2. Not VNC
    /// authentication, RA2ne or Diffie-Hellman authentication, which protect the sign-in
    /// at most.
    Encrypted,
    /// Encrypted, with a server that shows who it is: a certificate (VeNCrypt's X509
    /// types) or its RSA key (RA2), each asked about where nothing vouches for it. Not
    /// TLS without a certificate.
    Checked,
}

/// What the connection's settings say about the handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// ClientInit's shared flag (RFC 6143, 7.3.1): leave the server's other clients
    /// connected (true), or ask to be the only one.
    pub shared: bool,
    /// Security type None may be used: no sign-in and no encryption. Off unless the
    /// connection's file says so.
    pub allow_none: bool,
    /// What the security type must give. A server that offers nothing of the kind is
    /// left before anything is sent.
    pub require: Require,
    /// The server's name or address, as the user gave it: what its certificate must be
    /// for.
    pub host: String,
    /// Certificate authorities trusted beside the system's, DER.
    pub roots: Vec<Vec<u8>>,
    /// The JPEG quality to ask of Tight, 0 (the lowest) to 9. `None`: no JPEG, and
    /// every picture is the server's to the bit.
    pub jpeg: Option<u8>,
    /// A JPEG picture is handed on as its own planes ([`remote::GfxOp::UploadPlanes`]),
    /// for a GPU to fill in and convert: less to decode here, and less than half the
    /// bytes to hand over where the colours come halved. Off: as pixels, like every
    /// other picture.
    pub planes: bool,
    /// Where an H.264 picture is made pixels here (`planes` off), its halved colours
    /// are made full size with the brightness as a guide
    /// ([`remote::Planes::to_bgra_guided`]), as a GPU that is handed the planes may.
    pub guided: bool,
    /// Decoders of H.264 ([`crate::video`]): with them Open H.264 is asked for, after
    /// Tight unless `encoding` says first, and its pictures drawn (as their planes
    /// where `planes` is on). `None`: it isn't asked for.
    pub video: Option<crate::video::Video>,
    /// The server's sound is wanted, in this format (QEMU's audio: [`crate::audio`]):
    /// asked for once the server says it has sound. `None`, or a format that isn't
    /// one: not asked for, and a server's sound stays with the server.
    pub audio: Option<crate::audio::Format>,
    /// The compression level to ask of Tight and ZRLE, 0 (none, the fastest) to 9.
    /// `None`: the server's own.
    pub compress: Option<u8>,
    /// The quality follows the link ([`crate::follow`]), judged over windows of this
    /// long ([`crate::follow::WINDOW`]): exact while updates arrive in time, JPEG as
    /// they take longer. For a session ([`crate::Session`]), and only where `jpeg` is
    /// `None`: a quality that was fixed stays.
    pub follow: Option<std::time::Duration>,
    /// What came as JPEG is asked for again, exact, once no JPEG has come for this long
    /// ([`crate::repair`], [`crate::repair::QUIET`]): a picture that stands still is the
    /// server's to the bit. For a session ([`crate::Session`]). `None`: what came stays.
    pub repair: Option<std::time::Duration>,
    /// How long a session waits for a server during the handshake
    /// ([`crate::session::Patience`]).
    pub patience: crate::session::Patience,
    /// How a session notices a link that died without a word ([`crate::session::Keepalive`]).
    /// `None`: it doesn't look, and waits for as long as the server says nothing.
    pub keepalive: Option<crate::session::Keepalive>,
    /// A session whose link broke is brought back on a new connection
    /// ([`crate::session::Reconnect`]), where it makes its own connections
    /// ([`crate::Session::connect`]). `None`: it ends.
    pub reconnect: Option<crate::session::Reconnect>,
    /// The encoding asked for before the others (one of [`crate::ENCODINGS`], or Open
    /// H.264 where there is `video`): servers take the first they have. `None`: our
    /// own order.
    pub encoding: Option<i32>,
    /// The pointer's shape comes to us, to draw here. Off: the server draws it into
    /// the picture.
    pub cursor: bool,
    /// Look, don't touch: no key, no pointer, no size or layout of ours and nothing of
    /// our clipboard is sent. What the server shows and copies still comes.
    pub view_only: bool,
    /// The clipboard is shared. Off: nothing of ours is sent, and the server's is
    /// dropped as it comes.
    pub clipboard: bool,
}

impl Default for Options {
    /// Shared, no connection without a sign-in, and the keyboard, the mouse and the
    /// clipboard ours to use.
    fn default() -> Self {
        Self { shared: true, allow_none: false, require: Require::Any, host: String::new(), roots: Vec::new(), jpeg: None, planes: false, guided: false, video: None, audio: None, compress: None, follow: None, repair: None, patience: crate::session::Patience::USUAL, keepalive: None, reconnect: None, encoding: None, cursor: true, view_only: false, clipboard: true }
    }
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
    /// VeNCrypt's type within, when that was the type.
    pub subtype: Option<u32>,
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

/// The whole handshake on a fresh stream, to ServerInit.
pub fn handshake<S: Read + Write>(wire: &mut Wire<Stream<S>>, opts: &Options, ask: &mut dyn Ask) -> Result<Handshake> {
    // 7.1.1: the server's version, ours back.
    let version = Version::answer(&wire.array("its protocol version")?)?;
    wire.send(version.bytes())?;

    // 7.1.2: 3.3's server decides the type; later ones list theirs and we choose.
    let chosen = if version == Version::V3_3 {
        match wire.u32("its security type")? {
            0 => return refused(wire),
            t => {
                let Ok(t) = u8::try_from(t) else { return protocol(format!("a security type of {t}")) };
                if security::choose(&[t], opts.allow_none, opts.require).is_none() {
                    return security::none_usable(&[t], opts.allow_none, opts.require);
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
        match security::choose(&offered, opts.allow_none, opts.require) {
            Some(t) => {
                wire.send(&[t])?;
                t
            }
            None => return security::none_usable(&offered, opts.allow_none, opts.require),
        }
    };
    let signed = security::run(wire, chosen, opts, ask)?;

    // 7.1.3: SecurityResult. After None it comes in 3.8 only.
    if chosen != security::NONE || version == Version::V3_8 {
        let failed = |reason: String| if chosen == security::NONE { Error::Refused(reason) } else { Error::SignIn(reason) };
        match wire.u32("whether the sign-in passed")? {
            0 => {}
            // 2: "too many attempts", the community specification's.
            r @ (1 | 2) => {
                let reason = match (version, r) {
                    (Version::V3_8, _) => text(wire, "the reason it refused")?,
                    (_, 2) => "too many attempts".into(),
                    _ => String::new(),
                };
                return Err(failed(if reason.is_empty() { "it gave no reason".into() } else { reason }));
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
    Ok(Handshake { version, security: chosen, subtype: signed.subtype, init: ServerInit { width, height, format, name } })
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
}
