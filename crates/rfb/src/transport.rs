//! The socket under a connection on a thread of its own ([`crate::session`]): read in
//! large pieces (the parser asks for a field at a time, and a system call for each
//! would be many thousands an update), counted, and waited on together with a wake-up
//! from the threads that have something to send.
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const BUFFER: usize = 64 * 1024;

/// A stream with a buffer for what it read.
pub struct Transport<S> {
    inner: S,
    buf: Box<[u8]>,
    at: usize,
    end: usize,
    /// Bytes handed to the reader so far; and the same for others to see. (Written by
    /// this alone, so a store will do: an addition there costs more than a small read.)
    handed: u64,
    count: Arc<AtomicU64>,
    /// How long the reads of the stream took so far: nearly all of it waiting for bytes
    /// that weren't there yet.
    waited: Duration,
}

impl<S> Transport<S> {
    pub fn new(inner: S) -> Self {
        Self::counted(inner, Arc::default())
    }
    /// With a count that someone holds already.
    pub fn counted(inner: S, count: Arc<AtomicU64>) -> Self {
        let handed = count.load(Ordering::Relaxed);
        Self { inner, buf: vec![0; BUFFER].into(), at: 0, end: 0, handed, count, waited: Duration::ZERO }
    }
    /// The time spent in the stream's reads so far: waiting, where the bytes weren't
    /// there already.
    pub fn waited(&self) -> Duration {
        self.waited
    }
    /// Bytes read from the stream and not from here yet: no wait would get them.
    pub fn buffered(&self) -> usize {
        self.end - self.at
    }
    pub fn get_ref(&self) -> &S {
        &self.inner
    }
    /// The count of bytes read from here, for whoever shows it.
    pub fn count(&self) -> Arc<AtomicU64> {
        self.count.clone()
    }
    #[inline]
    fn hand(&mut self, n: usize) -> usize {
        self.handed += n as u64;
        self.count.store(self.handed, Ordering::Relaxed);
        n
    }
}

impl<S: Read> Read for Transport<S> {
    #[inline]
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.at == self.end {
            // What is larger than the buffer goes past it.
            let begun = Instant::now();
            if out.len() >= self.buf.len() {
                let n = self.inner.read(out);
                self.waited += begun.elapsed();
                let n = n?;
                return Ok(self.hand(n));
            }
            (self.at, self.end) = (0, 0);
            let n = self.inner.read(&mut self.buf);
            self.waited += begun.elapsed();
            self.end = n?;
        }
        let n = out.len().min(self.end - self.at);
        out[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
        self.at += n;
        Ok(self.hand(n))
    }
}

impl<S: Write> Write for Transport<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// What wakes the connection's thread from its wait: a byte through a socket pair.
pub(crate) struct Wake {
    tx: UnixStream,
    rx: UnixStream,
}

impl Wake {
    pub fn new() -> io::Result<Self> {
        let (tx, rx) = UnixStream::pair()?;
        tx.set_nonblocking(true)?;
        rx.set_nonblocking(true)?;
        Ok(Self { tx, rx })
    }
    /// Wake the thread, now or at its next wait. (A pair already full of wake-ups is one.)
    pub fn wake(&self) {
        let _ = (&self.tx).write(&[1]);
    }
    fn drain(&self) {
        let mut sink = [0u8; 64];
        while matches!((&self.rx).read(&mut sink), Ok(n) if n > 0) {}
    }

    /// Wait until `socket` has something to read (its end is something) or a wake-up
    /// came, for `limit` at the most (`None`: as long as it takes): whether the socket
    /// has.
    pub fn wait_for(&self, socket: BorrowedFd<'_>, limit: Option<Duration>) -> io::Result<bool> {
        self.poll(Some(socket), limit)
    }

    /// Whether `socket` has nothing to read at this moment: what is read from it later
    /// came after. (Without the wake-up: this takes nothing from it.)
    pub fn nothing(&self, socket: BorrowedFd<'_>) -> io::Result<bool> {
        let mut fd = libc::pollfd { fd: socket.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        loop {
            // SAFETY: one valid entry, its descriptor borrowed for the call.
            match unsafe { libc::poll(&mut fd, 1, 0) } {
                0 => return Ok(true),
                n if n > 0 => return Ok(false),
                _ => {
                    let e = io::Error::last_os_error();
                    if e.kind() != ErrorKind::Interrupted {
                        return Err(e);
                    }
                }
            }
        }
    }

    /// Wait for a wake-up alone: there is no socket yet.
    pub fn sleep(&self) -> io::Result<()> {
        self.poll(None, None).map(|_| ())
    }

    /// Wait for a wake-up alone, for `limit` at the most: the socket is left unread.
    pub fn sleep_for(&self, limit: std::time::Duration) -> io::Result<()> {
        self.poll(None, Some(limit)).map(|_| ())
    }

    fn poll(&self, socket: Option<BorrowedFd<'_>>, limit: Option<std::time::Duration>) -> io::Result<bool> {
        // (Rounded up: a wait of less than a millisecond is one, not none.)
        let limit = limit.map_or(-1, |l| l.as_micros().div_ceil(1000).min(i32::MAX as u128) as i32);
        // The wake-up first: without a socket it is the only entry.
        let mut fds = [
            libc::pollfd { fd: self.rx.as_raw_fd(), events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: socket.map_or(-1, |s| s.as_raw_fd()), events: libc::POLLIN, revents: 0 },
        ];
        let entries = if socket.is_some() { 2 } else { 1 };
        loop {
            // SAFETY: `fds` holds `entries` valid entries for the length of the call,
            // and their descriptors are open: they are borrowed for it.
            if unsafe { libc::poll(fds.as_mut_ptr(), entries, limit) } >= 0 {
                break;
            }
            let e = io::Error::last_os_error();
            if e.kind() != ErrorKind::Interrupted {
                return Err(e);
            }
        }
        if fds[0].revents != 0 {
            self.drain();
        }
        Ok(socket.is_some() && fds[1].revents != 0)
    }
}

/// End `socket` both ways: a thread blocked reading it gets its end.
pub(crate) fn shut(socket: BorrowedFd<'_>) {
    // SAFETY: the descriptor is open, borrowed for the call; shutdown changes no memory.
    unsafe { libc::shutdown(socket.as_raw_fd(), libc::SHUT_RDWR) };
}

fn set_option<T>(socket: BorrowedFd<'_>, level: libc::c_int, option: libc::c_int, value: &T) -> io::Result<()> {
    // SAFETY: `value` is a valid `T`, read for its size during the call, and the
    // descriptor is open: it is borrowed for it.
    let done = unsafe { libc::setsockopt(socket.as_raw_fd(), level, option, std::ptr::from_ref(value).cast(), std::mem::size_of::<T>() as libc::socklen_t) };
    if done == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// How long a read or a write of `socket` waits for the other side before it fails (as
/// "would block"): a message that stops in its middle isn't waited for without end.
/// Every copy of the socket has it. A wait with [`Wake`] isn't touched by it. Zero: no
/// limit, as at first.
pub(crate) fn patience(socket: BorrowedFd<'_>, limit: Duration) -> io::Result<()> {
    let time = libc::timeval { tv_sec: limit.as_secs() as libc::time_t, tv_usec: limit.subsec_micros() as libc::suseconds_t };
    set_option(socket, libc::SOL_SOCKET, libc::SO_RCVTIMEO, &time)?;
    set_option(socket, libc::SOL_SOCKET, libc::SO_SNDTIMEO, &time)
}

/// TCP's own watch over `socket`, for a link that died without a word and a server that
/// has no fences to ask with: after `quiet` with nothing from the other side the kernel
/// asks it, three times until `dead` has passed, and ends the connection (a read then
/// fails as "timed out"). What we sent and nobody acknowledged for `dead` ends it too:
/// the kernel doesn't ask while something of ours is on its way. Fails on a socket that
/// isn't TCP's.
pub(crate) fn keep_alive(socket: BorrowedFd<'_>, quiet: Duration, dead: Duration) -> io::Result<()> {
    let seconds = |d: Duration| d.as_secs().clamp(1, i32::MAX as u64) as libc::c_int;
    let (idle, every): (libc::c_int, libc::c_int) = (seconds(quiet), seconds(dead.saturating_sub(quiet) / KEEPALIVE_PROBES as u32));
    set_option(socket, libc::SOL_SOCKET, libc::SO_KEEPALIVE, &(1 as libc::c_int))?;
    set_option(socket, libc::IPPROTO_TCP, libc::TCP_KEEPIDLE, &idle)?;
    set_option(socket, libc::IPPROTO_TCP, libc::TCP_KEEPINTVL, &every)?;
    set_option(socket, libc::IPPROTO_TCP, libc::TCP_KEEPCNT, &KEEPALIVE_PROBES)?;
    let unacknowledged = dead.as_millis().clamp(1, u32::MAX as u128) as libc::c_uint;
    set_option(socket, libc::IPPROTO_TCP, libc::TCP_USER_TIMEOUT, &unacknowledged)
}

/// Whether the other side closed `socket` in good order: its end is there, behind what
/// it sent before and nobody read (which is read here and dropped: for a connection
/// that is given up). False for one that was reset, or is still open.
pub(crate) fn closed_by_peer(socket: BorrowedFd<'_>) -> bool {
    let mut sink = [0u8; 4096];
    loop {
        // SAFETY: `sink` is valid for its length during the call, the descriptor open.
        match unsafe { libc::recv(socket.as_raw_fd(), sink.as_mut_ptr().cast(), sink.len(), libc::MSG_DONTWAIT) } {
            0 => return true,
            n if n > 0 => {}
            _ if io::Error::last_os_error().kind() == ErrorKind::Interrupted => {}
            _ => return false,
        }
    }
}

/// The kernel's questions before it takes a quiet connection as dead.
const KEEPALIVE_PROBES: libc::c_int = 3;

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;

    fn option(socket: BorrowedFd<'_>, level: libc::c_int, option: libc::c_int) -> libc::c_int {
        let (mut value, mut size): (libc::c_int, libc::socklen_t) = (0, std::mem::size_of::<libc::c_int>() as libc::socklen_t);
        // SAFETY: `value` and `size` are valid for the call and say their own size.
        assert_eq!(unsafe { libc::getsockopt(socket.as_raw_fd(), level, option, std::ptr::from_mut(&mut value).cast(), &mut size) }, 0);
        value
    }

    #[test]
    fn a_tcp_connection_is_watched_by_the_kernel() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let ours = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        assert_eq!(option(ours.as_fd(), libc::SOL_SOCKET, libc::SO_KEEPALIVE), 0);
        keep_alive(ours.as_fd(), Duration::from_secs(3), Duration::from_secs(9)).unwrap();
        // Asked after 3 seconds of nothing, then every 2, and dead at the third: 9.
        let tcp = |o| option(ours.as_fd(), libc::IPPROTO_TCP, o);
        assert_eq!(option(ours.as_fd(), libc::SOL_SOCKET, libc::SO_KEEPALIVE), 1);
        assert_eq!((tcp(libc::TCP_KEEPIDLE), tcp(libc::TCP_KEEPINTVL), tcp(libc::TCP_KEEPCNT), tcp(libc::TCP_USER_TIMEOUT)), (3, 2, 3, 9000));
        // Times under a second are one: the kernel counts in seconds.
        keep_alive(ours.as_fd(), Duration::from_millis(100), Duration::from_millis(300)).unwrap();
        assert_eq!((tcp(libc::TCP_KEEPIDLE), tcp(libc::TCP_KEEPINTVL), tcp(libc::TCP_USER_TIMEOUT)), (1, 1, 300));
        // A socket that isn't TCP's has none of it, and says so.
        let (pair, _other) = UnixStream::pair().unwrap();
        assert!(keep_alive(pair.as_fd(), Duration::from_secs(3), Duration::from_secs(9)).is_err());
    }

    #[test]
    fn a_connection_the_other_side_closed_is_told_from_one_that_broke() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let pair = || {
            let ours = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            (ours, listener.accept().unwrap().0)
        };
        let settle = || std::thread::sleep(Duration::from_millis(50));
        // Open, with or without something to read: not closed.
        let (ours, mut theirs) = pair();
        assert!(!closed_by_peer(ours.as_fd()));
        theirs.write_all(b"said before").unwrap();
        settle();
        assert!(!closed_by_peer(ours.as_fd()));
        // Closed after its last words, and written to since (which the other side's
        // kernel answers with a reset): closed all the same.
        theirs.write_all(b"its last words").unwrap();
        drop(theirs);
        settle();
        let _ = (&ours).write_all(b"into the void");
        settle();
        let _ = (&ours).write_all(b"and again");
        assert!(closed_by_peer(ours.as_fd()));
        // Reset without an end (the other side went with our words unread): broken.
        let (ours, theirs) = pair();
        (&ours).write_all(b"never read").unwrap();
        settle();
        drop(theirs);
        settle();
        assert!(!closed_by_peer(ours.as_fd()));
    }

    #[test]
    fn a_read_with_patience_ends_when_nothing_comes() {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        patience(ours.as_fd(), Duration::from_millis(60)).unwrap();
        // What is there is read as ever.
        theirs.write_all(b"x").unwrap();
        let mut byte = [0];
        (&ours).read_exact(&mut byte).unwrap();
        // Nothing: the read gives up, in its time. A copy of the socket has the same patience.
        let copy = ours.try_clone().unwrap();
        for socket in [&ours, &copy] {
            let begun = Instant::now();
            let failed = { socket }.read(&mut byte).unwrap_err();
            assert!(matches!(failed.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut), "{failed:?}");
            assert!(begun.elapsed() >= Duration::from_millis(50) && begun.elapsed() < Duration::from_secs(5), "{:?}", begun.elapsed());
        }
        // The wait with a limit: its limit, data, or a wake-up.
        let wake = Wake::new().unwrap();
        let begun = Instant::now();
        assert!(!wake.wait_for(ours.as_fd(), Some(Duration::from_millis(40))).unwrap());
        assert!(begun.elapsed() >= Duration::from_millis(40));
        theirs.write_all(b"y").unwrap();
        assert!(wake.wait_for(ours.as_fd(), Some(Duration::from_secs(30))).unwrap());
        assert!(wake.wait_for(ours.as_fd(), None).unwrap());
    }

    #[test]
    fn reads_come_from_the_buffer_and_are_counted() {
        let data: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
        let mut t = Transport::new(&data[..]);
        let count = t.count();
        let mut small = [0u8; 3];
        t.read_exact(&mut small).unwrap();
        assert_eq!(small, [0, 1, 2]);
        // One read of the stream filled the buffer: the rest of it waits here.
        assert_eq!((t.buffered(), count.load(Ordering::Relaxed)), (BUFFER - 3, 3));
        let mut rest = Vec::new();
        t.read_to_end(&mut rest).unwrap();
        assert!(rest == data[3..]);
        assert_eq!((t.buffered(), count.load(Ordering::Relaxed)), (0, 200_000));
        // A read larger than the buffer, with the buffer empty, goes past it.
        let mut t = Transport::new(&data[..]);
        let mut large = vec![0u8; 100_000];
        t.read_exact(&mut large).unwrap();
        assert!(large == data[..100_000] && t.buffered() == 0);
    }

    #[test]
    fn the_wait_ends_on_data_on_a_wake_up_and_on_the_streams_end() {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        let wake = Wake::new().unwrap();
        // A wake-up, and no data: several are one. Asking whether the socket has
        // nothing takes no wake-up away.
        wake.wake();
        wake.wake();
        assert!(wake.nothing(ours.as_fd()).unwrap());
        assert!(!wake.wait_for(ours.as_fd(), None).unwrap());
        // Data.
        theirs.write_all(b"x").unwrap();
        assert!(!wake.nothing(ours.as_fd()).unwrap());
        assert!(wake.wait_for(ours.as_fd(), None).unwrap());
        // Both.
        wake.wake();
        assert!(wake.wait_for(ours.as_fd(), None).unwrap());
        (&ours).read_exact(&mut [0]).unwrap();
        // A wake-up from another thread, later.
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(30));
                wake.wake();
            });
            assert!(!wake.wait_for(ours.as_fd(), None).unwrap());
        });
        // A wait with a limit ends at its limit, or at a wake-up before it.
        let begun = std::time::Instant::now();
        wake.sleep_for(std::time::Duration::from_millis(40)).unwrap();
        assert!(begun.elapsed() >= std::time::Duration::from_millis(40));
        wake.wake();
        let begun = std::time::Instant::now();
        wake.sleep_for(std::time::Duration::from_secs(30)).unwrap();
        assert!(begun.elapsed() < std::time::Duration::from_secs(5));
        // The end, by the other side or by `shut`.
        shut(theirs.as_fd());
        assert!(wake.wait_for(ours.as_fd(), None).unwrap());
        assert_eq!((&ours).read(&mut [0]).unwrap(), 0);
    }
}
