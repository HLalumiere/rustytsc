//! SIGTERM, SIGINT and SIGHUP end the session as closing its window does: the server
//! hears a disconnect, and FreeRDP's clean-up runs (its clipboard FUSE mount goes with
//! it). Without this the default action killed the process at once (issue #23).
//!
//! The handler only does what is safe in a signal handler: it writes the signal to a
//! pipe that the event loop watches, and arms `alarm` so that a session whose loop is
//! stuck (a prompt waiting, a disconnect that never finishes) still ends a few seconds
//! later, by SIGALRM. A second signal ends it at once, but for a SIGHUP after a SIGHUP:
//! closing a terminal can send two (bash passes on the one the terminal sends us too). On
//! Linux WinPR's timers use timerfd, not SIGALRM, so the alarm is ours alone.
//!
//! A question waiting for an answer, on the terminal or in the launcher's dialog, is
//! cancelled by the first signal (it watches [`cancel_fd`]), so the disconnect can finish within the grace period. So it is
//! when the session ends in any other way ([`end_questions`]: its window closed). Should the
//! process end anyway (the alarm, a second signal), the terminal settings a prompt
//! changed (echo off for a password) are put back first: no destructor runs then.

use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicI32, Ordering};

/// How long a session asked to end by a signal gets to disconnect before SIGALRM ends it.
pub const GRACE_S: u32 = 5;

/// The pipe's write end, for the handler (-1 before `install`).
static WRITE_FD: AtomicI32 = AtomicI32::new(-1);
/// The prompts' cancel pipe: its write end, for the handler and [`end_questions`], and its
/// read end, which a prompt watches. It is never emptied: once the session is ending,
/// every later prompt is cancelled too.
static CANCEL_WRITE: AtomicI32 = AtomicI32::new(-1);
static CANCEL_READ: AtomicI32 = AtomicI32::new(-1);
/// The first signal received (0: none yet).
static FIRST: AtomicI32 = AtomicI32::new(0);

/// The terminal settings a prompt replaced, to put back if the process ends during it:
/// written while [`TTY_FD`] is -1, then published by storing the descriptor (Release); the
/// handler reads them only after loading a descriptor (Acquire).
struct SavedTty(UnsafeCell<MaybeUninit<libc::termios>>);
// Safety: written only by the one thread a prompt runs on, while TTY_FD says nobody may
// read; read only by signal handlers once TTY_FD publishes it (see above).
unsafe impl Sync for SavedTty {}
static SAVED_TTY: SavedTty = SavedTty(UnsafeCell::new(MaybeUninit::uninit()));
static TTY_FD: AtomicI32 = AtomicI32::new(-1);

/// A prompt changed terminal `fd`'s settings from `saved`: put them back if the process
/// ends before [`tty_restored`].
pub fn tty_changed(fd: RawFd, saved: &libc::termios) {
    TTY_FD.store(-1, Ordering::SeqCst);
    // Safety: no handler reads SAVED_TTY while TTY_FD is -1.
    unsafe { (*SAVED_TTY.0.get()).write(*saved) };
    TTY_FD.store(fd, Ordering::Release);
}

/// The prompt put the terminal's settings back itself.
pub fn tty_restored() {
    TTY_FD.store(-1, Ordering::SeqCst);
}

/// Put back the terminal settings a prompt changed, if one is waiting (async-signal-safe:
/// tcsetattr only).
fn restore_tty() {
    let fd = TTY_FD.load(Ordering::Acquire);
    if fd >= 0 {
        // Safety: published before TTY_FD was stored (see SavedTty).
        unsafe { libc::tcsetattr(fd, libc::TCSANOW, (*SAVED_TTY.0.get()).as_ptr()) };
    }
}

/// The descriptor a prompt watches beside the terminal: readable once the session is asked
/// to end, by a signal or otherwise ([`end_questions`]). `None` before [`install`].
pub fn cancel_fd() -> Option<RawFd> {
    Some(CANCEL_READ.load(Ordering::SeqCst)).filter(|fd| *fd >= 0)
}

/// Wait until `fd` has something to read: `true`, or `false` once `cancel` (see
/// [`cancel_fd`]) says that the session is asked to end.
pub fn readable_unless(fd: RawFd, cancel: Option<RawFd>) -> std::io::Result<bool> {
    let mut fds = [libc::pollfd { fd, events: libc::POLLIN, revents: 0 }, libc::pollfd { fd: cancel.unwrap_or(-1), events: libc::POLLIN, revents: 0 }];
    // Safety: two valid pollfd entries (one with a negative descriptor is passed over).
    while unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } < 0 {
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
    Ok(fds[1].revents == 0)
}

/// Whether `fd` has something to read within `time`, or `cancel` says so (see
/// [`readable_unless`], which tells the two apart).
pub fn ready_within(fd: RawFd, cancel: Option<RawFd>, time: std::time::Duration) -> bool {
    let mut fds = [libc::pollfd { fd, events: libc::POLLIN, revents: 0 }, libc::pollfd { fd: cancel.unwrap_or(-1), events: libc::POLLIN, revents: 0 }];
    // Safety: two valid pollfd entries (one with a negative descriptor is passed over).
    // (Interrupted: not yet.)
    unsafe { libc::poll(fds.as_mut_ptr(), 2, time.as_millis() as libc::c_int) > 0 }
}

/// The session is ending: the question it waits on is cancelled, and no other is asked.
/// Its threads can't end while one of them waits for an answer.
pub fn end_questions() {
    let fd = CANCEL_WRITE.load(Ordering::SeqCst);
    if fd >= 0 {
        // Safety: one byte of ours, to a pipe that is open for as long as the process.
        // (A pipe already full is readable, which is all this is for.)
        unsafe { libc::write(fd, [0u8].as_ptr().cast(), 1) };
    }
}

/// Whether a signal asked the session to end.
pub fn received() -> bool {
    FIRST.load(Ordering::SeqCst) != 0
}

/// Whether the session is asked to end: its questions are cancelled.
pub fn cancelled() -> bool {
    let Some(fd) = cancel_fd() else { return false };
    let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
    // Safety: one valid pollfd entry.
    unsafe { libc::poll(&mut p, 1, 0) == 1 }
}

/// Whether `sig`, after a `first` signal, is that one again rather than someone asking
/// twice: the terminal was closed, which can send SIGHUP twice at once.
fn same_hangup(first: i32, sig: i32) -> bool {
    first == libc::SIGHUP && sig == libc::SIGHUP
}

extern "C" fn on_signal(sig: libc::c_int) {
    if let Err(first) = FIRST.compare_exchange(0, sig, Ordering::SeqCst, Ordering::SeqCst) {
        if same_hangup(first, sig) {
            return;
        }
        // Asked twice: don't wait for the disconnect.
        restore_tty();
        unsafe { libc::_exit(128 + sig) };
    }
    unsafe {
        libc::alarm(GRACE_S);
        let b = sig as u8;
        for fd in [WRITE_FD.load(Ordering::SeqCst), CANCEL_WRITE.load(Ordering::SeqCst)] {
            if fd >= 0 {
                libc::write(fd, (&b as *const u8).cast(), 1);
            }
        }
    }
}

/// The grace period is over: put the terminal back, then die by SIGALRM as its default
/// action would (a shell restores its own settings after a death by signal, too).
extern "C" fn on_alarm(_: libc::c_int) {
    restore_tty();
    unsafe {
        libc::signal(libc::SIGALRM, libc::SIG_DFL);
        // Blocked while this handler runs; delivered, with its default action, on return.
        libc::raise(libc::SIGALRM);
    }
}

/// Install the handlers; the returned descriptor becomes readable when a signal came
/// (read it with [`drain`]). SIGALRM gets a handler of ours, which puts the terminal back
/// before it ends the process.
pub fn install() -> std::io::Result<OwnedFd> {
    let mut fds = [0 as RawFd; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    // The write end lives as long as the process: the handler may run at any time.
    WRITE_FD.store(fds[1], Ordering::SeqCst);
    let mut cancel = [0 as RawFd; 2];
    if unsafe { libc::pipe2(cancel.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // Both ends live as long as the process too.
    CANCEL_READ.store(cancel[0], Ordering::SeqCst);
    CANCEL_WRITE.store(cancel[1], Ordering::SeqCst);
    unsafe {
        let mut alarm: libc::sigaction = std::mem::zeroed();
        alarm.sa_sigaction = on_alarm as *const () as usize;
        libc::sigemptyset(&mut alarm.sa_mask);
        if libc::sigaction(libc::SIGALRM, &alarm, std::ptr::null_mut()) != 0 {
            return Err(std::io::Error::last_os_error());
        }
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
pub(crate) mod tests {
    use super::*;
    use std::os::fd::AsRawFd;

    #[test]
    fn a_signal_reaches_the_loop_and_arms_the_deadline() {
        // (Questions of the other tests would be cancelled too.)
        let _g = crate::launcher::tests::alone();
        assert!(!cancelled());
        let fd = install().expect("install");
        unsafe { libc::raise(libc::SIGINT) };
        // The handler ran in this thread, before raise returned.
        assert_eq!(drain(fd.as_raw_fd()), vec![libc::SIGINT]);
        assert_eq!(drain(fd.as_raw_fd()), Vec::<i32>::new(), "read once");
        // Review 2026-12-20 #6: prompts are cancelled, and stay so.
        let cancel = cancel_fd().expect("a cancel pipe");
        let mut p = libc::pollfd { fd: cancel, events: libc::POLLIN, revents: 0 };
        assert_eq!(unsafe { libc::poll(&mut p, 1, 0) }, 1, "a prompt would be cancelled");
        assert_eq!(unsafe { libc::poll(&mut p, 1, 0) }, 1, "and the next one too");
        assert!(cancelled() && received());
        // The alarm it armed, cancelled before it ends the test run (alarm returns the
        // seconds that were left).
        let left = unsafe { libc::alarm(0) };
        assert!(left > 0 && left <= GRACE_S, "deadline armed: {left}");
        assert_eq!(FIRST.swap(0, Ordering::SeqCst), libc::SIGINT);
        assert_eq!(name(libc::SIGTERM), "SIGTERM");
        no_questions_pipe();
    }

    /// As before [`install`], for the tests after this one.
    pub(crate) fn no_questions_pipe() {
        CANCEL_READ.store(-1, Ordering::SeqCst);
        CANCEL_WRITE.store(-1, Ordering::SeqCst);
    }

    #[test]
    fn only_a_repeated_hangup_is_no_second_request() {
        // Review 2026-12-26 #33: closing a terminal can send SIGHUP twice.
        assert!(same_hangup(libc::SIGHUP, libc::SIGHUP));
        for (first, sig) in [
            (libc::SIGINT, libc::SIGINT),
            (libc::SIGTERM, libc::SIGTERM),
            (libc::SIGHUP, libc::SIGINT),
            (libc::SIGHUP, libc::SIGTERM),
            (libc::SIGINT, libc::SIGHUP),
        ] {
            assert!(!same_hangup(first, sig), "{} then {} ends it at once", name(first), name(sig));
        }
    }
}
