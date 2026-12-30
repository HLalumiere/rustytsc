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
use openssl::x509::store::X509StoreBuilder;
use openssl::x509::{X509Name, X509NameRef, X509Ref, X509VerifyResult, X509};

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
    connect_to(plain, host, &Expected { roots, ..Expected::default() })
}

/// What a server's certificate is checked for.
#[derive(Debug, Clone, Copy, Default)]
pub struct Expected<'a> {
    /// Authorities (DER) besides the system's.
    pub roots: &'a [Vec<u8>],
    /// The only authorities (DER), when there are any: neither the system's nor `roots`.
    pub only: &'a [Vec<u8>],
    /// Whom it must be for ([`names`]), instead of the computer's name.
    pub subject: Option<&'a str>,
}

/// The certificates in `pem`, DER.
pub fn from_pem(pem: &str) -> Result<Vec<Vec<u8>>, String> {
    let all = X509::stack_from_pem(pem.as_bytes()).map_err(|e| e.to_string())?;
    all.iter().map(|c| c.to_der().map_err(|e| e.to_string())).collect()
}

/// Certificates (DER) in PEM, one after another.
pub fn to_pem(all: &[Vec<u8>]) -> Vec<u8> {
    all.iter().filter_map(|der| X509::from_der(der).and_then(|c| c.to_pem()).ok()).flatten().collect()
}

/// A certificate's subject as people write it: `OU=PVE Cluster Node,CN=a.example`, in the
/// certificate's order, a backslash before a comma or a backslash that is part of a name.
fn names(subject: &str) -> Result<X509Name, String> {
    let (mut parts, mut quoted) = (vec![String::new()], false);
    for c in subject.chars() {
        match c {
            '\\' if !quoted => quoted = true,
            ',' if !quoted => parts.push(String::new()),
            _ => {
                quoted = false;
                parts.last_mut().expect("never empty").push(c);
            }
        }
    }
    let mut name = X509Name::builder().map_err(|e| e.to_string())?;
    for part in &parts {
        let (key, value) = part.split_once('=').ok_or_else(|| format!("{} is no name in a certificate", part.trim().escape_default()))?;
        name.append_entry_by_text(key.trim(), value.trim()).map_err(|_| format!("{} is no name in a certificate", part.trim().escape_default()))?;
    }
    Ok(name.build())
}

/// [`connect`], with what is `expected` of the certificate.
pub fn connect_to<S: Read + Write>(plain: S, host: &str, expected: &Expected<'_>) -> Result<Connected<S>, Error> {
    let subject = expected.subject.map(names).transpose().map_err(Error::Failed)?;
    let mut builder = SslConnector::builder(SslMethod::tls_client()).map_err(words)?;
    if expected.only.is_empty() {
        for der in expected.roots {
            let root = X509::from_der(der).map_err(words)?;
            builder.cert_store_mut().add_cert(root).map_err(words)?;
        }
    } else {
        let mut store = X509StoreBuilder::new().map_err(words)?;
        for der in expected.only {
            store.add_cert(X509::from_der(der).map_err(words)?).map_err(words)?;
        }
        builder.set_cert_store(store.build());
    }
    // The chain is still checked, and the result kept: with it the user decides, where
    // OpenSSL alone would only end the handshake.
    builder.set_verify(SslVerifyMode::NONE);
    // (A server known by its subject is under a name that may be none of the network's.)
    let by_name = subject.is_none();
    let ssl = builder.build().configure().and_then(|c| c.use_server_name_indication(by_name).verify_hostname(by_name).into_ssl(host)).map_err(words)?;
    let stream = ssl.connect(plain)?;
    let Some(shown) = stream.ssl().peer_certificate() else {
        return Err(Error::Failed("the server showed no certificate".into()));
    };
    let verified = stream.ssl().verify_result();
    let mut doubtful = if verified == X509VerifyResult::OK { None } else { Some(certificate(&shown, host, verified).map_err(words)?) };
    if let (None, Some(subject)) = (&doubtful, &subject) {
        if shown.subject_name().try_cmp(subject).map_err(words)?.is_ne() {
            let problem = format!("it is for {}, not for {}", one_line(shown.subject_name()), one_line(subject));
            doubtful = Some(Certificate { problem, mismatch: true, ..certificate(&shown, host, verified).map_err(words)? });
        }
    }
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
    fn a_server_can_be_known_by_its_subject_and_one_authority() {
        let (signed, authority) = Identity::with_authority("node.test");
        let (stranger, others) = Identity::with_authority("node.test");
        let meet = |shows: &Identity, only: &[Vec<u8>], subject: &str| {
            let (ours, theirs) = UnixStream::pair().unwrap();
            let acceptor = shows.acceptor();
            let serving = std::thread::spawn(move || drop(acceptor.accept(theirs)));
            // (Proxmox's: a ticket where the computer's name goes.)
            let met = connect_to(ours, "pvespiceproxy:1:100:pve::ab", &Expected { only, subject: Some(subject), ..Expected::default() });
            serving.join().unwrap();
            met.map(|m| m.doubtful)
        };
        let pem = authority.pem();
        let only = from_pem(std::str::from_utf8(&pem).unwrap()).unwrap();
        assert_eq!(only, std::slice::from_ref(&authority.certificate));
        assert_eq!(from_pem(std::str::from_utf8(&to_pem(&only)).unwrap()).unwrap(), only);
        assert_eq!(meet(&signed, &only, "CN=node.test"), Ok(None));
        assert_eq!(meet(&signed, &only, " CN = Node.test "), Ok(None));
        let other = meet(&signed, &only, "O=Lab\\, Ltd,CN=node.test").unwrap().unwrap();
        assert!(other.mismatch && other.problem == "it is for CN=node.test, not for O=Lab, Ltd, CN=node.test", "{other:?}");
        // Someone else's authority, whatever the name.
        assert!(!meet(&stranger, &only, "CN=node.test").unwrap().unwrap().mismatch);
        assert_eq!(meet(&stranger, &[others.certificate], "CN=node.test"), Ok(None));
        assert!(meet(&signed, &only, "node.test").is_err() && from_pem("nothing").is_ok_and(|c| c.is_empty()));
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
