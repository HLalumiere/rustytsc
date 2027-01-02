//! Pipe I/O with deadlines, for clipboard transfers with other Wayland clients. A peer
//! that never writes, never closes or never reads must not hold a thread forever.

use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::time::{Duration, Instant};

/// Descriptors handed down, named on the command line: the live test runner's credentials
/// pipe (`--credentials-fd`) and test panel pipes (`--test-fd`), and the launcher's socket
/// (`--prompt-fd`).
#[derive(Default)]
pub struct Inherited {
    pub credentials: Option<std::fs::File>,
    pub test: Option<(std::fs::File, std::fs::File)>,
    pub prompt: Option<std::os::unix::net::UnixStream>,
    /// The app's host socket (`--host-fd`).
    pub host: Option<std::os::unix::net::UnixStream>,
}

static INHERITED: std::sync::Mutex<Inherited> = std::sync::Mutex::new(Inherited { credentials: None, test: None, prompt: None, host: None });

/// Claim the runner's pipes and the launcher's socket. Call first thing in `main`, while
/// no other thread runs and before the process opens any descriptor of its own: a
/// descriptor named on the command line is only taken if it is open and of the right
/// kind (a pipe, a socket), so a mistyped number can't make us read and close something
/// else.
pub fn claim_inherited(credentials: Option<i32>, test: Option<(i32, i32)>, prompt: Option<i32>, host: Option<i32>) {
    // A descriptor named twice would have two owners, each closing it: keep only the
    // first use of each.
    let (credentials, test, prompt, host) = distinct(credentials, test, prompt, host);
    let credentials = credentials.and_then(|fd| inherited(fd, libc::S_IFIFO));
    let test = test.and_then(|(a, b)| Some((inherited(a, libc::S_IFIFO)?, inherited(b, libc::S_IFIFO)?)));
    let prompt = prompt.and_then(|fd| inherited(fd, libc::S_IFSOCK)).map(|f| std::os::unix::net::UnixStream::from(std::os::fd::OwnedFd::from(f)));
    let host = host.and_then(|fd| inherited(fd, libc::S_IFSOCK)).map(|f| std::os::unix::net::UnixStream::from(std::os::fd::OwnedFd::from(f)));
    *INHERITED.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Inherited { credentials, test, prompt, host };
}

/// The descriptors named: credentials, the test pair, the prompt and host sockets.
type Fds = (Option<i32>, Option<(i32, i32)>, Option<i32>, Option<i32>);

/// The descriptors to claim, each number once: a later use of a number named before is
/// dropped (the test pair whole, its two ends being one pair).
fn distinct(credentials: Option<i32>, test: Option<(i32, i32)>, prompt: Option<i32>, host: Option<i32>) -> Fds {
    let mut seen = Vec::new();
    let mut take = |fds: &[i32]| {
        let fresh = fds.iter().enumerate().all(|(i, fd)| !seen.contains(fd) && !fds[..i].contains(fd));
        if fresh {
            seen.extend_from_slice(fds);
        }
        fresh
    };
    let credentials = credentials.filter(|fd| take(&[*fd]));
    let test = test.filter(|(a, b)| take(&[*a, *b]));
    let prompt = prompt.filter(|fd| take(&[*fd]));
    let host = host.filter(|fd| take(&[*fd]));
    (credentials, test, prompt, host)
}

/// The runner's credentials pipe, once.
pub fn take_credentials() -> Option<std::fs::File> {
    INHERITED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).credentials.take()
}

/// Back again after an account was read from it: another may follow, for when that one is
/// refused.
pub fn return_credentials(file: std::fs::File) {
    INHERITED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).credentials = Some(file);
}

/// The runner's test panel pipes (commands in, replies out), once.
pub fn take_test_pipes() -> Option<(std::fs::File, std::fs::File)> {
    INHERITED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).test.take()
}

/// The app's host socket, once.
pub fn take_host() -> Option<std::os::unix::net::UnixStream> {
    INHERITED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).host.take()
}

/// The launcher's socket, once.
pub fn take_prompt() -> Option<std::os::unix::net::UnixStream> {
    INHERITED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).prompt.take()
}

/// Own descriptor `fd` if it is open, of this file type (`S_IFIFO`, `S_IFSOCK`), and not
/// stdin, stdout or stderr. It is closed in any program this process starts (a library's
/// helper): one that kept the launcher's socket would hold it open after our end.
fn inherited(fd: i32, kind: libc::mode_t) -> Option<std::fs::File> {
    use std::os::fd::FromRawFd;
    if fd <= 2 {
        return None;
    }
    // SAFETY: fstat only reads the descriptor's status into a zeroed struct.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 || st.st_mode & libc::S_IFMT != kind {
        return None;
    }
    // SAFETY: fcntl on a descriptor that is open; only its own flags change.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
        return None;
    }
    // SAFETY: called from `claim_inherited` before this process opened any descriptor of
    // its own, so an open descriptor here came from our parent and is ours to own and close.
    Some(unsafe { std::fs::File::from_raw_fd(fd) })
}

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

/// Whether anyone can still read from the pipe whose writing end `w` is.
pub fn has_reader(w: &impl AsFd) -> bool {
    let mut p = libc::pollfd { fd: w.as_fd().as_raw_fd(), events: 0, revents: 0 };
    // SAFETY: one valid pollfd for the duration of the call, which doesn't wait.
    unsafe { libc::poll(&mut p, 1, 0) <= 0 || p.revents & libc::POLLERR == 0 }
}

/// Read until EOF, at most `limit` bytes (more is an `InvalidData` error), giving up
/// with `TimedOut` after `timeout` in total, or with `ConnectionAborted` soon after
/// `stop` says the data is no longer wanted.
pub fn read_all<R: Read + AsFd>(r: &mut R, limit: usize, timeout: Duration, stop: impl Fn() -> bool) -> io::Result<Vec<u8>> {
    /// How often `stop` is asked while nothing comes.
    const ASK_EVERY: Duration = Duration::from_millis(100);
    set_nonblocking(r)?;
    let deadline = Instant::now() + timeout;
    let mut out = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        if stop() {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        match r.read(&mut buf) {
            Ok(0) => return Ok(out),
            Ok(n) => {
                if out.len() + n > limit {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "clipboard data too large"));
                }
                out.extend_from_slice(&buf[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => match wait(r, libc::POLLIN, deadline.min(Instant::now() + ASK_EVERY)) {
                Err(e) if e.kind() == io::ErrorKind::TimedOut && Instant::now() < deadline => {}
                waited => waited?,
            },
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
    fn a_descriptor_named_twice_is_claimed_once() {
        // Credentials and a test pipe on one descriptor: the test pair goes.
        assert_eq!(distinct(Some(5), Some((5, 6)), None, None), (Some(5), None, None, None));
        assert_eq!(distinct(Some(5), Some((6, 5)), None, None), (Some(5), None, None, None));
        // A test pair with both ends the same.
        assert_eq!(distinct(None, Some((7, 7)), None, None), (None, None, None, None));
        // The host socket can't be the prompt socket, nor a pipe.
        assert_eq!(distinct(None, Some((6, 7)), Some(8), Some(8)), (None, Some((6, 7)), Some(8), None));
        assert_eq!(distinct(Some(3), Some((4, 5)), Some(6), Some(7)), (Some(3), Some((4, 5)), Some(6), Some(7)));
    }

    #[test]
    fn only_pipes_are_taken_over() {
        use std::os::fd::{AsRawFd, IntoRawFd};
        let (r, mut w) = io::pipe().unwrap();
        w.write_all(b"x").unwrap();
        drop(w);
        // As a parent hands one down: open in the programs it starts. Not in ours.
        assert_eq!(unsafe { libc::fcntl(r.as_raw_fd(), libc::F_SETFD, 0) }, 0);
        let mut f = inherited(r.into_raw_fd(), libc::S_IFIFO).expect("a pipe is taken");
        assert_eq!(unsafe { libc::fcntl(f.as_raw_fd(), libc::F_GETFD) }, libc::FD_CLOEXEC);
        let mut s = String::new();
        f.read_to_string(&mut s).unwrap();
        assert_eq!(s, "x");
        // A regular file, a closed descriptor and the standard streams are left alone.
        let file = std::fs::File::open("/proc/self/stat").unwrap();
        assert!(inherited(file.as_raw_fd(), libc::S_IFIFO).is_none());
        assert!(inherited(1_000_000, libc::S_IFIFO).is_none());
        assert!(inherited(0, libc::S_IFIFO).is_none());
    }

    #[test]
    fn the_prompt_socket_must_be_a_socket() {
        use std::os::fd::{AsRawFd, IntoRawFd};
        let (a, _b) = std::os::unix::net::UnixStream::pair().unwrap();
        let (r, _w) = io::pipe().unwrap();
        assert!(inherited(r.as_raw_fd(), libc::S_IFSOCK).is_none());
        assert!(inherited(a.into_raw_fd(), libc::S_IFSOCK).is_some());
    }

    #[test]
    fn reads_to_eof_within_limit() {
        let (mut r, mut w) = io::pipe().unwrap();
        w.write_all(b"hello").unwrap();
        drop(w);
        assert_eq!(read_all(&mut r, 5, Duration::from_secs(1), || false).unwrap(), b"hello");
        let (mut r, mut w) = io::pipe().unwrap();
        w.write_all(b"hello!").unwrap();
        drop(w);
        assert_eq!(read_all(&mut r, 5, Duration::from_secs(1), || false).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn silent_writer_times_out() {
        let (mut r, _w) = io::pipe().unwrap();
        let t = Instant::now();
        let e = read_all(&mut r, 100, Duration::from_millis(100), || false).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
        assert!(t.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_read_no_longer_wanted_stops() {
        let (mut r, _w) = io::pipe().unwrap();
        // Wanted as it begins, and no more once it has waited a little.
        let asked = std::cell::Cell::new(0);
        let stop = || asked.replace(asked.get() + 1) > 1;
        let t = Instant::now();
        let e = read_all(&mut r, 100, Duration::from_secs(60), stop).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::ConnectionAborted);
        assert!(t.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn a_closed_reader_is_noticed() {
        let (r, mut w) = io::pipe().unwrap();
        assert!(has_reader(&w));
        w.write_all(b"unread").unwrap();
        assert!(has_reader(&w));
        drop(r);
        assert!(!has_reader(&w));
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
