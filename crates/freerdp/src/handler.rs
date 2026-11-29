//! Callbacks a front-end implements. Every method runs on the session thread, so a
//! UI must hand the work off to its own thread (and block for prompt answers).

use crate::Error;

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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Credentials {
    pub username: Option<String>,
    pub domain: Option<String>,
    pub password: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthRequest {
    pub reason: AuthReason,
    /// Current values, used to pre-fill a prompt.
    pub username: Option<String>,
    pub domain: Option<String>,
    /// True if a password is already set, i.e. this is a retry after a failure.
    pub has_password: bool,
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

    /// Decide whether to trust a server (or gateway) certificate.
    fn verify_certificate(&mut self, cert: &CertificateInfo) -> CertificateDecision {
        let _ = cert;
        CertificateDecision::Reject
    }

    /// The session is up. Initial desktop size in pixels.
    fn connected(&mut self, width: u32, height: u32) {
        let _ = (width, height);
    }

    /// New pixels are available.
    fn frame(&mut self, frame: &Frame<'_>) {
        let _ = frame;
    }

    /// The server changed the desktop size. The next frame covers the new size.
    fn desktop_resized(&mut self, width: u32, height: u32) {
        let _ = (width, height);
    }

    /// Keyboard LEDs from the server (scroll/num/caps/kana lock bits).
    fn keyboard_indicators(&mut self, flags: u16) {
        let _ = flags;
    }

    /// The session ended. Called once, last.
    fn disconnected(&mut self, reason: DisconnectReason) {
        let _ = reason;
    }
}
