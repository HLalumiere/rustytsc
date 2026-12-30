//! The channels' TCP connections, watched: the library says "closed" both of one that the
//! server closed and of one that broke, and waits for ever on one that is dead.

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd};
use std::time::Duration;

/// Nothing came for so long: the other side's kernel is asked for a sign of life...
const QUIET: Duration = Duration::from_secs(3);
/// ...this often, and so many times. Nine seconds in all, as a VNC connection has.
const EVERY: Duration = Duration::from_secs(2);
const PROBES: libc::c_int = 3;

/// A channel's connection, held beside the library: it lasts until this is dropped too.
pub struct Link(OwnedFd);

/// How a connection ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// It hasn't, as far as this side was told.
    No,
    /// The other side closed it.
    Closed,
    /// It was reset, or gave no sign of life.
    Broke,
}

impl Link {
    /// Hold `socket`, and have a dead connection noticed.
    pub fn new(socket: BorrowedFd<'_>) -> io::Result<Self> {
        let link = Self(socket.try_clone_to_owned()?);
        let seconds = |d: Duration| d.as_secs() as libc::c_int;
        link.set(libc::SOL_SOCKET, libc::SO_KEEPALIVE, 1)?;
        link.set(libc::IPPROTO_TCP, libc::TCP_KEEPIDLE, seconds(QUIET))?;
        link.set(libc::IPPROTO_TCP, libc::TCP_KEEPINTVL, seconds(EVERY))?;
        link.set(libc::IPPROTO_TCP, libc::TCP_KEEPCNT, PROBES)?;
        // (What we sent and nobody acknowledges is given up as soon.)
        link.set(libc::IPPROTO_TCP, libc::TCP_USER_TIMEOUT, seconds(QUIET + EVERY * PROBES as u32) * 1000)?;
        Ok(link)
    }

    fn set(&self, level: libc::c_int, name: libc::c_int, value: libc::c_int) -> io::Result<()> {
        // SAFETY: an open socket, and an option that is one int.
        let rc = unsafe { libc::setsockopt(self.0.as_raw_fd(), level, name, (&raw const value).cast(), size_of_val(&value) as libc::socklen_t) };
        if rc == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
    }

    pub fn ended(&self) -> Ended {
        // `tcp_info` begins with the connection's state, a byte (linux/tcp.h, tcp_states.h).
        const ESTABLISHED: u8 = 1;
        const CLOSE: u8 = 7;
        let (mut state, mut length) = (0u8, 1 as libc::socklen_t);
        // SAFETY: an open socket; the kernel writes at most `length` bytes.
        let rc = unsafe { libc::getsockopt(self.0.as_raw_fd(), libc::IPPROTO_TCP, libc::TCP_INFO, (&raw mut state).cast(), &raw mut length) };
        match state {
            _ if rc != 0 => Ended::No,
            ESTABLISHED => Ended::No,
            // Reset, or timed out: nothing of it is left.
            CLOSE => Ended::Broke,
            // Its end came (and ours may have gone out since).
            _ => Ended::Closed,
        }
    }
}

/// How the connections of one session ended, from each one's: a server that goes away may
/// close some and reset others, which had something of ours unread.
pub fn together(all: impl Iterator<Item = Ended>) -> Ended {
    all.fold(Ended::No, |so_far, one| match (so_far, one) {
        (Ended::Closed, _) | (_, Ended::Closed) => Ended::Closed,
        (Ended::Broke, _) | (_, Ended::Broke) => Ended::Broke,
        _ => Ended::No,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::os::fd::AsFd;

    fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let ours = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        (ours, listener.accept().unwrap().0)
    }

    #[test]
    fn a_closed_connection_is_told_from_a_reset_one() {
        let (mut ours, theirs) = pair();
        let link = Link::new(ours.as_fd()).unwrap();
        assert_eq!(link.ended(), Ended::No);
        theirs.shutdown(Shutdown::Both).unwrap();
        assert_eq!(ours.read(&mut [0; 8]).unwrap(), 0);
        assert_eq!(link.ended(), Ended::Closed);
        // Even when the reader's own socket is gone.
        drop(ours);
        assert_eq!(link.ended(), Ended::Closed);

        // Closed with something of ours unread, a connection is reset.
        let (mut ours, theirs) = pair();
        let link = Link::new(ours.as_fd()).unwrap();
        ours.write_all(b"unread").unwrap();
        while theirs.peek(&mut [0; 8]).unwrap() == 0 {}
        drop(theirs);
        assert!(ours.read(&mut [0; 8]).is_err());
        drop(ours);
        assert_eq!(link.ended(), Ended::Broke);
    }

    #[test]
    fn one_connection_that_was_closed_says_that_the_server_did() {
        use Ended::{Broke, Closed, No};
        for (all, is) in [(&[][..], No), (&[No, No], No), (&[No, Broke, No], Broke), (&[Broke, Closed, No], Closed), (&[Closed, Broke], Closed)] {
            assert_eq!(together(all.iter().copied()), is, "{all:?}");
        }
    }
}
