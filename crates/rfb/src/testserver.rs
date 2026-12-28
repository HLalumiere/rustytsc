//! A strict RFB server, for tests: it follows RFC 6143 to the letter and stops at the
//! first thing the client sends that the text doesn't allow (a version it wasn't offered,
//! a security type that wasn't listed, a message it doesn't know, a request outside the
//! desktop), saying what. A test fails on that with [`Report::strict`].
//!
//! Where the RFC leaves a client free and this crate isn't, the server holds the client
//! to the crate's own rule and says so: padding is zero, the pixel format asked for is
//! true colour, an encoding is named once.
//!
//! It keeps a framebuffer and plays a script ([`Step`]): a full update for each request
//! that isn't incremental, the script's next [`Step::Update`] for each that is, never an
//! update nobody asked for, and pixels in the format the client set (in its own, which
//! isn't ours, if the client set none). What a client should show at the end is
//! [`Report::framebuffer`]; [`Canvas`] draws a client's GPU steps, to compare.
//!
//! Of the extensions (the community specification) it has what a test gives it: the
//! pseudo-rectangles a script names ([`Draw`]), screens ([`Server::screens`]) and an
//! Extended Clipboard ([`Server::clipboard`]). A message of an extension that the
//! server hasn't confirmed to this client is a violation like any other.
//!
//! **The misbehaving mode** ([`Fault`]): a well-formed session up to one malformed or
//! truncated message, which the client must refuse cleanly: an error, no panic, no wait,
//! no memory spent on a length the server made up.
use crate::clipboard::{self, Caps};
use crate::pixel::PixelFormat;
use crate::pseudo::Screen;
use crate::stream::Stream;
use remote::{GfxFrame, GfxOp};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

/// The encodings and pseudo-encodings written down (RFC 6143, 7.7 and 7.8, and the
/// community specification's list) that a client of ours may ever ask for. Anything else
/// in SetEncodings is a violation.
pub const DOCUMENTED: &[i32] = &[
    0, 1, 2, 5, 7, 16, 50, -223, -224, -239, -257, -258, -259, -260, -261, -308, -312, -313, -314, -316, 0x574d5664, -1063131698,
    // The JPEG quality levels.
    -23, -24, -25, -26, -27, -28, -29, -30, -31, -32,
    // The compression levels.
    -247, -248, -249, -250, -251, -252, -253, -254, -255, -256,
];

/// How the server answers a client it turns away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refuse {
    /// No security types, and why (RFC 6143, 7.1.2).
    AtTypes(String),
    /// A failed SecurityResult (7.1.3); the reason is sent in 3.8 only.
    AtResult(String),
}

/// One thing the server does, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// A FramebufferUpdate with these rectangles, sent once the client has asked for an
    /// incremental update.
    Update(Vec<Draw>),
    /// Bell.
    Bell,
    /// ServerCutText with these bytes (Latin-1).
    CutText(Vec<u8>),
    /// SetColourMapEntries with this many colours: allowed at any time, and nothing to a
    /// client that asked for true colour.
    ColourMap(u16),
    /// These bytes, as they are (a message of the Extended Clipboard, say).
    Sent(Vec<u8>),
    /// A ServerFence with these flags and bytes. One that asks for an answer is held
    /// against the client's: the same bytes, and of the flags those that have a meaning.
    Fence { flags: u32, payload: Vec<u8> },
    /// A message of QEMU's audio, once the client has asked for the sound: which it
    /// may after the server has said that it has sound ([`Draw::Audio`], or
    /// [`Server::sound`]). A client that never asks is waited for until it leaves.
    Sound(Sound),
    /// Nothing, until the client has switched continuous updates off.
    UntilOff,
    /// Nothing, until the client has sent this many SetEncodings.
    UntilEncodings(usize),
    /// Nothing, until the client has asked for the clipboard this many times.
    UntilClipboardRequests(usize),
    /// Nothing, until the client has sent this many messages of the pointer and of keys.
    UntilInput(usize),
    /// Nothing, for this long.
    Pause(Duration),
    /// Nothing, until the script's clock says this time. The clock starts at the first
    /// of these steps that is reached, at the time that step names: for what must keep
    /// time over many steps (a sound's blocks), where pauses would add up to more.
    At(Duration),
    /// A slow link from here on: every update goes out this many bytes at a time, with
    /// this pause before each piece but the first. `None`: at once again.
    Link(Option<(usize, Duration)>),
    /// Hang up.
    Close,
}

/// What a server with sound says ("QEMU Audio Server Message").
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sound {
    Begin,
    /// Samples, as QEMU sends them: the low byte first.
    Data(Vec<i16>),
    End,
}

impl Sound {
    /// The message's bytes.
    pub fn bytes(&self) -> Vec<u8> {
        match self {
            Sound::End => vec![255, 1, 0, 0],
            Sound::Begin => vec![255, 1, 0, 1],
            Sound::Data(samples) => {
                let mut m = vec![255, 1, 0, 2];
                m.extend_from_slice(&(samples.len() as u32 * 2).to_be_bytes());
                samples.iter().for_each(|s| m.extend_from_slice(&s.to_le_bytes()));
                m
            }
        }
    }
}

/// One rectangle of an update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Draw {
    /// New pixels (a pattern of `seed`), sent Raw.
    Raw { x: u16, y: u16, width: u16, height: u16, seed: u32 },
    /// A picture, sent in `encoding` (one the server has an encoder for: 0, 2, 5, 7, 16,
    /// -260).
    Encoded { x: u16, y: u16, width: u16, height: u16, picture: Picture, encoding: i32 },
    /// The pixels now at `from`, sent CopyRect.
    Copy { x: u16, y: u16, width: u16, height: u16, from: (u16, u16) },
    /// `body` as a rectangle of `encoding`, which should draw `shows` (B, G, R, row after
    /// row): for what the server has no encoder for, a JPEG picture.
    Sent { x: u16, y: u16, width: u16, height: u16, encoding: i32, body: Vec<u8>, shows: Vec<[u8; 3]> },
    /// The pointer's shape ("Cursor"): `bgra` as a client should report it, each pixel's
    /// alpha 255 or 0. It goes out as pixels and a mask.
    Cursor { hot: (u16, u16), width: u16, height: u16, bgra: Vec<u8> },
    /// The pointer's shape with alpha ("Cursor With Alpha"), in Raw: `rgba` is what goes
    /// out, its colours already multiplied.
    CursorAlpha { hot: (u16, u16), width: u16, height: u16, rgba: Vec<u8> },
    /// The desktop has a new size ("DesktopSize"), and a new picture, a pattern of `seed`.
    Size { width: u16, height: u16, seed: u32 },
    /// The desktop's size and screens ("ExtendedDesktopSize"), with who changed them
    /// (0 the server, 1 this client, 2 another) and how it went (0 for done). Unless it
    /// is this client's request that failed, the server's desktop becomes that.
    Layout { cause: u16, status: u16, width: u16, height: u16, screens: Vec<Screen>, seed: u32 },
    /// The server takes QEMU's extended key event.
    KeyCodes,
    /// The server has sound ("QEMU Audio").
    Audio,
    /// The server takes a second mask of mouse buttons ("ExtendedMouseButtons").
    MoreButtons,
    /// The server's mouse takes how far the pointer moved (`relative`), or where it is
    /// ("QEMU Pointer Motion Change").
    PointerMode { relative: bool },
    /// The keyboard's lights ("LED State"): a bit each for scroll, num and caps lock.
    Leds(u8),
    /// The update ends here ("LastRect"): one with this in it announces 65535 rectangles.
    Last,
}

/// What a rectangle is painted with: each kind suits other paths of an encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picture {
    /// Every pixel another colour.
    Noise(u32),
    /// One colour.
    Flat(u32),
    /// A few colours, in rectangles laid over each other.
    Blocks(u32),
}

/// The one thing a misbehaving server does wrong. Those of the handshake come at their
/// place in it; the others answer the client's first FramebufferUpdateRequest. The server
/// then waits for the client to hang up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// Twelve bytes that aren't a ProtocolVersion.
    NotRfb,
    /// RFB 3.2.
    OldVersion,
    /// Half a ProtocolVersion.
    TruncatedVersion,
    /// A refusal whose reason stops short of its length.
    TruncatedReason,
    /// A refusal whose reason claims 4 GiB.
    HugeReason,
    /// Half a VNC authentication challenge.
    TruncatedChallenge,
    /// VeNCrypt 0.1, which nobody does any more.
    VeNCryptOld,
    /// VeNCrypt 0.2 offered, then refused.
    VeNCryptRefused,
    /// A VeNCrypt list with nothing in it.
    VeNCryptNoTypes,
    /// The server can't start TLS, and says so.
    TlsRefused,
    /// The server says TLS starts, and sends something else.
    TlsGarbage,
    /// TLS without a certificate, with a Diffie-Hellman key of 1024 bits.
    TlsSmallKey,
    /// A TLS type that has no certificate, served with one.
    TlsCertificate,
    /// An RSA key of 512 bits.
    Ra2SmallKey,
    /// AES-EAX messages under another key than the exchange gave.
    Ra2WrongKey,
    /// A proof of the server's key that is a bit off.
    Ra2BadProof,
    /// A sign-in that is neither a name and a password nor a password.
    Ra2BadKind,
    /// A Diffie-Hellman prime of 256 bits.
    DhSmallPrime,
    /// A Diffie-Hellman half of 1: the secret is 1 too.
    DhTrap,
    /// A SecurityResult that is none of the values there are.
    BadResult,
    /// A desktop name that claims 2 GiB.
    HugeName,
    /// A ServerInit with 24 bits per pixel.
    BadPixelFormat,
    /// A ServerInit for a desktop of 65535×65535.
    HugeDesktop,
    /// A ServerInit for a desktop with no width.
    EmptyDesktop,
    /// A rectangle that passes the desktop's edge.
    RectOutside,
    /// A rectangle in an encoding the client didn't ask for.
    UnaskedEncoding,
    /// A message type there isn't.
    UnknownMessage,
    /// A Raw rectangle that stops in its pixels.
    TruncatedRaw,
    /// A CopyRect from past the desktop's edge.
    CopyFromOutside,
    /// An update that announces three rectangles and holds one.
    TruncatedUpdate,
    /// A clipboard text that claims 2 GiB and holds a kilobyte.
    HugeCutText,
    /// A colour map that stops short.
    TruncatedColourMap,
    /// A Tight rectangle of a kind there isn't.
    TightBadKind,
    /// A Tight rectangle as JPEG, which a client must ask for.
    TightUnaskedJpeg,
    /// A Tight rectangle whose pixel names a colour past its palette.
    TightPaletteIndex,
    /// A TightPNG rectangle through Tight's own filters and zlib.
    TightPngBasic,
    /// A TightPNG rectangle whose picture isn't PNG.
    TightPngGarbage,
    /// A ZRLE rectangle that claims 4 GiB of compressed bytes.
    ZrleHuge,
    /// A ZRLE rectangle whose bytes aren't zlib's.
    ZrleGarbage,
    /// A ZRLE rectangle of 4×4 pixels whose kilobyte inflates to a megabyte.
    ZrleBomb,
    /// A rectangle of a pseudo-encoding that is written down, and that we don't ask for.
    UnaskedPseudo,
    /// A rectangle of a pseudo-encoding that has none (the Extended Clipboard's).
    PseudoWithoutRectangle,
    /// A pointer motion change to a kind that is neither of the two.
    PointerKind,
    /// A fence with 65 bytes.
    FenceHuge,
    /// A pointer shape of 2000×2000 pixels.
    CursorHuge,
    /// A pointer shape that stops in its pixels.
    CursorTruncated,
    /// A pointer shape with alpha in ZRLE.
    CursorAlphaEncoded,
    /// A desktop that grows to 65535×65535.
    ResizeHuge,
    /// A desktop that shrinks to nothing.
    ResizeEmpty,
    /// A screen that passes its desktop's edge.
    ScreenOutside,
    /// Two screens with one number.
    ScreensTwice,
    /// Two screens announced, one sent.
    ScreensTruncated,
    /// A message of the Extended Clipboard from a server that never said it has one.
    ClipboardBeforeCaps,
    /// An extended clipboard message of one byte.
    ClipboardShort,
    /// A clipboard message that both asks and tells.
    ClipboardTwoActions,
    /// Clipboard data that isn't zlib's.
    ClipboardGarbage,
}

/// A message the client sent after ClientInit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    SetPixelFormat(PixelFormat),
    SetEncodings(Vec<i32>),
    UpdateRequest { incremental: bool, x: u16, y: u16, width: u16, height: u16 },
    Key { keysym: u32, down: bool },
    Pointer { buttons: u8, x: u16, y: u16 },
    /// A PointerEvent with a second mask: `buttons` without the marker, and `more`
    /// (bit 0 "back", bit 1 "forward").
    PointerMore { buttons: u8, more: u8, x: u16, y: u16 },
    CutText(Vec<u8>),
    SetDesktopSize { width: u16, height: u16, screens: Vec<Screen> },
    /// QEMU's extended key event.
    KeyCode { keysym: u32, keycode: u32, down: bool },
    /// QEMU's audio: the samples' format, as the text numbers it.
    AudioFormat { format: u8, channels: u8, rate: u32 },
    /// QEMU's audio: the sound is wanted (`enable`), or no longer.
    Audio { enable: bool },
    /// A message of the Extended Clipboard: its flags, and what follows them (data as
    /// it is once inflated).
    Clipboard { flags: u32, content: Vec<u8> },
    /// ClientFence.
    Fence { flags: u32, payload: Vec<u8> },
    /// EnableContinuousUpdates.
    ContinuousUpdates { enable: bool, x: u16, y: u16, width: u16, height: u16 },
}

/// What the server saw.
#[derive(Debug, Default)]
pub struct Report {
    /// The first thing the client did that the texts don't allow; the server stopped
    /// there.
    pub violation: Option<String>,
    /// The client's ProtocolVersion.
    pub version: Option<[u8; 12]>,
    /// The security type the client chose (3.7 and 3.8), or was given (3.3).
    pub chosen: Option<u8>,
    /// VeNCrypt's type within that the client chose.
    pub subtype: Option<u32>,
    /// Whether the client's answer to the sign-in was the right one (the types that have one).
    pub signed_in: Option<bool>,
    /// ClientInit's shared flag.
    pub shared: Option<bool>,
    /// Every message after ClientInit, in order.
    pub messages: Vec<Message>,
    /// The script was played to its end.
    pub played: bool,
    /// The desktop as a client should show it: BGRA, alpha 255, rows packed.
    pub framebuffer: Vec<u8>,
}

impl Report {
    /// The report of a client that broke no rule, or a panic with the rule it broke.
    #[track_caller]
    pub fn strict(self) -> Self {
        if let Some(v) = &self.violation {
            panic!("the strict server stopped: the client {v}");
        }
        self
    }

    /// The pixel format the client set last, and the encodings.
    pub fn format(&self) -> Option<PixelFormat> {
        self.messages.iter().rev().find_map(|m| if let Message::SetPixelFormat(f) = m { Some(*f) } else { None })
    }
    pub fn encodings(&self) -> Option<&[i32]> {
        self.messages.iter().rev().find_map(|m| if let Message::SetEncodings(e) = m { Some(&e[..]) } else { None })
    }
}

/// The server: what it announces, and what it does.
#[derive(Debug, Clone)]
pub struct Server {
    /// Its ProtocolVersion message.
    pub version: [u8; 12],
    /// The security types it offers (3.3: the first is the one it decides on).
    pub security: Vec<u8>,
    pub refuse: Option<Refuse>,
    /// The password of VNC authentication (type 2), which the server can do when it has one.
    pub password: Option<Vec<u8>>,
    /// VeNCrypt's types (type 19), which the server can do when it lists some: the X509
    /// ones with `identity`, Plain within with `user`.
    pub vencrypt: Vec<u32>,
    pub identity: Option<Identity>,
    /// The name and the password of VeNCrypt's Plain, of the RSA-AES types when
    /// `ra2_named`, and of Diffie-Hellman authentication.
    pub user: Option<(Vec<u8>, Vec<u8>)>,
    /// The key of the RSA-AES types (5 and 6), which the server can do when it has one.
    /// They ask for `user`'s name and password, or for `password` alone.
    pub rsa: Option<RsaKey>,
    pub ra2_named: bool,
    /// Diffie-Hellman authentication (type 30), with `user`.
    pub diffie_hellman: bool,
    pub width: u16,
    pub height: u16,
    pub name: Vec<u8>,
    /// Its own pixel format: what its pixels come in until the client sets one.
    pub format: PixelFormat,
    /// The desktop's first picture is a pattern of this.
    pub seed: u32,
    pub script: Vec<Step>,
    /// Sound, as QEMU has it: after each SetEncodings that names the pseudo-encoding
    /// (-259) the server says that it has sound, in an update of its own that nobody
    /// asked for. (A script can say so too, where it wants: [`Draw::Audio`].)
    pub sound: bool,
    pub fault: Option<Fault>,
    /// The desktop's screens, for a server with ExtendedDesktopSize: it reports them
    /// with every whole picture a client that asked for the extension gets, and takes
    /// SetDesktopSize from then on.
    pub screens: Option<Vec<Screen>>,
    /// How a SetDesktopSize goes: the status it is answered with (0: it is done).
    pub resize_status: u16,
    /// The answers to SetDesktopSize wait until the client has sent this many, and then
    /// go out in order; each after that at once.
    pub resize_after: usize,
    /// What the server's Extended Clipboard takes, for a server that has one: it says
    /// so after each SetEncodings that names the extension.
    pub clipboard: Option<Caps>,
    /// The server has fences: it sends one, which asks for an answer, after the first
    /// SetEncodings that names them, and answers the client's from then on.
    pub fence: bool,
    /// The server has continuous updates: it says so (EndOfContinuousUpdates) after the
    /// first SetEncodings that names them. Once the client has them on, the script's
    /// updates wait for no request.
    pub continuous: bool,
}

/// The fence a server with fences says so with: it asks for an answer, with a flag that
/// has a meaning and one that has none.
pub const FIRST_FENCE: (u32, &[u8]) = (crate::fence::REQUEST | crate::fence::BLOCK_BEFORE | 0x20, b"first");

impl Default for Server {
    /// RFB 3.8 with security type None, a 64×48 desktop in 16-bit big-endian 5-6-5 (so
    /// a client that reads pixels without setting its format shows the wrong picture).
    fn default() -> Self {
        Self {
            version: *b"RFB 003.008\n",
            security: vec![1],
            refuse: None,
            password: None,
            vencrypt: Vec::new(),
            identity: None,
            user: None,
            rsa: None,
            ra2_named: false,
            diffie_hellman: false,
            width: 64,
            height: 48,
            name: b"test desktop".to_vec(),
            format: PixelFormat {
                bits_per_pixel: 16,
                depth: 16,
                big_endian: true,
                true_colour: true,
                red_max: 31,
                green_max: 63,
                blue_max: 31,
                red_shift: 11,
                green_shift: 5,
                blue_shift: 0,
            },
            seed: 1,
            script: Vec::new(),
            sound: false,
            fault: None,
            screens: None,
            resize_status: 0,
            resize_after: 0,
            clipboard: None,
            fence: false,
            continuous: false,
        }
    }
}

/// A reason, with its length (RFC 6143, 7.1.2).
fn reason(text: &str) -> Vec<u8> {
    let mut m = (text.len() as u32).to_be_bytes().to_vec();
    m.extend_from_slice(text.as_bytes());
    m
}

/// A TLS server's certificate and key, made for the test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// The certificate, DER.
    pub certificate: Vec<u8>,
    /// Its key, DER (PKCS #8).
    pub key: Vec<u8>,
}

impl Identity {
    /// A certificate for `name` (as subject and as DNS name), signed by `issuer`, or by
    /// itself. `authority`: it may sign others.
    fn make(name: &str, issuer: Option<&Identity>, authority: bool) -> Self {
        use openssl::x509::extension::{BasicConstraints, SubjectAlternativeName};
        let group = openssl::ec::EcGroup::from_curve_name(openssl::nid::Nid::X9_62_PRIME256V1).expect("P-256");
        let key = openssl::pkey::PKey::from_ec_key(openssl::ec::EcKey::generate(&group).expect("a key")).expect("a key");
        let mut subject = openssl::x509::X509NameBuilder::new().expect("a name");
        subject.append_entry_by_text("CN", name).expect("a name");
        let subject = subject.build();
        let signer = issuer.map(|i| {
            let certificate = openssl::x509::X509::from_der(&i.certificate).expect("the issuer's certificate");
            (certificate, openssl::pkey::PKey::private_key_from_der(&i.key).expect("the issuer's key"))
        });
        let mut b = openssl::x509::X509::builder().expect("a certificate");
        b.set_version(2).expect("version 3");
        let mut serial = openssl::bn::BigNum::new().expect("a serial number");
        serial.rand(64, openssl::bn::MsbOption::MAYBE_ZERO, false).expect("a serial number");
        b.set_serial_number(&serial.to_asn1_integer().expect("a serial number")).expect("a serial number");
        b.set_subject_name(&subject).expect("the subject");
        b.set_issuer_name(signer.as_ref().map_or(&subject, |s| s.0.subject_name())).expect("the issuer");
        b.set_not_before(&openssl::asn1::Asn1Time::days_from_now(0).expect("today")).expect("today");
        b.set_not_after(&openssl::asn1::Asn1Time::days_from_now(2).expect("in two days")).expect("in two days");
        b.set_pubkey(&key).expect("the key");
        if authority {
            b.append_extension(BasicConstraints::new().critical().ca().build().expect("an authority")).expect("an authority");
        } else {
            let names = SubjectAlternativeName::new().dns(name).build(&b.x509v3_context(None, None)).expect("the DNS name");
            b.append_extension(names).expect("the DNS name");
        }
        b.sign(signer.as_ref().map_or(&key, |s| &s.1), openssl::hash::MessageDigest::sha256()).expect("the signature");
        Self { certificate: b.build().to_der().expect("DER"), key: key.private_key_to_pkcs8().expect("DER") }
    }

    /// A certificate for `name` that only its own key vouches for.
    pub fn self_signed(name: &str) -> Self {
        Self::make(name, None, false)
    }

    /// A certificate for `name`, and the authority that signed it (whose certificate a
    /// client lists among its roots to trust the first).
    pub fn with_authority(name: &str) -> (Self, Self) {
        let authority = Self::make("the test's certificate authority", None, true);
        (Self::make(name, Some(&authority), false), authority)
    }

    pub(crate) fn acceptor(&self) -> openssl::ssl::SslAcceptor {
        use openssl::ssl::{SslAcceptor, SslMethod};
        let mut b = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls_server()).expect("a TLS server");
        b.set_private_key(&openssl::pkey::PKey::private_key_from_der(&self.key).expect("the key")).expect("the key");
        b.set_certificate(&openssl::x509::X509::from_der(&self.certificate).expect("the certificate")).expect("the certificate");
        b.build()
    }
}

/// A TLS server with no certificate: the anonymous key exchanges alone (TLS 1.2). With
/// `small`, Diffie-Hellman only, over a group of 1024 bits.
fn anonymous_acceptor(small: bool) -> openssl::ssl::SslAcceptor {
    use openssl::ssl::{SslAcceptor, SslMethod, SslVersion};
    let mut b = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls_server()).expect("a TLS server");
    b.set_max_proto_version(Some(SslVersion::TLS1_2)).expect("TLS 1.2");
    b.set_cipher_list(if small { "ADH+AES:@SECLEVEL=0" } else { crate::stream::ANONYMOUS }).expect("the anonymous suites");
    let group = if small { openssl::dh::Dh::get_1024_160() } else { openssl::dh::Dh::get_2048_256() }.expect("a group");
    b.set_tmp_dh(&group).expect("the group");
    if small {
        // OpenSSL 4 takes a group that both sides name (RFC 7919) before this one, and none
        // of those is small. The server names none: it then sends no key, and says so.
        b.set_groups_list("P-256").expect("the groups");
    }
    b.build()
}

/// An RSA key, made for the test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RsaKey {
    /// The private key, DER.
    pub der: Vec<u8>,
}

impl RsaKey {
    pub fn new(bits: u32) -> Self {
        Self { der: openssl::rsa::Rsa::generate(bits).expect("an RSA key").private_key_to_der().expect("DER") }
    }

    /// Its public half as the RSA-AES types send it: what a client shows the fingerprint of.
    pub fn message(&self) -> Vec<u8> {
        let key = openssl::rsa::Rsa::private_key_from_der(&self.der).expect("the key");
        let size = key.size() as i32;
        crate::security::ra2::key_message(
            key.n().num_bits() as u32,
            &key.n().to_vec_padded(size).expect("the modulus"),
            &key.e().to_vec_padded(size).expect("the exponent"),
        )
    }
}

/// Why the server stopped serving.
enum Stop {
    /// The client broke a rule.
    Violation(String),
    /// The client hung up between two messages, or the server is done.
    End,
}

type Served<T> = Result<T, Stop>;

fn violation<T>(text: impl Into<String>) -> Served<T> {
    Err(Stop::Violation(text.into()))
}

/// The stream, read a whole field at a time.
struct Io<S> {
    stream: Stream<S>,
}

impl<S: Read + Write> Io<S> {
    /// `buf.len()` bytes. The stream's end before the first is the client hanging up
    /// (allowed where `start` says a message starts); after it, half a message.
    fn need(&mut self, buf: &mut [u8], start: bool, what: &str) -> Served<()> {
        let mut got = 0;
        while got < buf.len() {
            match self.stream.read(&mut buf[got..]) {
                Ok(0) if got == 0 && start => return Err(Stop::End),
                Ok(0) => return violation(format!("hung up in the middle of {what}")),
                Ok(n) => got += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if e.kind() == ErrorKind::InvalidData => return violation(format!("sent {e}")),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return violation(format!("neither sent {what} nor hung up"));
                }
                Err(_) => return Err(Stop::End),
            }
        }
        Ok(())
    }
    fn array<const N: usize>(&mut self, start: bool, what: &str) -> Served<[u8; N]> {
        let mut b = [0; N];
        self.need(&mut b, start, what)?;
        Ok(b)
    }
    /// A client that hung up doesn't read: the end, not an error.
    fn send(&mut self, bytes: &[u8]) -> Served<()> {
        self.stream.write_all(bytes).and_then(|()| self.stream.flush()).map_err(|_| Stop::End)
    }
    /// An update, over the link as it is ([`Step::Link`]).
    fn update(&mut self, bytes: &[u8], link: Option<(usize, Duration)>) -> Served<()> {
        let Some((piece, pause)) = link else { return self.send(bytes) };
        for (i, piece) in bytes.chunks(piece.max(1)).enumerate() {
            if i > 0 {
                std::thread::sleep(pause);
            }
            self.send(piece)?;
        }
        Ok(())
    }
    /// Wait for the client to hang up, reading what it still sends.
    fn drain<T>(&mut self) -> Served<T> {
        let mut sink = [0u8; 4096];
        while matches!(self.stream.read(&mut sink), Ok(n) if n > 0) {}
        Err(Stop::End)
    }
}

/// The server's desktop.
struct Framebuffer {
    width: usize,
    height: usize,
    bgra: Vec<u8>,
}

/// The pattern's colour (B, G, R) at a place: every pixel differs from its neighbours,
/// so a rectangle a pixel off, or rows swapped, shows.
fn colour(seed: u32, x: usize, y: usize) -> [u8; 3] {
    let v = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA6B) ^ seed.wrapping_mul(0xC2B2_AE35);
    let v = (v ^ (v >> 15)).wrapping_mul(0x27D4_EB2F);
    let v = v ^ (v >> 13);
    [v as u8, (v >> 8) as u8, (v >> 16) as u8]
}

impl Framebuffer {
    fn new(width: u16, height: u16, seed: u32) -> Self {
        let mut f = Self { width: width.into(), height: height.into(), bgra: vec![0xff; usize::from(width) * usize::from(height) * 4] };
        f.paint(0, 0, f.width, f.height, seed);
        f
    }
    fn paint(&mut self, x: usize, y: usize, w: usize, h: usize, seed: u32) {
        assert!(x + w <= self.width && y + h <= self.height, "the script draws outside the desktop");
        for row in y..y + h {
            for col in x..x + w {
                let at = (row * self.width + col) * 4;
                self.bgra[at..at + 3].copy_from_slice(&colour(seed, col, row));
            }
        }
    }
    fn copy(&mut self, from: (usize, usize), to: (usize, usize), w: usize, h: usize) {
        assert!(from.0 + w <= self.width && from.1 + h <= self.height, "the script copies from outside the desktop");
        assert!(to.0 + w <= self.width && to.1 + h <= self.height, "the script copies to outside the desktop");
        let before = self.bgra.clone();
        for row in 0..h {
            let src = ((from.1 + row) * self.width + from.0) * 4;
            let dst = ((to.1 + row) * self.width + to.0) * 4;
            self.bgra[dst..dst + w * 4].copy_from_slice(&before[src..src + w * 4]);
        }
    }
    /// Set a rectangle's colours (B, G, R, row after row).
    fn set(&mut self, x: usize, y: usize, w: usize, h: usize, colours: &[[u8; 3]]) {
        assert!(x + w <= self.width && y + h <= self.height, "the script draws outside the desktop");
        assert_eq!(colours.len(), w * h, "the script's colours aren't its rectangle's");
        for (i, c) in colours.iter().enumerate() {
            let at = ((y + i / w) * self.width + x + i % w) * 4;
            self.bgra[at..at + 3].copy_from_slice(c);
        }
    }

    /// Paint a rectangle with a picture.
    fn picture(&mut self, x: usize, y: usize, w: usize, h: usize, picture: Picture) {
        assert!(x + w <= self.width && y + h <= self.height, "the script draws outside the desktop");
        let mut fill = |x: usize, y: usize, w: usize, h: usize, c: [u8; 3]| {
            for row in y..y + h {
                for col in x..x + w {
                    let at = (row * self.width + col) * 4;
                    self.bgra[at..at + 3].copy_from_slice(&c);
                }
            }
        };
        match picture {
            Picture::Noise(seed) => self.paint(x, y, w, h, seed),
            Picture::Flat(seed) => fill(x, y, w, h, colour(seed, 0, 0)),
            Picture::Blocks(seed) => {
                // Four colours; a random number generator small enough to read.
                let palette: [[u8; 3]; 4] = std::array::from_fn(|i| colour(seed, i, 99));
                let mut state = seed | 1;
                let mut next = |below: usize| {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    state as usize % below.max(1)
                };
                fill(x, y, w, h, palette[0]);
                for _ in 0..(w * h / 40).clamp(1, 60) {
                    let (bw, bh) = (1 + next(w.min(24)), 1 + next(h.min(12)));
                    let (bx, by) = (next(w - bw.min(w) + 1), next(h - bh.min(h) + 1));
                    fill(x + bx, y + by, bw.min(w), bh.min(h), palette[next(4)]);
                }
            }
        }
    }

    /// A rectangle's colours (B, G, R), rows packed.
    fn colours(&self, x: usize, y: usize, w: usize, h: usize) -> Vec<[u8; 3]> {
        let mut out = Vec::with_capacity(w * h);
        for row in y..y + h {
            for col in x..x + w {
                let at = (row * self.width + col) * 4;
                out.push([self.bgra[at], self.bgra[at + 1], self.bgra[at + 2]]);
            }
        }
        out
    }

    /// The rectangle's pixels as the wire has them in `format` (RFC 6143, 7.4).
    fn pixels(&self, x: usize, y: usize, w: usize, h: usize, format: &PixelFormat) -> Vec<u8> {
        let mut out = Vec::with_capacity(w * h * usize::from(format.bits_per_pixel / 8));
        self.colours(x, y, w, h).into_iter().for_each(|c| wire_pixel(c, format, &mut out));
        out
    }
}

/// One colour (B, G, R) as the wire has it in `format` (RFC 6143, 7.4).
fn wire_pixel([b, g, r]: [u8; 3], format: &PixelFormat, out: &mut Vec<u8>) {
    let scale = |c: u8, max: u16| u32::from(c) * u32::from(max) / 255;
    let mut v = scale(r, format.red_max) << format.red_shift | scale(g, format.green_max) << format.green_shift | scale(b, format.blue_max) << format.blue_shift;
    if format.bits_per_pixel == 32 && format.depth <= 24 {
        // The bits no colour uses mean nothing: a client mustn't read them.
        let used = u32::from(format.red_max) << format.red_shift | u32::from(format.green_max) << format.green_shift | u32::from(format.blue_max) << format.blue_shift;
        v |= 0x5a5a_5a5a & !used;
    }
    match (format.bits_per_pixel, format.big_endian) {
        (8, _) => out.push(v as u8),
        (16, true) => out.extend_from_slice(&(v as u16).to_be_bytes()),
        (16, false) => out.extend_from_slice(&(v as u16).to_le_bytes()),
        (_, true) => out.extend_from_slice(&v.to_be_bytes()),
        (_, false) => out.extend_from_slice(&v.to_le_bytes()),
    }
}

/// One colour as a CPIXEL (RFC 6143, 7.7.5): the pixel without its byte that holds no
/// colour, where it has one at either end of its 32 bits; else the pixel.
fn cpixel(c: [u8; 3], format: &PixelFormat, out: &mut Vec<u8>) {
    let at = out.len();
    wire_pixel(c, format, out);
    if format.bits_per_pixel != 32 || format.depth > 24 {
        return;
    }
    let used = u32::from(format.red_max) << format.red_shift | u32::from(format.green_max) << format.green_shift | u32::from(format.blue_max) << format.blue_shift;
    // The value's highest byte is the wire's first in big-endian, its last in little.
    let (high, low) = if format.big_endian { (at, at + 3) } else { (at + 3, at) };
    if used >> 24 == 0 {
        out.remove(high);
    } else if used & 0xff == 0 {
        out.remove(low);
    }
}

/// Tight (the community specification): one colour as a fill; up to 256 as a palette (a
/// bit a pixel for two); more as they are or, turn about, through the gradient filter.
/// Each rectangle takes the next of the four zlib streams, and every fifth begins its
/// stream anew. `sent` counts the Tight rectangles so far.
fn encode_tight(colours: &[[u8; 3]], w: usize, format: &PixelFormat, streams: &mut [flate2::Compress; 4], sent: usize) -> Vec<u8> {
    // A TPIXEL: red, green, blue where the format is 32 bits with 8 for each; else the pixel.
    let plain = format.bits_per_pixel == 32 && format.depth == 24 && (format.red_max, format.green_max, format.blue_max) == (255, 255, 255);
    let tpixel = |c: [u8; 3], out: &mut Vec<u8>| if plain { out.extend_from_slice(&[c[2], c[1], c[0]]) } else { wire_pixel(c, format, out) };
    let mut palette: Vec<[u8; 3]> = Vec::new();
    for c in colours {
        if palette.len() <= 256 && !palette.contains(c) {
            palette.push(*c);
        }
    }
    let stream = sent % 4;
    let mut control = (stream as u8) << 4;
    if sent.is_multiple_of(5) {
        control |= 1 << stream;
        streams[stream] = flate2::Compress::new(flate2::Compression::default(), true);
    }
    let (mut m, mut data) = (Vec::new(), Vec::new());
    match palette.len() {
        // Nothing to draw: a copy of no pixels.
        0 => m.push(control),
        1 => {
            m.push(0x80 | control & 0x0f);
            tpixel(palette[0], &mut m);
            return m;
        }
        n @ 2..=256 => {
            m.extend_from_slice(&[control | 0x40, 1, (n - 1) as u8]);
            palette.iter().for_each(|c| tpixel(*c, &mut m));
            let index = |c: &[u8; 3]| palette.iter().position(|p| p == c).expect("a colour of the palette") as u8;
            for row in colours.chunks(w) {
                if n == 2 {
                    let mut packed = vec![0u8; w.div_ceil(8)];
                    row.iter().enumerate().for_each(|(i, c)| packed[i / 8] |= index(c) << (7 - i % 8));
                    data.extend(packed);
                } else {
                    data.extend(row.iter().map(index));
                }
            }
        }
        // The gradient filter is defined for red, green and blue of 8 bits alone.
        _ if plain && sent.is_multiple_of(2) => {
            m.extend_from_slice(&[control | 0x40, 2]);
            let at = |x: usize, y: usize, dx: usize, dy: usize, ch: usize| if x >= dx && y >= dy { i32::from(colours[(y - dy) * w + x - dx][2 - ch]) } else { 0 };
            for (i, c) in colours.iter().enumerate() {
                let (x, y) = (i % w, i / w);
                for ch in 0..3 {
                    let predicted = (at(x, y, 1, 0, ch) + at(x, y, 0, 1, ch) - at(x, y, 1, 1, ch)).clamp(0, 255);
                    data.push(c[2 - ch].wrapping_sub(predicted as u8));
                }
            }
        }
        _ => {
            m.push(control);
            colours.iter().for_each(|c| tpixel(*c, &mut data));
        }
    }
    if data.len() < 12 {
        m.extend(data);
        return m;
    }
    let mut compressed = Vec::with_capacity(data.len() + data.len() / 100 + 64);
    streams[stream].compress_vec(&data, &mut compressed, flate2::FlushCompress::Sync).expect("zlib");
    m.extend(compact(compressed.len()));
    m.extend(compressed);
    m
}

/// A length as Tight writes it: in one to three bytes, the lowest seven bits first.
pub fn compact(n: usize) -> Vec<u8> {
    assert!(n < 1 << 22, "Tight has no length that long");
    match n {
        0..=0x7f => vec![n as u8],
        0x80..=0x3fff => vec![n as u8 | 0x80, (n >> 7) as u8],
        _ => vec![n as u8 | 0x80, (n >> 7) as u8 | 0x80, (n >> 14) as u8],
    }
}

/// TightPNG (the community specification): one colour as a fill, anything else as a PNG
/// picture: of red, green and blue or, turn about where 256 colours are enough, of a
/// palette. `sent` counts the rectangles so far.
fn encode_tight_png(colours: &[[u8; 3]], w: usize, format: &PixelFormat, sent: usize) -> Vec<u8> {
    let plain = format.bits_per_pixel == 32 && format.depth == 24 && (format.red_max, format.green_max, format.blue_max) == (255, 255, 255);
    let mut palette: Vec<[u8; 3]> = Vec::new();
    for c in colours {
        if palette.len() <= 256 && !palette.contains(c) {
            palette.push(*c);
        }
    }
    // (A rectangle of no pixels has no picture: a fill of nothing.)
    if palette.len() <= 1 {
        let colour = palette.first().copied().unwrap_or_default();
        let mut m = vec![0x80];
        if plain {
            m.extend_from_slice(&[colour[2], colour[1], colour[0]]);
        } else {
            wire_pixel(colour, format, &mut m);
        }
        return m;
    }
    let mut picture = Vec::new();
    {
        let mut e = png::Encoder::new(&mut picture, w as u32, (colours.len() / w) as u32);
        e.set_depth(png::BitDepth::Eight);
        let data: Vec<u8> = if palette.len() <= 256 && sent.is_multiple_of(2) {
            e.set_color(png::ColorType::Indexed);
            e.set_palette(palette.iter().flat_map(|c| [c[2], c[1], c[0]]).collect::<Vec<u8>>());
            colours.iter().map(|c| palette.iter().position(|p| p == c).expect("a colour of the palette") as u8).collect()
        } else {
            e.set_color(png::ColorType::Rgb);
            colours.iter().flat_map(|c| [c[2], c[1], c[0]]).collect()
        };
        let mut writer = e.write_header().expect("png");
        writer.write_image_data(&data).expect("png");
        writer.finish().expect("png");
    }
    [&[0xa0][..], &compact(picture.len()), &picture].concat()
}

/// ZRLE (RFC 6143, 7.7.6): each tile of 64×64 as one colour, a palette (packed, or in
/// runs, turn about) or, past 16 colours, raw or runs of colours (turn about); the lot
/// through the connection's zlib stream, flushed.
fn encode_zrle(fb: &Framebuffer, x: usize, y: usize, w: usize, h: usize, format: &PixelFormat, z: &mut flate2::Compress) -> Vec<u8> {
    let mut data = Vec::new();
    let run = |length: usize, out: &mut Vec<u8>| {
        out.extend(std::iter::repeat_n(255, (length - 1) / 255));
        out.push(((length - 1) % 255) as u8);
    };
    let mut turn = false;
    for ty in (0..h).step_by(64) {
        for tx in (0..w).step_by(64) {
            let (tw, th) = ((w - tx).min(64), (h - ty).min(64));
            let colours = fb.colours(x + tx, y + ty, tw, th);
            let mut palette: Vec<[u8; 3]> = Vec::new();
            for c in &colours {
                if palette.len() <= 16 && !palette.contains(c) {
                    palette.push(*c);
                }
            }
            turn = !turn;
            // Runs in reading order, row after row.
            let mut runs: Vec<([u8; 3], usize)> = Vec::new();
            for c in &colours {
                match runs.last_mut() {
                    Some((last, n)) if last == c => *n += 1,
                    _ => runs.push((*c, 1)),
                }
            }
            let index = |c: &[u8; 3]| palette.iter().position(|p| p == c).expect("a colour of the palette") as u8;
            match palette.len() {
                1 => {
                    data.push(1);
                    cpixel(palette[0], format, &mut data);
                }
                n @ 2..=16 if turn => {
                    data.push(n as u8);
                    palette.iter().for_each(|c| cpixel(*c, format, &mut data));
                    let bits = if n == 2 { 1 } else if n <= 4 { 2 } else { 4 };
                    for row in colours.chunks(tw) {
                        let mut packed = vec![0u8; (tw * bits).div_ceil(8)];
                        for (i, c) in row.iter().enumerate() {
                            packed[i * bits / 8] |= index(c) << (8 - bits - i * bits % 8);
                        }
                        data.extend(packed);
                    }
                }
                n @ 2..=16 => {
                    data.push(128 + n as u8);
                    palette.iter().for_each(|c| cpixel(*c, format, &mut data));
                    for (c, length) in runs {
                        if length == 1 {
                            data.push(index(&c));
                        } else {
                            data.push(index(&c) | 128);
                            run(length, &mut data);
                        }
                    }
                }
                _ if turn => {
                    data.push(0);
                    colours.iter().for_each(|c| cpixel(*c, format, &mut data));
                }
                _ => {
                    data.push(128);
                    for (c, length) in runs {
                        cpixel(c, format, &mut data);
                        run(length, &mut data);
                    }
                }
            }
        }
    }
    let mut compressed = Vec::with_capacity(data.len() + data.len() / 100 + 64);
    z.compress_vec(&data, &mut compressed, flate2::FlushCompress::Sync).expect("zlib");
    [&(compressed.len() as u32).to_be_bytes()[..], &compressed].concat()
}

/// The colour most of `colours` have (the first of them, among equals).
fn commonest(colours: &[[u8; 3]]) -> [u8; 3] {
    let mut counts: Vec<([u8; 3], usize)> = Vec::new();
    for c in colours {
        match counts.iter_mut().find(|(k, _)| k == c) {
            Some((_, n)) => *n += 1,
            None => counts.push((*c, 1)),
        }
    }
    counts.iter().rev().max_by_key(|(_, n)| *n).map_or([0; 3], |(c, _)| *c)
}

/// The runs of each row that aren't `background`: (x, y, length, colour).
fn runs(colours: &[[u8; 3]], w: usize, background: [u8; 3]) -> Vec<(usize, usize, usize, [u8; 3])> {
    let mut out = Vec::new();
    for (y, row) in colours.chunks(w.max(1)).enumerate() {
        let mut x = 0;
        while x < row.len() {
            let end = x + row[x..].iter().take_while(|c| **c == row[x]).count();
            if row[x] != background {
                out.push((x, y, end - x, row[x]));
            }
            x = end;
        }
    }
    out
}

/// RRE (RFC 6143, 7.7.3): the commonest colour, and the runs that aren't it.
fn encode_rre(colours: &[[u8; 3]], w: usize, format: &PixelFormat) -> Vec<u8> {
    let background = commonest(colours);
    let runs = runs(colours, w, background);
    let mut m = (runs.len() as u32).to_be_bytes().to_vec();
    wire_pixel(background, format, &mut m);
    for (x, y, length, c) in runs {
        wire_pixel(c, format, &mut m);
        for v in [x, y, length, 1] {
            m.extend_from_slice(&(v as u16).to_be_bytes());
        }
    }
    m
}

/// Hextile (RFC 6143, 7.7.4): each tile as one colour, two, several or raw, whichever
/// it is, naming a colour only when it changed (and anew after a raw tile, as servers do).
fn encode_hextile(fb: &Framebuffer, x: usize, y: usize, w: usize, h: usize, format: &PixelFormat) -> Vec<u8> {
    let mut m = Vec::new();
    let (mut last_bg, mut last_fg) = (None, None);
    for ty in (0..h).step_by(16) {
        for tx in (0..w).step_by(16) {
            let (tw, th) = ((w - tx).min(16), (h - ty).min(16));
            let colours = fb.colours(x + tx, y + ty, tw, th);
            let background = commonest(&colours);
            let runs = runs(&colours, tw, background);
            let mut others: Vec<[u8; 3]> = runs.iter().map(|r| r.3).collect();
            others.dedup();
            others.sort();
            others.dedup();
            if runs.len() > 255 || (others.len() > 1 && 2 + runs.len() * 6 >= tw * th * 4) {
                m.push(1);
                m.extend(fb.pixels(x + tx, y + ty, tw, th, format));
                (last_bg, last_fg) = (None, None);
                continue;
            }
            let at = m.len();
            m.push(0);
            if last_bg != Some(background) {
                m[at] |= 2;
                wire_pixel(background, format, &mut m);
                last_bg = Some(background);
            }
            if runs.is_empty() {
                continue;
            }
            if let [foreground] = others[..] {
                if last_fg != Some(foreground) {
                    m[at] |= 4;
                    wire_pixel(foreground, format, &mut m);
                    last_fg = Some(foreground);
                }
            }
            m[at] |= 8 | if others.len() > 1 { 16 } else { 0 };
            m.push(runs.len() as u8);
            for (rx, ry, length, c) in runs {
                if others.len() > 1 {
                    wire_pixel(c, format, &mut m);
                }
                m.extend_from_slice(&[(rx << 4 | ry) as u8, ((length - 1) << 4) as u8]);
            }
        }
    }
    m
}

/// A rectangle's header (RFC 6143, 7.6.1).
fn rect(x: usize, y: usize, w: usize, h: usize, encoding: i32) -> Vec<u8> {
    let mut m = Vec::with_capacity(12);
    for v in [x, y, w, h] {
        m.extend_from_slice(&(v as u16).to_be_bytes());
    }
    m.extend_from_slice(&encoding.to_be_bytes());
    m
}

/// The session's state after the handshake.
struct Session {
    fb: Framebuffer,
    /// The format the client's pixels go out in.
    format: PixelFormat,
    encodings: Vec<i32>,
    /// An incremental FramebufferUpdateRequest not answered yet.
    asked: bool,
    /// [`Step::Link`].
    link: Option<(usize, Duration)>,
    /// ZRLE's zlib stream.
    zrle: flate2::Compress,
    /// Tight's four, and how many Tight rectangles went out.
    tight: [flate2::Compress; 4],
    tight_sent: usize,
    /// The desktop's screens, for a server that has them.
    screens: Option<Vec<Screen>>,
    /// The sizes the client asked for that aren't answered yet ([`Server::resize_after`]).
    sizes: Vec<(u16, u16, Vec<Screen>)>,
    /// What this client was told: the screens, that keys go by scancode, and what the
    /// clipboard takes.
    told_screens: bool,
    told_key_codes: bool,
    told_more_buttons: bool,
    /// The client was told the server has sound; the format it named for the
    /// samples; and whether it has the sound on.
    told_audio: bool,
    /// When the script's clock ([`Step::At`]) said zero.
    clock: Option<Instant>,
    sound_format: Option<(u8, u8, u32)>,
    listening: bool,
    /// The mouse takes motion, as the client was told.
    relative: bool,
    /// An update went out.
    updated: bool,
    told_clipboard: Option<Caps>,
    told_fence: bool,
    told_continuous: bool,
    /// The client has continuous updates on.
    continuous: bool,
    /// The server's fences that wait for their answers, oldest first.
    fences: std::collections::VecDeque<(u32, Vec<u8>)>,
}

/// ServerFence, as its bytes.
fn server_fence(flags: u32, payload: &[u8]) -> Vec<u8> {
    crate::client::fence(flags, payload)
}

/// What follows an ExtendedDesktopSize rectangle's header: the screens.
fn screens_body(screens: &[Screen]) -> Vec<u8> {
    let mut m = vec![screens.len() as u8, 0, 0, 0];
    screens.iter().for_each(|s| m.extend_from_slice(&s.bytes()));
    m
}

impl Server {
    /// A connected pair of streams, each giving up after ten seconds of silence, so a
    /// test that would hang fails instead.
    pub fn pair() -> (UnixStream, UnixStream) {
        let (a, b) = UnixStream::pair().expect("a socket pair");
        for s in [&a, &b] {
            s.set_read_timeout(Some(Duration::from_secs(10))).expect("a read timeout");
            s.set_write_timeout(Some(Duration::from_secs(10))).expect("a write timeout");
        }
        (a, b)
    }

    /// Serve one client on a thread of its own: the client's end, and the report once
    /// the client has hung up.
    pub fn spawn(self) -> (UnixStream, std::thread::JoinHandle<Report>) {
        let (ours, theirs) = Self::pair();
        (theirs, std::thread::spawn(move || self.run(ours)))
    }

    /// Serve one client on `stream`, until it hangs up, breaks a rule or the script
    /// says [`Step::Close`].
    pub fn run<S: Read + Write>(self, stream: S) -> Report {
        let mut report = Report::default();
        let mut session = Session {
            fb: Framebuffer::new(self.width, self.height, self.seed),
            format: self.format,
            encodings: Vec::new(),
            asked: false,
            link: None,
            zrle: flate2::Compress::new(flate2::Compression::default(), true),
            tight: [(); 4].map(|()| flate2::Compress::new(flate2::Compression::default(), true)),
            tight_sent: 0,
            screens: self.screens.clone(),
            sizes: Vec::new(),
            told_screens: false,
            told_key_codes: false,
            told_more_buttons: false,
            told_audio: false,
            clock: None,
            sound_format: None,
            listening: false,
            relative: false,
            updated: false,
            told_clipboard: None,
            told_fence: false,
            told_continuous: false,
            continuous: false,
            fences: Default::default(),
        };
        let mut io = Io { stream: Stream::Plain(stream) };
        if let Err(Stop::Violation(v)) = self.serve(&mut io, &mut report, &mut session) {
            report.violation = Some(v);
        }
        report.framebuffer = session.fb.bgra;
        report
    }

    fn serve<S: Read + Write>(&self, io: &mut Io<S>, report: &mut Report, s: &mut Session) -> Served<()> {
        let minor = self.versions(io, report)?;
        self.security(io, report, minor)?;

        // 7.3.1 and 7.3.2: ClientInit, ServerInit.
        let [shared] = io.array(true, "ClientInit")?;
        report.shared = Some(shared != 0);
        let mut init = Vec::new();
        let (width, height) = match self.fault {
            Some(Fault::HugeDesktop) => (65535, 65535),
            Some(Fault::EmptyDesktop) => (0, self.height),
            _ => (self.width, self.height),
        };
        init.extend_from_slice(&width.to_be_bytes());
        init.extend_from_slice(&height.to_be_bytes());
        let mut format = self.format.bytes();
        if self.fault == Some(Fault::BadPixelFormat) {
            format[0] = 24;
        }
        init.extend_from_slice(&format);
        if self.fault == Some(Fault::HugeName) {
            init.extend_from_slice(&0x7fff_ffffu32.to_be_bytes());
            init.extend_from_slice(b"a name that never ends");
        } else {
            init.extend_from_slice(&(self.name.len() as u32).to_be_bytes());
            init.extend_from_slice(&self.name);
        }
        io.send(&init)?;
        if matches!(self.fault, Some(Fault::HugeDesktop | Fault::EmptyDesktop | Fault::BadPixelFormat | Fault::HugeName)) {
            return io.drain();
        }

        // 7.5 and 7.6: the script, each update waiting for its request.
        for step in &self.script {
            match step {
                Step::Update(draws) => {
                    // (With continuous updates on, it waits for no request.)
                    while !s.asked && !s.continuous {
                        self.message(io, report, s)?;
                    }
                    s.asked = false;
                    s.updated = true;
                    let mut m = vec![0, 0];
                    let count = if draws.contains(&Draw::Last) { u16::MAX } else { draws.len() as u16 };
                    m.extend_from_slice(&count.to_be_bytes());
                    for d in draws {
                        let pseudo = match d {
                            Draw::Cursor { .. } => Some(-239),
                            Draw::CursorAlpha { .. } => Some(-314),
                            Draw::Size { .. } => Some(-223),
                            Draw::Layout { .. } => Some(-308),
                            Draw::KeyCodes => Some(-258),
                            Draw::Audio => Some(-259),
                            Draw::MoreButtons => Some(-316),
                            Draw::PointerMode { .. } => Some(-257),
                            Draw::Leds(_) => Some(-261),
                            Draw::Last => Some(-224),
                            _ => None,
                        };
                        if let Some(e) = pseudo.filter(|e| !s.encodings.contains(e)) {
                            return violation(format!("never asked for pseudo-encoding {e}, which the script sends"));
                        }
                        match d.clone() {
                            Draw::Cursor { hot, width, height, bgra } => {
                                let (w, h) = (usize::from(width), usize::from(height));
                                m.extend(rect(hot.0.into(), hot.1.into(), w, h, -239));
                                bgra.as_chunks::<4>().0.iter().for_each(|p| wire_pixel([p[0], p[1], p[2]], &s.format, &mut m));
                                for row in bgra.chunks_exact((w * 4).max(1)).take(h) {
                                    let mut bits = vec![0u8; w.div_ceil(8)];
                                    row.as_chunks::<4>().0.iter().enumerate().filter(|(_, p)| p[3] != 0).for_each(|(x, _)| bits[x / 8] |= 0x80 >> (x % 8));
                                    m.extend(bits);
                                }
                            }
                            Draw::CursorAlpha { hot, width, height, rgba } => {
                                m.extend(rect(hot.0.into(), hot.1.into(), width.into(), height.into(), -314));
                                m.extend_from_slice(&0i32.to_be_bytes());
                                m.extend(rgba);
                            }
                            Draw::Size { width, height, seed } => {
                                s.fb = Framebuffer::new(width, height, seed);
                                m.extend(rect(0, 0, width.into(), height.into(), -223));
                            }
                            Draw::Layout { cause, status, width, height, screens, seed } => {
                                m.extend(rect(cause.into(), status.into(), width.into(), height.into(), -308));
                                m.extend(screens_body(&screens));
                                if cause != 1 || status == 0 {
                                    if (usize::from(width), usize::from(height)) != (s.fb.width, s.fb.height) {
                                        s.fb = Framebuffer::new(width, height, seed);
                                    }
                                    s.screens = Some(screens);
                                }
                                s.told_screens = true;
                            }
                            Draw::KeyCodes => {
                                m.extend(rect(0, 0, 0, 0, -258));
                                s.told_key_codes = true;
                            }
                            // (As QEMU sends it: with the desktop's size.)
                            Draw::Audio => {
                                m.extend(rect(0, 0, s.fb.width, s.fb.height, -259));
                                s.told_audio = true;
                            }
                            Draw::MoreButtons => {
                                m.extend(rect(0, 0, 0, 0, -316));
                                s.told_more_buttons = true;
                            }
                            // (As QEMU sends it: the kind in x, the desktop's size.)
                            Draw::PointerMode { relative } => {
                                m.extend(rect(usize::from(!relative), 0, s.fb.width, s.fb.height, -257));
                                s.relative = relative;
                            }
                            Draw::Leds(state) => {
                                m.extend(rect(0, 0, 0, 0, -261));
                                m.push(state);
                            }
                            Draw::Last => m.extend(rect(0, 0, 0, 0, -224)),
                            Draw::Raw { x, y, width, height, seed } => {
                                let (x, y, w, h) = (x.into(), y.into(), width.into(), height.into());
                                s.fb.paint(x, y, w, h, seed);
                                m.extend(rect(x, y, w, h, 0));
                                m.extend(s.fb.pixels(x, y, w, h, &s.format));
                            }
                            Draw::Encoded { x, y, width, height, picture, encoding } => {
                                if encoding != 0 && !s.encodings.contains(&encoding) {
                                    return violation(format!("never asked for encoding {encoding}, which the script draws with"));
                                }
                                let (x, y, w, h) = (x.into(), y.into(), width.into(), height.into());
                                s.fb.picture(x, y, w, h, picture);
                                m.extend(rect(x, y, w, h, encoding));
                                m.extend(match encoding {
                                    0 => s.fb.pixels(x, y, w, h, &s.format),
                                    2 => encode_rre(&s.fb.colours(x, y, w, h), w, &s.format),
                                    5 => encode_hextile(&s.fb, x, y, w, h, &s.format),
                                    7 => {
                                        s.tight_sent += 1;
                                        encode_tight(&s.fb.colours(x, y, w, h), w, &s.format, &mut s.tight, s.tight_sent)
                                    }
                                    16 => encode_zrle(&s.fb, x, y, w, h, &s.format, &mut s.zrle),
                                    -260 => {
                                        s.tight_sent += 1;
                                        encode_tight_png(&s.fb.colours(x, y, w, h), w, &s.format, s.tight_sent)
                                    }
                                    other => panic!("the test server has no encoder for encoding {other}"),
                                });
                            }
                            Draw::Sent { x, y, width, height, encoding, body, shows } => {
                                if !s.encodings.contains(&encoding) {
                                    return violation(format!("never asked for encoding {encoding}, which the script draws with"));
                                }
                                let (x, y, w, h) = (x.into(), y.into(), width.into(), height.into());
                                s.fb.set(x, y, w, h, &shows);
                                m.extend(rect(x, y, w, h, encoding));
                                m.extend(body);
                            }
                            Draw::Copy { x, y, width, height, from } => {
                                if !s.encodings.contains(&1) {
                                    return violation("never asked for CopyRect, which the script draws with");
                                }
                                let (x, y, w, h) = (x.into(), y.into(), width.into(), height.into());
                                s.fb.copy((from.0.into(), from.1.into()), (x, y), w, h);
                                m.extend(rect(x, y, w, h, 1));
                                m.extend_from_slice(&from.0.to_be_bytes());
                                m.extend_from_slice(&from.1.to_be_bytes());
                            }
                        }
                    }
                    io.update(&m, s.link)?;
                }
                Step::Bell => io.send(&[2])?,
                Step::CutText(text) => {
                    let mut m = vec![3, 0, 0, 0];
                    m.extend_from_slice(&(text.len() as u32).to_be_bytes());
                    m.extend_from_slice(text);
                    io.send(&m)?;
                }
                Step::ColourMap(colours) => {
                    let mut m = vec![1, 0, 0, 0];
                    m.extend_from_slice(&colours.to_be_bytes());
                    m.extend((0..usize::from(*colours) * 6).map(|i| i as u8));
                    io.send(&m)?;
                }
                Step::Sent(bytes) => io.send(bytes)?,
                Step::Sound(sound) => {
                    assert!(s.told_audio || self.sound, "the script plays sound, and nothing has said that the server has it");
                    while !s.listening {
                        self.message(io, report, s)?;
                    }
                    io.send(&sound.bytes())?;
                }
                Step::UntilOff => {
                    while s.continuous {
                        self.message(io, report, s)?;
                    }
                }
                Step::UntilClipboardRequests(count) => {
                    // ("request" is the action's bit 25.)
                    while report.messages.iter().filter(|m| matches!(m, Message::Clipboard { flags, .. } if flags >> 24 == 2)).count() < *count {
                        self.message(io, report, s)?;
                    }
                }
                Step::UntilEncodings(count) => {
                    while report.messages.iter().filter(|m| matches!(m, Message::SetEncodings(_))).count() < *count {
                        self.message(io, report, s)?;
                    }
                }
                Step::UntilInput(count) => {
                    while report.messages.iter().filter(|m| matches!(m, Message::Pointer { .. } | Message::Key { .. })).count() < *count {
                        self.message(io, report, s)?;
                    }
                }
                Step::Pause(time) => std::thread::sleep(*time),
                Step::At(time) => {
                    let now = Instant::now();
                    let zero = *s.clock.get_or_insert_with(|| now.checked_sub(*time).unwrap_or(now));
                    std::thread::sleep((zero + *time).saturating_duration_since(now));
                }
                Step::Link(link) => s.link = *link,
                Step::Fence { flags, payload } => {
                    // (Once the client has named them: its SetEncodings is read first.)
                    while s.encodings.is_empty() {
                        self.message(io, report, s)?;
                    }
                    if !s.told_fence {
                        return violation("never asked for fences, which the script sends");
                    }
                    io.send(&server_fence(*flags, payload))?;
                    if flags & crate::fence::REQUEST != 0 {
                        s.fences.push_back((*flags, payload.clone()));
                    }
                }
                Step::Close => return Err(Stop::End),
            }
        }
        report.played = true;
        loop {
            self.message(io, report, s)?;
        }
    }

    /// 7.1.1: the versions. Returns the minor version the client chose (3, 7 or 8).
    fn versions<S: Read + Write>(&self, io: &mut Io<S>, report: &mut Report) -> Served<u32> {
        match self.fault {
            Some(Fault::NotRfb) => {
                io.send(b"SSH-2.0-Open")?;
                return io.drain();
            }
            Some(Fault::OldVersion) => {
                io.send(b"RFB 003.002\n")?;
                return io.drain();
            }
            Some(Fault::TruncatedVersion) => {
                io.send(b"RFB 0")?;
                return Err(Stop::End);
            }
            _ => io.send(&self.version)?,
        }
        let theirs: [u8; 12] = io.array(true, "its ProtocolVersion")?;
        report.version = Some(theirs);
        let minor = match &theirs {
            b"RFB 003.003\n" => 3,
            b"RFB 003.007\n" => 7,
            b"RFB 003.008\n" => 8,
            other => return violation(format!("answered with the version {:?}, which isn't 3.3, 3.7 or 3.8", String::from_utf8_lossy(other))),
        };
        let number = |b: &[u8]| std::str::from_utf8(b).ok().and_then(|s| s.parse::<u32>().ok()).expect("the test server's own version");
        let ours = (number(&self.version[4..7]), number(&self.version[8..11]));
        if (3, minor) > ours {
            return violation(format!("answered with version 3.{minor}, above the server's {}.{}", ours.0, ours.1));
        }
        Ok(minor)
    }

    /// 7.1.2 and 7.1.3: the security type and its result.
    fn security<S: Read + Write>(&self, io: &mut Io<S>, report: &mut Report, minor: u32) -> Served<()> {
        // The refusals, well formed and not.
        let refusal = match (&self.refuse, self.fault) {
            (_, Some(Fault::TruncatedReason)) => Some([&100u32.to_be_bytes()[..], b"too many"].concat()),
            (_, Some(Fault::HugeReason)) => Some([&u32::MAX.to_be_bytes()[..], b"no"].concat()),
            (Some(Refuse::AtTypes(text)), _) => Some(reason(text)),
            _ => None,
        };
        if let Some(refusal) = refusal {
            // No types: a zero count, or 3.3's zero type.
            io.send(if minor == 3 { &[0, 0, 0, 0] } else { &[0] })?;
            io.send(&refusal)?;
            return if self.fault == Some(Fault::TruncatedReason) { Err(Stop::End) } else { io.drain() };
        }
        let chosen = if minor == 3 {
            // 3.3: the server decides.
            io.send(&u32::from(self.security[0]).to_be_bytes())?;
            self.security[0]
        } else {
            io.send(&[self.security.len() as u8])?;
            io.send(&self.security)?;
            let [chosen] = io.array(true, "its security type")?;
            if !self.security.contains(&chosen) {
                return violation(format!("chose security type {chosen}, which wasn't offered"));
            }
            chosen
        };
        report.chosen = Some(chosen);
        let right = match chosen {
            1 => {
                // After None, a SecurityResult comes in 3.8 only.
                if minor != 8 {
                    return Ok(());
                }
                if self.fault == Some(Fault::BadResult) {
                    io.send(&7u32.to_be_bytes())?;
                    return io.drain();
                }
                if let Some(Refuse::AtResult(text)) = &self.refuse {
                    io.send(&1u32.to_be_bytes())?;
                    io.send(&reason(text))?;
                    return io.drain();
                }
                true
            }
            2 if self.password.is_some() => self.vnc_authentication(io)?,
            19 if !self.vencrypt.is_empty() => self.vencrypt(io, report)?,
            5 | 6 if self.rsa.is_some() => self.ra2(io, chosen)?,
            30 if self.diffie_hellman => self.diffie_hellman(io)?,
            // A 3.3 client that won't do the type hangs up, which is its right.
            _ if minor == 3 => return io.drain(),
            _ => return violation(format!("chose security type {chosen}, which the test server can't do")),
        };
        if chosen != 1 {
            report.signed_in = Some(right);
        }
        // 7.1.3: the result, in every version after a type that signs in; a failure's
        // reason in 3.8 only.
        if !right {
            io.send(&1u32.to_be_bytes())?;
            if minor == 8 {
                io.send(&reason("Authentication failed"))?;
            }
            return io.drain();
        }
        io.send(&0u32.to_be_bytes())
    }

    /// 7.2.2: VNC authentication, on the stream as it is. Whether the answer was right.
    fn vnc_authentication<S: Read + Write>(&self, io: &mut Io<S>) -> Served<bool> {
        let password = self.password.as_deref().expect("the script has VNC authentication without a password");
        let challenge: [u8; 16] = std::array::from_fn(|i| (i as u8).wrapping_mul(37) ^ self.seed as u8);
        if self.fault == Some(Fault::TruncatedChallenge) {
            io.send(&challenge[..8])?;
            return Err(Stop::End);
        }
        io.send(&challenge)?;
        // A client that won't answer (nobody gave it a password) hangs up.
        let answer: [u8; 16] = io.array(true, "its answer to the challenge")?;
        Ok(answer == crate::security::vnc::response(password, &challenge))
    }

    /// VeNCrypt 0.2 (the community specification). Whether the sign-in within was right.
    fn vencrypt<S: Read + Write>(&self, io: &mut Io<S>, report: &mut Report) -> Served<bool> {
        use crate::security::vencrypt::{TLS_NONE, TLS_PLAIN, TLS_VNC, X509_NONE, X509_PLAIN, X509_VNC};
        io.send(if self.fault == Some(Fault::VeNCryptOld) { &[0, 1] } else { &[0, 2] })?;
        let version: [u8; 2] = io.array(true, "its VeNCrypt version")?;
        if version != [0, 2] {
            return violation(format!("answered VeNCrypt {}.{} to the server's 0.2", version[0], version[1]));
        }
        if self.fault == Some(Fault::VeNCryptRefused) {
            io.send(&[255])?;
            return io.drain();
        }
        io.send(&[0])?;
        if self.fault == Some(Fault::VeNCryptNoTypes) {
            io.send(&[0])?;
            return io.drain();
        }
        let mut list = vec![self.vencrypt.len() as u8];
        self.vencrypt.iter().for_each(|t| list.extend_from_slice(&t.to_be_bytes()));
        io.send(&list)?;
        let chosen = u32::from_be_bytes(io.array(true, "its VeNCrypt type")?);
        if !self.vencrypt.contains(&chosen) {
            return violation(format!("chose VeNCrypt type {chosen}, which wasn't offered"));
        }
        report.subtype = Some(chosen);
        let anonymous = matches!(chosen, TLS_NONE | TLS_VNC | TLS_PLAIN);
        if anonymous || matches!(chosen, X509_NONE | X509_VNC | X509_PLAIN) {
            let acceptor = match &self.identity {
                Some(identity) if self.fault == Some(Fault::TlsCertificate) => identity.acceptor(),
                _ if anonymous => anonymous_acceptor(self.fault == Some(Fault::TlsSmallKey)),
                Some(identity) => identity.acceptor(),
                None => panic!("the script has an X509 type without a certificate"),
            };
            match self.fault {
                Some(Fault::TlsRefused) => {
                    io.send(&[0])?;
                    return io.drain();
                }
                Some(Fault::TlsGarbage) => {
                    io.send(&[1])?;
                    io.send(&[0x47; 64])?;
                    return io.drain();
                }
                _ => io.send(&[1])?,
            }
            // A client that doesn't trust the certificate ends TLS, or hangs up in it.
            if io.stream.serve_tls(&acceptor).is_err() {
                return Err(Stop::End);
            }
        }
        match chosen {
            X509_NONE | TLS_NONE | 1 => Ok(true),
            X509_VNC | TLS_VNC | 2 => self.vnc_authentication(io),
            X509_PLAIN | TLS_PLAIN => {
                let (name, password) = self.user.as_ref().expect("the script has Plain without a user");
                let lengths: [u8; 8] = io.array(true, "its name and password")?;
                let (n, p) = (u32::from_be_bytes(lengths[..4].try_into().unwrap()), u32::from_be_bytes(lengths[4..].try_into().unwrap()));
                if n > 1024 || p > 1024 {
                    return violation(format!("sent a name of {n} bytes and a password of {p}"));
                }
                let mut both = vec![0; (n + p) as usize];
                io.need(&mut both, n + p == 0, "its name and password")?;
                Ok(both[..n as usize] == name[..] && both[n as usize..] == password[..])
            }
            _ => violation(format!("chose VeNCrypt type {chosen}, which the test server can't do")),
        }
    }

    /// The RSA-AES types, 5 and 6 (the community specification). Whether the sign-in
    /// was right.
    fn ra2<S: Read + Write>(&self, io: &mut Io<S>, chosen: u8) -> Served<bool> {
        use crate::security::ra2::{key_message, session_keys, KEY_BITS};
        use openssl::bn::BigNum;
        use openssl::rsa::{Padding, Rsa};
        let key = self.rsa.as_ref().expect("the script has an RSA-AES type without a key");
        let ours = Rsa::private_key_from_der(&key.der).expect("the server's key");
        let size = ours.size() as usize;
        let mine = key.message();
        if self.fault == Some(Fault::Ra2SmallKey) {
            io.send(&key_message(512, &[0xff; 64], &[1; 64]))?;
            return io.drain();
        }
        io.send(&mine)?;

        // The client's key. One that doesn't trust ours hangs up instead.
        let bits = u32::from_be_bytes(io.array(true, "its RSA key")?);
        if !KEY_BITS.contains(&bits) {
            return violation(format!("sent an RSA key of {bits} bits"));
        }
        let their_size = bits.div_ceil(8) as usize;
        let mut numbers = vec![0; their_size * 2];
        io.need(&mut numbers, false, "its RSA key")?;
        let (n, e) = numbers.split_at(their_size);
        let theirs = key_message(bits, n, e);
        let modulus = BigNum::from_slice(n).expect("a number");
        if modulus.num_bits() as u32 != bits {
            return violation(format!("sent an RSA key said to be of {bits} bits whose modulus has {}", modulus.num_bits()));
        }
        let Ok(client) = Rsa::from_public_components(modulus, BigNum::from_slice(e).expect("a number")) else {
            return violation("sent an RSA key that isn't one");
        };

        // Its random number under our key, ours under its.
        let length = usize::from(u16::from_be_bytes(io.array(false, "its random number")?));
        if length != size {
            return violation(format!("sent its random number in {length} bytes, where the server's key makes {size}"));
        }
        let mut sealed = vec![0; size];
        io.need(&mut sealed, false, "its random number")?;
        let mut opened = vec![0; size];
        let client_random: [u8; 16] = match ours.private_decrypt(&sealed, &mut opened, Padding::PKCS1) {
            Ok(16) => opened[..16].try_into().expect("16 bytes"),
            _ => return violation("sent a random number that the server's key doesn't open to 16 bytes"),
        };
        let server_random: [u8; 16] = std::array::from_fn(|i| (i as u8).wrapping_mul(91) ^ self.seed as u8);
        let mut sealed = vec![0; their_size];
        let length = client.public_encrypt(&server_random, &mut sealed, Padding::PKCS1).expect("the client's key encrypts");
        io.send(&[&(length as u16).to_be_bytes()[..], &sealed[..length]].concat())?;

        // AES-EAX from here: the client's key to read with, the server's to send with.
        let (from_client, mut to_client) = session_keys(&server_random, &client_random);
        if self.fault == Some(Fault::Ra2WrongKey) {
            to_client[0] ^= 1;
        }
        io.stream.start_aes(to_client, from_client).map_err(|_| Stop::End)?;
        let mut proof = openssl::sha::sha1(&[&mine[..], &theirs].concat());
        if self.fault == Some(Fault::Ra2BadProof) {
            proof[19] ^= 1;
        }
        io.send(&proof)?;
        if matches!(self.fault, Some(Fault::Ra2WrongKey | Fault::Ra2BadProof)) {
            return io.drain();
        }
        let their_proof: [u8; 20] = io.array(true, "its proof of its key")?;
        if their_proof != openssl::sha::sha1(&[&theirs[..], &mine].concat()) {
            return violation("sent a proof of its key that isn't one");
        }

        // What the sign-in needs, and it.
        if self.fault == Some(Fault::Ra2BadKind) {
            io.send(&[3])?;
            return io.drain();
        }
        io.send(&[if self.ra2_named { 1 } else { 2 }])?;
        // A client whose user gives up hangs up.
        let [length] = io.array(true, "its name and password")?;
        let mut name = vec![0; usize::from(length)];
        io.need(&mut name, length == 0, "its name and password")?;
        let [length] = io.array(false, "its name and password")?;
        let mut password = vec![0; usize::from(length)];
        io.need(&mut password, length == 0, "its name and password")?;
        if !self.ra2_named && !name.is_empty() {
            return violation("sent a name where the server asked for a password alone");
        }
        let right = if self.ra2_named {
            self.user.as_ref().is_some_and(|u| u.0 == name && u.1 == password)
        } else {
            self.password.as_ref().is_some_and(|p| *p == password)
        };
        // Type 6 encrypts the sign-in alone.
        if chosen == 6 && io.stream.end_aes().is_err() {
            return violation("put more in its last encrypted message than the sign-in");
        }
        Ok(right)
    }

    /// Diffie-Hellman authentication, type 30 (the community specification), with the
    /// 1024-bit prime of RFC 2409. Whether the sign-in was right.
    fn diffie_hellman<S: Read + Write>(&self, io: &mut Io<S>) -> Served<bool> {
        use crate::security::dh::{aes_blocks, key};
        use openssl::bn::{BigNum, BigNumContext, MsbOption};
        const SIZE: usize = 128;
        if self.fault == Some(Fault::DhSmallPrime) {
            io.send(&[&[0, 2, 0, 32][..], &[0xff; 32], &[2; 32]].concat())?;
            return io.drain();
        }
        let big = |n: u32| BigNum::from_u32(n).expect("a number");
        let p = BigNum::get_rfc2409_prime_1024().expect("the prime");
        let mut ctx = BigNumContext::new().expect("a context");
        let mut secret = big(0);
        secret.rand(1024, MsbOption::MAYBE_ZERO, false).expect("a random number");
        let (mut ours, mut shared, mut top) = (big(0), big(0), big(0));
        ours.mod_exp(&big(2), &secret, &p, &mut ctx).expect("our half");
        if self.fault == Some(Fault::DhTrap) {
            ours = big(1);
        }
        let padded = |n: &BigNum| n.to_vec_padded(SIZE as i32).expect("128 bytes");
        io.send(&[&[0, 2, 0, SIZE as u8][..], &padded(&p), &padded(&ours)].concat())?;
        if self.fault == Some(Fault::DhTrap) {
            return io.drain();
        }
        // The name and the password under AES, then the client's half. A client whose
        // user gives up hangs up.
        let message: [u8; 2 * SIZE] = io.array(true, "its name and password")?;
        let theirs = BigNum::from_slice(&message[SIZE..]).expect("a number");
        top.checked_sub(&p, &big(1)).expect("p - 1");
        if theirs <= big(1) || theirs >= top {
            return violation("sent a Diffie-Hellman number that gives the secret away");
        }
        shared.mod_exp(&theirs, &secret, &p, &mut ctx).expect("the secret");
        let fields = aes_blocks(&key(&shared, SIZE), &message[..SIZE], openssl::symm::Mode::Decrypt);
        let text = |field: &[u8]| field.iter().position(|&b| b == 0).map(|end| field[..end].to_vec());
        let (Some(name), Some(password)) = (text(&fields[..64]), text(&fields[64..])) else {
            return violation("sent a name or a password with no end in its 64 bytes");
        };
        Ok(self.user.as_ref().is_some_and(|u| u.0 == name && u.1 == password))
    }

    /// One message of the client's (RFC 6143, 7.5), checked and answered.
    fn message<S: Read + Write>(&self, io: &mut Io<S>, report: &mut Report, s: &mut Session) -> Served<()> {
        let (width, height) = (s.fb.width as u32, s.fb.height as u32);
        let [kind] = io.array(true, "a message")?;
        let be16 = |b: &[u8]| u16::from_be_bytes([b[0], b[1]]);
        match kind {
            // 7.5.1
            0 => {
                let b: [u8; 19] = io.array(false, "SetPixelFormat")?;
                if b[..3] != [0; 3] || b[16..] != [0; 3] {
                    return violation("sent SetPixelFormat with padding that isn't zero");
                }
                let bytes: [u8; 16] = b[3..].try_into().expect("16 bytes");
                let Ok(f) = PixelFormat::parse(&bytes) else {
                    return violation(format!("set a pixel format the protocol doesn't have: {bytes:?}"));
                };
                if !f.true_colour {
                    return violation("set a pixel format with a colour map, which no client of ours asks for");
                }
                let mut seen = 0u32;
                for (max, shift) in [(f.red_max, f.red_shift), (f.green_max, f.green_shift), (f.blue_max, f.blue_shift)] {
                    // "= 2^n - 1 where n is the number of bits used" for the colour.
                    if shift >= 32 {
                        return violation(format!("set a pixel format with a shift of {shift}"));
                    }
                    let bits = u32::from(max) + 1;
                    let mask = (u64::from(max) << shift) as u32;
                    if !bits.is_power_of_two() || u64::from(max) << shift >= 1 << f.bits_per_pixel || seen & mask != 0 {
                        return violation(format!("set a pixel format whose colours don't fit its pixel: {f:?}"));
                    }
                    seen |= mask;
                }
                s.format = f;
                report.messages.push(Message::SetPixelFormat(f));
            }
            // 7.5.2
            2 => {
                let b: [u8; 3] = io.array(false, "SetEncodings")?;
                if b[0] != 0 {
                    return violation("sent SetEncodings with padding that isn't zero");
                }
                let mut list = Vec::new();
                for _ in 0..be16(&b[1..]) {
                    let e = i32::from_be_bytes(io.array(false, "SetEncodings")?);
                    if !DOCUMENTED.contains(&e) {
                        return violation(format!("asked for encoding {e}, which no text we follow describes"));
                    }
                    if list.contains(&e) {
                        return violation(format!("asked for encoding {e} twice"));
                    }
                    list.push(e);
                }
                // One level of each kind at the most (our rule: the texts don't say
                // which of two would count).
                for (lowest, what) in [(crate::encoding::JPEG_QUALITY_0, "JPEG qualities"), (crate::encoding::COMPRESS_LEVEL_0, "compression levels")] {
                    if list.iter().filter(|e| (lowest..lowest + 10).contains(*e)).count() > 1 {
                        return violation(format!("asked for two {what}"));
                    }
                }
                s.encodings.clone_from(&list);
                report.messages.push(Message::SetEncodings(list));
                // "Extended Clipboard": what the server takes, after each SetEncodings
                // that names it.
                if let Some(caps) = self.clipboard.filter(|_| s.encodings.contains(&crate::encoding::EXTENDED_CLIPBOARD)) {
                    io.send(&clipboard::caps(3, &caps))?;
                    s.told_clipboard = Some(caps);
                }
                // QEMU's audio: that the server has it, each time, as QEMU says it.
                if self.sound && s.encodings.contains(&crate::encoding::QEMU_AUDIO) {
                    io.send(&[&[0, 0, 0, 1][..], &rect(0, 0, s.fb.width, s.fb.height, crate::encoding::QEMU_AUDIO)].concat())?;
                    s.told_audio = true;
                }
                // "Fence Pseudo-encoding": a fence, the first time the client names them.
                if self.fence && s.encodings.contains(&crate::encoding::FENCE) && !s.told_fence {
                    io.send(&server_fence(FIRST_FENCE.0, FIRST_FENCE.1))?;
                    s.fences.push_back((FIRST_FENCE.0, FIRST_FENCE.1.to_vec()));
                    s.told_fence = true;
                }
                // "ContinuousUpdates Pseudo-encoding": EndOfContinuousUpdates, likewise.
                if self.continuous && s.encodings.contains(&crate::encoding::CONTINUOUS_UPDATES) && !s.told_continuous {
                    io.send(&[150])?;
                    s.told_continuous = true;
                }
            }
            // 7.5.3
            3 => {
                let b: [u8; 9] = io.array(false, "FramebufferUpdateRequest")?;
                let (x, y, w, h) = (be16(&b[1..]), be16(&b[3..]), be16(&b[5..]), be16(&b[7..]));
                if b[0] > 1 {
                    return violation(format!("sent FramebufferUpdateRequest with an incremental flag of {}", b[0]));
                }
                if w == 0 || h == 0 || u32::from(x) + u32::from(w) > width || u32::from(y) + u32::from(h) > height {
                    return violation(format!("asked for an update of {w}×{h} at {x},{y}, which isn't inside the {width}×{height} desktop"));
                }
                report.messages.push(Message::UpdateRequest { incremental: b[0] == 1, x, y, width: w, height: h });
                if self.fault.is_some() {
                    return self.misbehave(io, s);
                }
                if b[0] == 1 {
                    // A server ignores it then; a client of ours doesn't send it (our rule).
                    if s.continuous {
                        return violation("asked for an incremental update while updates come unasked, which the server only ignores");
                    }
                    s.asked = true;
                } else {
                    // All of it, at once, in two rectangles where there is room for two.
                    let (x, y, w, h) = (usize::from(x), usize::from(y), usize::from(w), usize::from(h));
                    let top = h.div_ceil(2);
                    let parts: Vec<_> = [(y, top), (y + top, h - top)].into_iter().filter(|p| p.1 > 0).collect();
                    // "ExtendedDesktopSize": the screens go with every whole picture.
                    let screens = s.screens.clone().filter(|_| s.encodings.contains(&-308));
                    s.updated = true;
                    let mut m = vec![0, 0];
                    m.extend_from_slice(&((parts.len() + usize::from(screens.is_some())) as u16).to_be_bytes());
                    if let Some(screens) = screens {
                        m.extend(rect(0, 0, s.fb.width, s.fb.height, -308));
                        m.extend(screens_body(&screens));
                        s.told_screens = true;
                    }
                    for (py, ph) in parts {
                        m.extend(rect(x, py, w, ph, 0));
                        m.extend(s.fb.pixels(x, py, w, ph, &s.format));
                    }
                    io.update(&m, s.link)?;
                }
            }
            // 7.5.4
            4 => {
                let b: [u8; 7] = io.array(false, "KeyEvent")?;
                let keysym = u32::from_be_bytes([b[3], b[4], b[5], b[6]]);
                if b[0] > 1 {
                    return violation(format!("sent KeyEvent with a down flag of {}", b[0]));
                }
                if b[1..3] != [0; 2] {
                    return violation("sent KeyEvent with padding that isn't zero");
                }
                if keysym == 0 {
                    return violation("sent KeyEvent with no keysym");
                }
                report.messages.push(Message::Key { keysym, down: b[0] == 1 });
            }
            // 7.5.5
            5 => {
                let b: [u8; 5] = io.array(false, "PointerEvent")?;
                let (x, y) = (be16(&b[1..]), be16(&b[3..]));
                // (A mouse that takes motion is told how far, which is in no desktop.)
                if !s.relative && (u32::from(x) >= width || u32::from(y) >= height) {
                    return violation(format!("put the pointer at {x},{y}, outside the {width}×{height} desktop"));
                }
                // "ExtendedMouseButtons": once the client has said it has them, the top
                // bit is a second mask's marker to a server that has them too.
                let marked = b[0] & 0x80 != 0 && s.encodings.contains(&-316);
                if marked && s.told_more_buttons {
                    let [more]: [u8; 1] = io.array(false, "PointerEvent's second mask")?;
                    if more & !0b11 != 0 {
                        return violation(format!("set reserved bits in PointerEvent's second mask ({more:#04x})"));
                    }
                    if more == 0 {
                        return violation("sent PointerEvent's second mask with no button in it, where the short message says the same (our rule)");
                    }
                    report.messages.push(Message::PointerMore { buttons: b[0] & 0x7f, more, x, y });
                } else if marked && !s.updated {
                    return violation("set PointerEvent's top bit before any update came: a server with a second mask of buttons would have read it as the marker");
                } else {
                    report.messages.push(Message::Pointer { buttons: b[0], x, y });
                }
            }
            // 7.5.6
            6 => {
                let b: [u8; 7] = io.array(false, "ClientCutText")?;
                if b[..3] != [0; 3] {
                    return violation("sent ClientCutText with padding that isn't zero");
                }
                let len = i32::from_be_bytes([b[3], b[4], b[5], b[6]]);
                if len < 0 {
                    return self.extended_clipboard(io, report, s, len.unsigned_abs() as usize);
                }
                let len = len as u32;
                if len > 16 << 20 {
                    return violation(format!("sent ClientCutText with {len} bytes of text"));
                }
                let mut text = vec![0; len as usize];
                io.need(&mut text, len == 0, "ClientCutText")?;
                report.messages.push(Message::CutText(text));
            }
            // "EnableContinuousUpdates".
            150 => {
                let b: [u8; 9] = io.array(false, "EnableContinuousUpdates")?;
                let (x, y, w, h) = (be16(&b[1..]), be16(&b[3..]), be16(&b[5..]), be16(&b[7..]));
                if !s.told_continuous {
                    return violation("sent EnableContinuousUpdates to a server that hasn't said it has continuous updates");
                }
                // (The text takes any value but zero for "on", and says nothing of an
                // empty area: one, and an area that is some of the desktop, are our rules.)
                if b[0] > 1 {
                    return violation(format!("sent EnableContinuousUpdates with an enable flag of {}", b[0]));
                }
                if w == 0 || h == 0 || u32::from(x) + u32::from(w) > width || u32::from(y) + u32::from(h) > height {
                    return violation(format!("asked for continuous updates of {w}×{h} at {x},{y}, which isn't inside the {width}×{height} desktop"));
                }
                report.messages.push(Message::ContinuousUpdates { enable: b[0] == 1, x, y, width: w, height: h });
                s.continuous = b[0] == 1;
                // Off: "the server must immediately send EndOfContinuousUpdates".
                if !s.continuous {
                    io.send(&[150])?;
                }
            }
            // "ClientFence".
            248 => {
                let b: [u8; 8] = io.array(false, "ClientFence")?;
                if !s.told_fence {
                    return violation("sent a fence to a server that hasn't sent one");
                }
                if b[..3] != [0; 3] {
                    return violation("sent a fence with padding that isn't zero");
                }
                let flags = u32::from_be_bytes([b[3], b[4], b[5], b[6]]);
                if usize::from(b[7]) > crate::fence::MAX_PAYLOAD {
                    return violation(format!("sent a fence with {} bytes, where 64 are the most", b[7]));
                }
                let mut payload = vec![0; usize::from(b[7])];
                io.need(&mut payload, b[7] == 0, "ClientFence")?;
                if flags & !(crate::fence::KNOWN | crate::fence::REQUEST) != 0 {
                    return violation(format!("sent a fence with flags {flags:#x}, some of which no text gives a meaning"));
                }
                report.messages.push(Message::Fence { flags, payload: payload.clone() });
                if flags & crate::fence::REQUEST != 0 {
                    // The answer, at once: everything before it is done already.
                    io.send(&server_fence(flags & crate::fence::KNOWN, &payload))?;
                } else {
                    let Some((asked, with)) = s.fences.pop_front() else {
                        return violation("answered a fence the server never sent");
                    };
                    if payload != with || flags != asked & crate::fence::KNOWN {
                        return violation(format!("answered the fence {asked:#x} {with:?} with {flags:#x} {payload:?}: the same bytes and the flags that have a meaning are the answer"));
                    }
                }
            }
            // "SetDesktopSize".
            251 => {
                let b: [u8; 7] = io.array(false, "SetDesktopSize")?;
                if !s.told_screens {
                    return violation("sent SetDesktopSize to a server that hasn't said it has ExtendedDesktopSize");
                }
                if b[0] != 0 || b[6] != 0 {
                    return violation("sent SetDesktopSize with padding that isn't zero");
                }
                let (w, h) = (be16(&b[1..]), be16(&b[3..]));
                let mut screens: Vec<Screen> = Vec::new();
                for _ in 0..b[5] {
                    let screen = Screen::parse(&io.array(false, "SetDesktopSize")?);
                    if u32::from(screen.x) + u32::from(screen.width) > u32::from(w) || u32::from(screen.y) + u32::from(screen.height) > u32::from(h) {
                        return violation(format!("asked for a screen that isn't inside its {w}×{h} desktop: {screen:?}"));
                    }
                    if screens.iter().any(|other| other.id == screen.id) {
                        return violation(format!("asked for two screens numbered {}", screen.id));
                    }
                    screens.push(screen);
                }
                if w == 0 || h == 0 {
                    return violation(format!("asked for a desktop of {w}×{h} pixels"));
                }
                report.messages.push(Message::SetDesktopSize { width: w, height: h, screens: screens.clone() });
                s.sizes.push((w, h, screens));
                if report.messages.iter().filter(|m| matches!(m, Message::SetDesktopSize { .. })).count() < self.resize_after {
                    return Ok(());
                }
                // The answer: who asked (this client), how it went, and what was asked for.
                for (w, h, screens) in std::mem::take(&mut s.sizes) {
                    let mut m = vec![0, 0, 0, 1];
                    m.extend(rect(1, self.resize_status.into(), w.into(), h.into(), -308));
                    m.extend(screens_body(&screens));
                    if self.resize_status == 0 {
                        if (usize::from(w), usize::from(h)) != (s.fb.width, s.fb.height) {
                            s.fb = Framebuffer::new(w, h, self.seed.wrapping_add(u32::from(w)));
                        }
                        s.screens = Some(screens);
                    }
                    io.send(&m)?;
                }
            }
            // A QEMU message: its kind, then the rest.
            255 => {
                let [kind] = io.array(false, "a QEMU message")?;
                // "QEMU Audio Client Message".
                if kind == 1 {
                    let op: [u8; 2] = io.array(false, "QEMU's audio message")?;
                    if !s.told_audio {
                        return violation("sent a QEMU audio message to a server that hasn't said it has sound");
                    }
                    match be16(&op) {
                        // "This should be set before audio capture is enabled on the server".
                        0 if s.sound_format.is_none() => return violation("asked for the sound before naming its samples' format"),
                        0 if s.listening => return violation("asked for the sound a second time, with the sound on"),
                        0 | 1 => {
                            s.listening = op[1] == 0;
                            report.messages.push(Message::Audio { enable: s.listening });
                        }
                        2 => {
                            let [format, channels, r0, r1, r2, r3]: [u8; 6] = io.array(false, "the format of QEMU's audio")?;
                            let rate = u32::from_be_bytes([r0, r1, r2, r3]);
                            if format > 5 {
                                return violation(format!("named sample format {format}, where 0 to 5 are the ones there are"));
                            }
                            if !(1..=2).contains(&channels) {
                                return violation(format!("named {channels} channels of sound, where 1 and 2 are the two there are"));
                            }
                            if rate == 0 {
                                return violation("named a sound of 0 samples a second");
                            }
                            if s.listening {
                                return violation("named the samples' format with the sound on, where no sample can be told from the old format's");
                            }
                            s.sound_format = Some((format, channels, rate));
                            report.messages.push(Message::AudioFormat { format, channels, rate });
                        }
                        other => return violation(format!("sent a QEMU audio message with operation {other}, where 0, 1 and 2 are the three there are")),
                    }
                    return Ok(());
                }
                // "QEMU Extended Key Event Message".
                let b: [u8; 10] = io.array(false, "QEMU's key event")?;
                if !s.told_key_codes {
                    return violation("sent QEMU's extended key event to a server that hasn't said it takes it");
                }
                if kind != 0 {
                    return violation(format!("sent a QEMU message of kind {kind}, where 0 is the key event and 1 the audio"));
                }
                let (down, keysym, keycode) = (be16(&b), u32::from_be_bytes([b[2], b[3], b[4], b[5]]), u32::from_be_bytes([b[6], b[7], b[8], b[9]]));
                if down > 1 {
                    return violation(format!("sent QEMU's key event with a down flag of {down}"));
                }
                if keycode == 0 || keycode > 0xff {
                    return violation(format!("sent QEMU's key event with scancode {keycode:#x}, which is none (KeyEvent is for a key without one)"));
                }
                report.messages.push(Message::KeyCode { keysym, keycode, down: down == 1 });
            }
            other => return violation(format!("sent a message of type {other}, which is none of RFB's own and of no extension the server confirmed")),
        }
        Ok(())
    }

    /// "Extended Clipboard": a ClientCutText whose length was negative, `length` bytes
    /// of it to come. Held to what this server said its clipboard takes.
    fn extended_clipboard<S: Read + Write>(&self, io: &mut Io<S>, report: &mut Report, s: &mut Session, length: usize) -> Served<()> {
        const WHAT: &str = "a message of the Extended Clipboard";
        let Some(caps) = s.told_clipboard else {
            return violation("sent a message of the Extended Clipboard to a server that hasn't said it has one");
        };
        if !(4..=(16 << 20) + 1024).contains(&length) {
            return violation(format!("sent a message of the Extended Clipboard of {length} bytes"));
        }
        let flags = u32::from_be_bytes(io.array(false, WHAT)?);
        let mut body = vec![0; length - 4];
        io.need(&mut body, false, WHAT)?;
        let (formats, actions) = (flags & 0xffff, flags >> 24);
        if flags & 0xe0ff_0000 != 0 {
            return violation(format!("sent a clipboard message with flags no text describes ({flags:#010x})"));
        }
        let content = if actions & 1 != 0 {
            // What the client takes: a size for each format it names.
            if body.len() != formats.count_ones() as usize * 4 {
                return violation(format!("said what its clipboard takes with {} bytes for the sizes of {} formats", body.len(), formats.count_ones()));
            }
            body
        } else {
            let takes = [(2, caps.request, "a request"), (4, caps.peek, "a peek"), (8, caps.notify, "a notice"), (16, caps.provide, "data")];
            let Some((_, taken, name)) = takes.into_iter().find(|(bit, ..)| actions == *bit) else {
                return violation(format!("sent a clipboard message that isn't one thing to do ({flags:#010x})"));
            };
            if !taken {
                return violation(format!("sent the clipboard {name}, which the server didn't say it takes"));
            }
            if formats & !caps.formats.bits() != 0 {
                return violation(format!("named clipboard formats ({formats:#x}) the server didn't say it takes ({:#x})", caps.formats.bits()));
            }
            if actions != 16 {
                if !body.is_empty() {
                    return violation(format!("sent the clipboard {name} with {} bytes after its flags", body.len()));
                }
                body
            } else {
                // Data: one zlib stream, and in it a length and that many bytes for
                // each format named, and nothing else.
                let mut z = flate2::Decompress::new(true);
                let mut data = Vec::with_capacity(1 << 16);
                loop {
                    let before = (z.total_in(), z.total_out());
                    if z.decompress_vec(&body[z.total_in() as usize..], &mut data, flate2::FlushDecompress::Sync).is_err() {
                        return violation("sent clipboard data that isn't zlib's");
                    }
                    if z.total_in() as usize == body.len() && data.len() < data.capacity() {
                        break;
                    }
                    if (z.total_in(), z.total_out()) == before && data.len() < data.capacity() {
                        return violation("sent clipboard data whose zlib stream ends early");
                    }
                    if data.len() > 64 << 20 {
                        return violation("sent more than 64 MiB of clipboard data");
                    }
                    data.reserve(1 << 16);
                }
                let mut rest = &data[..];
                for bit in (0..16).filter(|bit| formats & 1 << bit != 0) {
                    let Some((size, after)) = rest.split_first_chunk::<4>() else {
                        return violation("sent clipboard data that ends before the lengths of its formats");
                    };
                    let size = u32::from_be_bytes(*size) as usize;
                    if size > after.len() {
                        return violation(format!("sent clipboard data with a format of {size} bytes, and {} bytes for it", after.len()));
                    }
                    let (bytes, after) = after.split_at(size);
                    // Text: UTF-8, lines ending in CR LF, a NUL at its end and only there.
                    if bit == 0 {
                        let bare_lf = bytes.iter().enumerate().any(|(i, b)| *b == b'\n' && (i == 0 || bytes[i - 1] != b'\r'));
                        if std::str::from_utf8(bytes).is_err() || bytes.iter().position(|b| *b == 0) != Some(size.wrapping_sub(1)) || bare_lf {
                            return violation(format!("sent clipboard text that isn't UTF-8 with CR LF line ends and one NUL, at its end: {bytes:?}"));
                        }
                    }
                    rest = after;
                }
                if !rest.is_empty() {
                    return violation(format!("sent clipboard data with {} bytes after its last format", rest.len()));
                }
                data
            }
        };
        report.messages.push(Message::Clipboard { flags, content });
        Ok(())
    }

    /// The fault, in answer to an update request; then the wait for the client's end.
    fn misbehave<S: Read + Write>(&self, io: &mut Io<S>, s: &Session) -> Served<()> {
        let (w, h) = (s.fb.width, s.fb.height);
        let update = |rects: u16| [&[0u8, 0][..], &rects.to_be_bytes()].concat();
        let bytes = match self.fault.expect("a fault") {
            Fault::RectOutside => [update(1), rect(w - 4, 0, 5, 1, 0), vec![0; 20]].concat(),
            Fault::UnaskedEncoding => [update(1), rect(0, 0, 4, 4, 15), vec![0; 64]].concat(),
            Fault::UnknownMessage => vec![250, 0, 0, 0, 0, 0, 0, 0],
            Fault::TruncatedRaw => [update(1), rect(0, 0, 10, 10, 0), vec![7; 100]].concat(),
            Fault::CopyFromOutside => [update(1), rect(0, 0, 8, 8, 1), ((w - 7) as u16).to_be_bytes().to_vec(), vec![0, 0]].concat(),
            Fault::TruncatedUpdate => [update(3), rect(0, 0, w, 1, 0), s.fb.pixels(0, 0, w, 1, &s.format)].concat(),
            Fault::HugeCutText => [vec![3, 0, 0, 0], i32::MAX.to_be_bytes().to_vec(), vec![b'x'; 1024]].concat(),
            Fault::TruncatedColourMap => vec![1, 0, 0, 0, 0, 200, 1, 2, 3],
            Fault::TightBadKind => [update(1), rect(0, 0, 4, 4, 7), vec![0xb0, 0, 0, 0]].concat(),
            Fault::TightUnaskedJpeg => [update(1), rect(0, 0, 4, 4, 7), vec![0x90, 2, 0xff, 0xd8]].concat(),
            Fault::TightPaletteIndex => [update(1), rect(0, 0, 2, 2, 7), vec![0x40, 1, 2, 1, 1, 1, 2, 2, 2, 3, 3, 3, 0, 1, 2, 9]].concat(),
            Fault::TightPngBasic => [update(1), rect(0, 0, 2, 1, -260), vec![0x00, 1, 2, 3, 4, 5, 6]].concat(),
            Fault::TightPngGarbage => [update(1), rect(0, 0, 2, 1, -260), vec![0xa0, 8, 0x89, b'P', b'N', b'G', 1, 2, 3, 4]].concat(),
            Fault::ZrleHuge => [update(1), rect(0, 0, 4, 4, 16), u32::MAX.to_be_bytes().to_vec(), vec![0; 64]].concat(),
            Fault::ZrleGarbage => [update(1), rect(0, 0, 4, 4, 16), vec![0, 0, 0, 8], vec![0xde, 0xad, 0xbe, 0xef, 1, 2, 3, 4]].concat(),
            Fault::ZrleBomb => {
                let mut z = flate2::Compress::new(flate2::Compression::default(), true);
                let mut bomb = Vec::with_capacity(4096);
                z.compress_vec(&vec![0; 1 << 20], &mut bomb, flate2::FlushCompress::Sync).expect("zlib");
                [update(1), rect(0, 0, 4, 4, 16), (bomb.len() as u32).to_be_bytes().to_vec(), bomb].concat()
            }
            Fault::UnaskedPseudo => [update(1), rect(0, 0, 0, 0, -307), vec![0, 0, 0, 1, b'x']].concat(),
            Fault::FenceHuge => [vec![248, 0, 0, 0, 0, 0, 0, 0, 65], vec![b'x'; 65]].concat(),
            Fault::PseudoWithoutRectangle => [update(1), rect(0, 0, 0, 0, crate::encoding::EXTENDED_CLIPBOARD)].concat(),
            Fault::PointerKind => [update(1), rect(2, 0, 64, 48, -257)].concat(),
            Fault::CursorHuge => [update(1), rect(0, 0, 2000, 2000, -239), vec![0; 4096]].concat(),
            Fault::CursorTruncated => [update(1), rect(1, 1, 8, 8, -239), vec![0; 100]].concat(),
            Fault::CursorAlphaEncoded => [update(1), rect(0, 0, 2, 2, -314), 16i32.to_be_bytes().to_vec(), vec![0; 16]].concat(),
            Fault::ResizeHuge => [update(1), rect(0, 0, 65535, 65535, -223)].concat(),
            Fault::ResizeEmpty => [update(1), rect(0, 0, 0, 10, -223)].concat(),
            Fault::ScreenOutside => {
                let screen = Screen { id: 1, x: 0, y: 0, width: w as u16 + 1, height: h as u16, flags: 0 };
                [update(1), rect(0, 0, w, h, -308), screens_body(&[screen])].concat()
            }
            Fault::ScreensTwice => {
                let screen = Screen { id: 3, x: 0, y: 0, width: 8, height: 8, flags: 0 };
                [update(1), rect(0, 0, w, h, -308), screens_body(&[screen, Screen { x: 8, ..screen }])].concat()
            }
            Fault::ScreensTruncated => {
                let screen = Screen { id: 3, x: 0, y: 0, width: 8, height: 8, flags: 0 };
                [update(1), rect(0, 0, w, h, -308), vec![2, 0, 0, 0], screen.bytes().to_vec()].concat()
            }
            Fault::ClipboardBeforeCaps => clipboard::notify(3, clipboard::Formats::of(&[clipboard::Format::Text])),
            Fault::ClipboardShort => [vec![3, 0, 0, 0], (-1i32).to_be_bytes().to_vec(), vec![0]].concat(),
            Fault::ClipboardTwoActions => vec![3, 0, 0, 0, 0xff, 0xff, 0xff, 0xfc, 0x0a, 0, 0, 1],
            Fault::ClipboardGarbage => vec![3, 0, 0, 0, 0xff, 0xff, 0xff, 0xf8, 0x10, 0, 0, 1, 0xde, 0xad, 0xbe, 0xef],
            // Those of the handshake were sent there.
            _ => rect(0, 0, w, h, 0),
        };
        io.send(&bytes)?;
        if matches!(self.fault, Some(Fault::TruncatedRaw | Fault::TruncatedUpdate | Fault::HugeCutText | Fault::TruncatedColourMap | Fault::CursorTruncated | Fault::ScreensTruncated)) {
            return Err(Stop::End);
        }
        io.drain()
    }
}

/// The desktop as a compositor would draw it from a connection's frames, in memory. It
/// trusts nothing: a step that names another surface, or passes the surface's edge, is
/// an error (the crate promises checked steps).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Canvas {
    pub width: usize,
    pub height: usize,
    /// BGRA, rows packed.
    pub bgra: Vec<u8>,
}

impl Canvas {
    fn inside(&self, r: &remote::Rect) -> Result<(usize, usize, usize, usize), String> {
        let ok = r.x >= 0 && r.y >= 0 && r.width > 0 && r.height > 0;
        if !ok || (r.x + r.width) as usize > self.width || (r.y + r.height) as usize > self.height {
            return Err(format!("{r:?} isn't inside the {}×{} surface", self.width, self.height));
        }
        Ok((r.x as usize, r.y as usize, r.width as usize, r.height as usize))
    }

    /// Draw a frame's steps.
    pub fn apply(&mut self, frame: &GfxFrame) -> Result<(), String> {
        for op in &frame.ops {
            match op {
                GfxOp::Reset { .. } => *self = Self::default(),
                GfxOp::Create { id: 0, width, height, alpha: false } => {
                    (self.width, self.height) = (*width as usize, *height as usize);
                    self.bgra = vec![0xff; self.width * self.height * 4];
                }
                GfxOp::Map { id: 0, x: 0, y: 0, width, height, target }
                    if (*width as usize, *height as usize) == (self.width, self.height) && target == &(*width, *height) => {}
                GfxOp::Upload { id: 0, rect, bgra } => {
                    let (x, y, w, h) = self.inside(rect)?;
                    if bgra.len() != w * h * 4 {
                        return Err(format!("{} bytes of pixels for {rect:?}", bgra.len()));
                    }
                    for row in 0..h {
                        let at = ((y + row) * self.width + x) * 4;
                        self.bgra[at..at + w * 4].copy_from_slice(&bgra[row * w * 4..(row + 1) * w * 4]);
                    }
                }
                // What the GPU makes of a picture's planes, by the same arithmetic.
                GfxOp::UploadPlanes { id: 0, rect, yuv, planes } => {
                    let (x, y, w, h) = self.inside(rect)?;
                    let Some(bgra) = planes.to_bgra(w, h, yuv) else {
                        return Err(format!("{} bytes of planes ({planes:?}) for {rect:?}", yuv.len()));
                    };
                    for row in 0..h {
                        let at = ((y + row) * self.width + x) * 4;
                        self.bgra[at..at + w * 4].copy_from_slice(&bgra[row * w * 4..(row + 1) * w * 4]);
                    }
                }
                GfxOp::Fill { id: 0, rects, bgra } => {
                    for rect in rects {
                        let (x, y, w, h) = self.inside(rect)?;
                        for row in y..y + h {
                            let at = (row * self.width + x) * 4;
                            self.bgra[at..at + w * 4].as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.copy_from_slice(bgra));
                        }
                    }
                }
                GfxOp::Copy { src: 0, dst: 0, rect, to } => {
                    let (x, y, w, h) = self.inside(rect)?;
                    for &(tx, ty) in to {
                        let (tx, ty, ..) = self.inside(&remote::Rect { x: tx, y: ty, ..*rect })?;
                        let before = self.bgra.clone();
                        for row in 0..h {
                            let from = ((y + row) * self.width + x) * 4;
                            let at = ((ty + row) * self.width + tx) * 4;
                            self.bgra[at..at + w * 4].copy_from_slice(&before[from..from + w * 4]);
                        }
                    }
                }
                other => return Err(format!("a step the RFB crate has no reason to send: {other:?}")),
            }
        }
        Ok(())
    }
}
