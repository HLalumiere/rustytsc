//! SIGTERM, SIGINT and SIGHUP end the session as closing its window does: the server
//! hears a disconnect, and FreeRDP's clean-up runs (its clipboard FUSE mount goes with
//! it). Without this the default action killed the process at once (issue #23).
//!
//! The handler only does what is safe in a signal handler: it writes the signal to a
//! pipe that the event loop watches, and arms `alarm` so that a session whose loop is
//! stuck (a prompt waiting, a disconnect that never finishes) still ends a few seconds
//! later, by SIGALRM. A second signal ends it at once. On Linux WinPR's timers use
//! timerfd, not SIGALRM, so the alarm is ours alone.

use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};

/// How long a session asked to end by a signal gets to disconnect before SIGALRM ends it.
pub const GRACE_S: u32 = 5;

/// The pipe's write end, for the handler (-1 before `install`).
static WRITE_FD: AtomicI32 = AtomicI32::new(-1);
/// Signals received so far.
static RECEIVED: AtomicU32 = AtomicU32::new(0);

extern "C" fn on_signal(sig: libc::c_int) {
    if RECEIVED.fetch_add(1, Ordering::SeqCst) > 0 {
        // Asked twice: don't wait for the disconnect.
        unsafe { libc::_exit(128 + sig) };
    }
    unsafe {
        libc::alarm(GRACE_S);
        let fd = WRITE_FD.load(Ordering::SeqCst);
        if fd >= 0 {
            let b = sig as u8;
            libc::write(fd, (&b as *const u8).cast(), 1);
        }
    }
}

/// Install the handlers; the returned descriptor becomes readable when a signal came
/// (read it with [`drain`]). SIGALRM gets its default action back, in case something
/// set it otherwise.
pub fn install() -> std::io::Result<OwnedFd> {
    let mut fds = [0 as RawFd; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    // The write end lives as long as the process: the handler may run at any time.
    WRITE_FD.store(fds[1], Ordering::SeqCst);
    unsafe {
        libc::signal(libc::SIGALRM, libc::SIG_DFL);
        for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = on_signal as *const () as usize;
            action.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut action.sa_mask);
            if libc::sigaction(sig, &action, std::ptr::null_mut()) != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
    }
    Ok(read)
}

/// The signals waiting in the pipe (their numbers), emptying it.
pub fn drain(fd: RawFd) -> Vec<i32> {
    let mut got = Vec::new();
    let mut buf = [0u8; 16];
    loop {
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            break;
        }
        got.extend(buf[..n as usize].iter().map(|&b| i32::from(b)));
    }
    got
}

/// The signal's name, for the log.
pub fn name(sig: i32) -> &'static str {
    match sig {
        libc::SIGTERM => "SIGTERM",
        libc::SIGINT => "SIGINT",
        libc::SIGHUP => "SIGHUP",
        _ => "a signal",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;

    #[test]
    fn a_signal_reaches_the_loop_and_arms_the_deadline() {
        let fd = install().expect("install");
        unsafe { libc::raise(libc::SIGINT) };
        // The handler ran in this thread, before raise returned.
        assert_eq!(drain(fd.as_raw_fd()), vec![libc::SIGINT]);
        assert_eq!(drain(fd.as_raw_fd()), Vec::<i32>::new(), "read once");
        // The alarm it armed, cancelled before it ends the test run (alarm returns the
        // seconds that were left).
        let left = unsafe { libc::alarm(0) };
        assert!(left > 0 && left <= GRACE_S, "deadline armed: {left}");
        assert_eq!(RECEIVED.swap(0, Ordering::SeqCst), 1);
        assert_eq!(name(libc::SIGTERM), "SIGTERM");
    }
}
