//! A server is reached once before the library connects: whether its port speaks TLS,
//! and what certificate it shows there.
//!
//! The library judges certificates itself and only says yes or no; ours are the user's to
//! judge where they don't verify. So the handshake is made here first, with nothing sent
//! after it, and the library is then held to the public key it found ([`crate::Session`]).

use std::cell::Cell;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use remote::NoTunnel;
use tls::Certificate;

/// What a server's port speaks.
#[derive(Debug, PartialEq, Eq)]
pub enum Reached {
    /// It is a socket on this computer.
    Local,
    /// Something, and not TLS.
    Plain,
    /// The same, at the end of a tunnel: the socket that leads there.
    Through(PathBuf),
    Tls {
        /// The certificate, when it doesn't verify.
        doubtful: Option<Certificate>,
        /// Its public key, DER.
        public_key: Vec<u8>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Unreached {
    /// The way through another computer isn't there.
    Tunnel(NoTunnel),
    /// Nobody there, and why.
    Connect(String),
    /// The proxy didn't connect us, and what it said.
    Proxy(String),
    /// It took the connection and said nothing.
    Silent,
    /// It speaks TLS, and there is no agreeing with it.
    Tls(String),
}

/// A stream that remembers the first byte it read.
struct Heard<S> {
    stream: S,
    first: Rc<Cell<Option<u8>>>,
}

impl<S: Read> Read for Heard<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.stream.read(buf)?;
        if n > 0 && self.first.get().is_none() {
            self.first.set(Some(buf[0]));
        }
        Ok(n)
    }
}

impl<S: Write> Write for Heard<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// What a TLS server answers with: a handshake's record, or an alert's.
const TLS_RECORDS: [u8; 2] = [0x16, 0x15];

/// The way to a server, and what its certificate is checked for.
#[derive(Debug, Clone, Default)]
pub struct Way {
    /// An HTTP proxy to go through (its name and port).
    pub proxy: Option<(String, u16)>,
    /// The only authorities the server's certificate may be from (DER); none for the
    /// system's.
    pub authorities: Vec<Vec<u8>>,
    /// Another computer to go through, whose socket stands for the server's port.
    pub tunnel: Option<Arc<dyn remote::Tunnel>>,
    /// Whom the certificate must be for (`O=Lab,CN=node.example`), instead of the host.
    pub subject: Option<String>,
}

/// Reach `host` at `port`, or the socket whose path `host` is.
pub fn reach(host: &str, port: u16, way: &Way, patience: Duration) -> Result<Reached, Unreached> {
    let failed = |e: io::Error| Unreached::Connect(e.to_string());
    if let Some(tunnel) = &way.tunnel {
        return through(tunnel.as_ref(), host, port, way, patience);
    }
    if host.starts_with('/') {
        return std::os::unix::net::UnixStream::connect(host).map(|_| Reached::Local).map_err(failed);
    }
    let until = Instant::now() + patience;
    let first = way.proxy.as_ref().map_or((host, port), |(host, port)| (host.as_str(), *port));
    let addresses: Vec<_> = first.to_socket_addrs().map_err(failed)?.collect();
    let mut stream = any(&addresses, until).map_err(failed)?;
    // (One that took its time to be there still has some to answer: see [`longest`].)
    limit(&stream, until.saturating_duration_since(Instant::now()).max(patience / 2))?;
    if way.proxy.is_some() {
        ask_proxy(&mut stream, host, port)?;
    }
    let first = Rc::new(Cell::new(None));
    speaks(Heard { stream, first: first.clone() }, &first, host, way)
}

/// How long [`reach`] takes at the most with this patience, but for a server that answers
/// by drops.
pub fn longest(patience: Duration) -> Duration {
    patience * 3 / 2
}

/// A connection to the first of a name's `addresses` that takes one. What is left until
/// `until` is shared among those not tried yet: one may be dead without a word.
fn any(addresses: &[SocketAddr], until: Instant) -> io::Result<TcpStream> {
    let mut last = io::Error::other("the name has no address");
    for (i, address) in addresses.iter().enumerate() {
        let left = until.saturating_duration_since(Instant::now()) / (addresses.len() - i) as u32;
        // (No time at all is an error of its own.)
        match TcpStream::connect_timeout(address, left.max(Duration::from_millis(1))) {
            Ok(stream) => return Ok(stream),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Reach the server at the end of `tunnel`. The library takes no TLS through a socket.
fn through(tunnel: &dyn remote::Tunnel, host: &str, port: u16, way: &Way, patience: Duration) -> Result<Reached, Unreached> {
    let socket = tunnel.socket(port).map_err(Unreached::Tunnel)?;
    let failed = |e: io::Error| Unreached::Connect(e.to_string());
    let stream = std::os::unix::net::UnixStream::connect(&socket).map_err(failed)?;
    stream.set_read_timeout(Some(patience)).and_then(|()| stream.set_write_timeout(Some(patience))).map_err(failed)?;
    let first = Rc::new(Cell::new(None));
    let found = speaks(Heard { stream, first: first.clone() }, &first, host, way);
    // (It takes the stream before it knows whether the server does.)
    if let Some(why) = tunnel.trouble(first.get().is_none()) {
        return Err(Unreached::Connect(why));
    }
    match found? {
        Reached::Plain => Ok(Reached::Through(socket)),
        _ => Err(Unreached::Tls("through an SSH tunnel only a port without TLS can be used, which the tunnel encrypts".into())),
    }
}

fn limit(stream: &TcpStream, patience: Duration) -> Result<(), Unreached> {
    let limits = stream.set_read_timeout(Some(patience)).and_then(|()| stream.set_write_timeout(Some(patience)));
    limits.map_err(|e| Unreached::Connect(e.to_string()))
}

/// The longest answer read from a proxy.
const MAX_ANSWER: usize = 8 << 10;

/// Have the proxy at the other end of `stream` connect it to `host` (HTTP's CONNECT, as
/// GLib asks it for the library afterwards). Proxmox's reads the ticket that `host` is
/// from the Host line, so that says the same.
fn ask_proxy(stream: &mut (impl Read + Write), host: &str, port: u16) -> Result<(), Unreached> {
    let to = if host.parse::<std::net::Ipv6Addr>().is_ok() { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
    let failed = |e: io::Error| match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => Unreached::Proxy("no answer".into()),
        _ => Unreached::Proxy(e.to_string()),
    };
    stream.write_all(format!("CONNECT {to} HTTP/1.0\r\nHost: {to}\r\nProxy-Connection: keep-alive\r\n\r\n").as_bytes()).map_err(failed)?;
    // A byte at a time: what follows the empty line is the server's.
    let (mut answer, mut byte) = (Vec::new(), [0u8]);
    while !answer.ends_with(b"\r\n\r\n") && !answer.ends_with(b"\n\n") {
        if answer.len() == MAX_ANSWER || stream.read(&mut byte).map_err(failed)? == 0 {
            return Err(Unreached::Proxy("it doesn't answer as an HTTP proxy does".into()));
        }
        answer.push(byte[0]);
    }
    let answer = String::from_utf8_lossy(&answer);
    let said = answer.lines().next().unwrap_or_default();
    match said.strip_prefix("HTTP/").and_then(|s| s.split_once(' ')) {
        Some((_, code)) if code.starts_with('2') => Ok(()),
        Some((_, code)) => Err(Unreached::Proxy(code.chars().filter(|c| !c.is_control()).take(200).collect())),
        None => Err(Unreached::Proxy("it doesn't answer as an HTTP proxy does".into())),
    }
}

fn speaks<S: Read + Write>(stream: Heard<S>, first: &Cell<Option<u8>>, host: &str, way: &Way) -> Result<Reached, Unreached> {
    let expected = tls::Expected { only: &way.authorities, subject: way.subject.as_deref(), ..Default::default() };
    match tls::connect_to(stream, host, &expected) {
        Ok(mut met) => {
            let _ = met.stream.shutdown();
            Ok(Reached::Tls { doubtful: met.doubtful, public_key: met.public_key })
        }
        Err(tls::Error::Silent) => Err(Unreached::Silent),
        Err(tls::Error::Failed(why)) if first.get().is_some_and(|b| TLS_RECORDS.contains(&b)) => Err(Unreached::Tls(why)),
        // (A SPICE port without TLS answers that this was no SPICE, or hangs up. What
        // else it may be, the library finds out.)
        Err(tls::Error::Failed(_)) => Ok(Reached::Plain),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    const PATIENCE: Duration = Duration::from_millis(500);

    /// A proxy that answers one connection with `says`, and then is whatever `then` does:
    /// its port, and what it was asked.
    fn proxy(says: &'static [u8], then: impl FnOnce(TcpStream) + Send + 'static) -> (u16, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let serving = std::thread::spawn(move || {
            let mut stream = listener.accept().unwrap().0;
            let mut asked = Vec::new();
            while !asked.ends_with(b"\r\n\r\n") {
                let mut b = [0];
                stream.read_exact(&mut b).unwrap();
                asked.push(b[0]);
            }
            stream.write_all(says).unwrap();
            then(stream);
            String::from_utf8(asked).unwrap()
        });
        (port, serving)
    }

    fn through(port: u16, way: Way) -> Way {
        Way { proxy: Some(("127.0.0.1".into(), port)), ..way }
    }

    /// An address that drops what is sent to it, as a name's IPv6 one may, leaves time for
    /// the next.
    #[test]
    fn a_dead_address_isnt_all_there_is() {
        use std::os::fd::AsRawFd;
        // (A listener whose queue is full answers nobody.)
        let dead = TcpListener::bind("127.0.0.1:0").unwrap();
        // SAFETY: our listening socket, given a shorter queue.
        assert_eq!(unsafe { libc::listen(dead.as_raw_fd(), 0) }, 0);
        let gone = dead.local_addr().unwrap();
        let _fills = TcpStream::connect(gone).unwrap();
        let alive = TcpListener::bind("127.0.0.1:0").unwrap();
        let there = alive.local_addr().unwrap();
        let started = Instant::now();
        assert_eq!(any(&[gone, there], started + PATIENCE).unwrap().peer_addr().unwrap(), there);
        assert!(started.elapsed() >= PATIENCE / 3 && started.elapsed() < PATIENCE, "{:?}", started.elapsed());
        assert_eq!(any(&[gone], Instant::now() + PATIENCE).unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(any(&[], Instant::now()).is_err());
    }

    #[test]
    fn a_server_is_reached_through_a_proxy() {
        let (signed, authority) = tls::testing::Identity::with_authority("node.test");
        let acceptor = signed.acceptor();
        let (port, asked) = proxy(b"HTTP/1.0 200 OK\r\nServer: x\r\n\r\n", move |s| drop(acceptor.accept(s)));
        let way = through(port, Way { authorities: vec![authority.certificate], subject: Some("CN=node.test".into()), ..Way::default() });
        let reached = reach("pvespiceproxy:1:100:pve::ab", 61000, &way, PATIENCE);
        assert!(matches!(reached, Ok(Reached::Tls { doubtful: None, .. })), "{reached:?}");
        // (Proxmox reads the Host line.)
        assert!(asked.join().unwrap().starts_with("CONNECT pvespiceproxy:1:100:pve::ab:61000 HTTP/1.0\r\nHost: pvespiceproxy:1:100:pve::ab:61000\r\n"));
        let (port, asked) = proxy(b"HTTP/1.1 200 Connection established\n\nREDQ", drop);
        assert_eq!(reach("fd00::5", 5900, &through(port, Way::default()), PATIENCE), Ok(Reached::Plain));
        assert!(asked.join().unwrap().contains("Host: [fd00::5]:5900\r\n"));
    }

    #[test]
    fn a_proxy_that_refuses_is_quoted() {
        let refused = |says: &'static [u8], wait: bool| {
            let (port, asked) = proxy(says, move |s| {
                if wait {
                    std::thread::sleep(PATIENCE * 2);
                }
                drop(s);
            });
            let got = reach("h", 1, &through(port, Way::default()), PATIENCE);
            asked.join().unwrap();
            match got {
                Err(Unreached::Proxy(why)) => why,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(refused(b"HTTP/1.0 401 invalid ticket\r\nA: b\r\n\r\ninvalid ticket", false), "401 invalid ticket");
        assert_eq!(refused(b"SSH-2.0-x\r\n\r\n", false), "it doesn't answer as an HTTP proxy does");
        assert_eq!(refused(b"HTTP/1.0 200", false), "it doesn't answer as an HTTP proxy does");
        assert_eq!(refused(b"", true), "no answer");
    }
}
