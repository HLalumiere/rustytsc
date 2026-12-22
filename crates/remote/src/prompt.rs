//! What a prompt answers: credentials, and whether to trust a server's certificate.

use zeroize::Zeroize;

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
    /// Trust and store with the module's known hosts (RDP: FreeRDP's known_hosts).
    AcceptPermanently,
    AcceptThisSession,
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
