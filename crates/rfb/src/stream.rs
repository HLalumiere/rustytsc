//! The connection's bytes, as they are or inside TLS: a security type may wrap the
//! stream in the middle of the handshake.
use crate::error::{protocol, Error, Result};
use crate::security::eax::{AesStream, Key};
use openssl::ssl::{HandshakeError, SslConnector, SslMethod, SslStream, SslVerifyMode};
use openssl::x509::{X509VerifyResult, X509};
use std::io::{self, Read, Write};

/// The stream under a connection.
pub enum Stream<S> {
    Plain(S),
    /// Inside TLS (VeNCrypt's X509 types, and its TLS types, which show no certificate).
    Tls(Box<SslStream<S>>),
    /// As AES-EAX messages (the RSA-AES types).
    Aes(Box<AesStream<S>>),
    /// Between the two, while TLS is being set up; and after it failed.
    Gone,
}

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

fn gone() -> io::Error {
    io::Error::new(io::ErrorKind::NotConnected, "the stream is gone")
}

impl<S: Read + Write> Read for Stream<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(buf),
            Stream::Tls(s) => s.read(buf),
            Stream::Aes(s) => s.read(buf),
            Stream::Gone => Err(gone()),
        }
    }
}

impl<S: Read + Write> Write for Stream<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(buf),
            Stream::Tls(s) => s.write(buf),
            Stream::Aes(s) => s.write(buf),
            Stream::Gone => Err(gone()),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(s) => s.flush(),
            Stream::Aes(s) => s.flush(),
            Stream::Gone => Err(gone()),
        }
    }
}

/// The cipher suites of TLS without a certificate, as OpenSSL names them: the anonymous
/// key exchanges with AES, GCM first. OpenSSL leaves them out above security level 0,
/// which is therefore set, for this one handshake.
pub(crate) const ANONYMOUS: &str = "aNULL+AESGCM:aNULL+AES:!eNULL:@SECLEVEL=0";

/// The smallest Diffie-Hellman key taken in such an exchange (what OpenSSL asks at its
/// usual security level).
pub(crate) const ANONYMOUS_DH_BITS: u32 = 2048;

fn tls<T, E: std::fmt::Display>(r: std::result::Result<T, E>) -> Result<T> {
    r.map_err(|e| Error::Tls(e.to_string()))
}

/// Why a TLS handshake failed: a server that says nothing more is no fault of TLS (its
/// socket ran out of patience).
fn failed<S>(e: HandshakeError<S>) -> Error {
    match e {
        HandshakeError::WouldBlock(_) => Error::Io(io::ErrorKind::WouldBlock.into()),
        e => Error::Tls(said(e)),
    }
}

/// The same in OpenSSL's words.
fn said<S>(e: HandshakeError<S>) -> String {
    match e {
        HandshakeError::SetupFailure(e) => e.to_string(),
        HandshakeError::Failure(mid) | HandshakeError::WouldBlock(mid) => mid.error().to_string(),
    }
}

/// A name's one-line form.
fn one_line(name: &openssl::x509::X509NameRef) -> String {
    name.entries()
        .map(|e| {
            let key = e.object().nid().short_name().unwrap_or("?");
            let value = e.data().to_string().unwrap_or_default();
            format!("{key}={value}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

impl<S: Read + Write> Stream<S> {
    /// The stream under the layers, while there is one.
    /// Bytes already taken off the stream and decrypted, not read yet.
    pub(crate) fn pending(&self) -> usize {
        match self {
            Stream::Tls(s) => s.ssl().pending(),
            Stream::Aes(s) => s.pending(),
            Stream::Plain(_) | Stream::Gone => 0,
        }
    }
    pub(crate) fn inner(&self) -> Option<&S> {
        match self {
            Stream::Plain(s) => Some(s),
            Stream::Tls(s) => Some(s.get_ref()),
            Stream::Aes(s) => Some(s.get_ref()),
            Stream::Gone => None,
        }
    }

    /// Whether the session's bytes are encrypted.
    pub fn encrypted(&self) -> bool {
        matches!(self, Stream::Tls(_) | Stream::Aes(_))
    }

    /// From here, AES-EAX messages, with a key for each direction.
    pub(crate) fn start_aes(&mut self, sending: Key, receiving: Key) -> Result<()> {
        let Stream::Plain(plain) = std::mem::replace(self, Stream::Gone) else {
            return protocol("encryption started twice");
        };
        *self = Stream::Aes(Box::new(AesStream::new(plain, sending, receiving)));
        Ok(())
    }

    /// From here, the stream as it is again (the type that encrypts the sign-in alone).
    pub(crate) fn end_aes(&mut self) -> Result<()> {
        let Stream::Aes(aes) = std::mem::replace(self, Stream::Gone) else {
            return protocol("encryption ended that never started");
        };
        match aes.into_inner() {
            Some(plain) => *self = Stream::Plain(plain),
            None => return protocol("more in its last encrypted message than the sign-in"),
        }
        Ok(())
    }

    /// Start TLS as its client, for the server `host`. The server's certificate is
    /// checked against the system's authorities and `roots` (DER), and for `host`.
    /// Returns `None` when it verifies, else the certificate for the user to judge: the
    /// handshake completes either way, and nothing of ours has been sent through it yet.
    pub(crate) fn start_tls(&mut self, host: &str, roots: &[Vec<u8>]) -> Result<Option<Certificate>> {
        let Stream::Plain(plain) = std::mem::replace(self, Stream::Gone) else {
            return Err(Error::Tls("TLS was started twice".into()));
        };
        let mut builder = tls(SslConnector::builder(SslMethod::tls_client()))?;
        for der in roots {
            let root = tls(X509::from_der(der))?;
            tls(builder.cert_store_mut().add_cert(root))?;
        }
        // The chain is still checked, and the result kept: with it the user decides,
        // where OpenSSL alone would only end the handshake.
        builder.set_verify(SslVerifyMode::NONE);
        let config = tls(tls(builder.build().configure())?.into_ssl(host))?;
        let stream = config.connect(plain).map_err(failed)?;
        let verified = stream.ssl().verify_result();
        let found = match stream.ssl().peer_certificate() {
            Some(_) if verified == X509VerifyResult::OK => None,
            Some(cert) => {
                let digest = tls(cert.digest(openssl::hash::MessageDigest::sha256()))?;
                let common_name = cert
                    .subject_name()
                    .entries_by_nid(openssl::nid::Nid::COMMONNAME)
                    .next()
                    .and_then(|e| e.data().to_string().ok())
                    .unwrap_or_default();
                Some(Certificate {
                    host: host.to_owned(),
                    der: tls(cert.to_der())?,
                    common_name,
                    subject: one_line(cert.subject_name()),
                    issuer: one_line(cert.issuer_name()),
                    fingerprint: digest.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":"),
                    problem: verified.error_string().to_owned(),
                    mismatch: matches!(verified.as_raw(), 62 | 64),
                })
            }
            None => return Err(Error::Tls("the server showed no certificate".into())),
        };
        *self = Stream::Tls(Box::new(stream));
        Ok(found)
    }

    /// Start TLS as its client with a server that shows no certificate (VeNCrypt's TLS
    /// types): the key exchange is anonymous, so the session can't be read along the
    /// way, and nothing says who is at the other end. TLS 1.2, which is the last that
    /// has such an exchange, with AES; a Diffie-Hellman key under [`ANONYMOUS_DH_BITS`]
    /// bits is refused.
    pub(crate) fn start_tls_unchecked(&mut self) -> Result<()> {
        use openssl::ssl::{SslContext, SslVersion};
        let Stream::Plain(plain) = std::mem::replace(self, Stream::Gone) else {
            return Err(Error::Tls("TLS was started twice".into()));
        };
        let mut builder = tls(SslContext::builder(SslMethod::tls_client()))?;
        tls(builder.set_min_proto_version(Some(SslVersion::TLS1_2)))?;
        tls(builder.set_max_proto_version(Some(SslVersion::TLS1_2)))?;
        tls(builder.set_cipher_list(ANONYMOUS))?;
        builder.set_verify(SslVerifyMode::NONE);
        let ssl = tls(openssl::ssl::Ssl::new(&builder.build()))?;
        let stream = ssl.connect(plain).map_err(failed)?;
        // OpenSSL's own floor for the key exchange went with its rule against these
        // suites (security level 0): ours is checked here, before anything is sent.
        if let Ok(key) = stream.ssl().peer_tmp_key() {
            if key.id() == openssl::pkey::Id::DH && key.bits() < ANONYMOUS_DH_BITS {
                return Err(Error::Tls(format!("the server's Diffie-Hellman key has {} bits, and under {ANONYMOUS_DH_BITS} isn't taken", key.bits())));
            }
        }
        if stream.ssl().peer_certificate().is_some() {
            return Err(Error::Tls("a certificate in a key exchange that has none".into()));
        }
        *self = Stream::Tls(Box::new(stream));
        Ok(())
    }

    /// Start TLS as its server (the test server's side).
    #[cfg(any(test, feature = "testserver"))]
    pub(crate) fn serve_tls(&mut self, acceptor: &openssl::ssl::SslAcceptor) -> std::result::Result<(), String> {
        let Stream::Plain(plain) = std::mem::replace(self, Stream::Gone) else {
            return Err("TLS was started twice".into());
        };
        *self = Stream::Tls(Box::new(acceptor.accept(plain).map_err(said)?));
        Ok(())
    }
}
