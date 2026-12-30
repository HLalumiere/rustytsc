//! TLS as its client, to a server whose certificate the user may judge: what VNC's
//! VeNCrypt and SPICE share. (RDP's TLS is FreeRDP's.)
//!
//! OpenSSL alone would end the handshake over a certificate that doesn't verify. Here it
//! is completed either way, and the caller gets the certificate and what is wrong with it,
//! before anything of ours is sent.

#[cfg(any(test, feature = "testing"))]
pub mod testing;

use std::fmt::Display;
use std::io::{Read, Write};

use openssl::ssl::{HandshakeError, SslConnector, SslMethod, SslStream, SslVerifyMode};
use openssl::x509::{X509NameRef, X509Ref, X509VerifyResult, X509};

/// A server's certificate that OpenSSL didn't verify, for the user to judge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Certificate {
    /// The name we connected to.
    pub host: String,
    /// The certificate itself, DER.
    pub der: Vec<u8>,
    pub common_name: String,
    pub subject: String,
    pub issuer: String,
    /// Its SHA-256 fingerprint, as `aa:bb:…`.
    pub fingerprint: String,
    /// Why it didn't verify, in OpenSSL's words ("self-signed certificate").
    pub problem: String,
    /// It verifies but for another name than `host`.
    pub mismatch: bool,
}

/// Why there is no TLS.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The server said nothing more: the stream ran out of patience.
    #[error("the server didn't answer")]
    Silent,
    /// Anything else, in OpenSSL's words.
    #[error("{0}")]
    Failed(String),
}

fn words(e: impl Display) -> Error {
    Error::Failed(e.to_string())
}

impl<S> From<HandshakeError<S>> for Error {
    fn from(e: HandshakeError<S>) -> Self {
        match e {
            HandshakeError::WouldBlock(_) => Error::Silent,
            HandshakeError::SetupFailure(e) => words(e),
            HandshakeError::Failure(mid) => words(mid.error()),
        }
    }
}

/// A server's side of a TLS connection, as [`connect`] found it.
pub struct Connected<S> {
    pub stream: SslStream<S>,
    /// The certificate, when it doesn't verify.
    pub doubtful: Option<Certificate>,
    /// The certificate's public key, DER (`SubjectPublicKeyInfo`): the server has shown
    /// that it holds the private one.
    pub public_key: Vec<u8>,
}

/// Start TLS over `plain`, for the server `host`. Its certificate is checked against the
/// system's authorities and `roots` (DER), and for `host`.
pub fn connect<S: Read + Write>(plain: S, host: &str, roots: &[Vec<u8>]) -> Result<Connected<S>, Error> {
    let mut builder = SslConnector::builder(SslMethod::tls_client()).map_err(words)?;
    for der in roots {
        let root = X509::from_der(der).map_err(words)?;
        builder.cert_store_mut().add_cert(root).map_err(words)?;
    }
    // The chain is still checked, and the result kept: with it the user decides, where
    // OpenSSL alone would only end the handshake.
    builder.set_verify(SslVerifyMode::NONE);
    let ssl = builder.build().configure().and_then(|c| c.into_ssl(host)).map_err(words)?;
    let stream = ssl.connect(plain)?;
    let Some(shown) = stream.ssl().peer_certificate() else {
        return Err(Error::Failed("the server showed no certificate".into()));
    };
    let verified = stream.ssl().verify_result();
    let doubtful = if verified == X509VerifyResult::OK { None } else { Some(certificate(&shown, host, verified).map_err(words)?) };
    let public_key = shown.public_key().and_then(|k| k.public_key_to_der()).map_err(words)?;
    Ok(Connected { stream, doubtful, public_key })
}

fn certificate(cert: &X509Ref, host: &str, verified: X509VerifyResult) -> Result<Certificate, openssl::error::ErrorStack> {
    let digest = cert.digest(openssl::hash::MessageDigest::sha256())?;
    let common_name = cert.subject_name().entries_by_nid(openssl::nid::Nid::COMMONNAME).next().and_then(|e| e.data().to_string().ok()).unwrap_or_default();
    Ok(Certificate {
        host: host.to_owned(),
        der: cert.to_der()?,
        common_name,
        subject: one_line(cert.subject_name()),
        issuer: one_line(cert.issuer_name()),
        fingerprint: digest.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":"),
        problem: verified.error_string().to_owned(),
        mismatch: matches!(verified.as_raw(), 62 | 64),
    })
}

/// A name's one-line form.
fn one_line(name: &X509NameRef) -> String {
    name.entries()
        .map(|e| {
            let key = e.object().nid().short_name().unwrap_or("?");
            let value = e.data().to_string().unwrap_or_default();
            format!("{key}={value}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::testing::Identity;
    use super::*;
    use std::os::unix::net::UnixStream;

    fn meet(shows: &Identity, with: &[&Identity], roots: &[Vec<u8>], host: &str) -> Result<Connected<UnixStream>, Error> {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let acceptor = shows.acceptor_with(with);
        let serving = std::thread::spawn(move || drop(acceptor.accept(theirs)));
        let met = connect(ours, host, roots);
        serving.join().unwrap();
        met
    }

    #[test]
    fn a_certificate_is_the_users_to_judge_only_when_it_doesnt_verify() {
        let (signed, authority) = Identity::with_authority("a.test");
        let roots = [authority.certificate.clone()];
        let good = meet(&signed, &[], &roots, "a.test").unwrap();
        assert!(good.doubtful.is_none());
        // Its public key, as the certificate has it.
        let key = X509::from_der(&signed.certificate).unwrap().public_key().unwrap().public_key_to_der().unwrap();
        assert_eq!(good.public_key, key);
        // Under another name, and with nobody we know behind it.
        let other = meet(&signed, &[], &roots, "b.test").unwrap().doubtful.unwrap();
        assert!(other.mismatch && other.host == "b.test" && other.common_name == "a.test" && other.der == signed.certificate);
        let unknown = meet(&signed, &[&authority], &[], "a.test").unwrap().doubtful.unwrap();
        assert!(!unknown.mismatch && unknown.issuer == "CN=the test's certificate authority" && unknown.fingerprint.len() == 95, "{unknown:?}");
    }

    #[test]
    fn a_server_that_says_nothing_is_told_from_one_that_fails() {
        let (ours, _theirs) = UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(std::time::Duration::from_millis(50))).unwrap();
        assert_eq!(connect(ours, "a.test", &[]).err(), Some(Error::Silent));
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        theirs.write_all(b"RFB 003.008\n").unwrap();
        assert!(matches!(connect(ours, "a.test", &[]).err(), Some(Error::Failed(_))));
    }
}
