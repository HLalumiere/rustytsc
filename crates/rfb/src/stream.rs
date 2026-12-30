//! The connection's bytes, as they are or inside TLS: a security type may wrap the
//! stream in the middle of the handshake.
use crate::error::{protocol, Error, Result};
use crate::security::eax::{AesStream, Key};
use openssl::ssl::{HandshakeError, SslMethod, SslStream, SslVerifyMode};
use std::io::{self, Read, Write};

/// The stream under a connection.
pub enum Stream<S> {
    Plain(S),
    /// Inside TLS (VeNCrypt's X509 types, and its TLS types, which show no certificate).
    Tls(Box<TlsStream<S>>),
    /// As AES-EAX messages (the RSA-AES types).
    Aes(Box<AesStream<S>>),
    /// Between the two, while TLS is being set up; and after it failed.
    Gone,
}

/// The most one record of TLS holds.
const RECORD: usize = 16 * 1024;

/// A stream inside TLS, with a buffer for what it decrypted: the parser asks for a field
/// at a time, and OpenSSL takes many times as long over a small read as a copy does.
pub struct TlsStream<S> {
    inner: SslStream<S>,
    /// What was decrypted last, read as far as `at`.
    plain: Box<[u8]>,
    at: usize,
    end: usize,
}

impl<S> TlsStream<S> {
    fn new(inner: SslStream<S>) -> Self {
        Self { inner, plain: vec![0; RECORD].into(), at: 0, end: 0 }
    }
    /// Decrypted bytes not read yet, here or in OpenSSL.
    fn pending(&self) -> usize {
        self.end - self.at + self.inner.ssl().pending()
    }
}

impl<S: Read + Write> Read for TlsStream<S> {
    #[inline]
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // (Nothing asked for: nothing waited for.)
        if buf.is_empty() {
            return Ok(0);
        }
        if self.at == self.end {
            // What takes a whole record goes past the buffer.
            if buf.len() >= self.plain.len() {
                return self.inner.read(buf);
            }
            (self.at, self.end) = (0, 0);
            // (One record at the most: this waits for no more than a small read would.)
            self.end = self.inner.read(&mut self.plain)?;
        }
        let n = buf.len().min(self.end - self.at);
        buf[..n].copy_from_slice(&self.plain[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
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
            Stream::Tls(s) => s.inner.write(buf),
            Stream::Aes(s) => s.write(buf),
            Stream::Gone => Err(gone()),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(s) => s.inner.flush(),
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

impl<S: Read + Write> Stream<S> {
    /// The stream under the layers, while there is one.
    /// Bytes already taken off the stream and decrypted, not read yet.
    pub(crate) fn pending(&self) -> usize {
        match self {
            Stream::Tls(s) => s.pending(),
            Stream::Aes(s) => s.pending(),
            Stream::Plain(_) | Stream::Gone => 0,
        }
    }
    pub(crate) fn inner(&self) -> Option<&S> {
        match self {
            Stream::Plain(s) => Some(s),
            Stream::Tls(s) => Some(s.inner.get_ref()),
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
    pub(crate) fn start_tls(&mut self, host: &str, roots: &[Vec<u8>]) -> Result<Option<::tls::Certificate>> {
        let Stream::Plain(plain) = std::mem::replace(self, Stream::Gone) else {
            return Err(Error::Tls("TLS was started twice".into()));
        };
        let connected = ::tls::connect(plain, host, roots).map_err(|e| match e {
            // (Its socket ran out of patience.)
            ::tls::Error::Silent => Error::Io(io::ErrorKind::WouldBlock.into()),
            ::tls::Error::Failed(why) => Error::Tls(why),
        })?;
        *self = Stream::Tls(Box::new(TlsStream::new(connected.stream)));
        Ok(connected.doubtful)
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
        *self = Stream::Tls(Box::new(TlsStream::new(stream)));
        Ok(())
    }

    /// Start TLS as its server (the test server's side).
    #[cfg(any(test, feature = "testserver"))]
    pub(crate) fn serve_tls(&mut self, acceptor: &openssl::ssl::SslAcceptor) -> std::result::Result<(), String> {
        let Stream::Plain(plain) = std::mem::replace(self, Stream::Gone) else {
            return Err("TLS was started twice".into());
        };
        *self = Stream::Tls(Box::new(TlsStream::new(acceptor.accept(plain).map_err(said)?)));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testserver::{Identity, Server};
    use std::os::unix::net::UnixStream;

    /// Both ends of a TLS connection.
    fn tls_pair() -> (Stream<UnixStream>, Stream<UnixStream>) {
        let (ours, theirs) = Server::pair();
        let serving = std::thread::spawn(move || {
            let mut server = Stream::Plain(theirs);
            server.serve_tls(&Identity::self_signed("rfb.test").acceptor()).unwrap();
            server
        });
        let mut client = Stream::Plain(ours);
        client.start_tls("rfb.test", &[]).unwrap();
        (client, serving.join().unwrap())
    }

    #[test]
    fn what_tls_has_decrypted_is_pending_until_it_is_read() {
        let (mut client, mut server) = tls_pair();
        assert_eq!(client.pending(), 0);
        let sent: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        server.write_all(&sent[..10]).unwrap();
        server.write_all(&sent[10..30]).unwrap();
        // A small read takes its record and no more: the next isn't waited for, and
        // what is left of this one is known to be there.
        let mut got = vec![0; sent.len()];
        assert_eq!(client.read(&mut got[..4]).unwrap(), 4);
        assert_eq!(client.pending(), 6);
        assert_eq!(client.read(&mut got[4..14]).unwrap(), 6);
        assert_eq!(client.pending(), 0);
        client.read_exact(&mut got[10..30]).unwrap();
        // Small reads and large ones in turn, across the records' ends: in order.
        let rest = sent[30..].to_vec();
        let sending = std::thread::spawn(move || {
            server.write_all(&rest).unwrap();
            server
        });
        let mut at = 30;
        for size in [1, 40_000, 3, RECORD - 1, RECORD, 7].into_iter().cycle() {
            let to = (at + size).min(got.len());
            client.read_exact(&mut got[at..to]).unwrap();
            at = to;
            if at == got.len() {
                break;
            }
        }
        assert!(got == sent);
        assert_eq!(client.pending(), 0);
        // The end comes after the last bytes, and stays.
        let mut server = sending.join().unwrap();
        server.write_all(b"end").unwrap();
        drop(server);
        assert_eq!(client.read(&mut got[..2]).unwrap(), 2);
        assert_eq!(client.pending(), 1);
        assert_eq!(client.read(&mut got[..2]).unwrap(), 1);
        for _ in 0..2 {
            assert!(!matches!(client.read(&mut got[..2]), Ok(1..)));
            assert_eq!(client.pending(), 0);
        }
    }

    #[test]
    fn a_tls_read_that_ran_out_of_patience_loses_nothing() {
        let (mut client, mut server) = tls_pair();
        client.inner().unwrap().set_read_timeout(Some(std::time::Duration::from_millis(30))).unwrap();
        server.write_all(b"abc").unwrap();
        let mut got = [0; 2];
        client.read_exact(&mut got).unwrap();
        assert_eq!(client.read(&mut got).unwrap(), 1);
        assert_eq!(client.read(&mut got).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(client.pending(), 0);
        server.write_all(b"de").unwrap();
        client.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"de");
    }
}
