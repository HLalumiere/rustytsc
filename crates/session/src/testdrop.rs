//! Live tests only: break the connection on purpose, as a network failure would, to see
//! auto-reconnect bring the session back. `RUSTYTSC_TEST_DROP=tcp:20` shuts down the
//! session's TCP connection to the server 20 s after it is up (`udp:20`: the UDP tunnel's
//! socket instead). Honoured only when the live test runner started the session (its
//! panel pipes were handed over), so a stray environment variable does nothing.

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

/// Shut down every socket of ours of the plan's kind that is connected to its port.
/// Returns how many. The session sees its connection end, as on a network failure.
pub fn cut(plan: &Plan) -> usize {
    let Ok(dir) = std::fs::read_dir("/proc/self/fd") else { return 0 };
    let want = if plan.udp { libc::SOCK_DGRAM } else { libc::SOCK_STREAM };
    let mut n = 0;
    for e in dir.flatten() {
        let Some(fd) = e.file_name().to_str().and_then(|s| s.parse::<i32>().ok()) else { continue };
        if socket_type(fd) == Some(want) && peer_port(fd) == Some(plan.port) && unsafe { libc::shutdown(fd, libc::SHUT_RDWR) } == 0 {
            n += 1;
        }
    }
    n
}

fn socket_type(fd: i32) -> Option<i32> {
    let mut t: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    let r = unsafe { libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_TYPE, (&mut t as *mut libc::c_int).cast(), &mut len) };
    (r == 0).then_some(t)
}

fn peer_port(fd: i32) -> Option<u16> {
    let mut addr: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    if unsafe { libc::getpeername(fd, (&mut addr as *mut libc::sockaddr_storage).cast(), &mut len) } != 0 {
        return None;
    }
    match i32::from(addr.ss_family) {
        libc::AF_INET => Some(u16::from_be(unsafe { (*(&addr as *const _ as *const libc::sockaddr_in)).sin_port })),
        libc::AF_INET6 => Some(u16::from_be(unsafe { (*(&addr as *const _ as *const libc::sockaddr_in6)).sin6_port })),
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
    }
}
