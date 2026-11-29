//! Pipe I/O with deadlines, for clipboard transfers with other Wayland clients. A peer
//! that never writes, never closes or never reads must not hold a thread forever.

use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::time::{Duration, Instant};

/// Switch `fd` to non-blocking mode, so reads and writes return `WouldBlock` instead of
/// waiting (the waiting happens in `poll`, which has a deadline).
fn set_nonblocking(fd: &impl AsFd) -> io::Result<()> {
    let raw = fd.as_fd().as_raw_fd();
    // SAFETY: fcntl on a valid, borrowed fd; only the status flags change.
    let flags = unsafe { libc::fcntl(raw, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(raw, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Wait until `fd` is ready for `events` or `deadline` passes (`TimedOut`).
fn wait(fd: &impl AsFd, events: i16, deadline: Instant) -> io::Result<()> {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let mut p = libc::pollfd { fd: fd.as_fd().as_raw_fd(), events, revents: 0 };
        let ms = left.as_millis().clamp(1, i32::MAX as u128) as i32;
        // SAFETY: one valid pollfd for the duration of the call.
        match unsafe { libc::poll(&mut p, 1, ms) } {
            n if n > 0 => return Ok(()),
            0 => continue,
            _ => {
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::Interrupted {
                    return Err(e);
                }
            }
        }
    }
}

/// Read until EOF, at most `limit` bytes (more is an `InvalidData` error), giving up
/// with `TimedOut` after `timeout` in total.
pub fn read_all<R: Read + AsFd>(r: &mut R, limit: usize, timeout: Duration) -> io::Result<Vec<u8>> {
    set_nonblocking(r)?;
    let deadline = Instant::now() + timeout;
    let mut out = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        match r.read(&mut buf) {
            Ok(0) => return Ok(out),
            Ok(n) => {
                if out.len() + n > limit {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "clipboard data too large"));
                }
                out.extend_from_slice(&buf[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => wait(r, libc::POLLIN, deadline)?,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Write all of `data`, giving up with `TimedOut` after `timeout` in total.
pub fn write_all<W: Write + AsFd>(w: &mut W, mut data: &[u8], timeout: Duration) -> io::Result<()> {
    set_nonblocking(w)?;
    let deadline = Instant::now() + timeout;
    while !data.is_empty() {
        match w.write(data) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => data = &data[n..],
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => wait(w, libc::POLLOUT, deadline)?,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_to_eof_within_limit() {
        let (mut r, mut w) = io::pipe().unwrap();
        w.write_all(b"hello").unwrap();
        drop(w);
        assert_eq!(read_all(&mut r, 5, Duration::from_secs(1)).unwrap(), b"hello");
        let (mut r, mut w) = io::pipe().unwrap();
        w.write_all(b"hello!").unwrap();
        drop(w);
        assert_eq!(read_all(&mut r, 5, Duration::from_secs(1)).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn silent_writer_times_out() {
        let (mut r, _w) = io::pipe().unwrap();
        let t = Instant::now();
        let e = read_all(&mut r, 100, Duration::from_millis(100)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
        assert!(t.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn reader_that_never_reads_times_out() {
        let (_r, mut w) = io::pipe().unwrap();
        // More than a pipe buffer (64 KiB by default) so the write must wait.
        let big = vec![0u8; 1 << 20];
        let e = write_all(&mut w, &big, Duration::from_millis(100)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
    }
}
