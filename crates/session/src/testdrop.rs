//! Live tests only: break the connection on purpose, as a network failure would, to see
//! auto-reconnect bring the session back. `--test-drop=tcp:20` shuts down the
//! session's TCP connection to the server 20 s after it is up. `udp:20` points the UDP
//! tunnel's socket at an unreachable address instead, so the server's datagrams stop
//! arriving and the tunnel stalls, as in a UDP outage (shutting a UDP socket down only
//! makes reads return nothing, which the tunnel never notices). `silent:20` puts a
//! socket on which nothing ever comes in the TCP connection's place: nothing arrives
//! any more and nothing says why, as on a link that died without a word, where `tcp:`
//! reads as the other side's orderly close. (The server sees us gone. A socket filter
//! that lets no packet in would leave it waiting, as a dead link does, but this kernel
//! takes none on a TCP socket: EPERM.) Honoured only when the live test runner started
//! the session (its panel pipes were handed over).

use std::time::Duration;

/// How the connection breaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// The TCP connection is shut down: both sides see its end.
    Tcp,
    /// The UDP tunnel hears its peer no more.
    Udp,
    /// The TCP connection hears nothing more, and isn't told.
    Silent,
}

impl How {
    /// What was done to `n` sockets, for the log.
    pub fn done(self, n: usize) -> String {
        match self {
            Self::Tcp => format!("test: cut {n} TCP socket(s) to the server"),
            Self::Udp => format!("test: cut {n} UDP socket(s) to the server"),
            Self::Silent => format!("test: {n} TCP socket(s) to the server hear nothing more"),
        }
    }
}

/// Which socket to break, how, and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    pub how: How,
    pub after: Duration,
    /// The server's port: the socket to break is the one connected to it.
    pub port: u16,
}

/// `tcp:<s>`, `udp:<s>` or `silent:<s>` (`--test-drop`), for the socket connected to
/// `port`.
pub(crate) fn parse(v: &str, port: u16) -> Option<Plan> {
    let (kind, secs) = v.split_once(':')?;
    let how = match kind {
        "tcp" => How::Tcp,
        "udp" => How::Udp,
        "silent" => How::Silent,
        _ => return None,
    };
    let secs: u64 = secs.parse().ok().filter(|s| (1..=3600).contains(s))?;
    Some(Plan { how, after: Duration::from_secs(secs), port })
}

/// Break every socket of ours of the plan's kind that is connected to its port: shut a
/// TCP one down or make it deaf, point a UDP one at a black hole. Returns how many.
pub fn cut(plan: &Plan) -> usize {
    let Ok(dir) = std::fs::read_dir("/proc/self/fd") else { return 0 };
    let want = if plan.how == How::Udp { libc::SOCK_DGRAM } else { libc::SOCK_STREAM };
    let mut mute = None;
    let mut n = 0;
    for e in dir.flatten() {
        let Some(fd) = e.file_name().to_str().and_then(|s| s.parse::<i32>().ok()) else { continue };
        if socket_type(fd) != Some(want) {
            continue;
        }
        let Some((family, port)) = peer(fd) else { continue };
        if port != plan.port {
            continue;
        }
        let ok = match plan.how {
            How::Udp => black_hole(fd, family, port),
            How::Tcp => (unsafe { libc::shutdown(fd, libc::SHUT_RDWR) }) == 0,
            How::Silent => {
                // One mute socket for every descriptor of the connection: they stay
                // one connection to whoever holds them.
                if mute.is_none() {
                    mute = mute_socket();
                }
                mute.as_ref().is_some_and(|m| {
                    use std::os::fd::AsRawFd;
                    (unsafe { libc::dup2(m.as_raw_fd(), fd) }) == fd
                })
            }
        };
        n += usize::from(ok);
    }
    n
}

/// A socket that never says anything and takes all it is sent: its other end is read
/// and thrown away, on a thread of its own, for as long as the process runs.
fn mute_socket() -> Option<std::os::unix::net::UnixStream> {
    let (ours, mut theirs) = std::os::unix::net::UnixStream::pair().ok()?;
    std::thread::Builder::new()
        .name("test-drop".into())
        .spawn(move || {
            let _ = std::io::copy(&mut theirs, &mut std::io::sink());
        })
        .ok()?;
    Some(ours)
}

fn socket_type(fd: i32) -> Option<i32> {
    let mut t: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    let r = unsafe { libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_TYPE, (&mut t as *mut libc::c_int).cast(), &mut len) };
    (r == 0).then_some(t)
}

/// Re-connect a UDP socket to an address that answers nothing (TEST-NET-1 192.0.2.1, or
/// the IPv6 discard prefix 100::1): datagrams from the server are filtered out from now on.
fn black_hole(fd: i32, family: i32, port: u16) -> bool {
    let r = unsafe {
        if family == libc::AF_INET {
            let mut a: libc::sockaddr_in = std::mem::zeroed();
            a.sin_family = libc::AF_INET as libc::sa_family_t;
            a.sin_port = port.to_be();
            a.sin_addr.s_addr = u32::from(std::net::Ipv4Addr::new(192, 0, 2, 1)).to_be();
            libc::connect(fd, (&a as *const libc::sockaddr_in).cast(), std::mem::size_of_val(&a) as libc::socklen_t)
        } else {
            let mut a: libc::sockaddr_in6 = std::mem::zeroed();
            a.sin6_family = libc::AF_INET6 as libc::sa_family_t;
            a.sin6_port = port.to_be();
            a.sin6_addr.s6_addr = std::net::Ipv6Addr::new(0x100, 0, 0, 0, 0, 0, 0, 1).octets();
            libc::connect(fd, (&a as *const libc::sockaddr_in6).cast(), std::mem::size_of_val(&a) as libc::socklen_t)
        }
    };
    r == 0
}

/// The address family and port a socket is connected to.
fn peer(fd: i32) -> Option<(i32, u16)> {
    let mut addr: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    if unsafe { libc::getpeername(fd, (&mut addr as *mut libc::sockaddr_storage).cast(), &mut len) } != 0 {
        return None;
    }
    match i32::from(addr.ss_family) {
        libc::AF_INET => Some((libc::AF_INET, u16::from_be(unsafe { (*(&addr as *const _ as *const libc::sockaddr_in)).sin_port }))),
        libc::AF_INET6 => Some((libc::AF_INET6, u16::from_be(unsafe { (*(&addr as *const _ as *const libc::sockaddr_in6)).sin6_port }))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans() {
        assert_eq!(parse("tcp:20", 3389), Some(Plan { how: How::Tcp, after: Duration::from_secs(20), port: 3389 }));
        assert_eq!((parse("udp:5", 3389).map(|p| p.how), parse("silent:5", 3389).map(|p| p.how)), (Some(How::Udp), Some(How::Silent)));
        assert_eq!(How::Tcp.done(1), "test: cut 1 TCP socket(s) to the server");
        for bad in ["", "tcp", "tcp:0", "tcp:x", "icmp:5", "tcp:99999"] {
            assert_eq!(parse(bad, 3389), None, "{bad}");
        }
    }

    #[test]
    fn cuts_only_the_matching_socket() {
        use std::io::Read;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (_server, _) = listener.accept().unwrap();
        // A UDP plan leaves the TCP socket alone; a TCP plan ends it (read sees EOF).
        assert_eq!(cut(&Plan { how: How::Udp, after: Duration::ZERO, port }), 0);
        assert_eq!(cut(&Plan { how: How::Tcp, after: Duration::ZERO, port }), 1);
        assert_eq!(client.read(&mut [0u8; 8]).unwrap(), 0);

        // A UDP plan re-points the socket: it no longer hears its old peer. The "server"
        // is another TEST-NET address (a UDP connect sends nothing, it needs only a route;
        // through loopback the socket couldn't be re-pointed off the machine).
        let port = 40000 + (std::process::id() % 20000) as u16;
        let sock = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        if sock.connect(("192.0.2.2", port)).is_err() {
            eprintln!("no IPv4 route: skipping the UDP part");
            return;
        }
        assert_eq!(cut(&Plan { how: How::Udp, after: Duration::ZERO, port }), 1);
        assert_eq!(sock.peer_addr().unwrap(), std::net::SocketAddr::from(([192, 0, 2, 1], port)));
    }

    #[test]
    fn a_silent_socket_hears_nothing_and_isnt_told() {
        use std::io::{ErrorKind, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (mut server, _) = listener.accept().unwrap();
        // A second descriptor of the same connection, as a session keeps one to end
        // its reads from another thread.
        let other = client.try_clone().unwrap();
        // It hears the server, until it is made silent.
        server.write_all(b"before").unwrap();
        let mut got = [0u8; 16];
        assert_eq!(client.read(&mut got).unwrap(), 6);
        assert_eq!(cut(&Plan { how: How::Silent, after: Duration::ZERO, port }), 2);
        // What the server says next doesn't arrive, and no end either: the read just
        // waits. (The socket in the connection's place has none of its options.)
        client.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
        let _ = server.write_all(b"after");
        assert!(matches!(client.read(&mut got).map_err(|e| e.kind()), Err(ErrorKind::WouldBlock | ErrorKind::TimedOut)));
        // What we send goes nowhere, however much, and nothing says so.
        client.write_all(&vec![0u8; 1 << 20]).unwrap();
        // The two descriptors are still one connection: ending it by one ends the other's read.
        other.shutdown(std::net::Shutdown::Both).unwrap();
        assert_eq!(client.read(&mut got).unwrap(), 0);
        // (The server saw us go when its connection's last descriptor was replaced.)
        server.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        assert_eq!(server.read(&mut got).unwrap_or(0), 0);
    }
}
