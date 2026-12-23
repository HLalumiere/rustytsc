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
    /// Bytes handed to the reader so far.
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
        Self { inner, buf: vec![0; BUFFER].into(), at: 0, end: 0, count, waited: Duration::ZERO }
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
}

impl<S: Read> Read for Transport<S> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.at == self.end {
            // What is larger than the buffer goes past it.
            let begun = Instant::now();
            if out.len() >= self.buf.len() {
                let n = self.inner.read(out);
                self.waited += begun.elapsed();
                let n = n?;
                self.count.fetch_add(n as u64, Ordering::Relaxed);
                return Ok(n);
            }
            (self.at, self.end) = (0, 0);
            let n = self.inner.read(&mut self.buf);
            self.waited += begun.elapsed();
            self.end = n?;
        }
        let n = out.len().min(self.end - self.at);
        out[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
        self.at += n;
        self.count.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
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
    /// came: whether the socket has.
    pub fn wait(&self, socket: BorrowedFd<'_>) -> io::Result<bool> {
        self.poll(Some(socket), None)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;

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
        assert!(!wake.wait(ours.as_fd()).unwrap());
        // Data.
        theirs.write_all(b"x").unwrap();
        assert!(!wake.nothing(ours.as_fd()).unwrap());
        assert!(wake.wait(ours.as_fd()).unwrap());
        // Both.
        wake.wake();
        assert!(wake.wait(ours.as_fd()).unwrap());
        (&ours).read_exact(&mut [0]).unwrap();
        // A wake-up from another thread, later.
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(30));
                wake.wake();
            });
            assert!(!wake.wait(ours.as_fd()).unwrap());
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
        assert!(wake.wait(ours.as_fd()).unwrap());
        assert_eq!((&ours).read(&mut [0]).unwrap(), 0);
    }
}
