//! The channels' TCP connections, watched: the library says "closed" both of one that the
//! server closed and of one that broke, and waits for ever on one that is dead.

use std::cell::Cell;
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd};
use std::time::Duration;

/// Nothing came for so long: the other side's kernel is asked for a sign of life...
const QUIET: Duration = Duration::from_secs(3);
/// ...this often, and so many times. Nine seconds in all, as a VNC connection has.
const EVERY: Duration = Duration::from_secs(2);
const PROBES: libc::c_int = 3;

/// A server this far away (there and back) is met calmly: see [`Link::meet`].
const FAR: Duration = Duration::from_millis(5);
/// How long the server's test of the connection's speed is to take then. It calls one slow
/// that needs more than 195 ms for the test's 256,000 bytes.
const TEST: Duration = Duration::from_millis(300);
const TEST_BYTES: u64 = 256_000;

/// A channel's connection, held beside the library: it lasts until this is dropped too.
pub struct Link {
    socket: OwnedFd,
    /// Its receive buffer before [`Link::meet`] made it small, as the kernel says it.
    own: Cell<Option<libc::c_int>>,
}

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
        let link = Self { socket: socket.try_clone_to_owned()?, own: Cell::new(None) };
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
        let rc = unsafe { libc::setsockopt(self.socket.as_raw_fd(), level, name, (&raw const value).cast(), size_of_val(&value) as libc::socklen_t) };
        if rc == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
    }

    /// Meet the server on this, its main channel, before it tests how fast the connection
    /// is: a distant one is to find it slow, by getting its test no faster than that.
    ///
    /// What a SPICE server does on a connection it calls slow is what suits every distant one:
    /// photos and films go as JPEG and not without loss, and twice as many messages may be on
    /// their way. At 50 Mbit/s and 20 ms it calls the connection fast, and a film that covers a
    /// 1080p desktop then comes 6 times a second, not 27 (docs/PROTOCOLS-PLAN.md, "faster over
    /// distance").
    pub fn meet(&self) {
        if let Some(buffer) = self.round_trip().and_then(calm) {
            self.own.set(self.buffer());
            let _ = self.set(libc::SOL_SOCKET, libc::SO_RCVBUF, buffer);
        }
    }

    /// The test is over: the clipboard and files come by this channel too.
    pub fn let_go(&self) {
        // Since Linux 5.16 (asm-generic/socket.h): 0 for the kernel's own choice again.
        const SO_BUF_LOCK: libc::c_int = 72;
        let Some(own) = self.own.take() else { return };
        // (As it was, and no larger: the kernel widens the window only as it makes the
        // buffer larger than it is. The kernel doubles what is asked for.)
        let _ = self.set(libc::SOL_SOCKET, libc::SO_RCVBUF, own / 2);
        let _ = self.set(libc::SOL_SOCKET, SO_BUF_LOCK, 0);
        let _ = self.set(libc::IPPROTO_TCP, libc::TCP_WINDOW_CLAMP, 1 << 30);
    }

    fn buffer(&self) -> Option<libc::c_int> {
        let (mut value, mut length) = (0 as libc::c_int, size_of::<libc::c_int>() as libc::socklen_t);
        // SAFETY: an open socket, and an option that is one int.
        let rc = unsafe { libc::getsockopt(self.socket.as_raw_fd(), libc::SOL_SOCKET, libc::SO_RCVBUF, (&raw mut value).cast(), &raw mut length) };
        (rc == 0).then_some(value)
    }

    /// The shortest a packet and its answer have taken so far; `None` where it isn't known
    /// (a local socket).
    fn round_trip(&self) -> Option<Duration> {
        // `tcpi_min_rtt`, in microseconds, so far into `tcp_info` (linux/tcp.h).
        const AT: usize = 148;
        let mut info = [0u8; AT + 4];
        let mut length = info.len() as libc::socklen_t;
        // SAFETY: an open socket; the kernel writes at most `length` bytes.
        let rc = unsafe { libc::getsockopt(self.socket.as_raw_fd(), libc::IPPROTO_TCP, libc::TCP_INFO, info.as_mut_ptr().cast(), &raw mut length) };
        let micros = u32::from_ne_bytes(info[AT..].try_into().expect("four bytes"));
        // (All ones: nothing was timed yet.)
        (rc == 0 && length as usize == info.len() && micros != 0 && micros != u32::MAX).then(|| Duration::from_micros(micros.into()))
    }

    pub fn ended(&self) -> Ended {
        // `tcp_info` begins with the connection's state, a byte (linux/tcp.h, tcp_states.h).
        const ESTABLISHED: u8 = 1;
        const CLOSE: u8 = 7;
        let (mut state, mut length) = (0u8, 1 as libc::socklen_t);
        // SAFETY: an open socket; the kernel writes at most `length` bytes.
        let rc = unsafe { libc::getsockopt(self.socket.as_raw_fd(), libc::IPPROTO_TCP, libc::TCP_INFO, (&raw mut state).cast(), &raw mut length) };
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

/// The receive buffer with which the server's test takes [`TEST`] over a connection of this
/// round trip; `None` where the server is near, or so far that it takes longer anyway.
fn calm(round_trip: Duration) -> Option<libc::c_int> {
    if round_trip < FAR || round_trip >= TEST {
        return None;
    }
    // That much is to come in each round trip. (The kernel doubles what is asked for, and
    // offers some two thirds of it.)
    let each = TEST_BYTES * round_trip.as_micros() as u64 / TEST.as_micros() as u64;
    Some((each * 3 / 4) as libc::c_int)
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
        assert!(link.round_trip().is_some_and(|t| t < Duration::from_millis(100)), "{:?}", link.round_trip());
        assert_eq!(Link { socket: std::os::unix::net::UnixStream::pair().unwrap().0.into(), own: Cell::default() }.round_trip(), None);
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
    fn only_a_distant_server_is_met_calmly() {
        let ms = Duration::from_millis;
        assert_eq!([0, 1, 4, 300, 900].map(|t| calm(ms(t))), [None; 5]);
        // What was measured to do: 12 KB at 20 ms.
        assert_eq!(calm(ms(20)), Some(12_799));
        assert_eq!(calm(ms(5)), Some(3_199));
        // And let go of: as it was, and the kernel's to make larger. (Larger at once, it
        // would keep the small window.)
        let (ours, _theirs) = pair();
        let link = Link::new(ours.as_fd()).unwrap();
        let own = link.buffer();
        link.let_go();
        assert_eq!(link.buffer(), own);
        link.own.set(own);
        link.set(libc::SOL_SOCKET, libc::SO_RCVBUF, 4096).unwrap();
        assert_eq!(link.buffer(), Some(8192));
        link.let_go();
        assert_eq!((link.buffer(), link.own.get()), (own, None));
    }

    #[test]
    fn one_connection_that_was_closed_says_that_the_server_did() {
        use Ended::{Broke, Closed, No};
        for (all, is) in [(&[][..], No), (&[No, No], No), (&[No, Broke, No], Broke), (&[Broke, Closed, No], Closed), (&[Closed, Broke], Closed)] {
            assert_eq!(together(all.iter().copied()), is, "{all:?}");
        }
    }
}
