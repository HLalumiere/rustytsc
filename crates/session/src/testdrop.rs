//! Live tests only: break the connection on purpose, as a network failure would, to see
//! auto-reconnect bring the session back. `RUSTYTSC_TEST_DROP=tcp:20` shuts down the
//! session's TCP connection to the server 20 s after it is up. `udp:20` points the UDP
//! tunnel's socket at an unreachable address instead, so the server's datagrams stop
//! arriving and the tunnel stalls, as in a UDP outage (shutting a UDP socket down only
//! makes reads return nothing, which the tunnel never notices). Honoured only when the
//! live test runner started the session (its panel pipes were handed over), so a stray
//! environment variable does nothing.

use std::time::Duration;

/// Which socket to break, and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    pub udp: bool,
    pub after: Duration,
    /// The server's port: the socket to break is the one connected to it.
    pub port: u16,
}

/// The plan in `RUSTYTSC_TEST_DROP` (`tcp:<s>` or `udp:<s>`), if any and well formed.
pub fn from_env(port: u16) -> Option<Plan> {
    parse(&std::env::var("RUSTYTSC_TEST_DROP").ok()?, port)
}

fn parse(v: &str, port: u16) -> Option<Plan> {
    let (kind, secs) = v.split_once(':')?;
    let udp = match kind {
        "tcp" => false,
        "udp" => true,
        _ => return None,
    };
    let secs: u64 = secs.parse().ok().filter(|s| (1..=3600).contains(s))?;
    Some(Plan { udp, after: Duration::from_secs(secs), port })
}

/// Break every socket of ours of the plan's kind that is connected to its port: shut a
/// TCP one down, point a UDP one at a black hole. Returns how many.
pub fn cut(plan: &Plan) -> usize {
    let Ok(dir) = std::fs::read_dir("/proc/self/fd") else { return 0 };
    let want = if plan.udp { libc::SOCK_DGRAM } else { libc::SOCK_STREAM };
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
        let ok = if plan.udp { black_hole(fd, family, port) } else { (unsafe { libc::shutdown(fd, libc::SHUT_RDWR) }) == 0 };
        n += usize::from(ok);
    }
    n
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
        assert_eq!(parse("tcp:20", 3389), Some(Plan { udp: false, after: Duration::from_secs(20), port: 3389 }));
        assert_eq!(parse("udp:5", 3389).map(|p| p.udp), Some(true));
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
        assert_eq!(cut(&Plan { udp: true, after: Duration::ZERO, port }), 0);
        assert_eq!(cut(&Plan { udp: false, after: Duration::ZERO, port }), 1);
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
        assert_eq!(cut(&Plan { udp: true, after: Duration::ZERO, port }), 1);
        assert_eq!(sock.peer_addr().unwrap(), std::net::SocketAddr::from(([192, 0, 2, 1], port)));
    }
}
