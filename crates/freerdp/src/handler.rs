//! Callbacks a front end implements.
//!
//! **Threads:** methods are called on FreeRDP's threads, not the caller's. Connection
//! events, prompts and keyboard LEDs come from the session thread. `frame` and
//! `desktop_resized` usually come from FreeRDP's dynamic-channel thread, which runs the
//! graphics pipeline. The session serializes all calls behind one lock, so two methods
//! never run at the same time and `&mut self` holds. A UI must still pass the work to
//! its own thread (and block for prompt answers). A method must not block on something
//! that waits for another callback.

use crate::Error;
use zeroize::Zeroize;

/// Why credentials are being requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthReason {
    Nla,
    Tls,
    Rdp,
    /// RD Gateway (HTTP, RDG or RPC transport).
    Gateway,
    SmartcardPin,
    Rdstls,
    /// PIN for a FIDO key (WebAuthn redirection).
    FidoPin,
    Other(u32),
}

/// Credentials for a prompt answer. The password is wiped from memory when the value is
/// dropped and never appears in `Debug` output.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Credentials {
    pub username: Option<String>,
    pub domain: Option<String>,
    pub password: Option<String>,
}

impl Drop for Credentials {
    /// Overwrites the password bytes before the memory is released.
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

impl std::fmt::Debug for Credentials {
    /// Shows username and domain; the password only as `<redacted>` (or `None`).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("username", &self.username)
            .field("domain", &self.domain)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// A message an RD Gateway wants shown, possibly with a consent decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayMessage {
    /// A consent (terms of use) message; otherwise a service message.
    pub is_consent: bool,
    pub text: String,
    pub display_mandatory: bool,
    pub consent_mandatory: bool,
}

/// A certificate on a smart card, for picking which one to log on with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmartcardCert {
    pub reader: String,
    pub subject: String,
    pub issuer: String,
    pub upn: String,
}

/// Logon notification from the server (MS-RDPBCGR 2.2.10.1.1.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogonError {
    pub data: u32,
    pub kind: u32,
    /// FreeRDP's names for the codes, for display.
    pub data_name: String,
    pub kind_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthRequest {
    pub reason: AuthReason,
    /// Where the credentials go: the RD Gateway for [`AuthReason::Gateway`], else the
    /// remote computer (which a server redirection may have changed since the start).
    /// Comes from the file or the server, so it is untrusted text.
    pub host: Option<String>,
    /// Current values, used to pre-fill a prompt.
    pub username: Option<String>,
    pub domain: Option<String>,
    /// True if a password is already set, i.e. this is a retry after a failure.
    pub has_password: bool,
    /// The server rejected the previous sign-in and the connection is being tried again
    /// (the password was cleared for it), as mstsc does after a wrong password.
    pub retry: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertificateInfo {
    pub host: String,
    pub port: u16,
    pub common_name: String,
    pub subject: String,
    pub issuer: String,
    /// SHA-256 fingerprint, or PEM if `fingerprint_is_pem`.
    pub fingerprint: String,
    pub fingerprint_is_pem: bool,
    /// The certificate differs from the one stored earlier for this host.
    pub changed: bool,
    pub old_subject: Option<String>,
    pub old_issuer: Option<String>,
    pub old_fingerprint: Option<String>,
    /// The name didn't match the host.
    pub mismatch: bool,
    pub gateway: bool,
    pub redirect: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertificateDecision {
    Reject,
    /// Trust and store in FreeRDP's known_hosts.
    AcceptPermanently,
    AcceptThisSession,
}

/// A position for location redirection: degrees (WGS 84) and metres above sea level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    pub latitude: f64,
    pub longitude: f64,
    pub altitude: i32,
}

impl Position {
    /// Largest altitude either way: MS-RDPELOC sends it as a FOUR_BYTE_SIGNED_INTEGER.
    pub const MAX_ALTITUDE: i32 = 0x1FFF_FFFF;

    /// Within the ranges MS-RDPELOC allows.
    pub fn is_valid(&self) -> bool {
        (-90.0..=90.0).contains(&self.latitude)
            && (-180.0..=180.0).contains(&self.longitude)
            && (-Self::MAX_ALTITUDE..=Self::MAX_ALTITUDE).contains(&self.altitude)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// A view of the GDI primary surface after a paint. The buffer is BGRA32 (B, G, R, A
/// bytes) and is only valid during the callback.
pub struct Frame<'a> {
    pub data: &'a [u8],
    pub stride: usize,
    pub width: u32,
    pub height: u32,
    /// Changed regions since the previous frame. Empty means nothing visible changed.
    pub damage: &'a [Rect],
    /// How long FreeRDP took over this paint batch (decoding it), if known.
    pub decode: Option<std::time::Duration>,
}

/// A decoded server pointer shape: BGRA32 with straight (not premultiplied) alpha,
/// `width * height * 4` bytes, rows tightly packed. Empty (0×0) if the shape couldn't
/// be decoded. The hotspot lies inside the image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointerImage<'a> {
    pub width: u32,
    pub height: u32,
    pub hotspot_x: u32,
    pub hotspot_y: u32,
    pub bgra: &'a [u8],
    /// What the server sent, for diagnosis (decoded or not).
    pub source: PointerSource,
}

/// A pointer shape as the server sent it: its size, colour depth and mask lengths.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PointerSource {
    pub width: u32,
    pub height: u32,
    pub xor_bpp: u32,
    pub xor_len: u32,
    pub and_len: u32,
}

/// Pointer changes from the server. Shapes are created once (`New`) and then shown by
/// id (`Set`) any number of times until `Free`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerUpdate<'a> {
    New { id: u64, image: PointerImage<'a> },
    Free { id: u64 },
    Set { id: u64 },
    Hidden,
    Default,
    /// The server moved the pointer (framebuffer pixels).
    Position { x: u32, y: u32 },
}

/// A clipboard format: a standard Windows id (`CF_UNICODETEXT` = 13, ...) or a
/// registered one, which the sender numbers itself and identifies by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipFormat {
    pub id: u32,
    pub name: Option<String>,
}

/// Clipboard traffic from the server (cliprdr's channel thread). Data slices are only
/// valid during the call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardEvent<'a> {
    /// The channel is up: offer the local formats now with `SessionHandle::clipboard_offer`.
    Ready,
    /// Something was copied on the remote side; these formats are available.
    RemoteFormats(&'a [ClipFormat]),
    /// The answer to `SessionHandle::clipboard_request`; `None` if the server failed it.
    /// `list` names the server's format list it belongs to: a file list is passed to
    /// [`ClipFiles::uris_from_server`](crate::ClipFiles::uris_from_server) with it.
    RemoteData { format: u32, data: Option<&'a [u8]>, list: u64 },
    /// The remote side pastes our clipboard: answer with `SessionHandle::clipboard_respond`.
    DataRequest { format: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisconnectReason {
    /// The local side asked to disconnect.
    Local,
    /// The server ended the session (logoff, admin disconnect, ...). `error_info` is ERRINFO_*.
    Server { error_info: u32 },
    /// The connection failed or broke.
    Error(Error),
}

pub trait Handler: Send + 'static {
    /// Credentials are needed. Return `None` to cancel the connection.
    fn authenticate(&mut self, req: &AuthRequest) -> Option<Credentials> {
        let _ = req;
        None
    }

    /// Asked after [`authenticate`](Self::authenticate) returned `None`: whether that was
    /// giving up after too many rejected sign-ins, which ends the session as a failure
    /// ([`Error::TooManyAttempts`](crate::Error::TooManyAttempts)), rather than the user
    /// cancelling, a local end.
    fn gave_up(&self) -> bool {
        false
    }

    /// Decide whether to trust a server (or gateway) certificate.
    fn verify_certificate(&mut self, cert: &CertificateInfo) -> CertificateDecision {
        let _ = cert;
        CertificateDecision::Reject
    }

    /// The connection is up and signed in as `username` (as given at logon, without the
    /// domain; may be `user@realm`). Comes just before [`connected`](Self::connected).
    /// Not called when no username is known.
    fn signed_in(&mut self, username: &str) {
        let _ = username;
    }

    /// The session is up. Initial desktop size in pixels.
    fn connected(&mut self, width: u32, height: u32) {
        let _ = (width, height);
    }

    /// New pixels are available.
    fn frame(&mut self, frame: &Frame<'_>) {
        let _ = frame;
    }

    /// Where this computer is, for location redirection (MS-RDPELOC): asked when the
    /// server's location channel is ready. `None` sends nothing. Called on the
    /// dynamic-channel thread. Default: none.
    fn location(&mut self) -> Option<Position> {
        None
    }

    /// True to get the graphics pipeline as [`GfxFrame`](crate::GfxFrame)s for the GPU
    /// instead of drawn frames (asked once, when the channel connects; video
    /// redirection is then off, since it draws through GDI). Default: no.
    fn gpu_pipeline(&self) -> bool {
        false
    }

    /// Play remote audio through [`audio_output`](Self::audio_output) instead of
    /// FreeRDP's own PulseAudio backend: `Some(target_ms)`, the jitter buffer target
    /// (asked once, before connecting; only when the settings turn playback on).
    /// Default: no.
    fn audio_target_ms(&self) -> Option<u32> {
        None
    }

    /// The sound quality to ask the server for (MS-RDPEA's Quality Mode PDU, as the
    /// file's `audioqualitymode`): 0 lets the server adjust to the connection, 1 is
    /// medium, 2 high. Asked with [`audio_target_ms`](Self::audio_target_ms). Default: 0,
    /// mstsc's (FreeRDP's own is 2).
    fn audio_quality(&self) -> u16 {
        0
    }

    /// A playback device for the sound channel, when
    /// [`audio_target_ms`](Self::audio_target_ms) is set (once per channel instance,
    /// on its thread). `None` fails the channel.
    fn audio_output(&mut self) -> Option<Box<dyn crate::AudioOutput>> {
        None
    }

    /// One frame of graphics-pipeline ops (dynamic-channel thread), when
    /// [`gpu_pipeline`](Self::gpu_pipeline) is on. The default drops them.
    fn gfx_frame(&mut self, frame: crate::GfxFrame) {
        let _ = frame;
    }

    /// The server changed the desktop size. The next frame covers the new size.
    fn desktop_resized(&mut self, width: u32, height: u32) {
        let _ = (width, height);
    }

    /// Server pointer shape changes (session thread). The image data is only valid during
    /// the call. The default ignores them, leaving the local cursor as is.
    fn pointer(&mut self, update: PointerUpdate<'_>) {
        let _ = update;
    }

    /// RemoteApp: a window or channel event (see [`RailEvent`](crate::RailEvent)).
    /// Window orders come on the session thread, the rest on the rail channel's.
    fn rail(&mut self, ev: crate::RailEvent) {
        let _ = ev;
    }

    /// Clipboard redirection (only when the clipboard is redirected). The default ignores
    /// it: nothing local is offered, so the server never asks for data.
    fn clipboard(&mut self, ev: ClipboardEvent<'_>) {
        let _ = ev;
    }

    /// Keyboard LEDs from the server (scroll/num/caps/kana lock bits).
    fn keyboard_indicators(&mut self, flags: u16) {
        let _ = flags;
    }

    /// Show an RD Gateway message. Return `true` to continue. When `consent_mandatory`
    /// is set, `true` means the user accepted the terms. `false` ends the session (no
    /// auto-reconnect). The default accepts only messages that need no consent.
    fn gateway_message(&mut self, msg: &GatewayMessage) -> bool {
        !msg.consent_mandatory
    }

    /// Pick the smart card certificate to log on with, or `None` to cancel. The default
    /// takes the only certificate when there is exactly one.
    fn choose_smartcard(&mut self, certs: &[SmartcardCert], gateway: bool) -> Option<usize> {
        let _ = gateway;
        (certs.len() == 1).then_some(0)
    }

    /// The credentials given are known to be good: checked by NLA (CredSSP) before
    /// [`connected`](Self::connected), or, without NLA, the server reported the user
    /// signed in (Save Session Info). Until then a password typed for a server without
    /// NLA may be wrong (Windows then shows its own sign-in screen). May come more than
    /// once.
    fn logged_on(&mut self) {}

    /// Logon progress or error reported by the server.
    fn logon_error(&mut self, err: &LogonError) {
        let _ = err;
    }

    /// The connection broke and auto-reconnect is about to try again (session thread):
    /// attempt `attempt` (from 1) of `max`. Frames and acknowledgements of the old
    /// connection are void; the session's input is dropped until it is back.
    fn reconnecting(&mut self, attempt: u32, max: u32) {
        let _ = (attempt, max);
    }

    /// Auto-reconnect succeeded: the session is back on a new connection, same desktop.
    fn reconnected(&mut self) {}

    /// The session ended. Called once, last.
    fn disconnected(&mut self, reason: DisconnectReason) {
        let _ = reason;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Defaults;
    impl Handler for Defaults {}

    #[test]
    fn debug_never_shows_the_password() {
        let c = Credentials {
            username: Some("alice".into()),
            domain: None,
            password: Some("hunter2".into()),
        };
        let s = format!("{c:?}");
        assert!(s.contains("alice") && s.contains("<redacted>") && !s.contains("hunter2"), "{s}");
    }

    #[test]
    fn defaults_fail_closed() {
        let mut h = Defaults;
        let consent = GatewayMessage {
            is_consent: true,
            text: "terms".into(),
            display_mandatory: true,
            consent_mandatory: true,
        };
        assert!(!h.gateway_message(&consent));
        assert!(h.gateway_message(&GatewayMessage { consent_mandatory: false, ..consent }));
        let cert = |r: &str| SmartcardCert { reader: r.into(), subject: String::new(), issuer: String::new(), upn: String::new() };
        assert_eq!(h.choose_smartcard(&[cert("a")], false), Some(0));
        assert_eq!(h.choose_smartcard(&[cert("a"), cert("b")], false), None);
        let info = CertificateInfo {
            host: "h".into(),
            port: 3389,
            common_name: String::new(),
            subject: String::new(),
            issuer: String::new(),
            fingerprint: String::new(),
            fingerprint_is_pem: false,
            changed: false,
            old_subject: None,
            old_issuer: None,
            old_fingerprint: None,
            mismatch: false,
            gateway: false,
            redirect: false,
        };
        assert_eq!(h.verify_certificate(&info), CertificateDecision::Reject);
        assert!(h.authenticate(&AuthRequest { reason: AuthReason::Nla, host: None, username: None, domain: None, has_password: false, retry: false }).is_none());
    }
}
