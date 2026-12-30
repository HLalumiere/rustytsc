//! The `rustytsc` launcher's side of the session, when it started us with `--prompt-fd`:
//! prompts go to it as GTK dialogs instead of the terminal, and the session tells it how
//! the connection goes (crate `promptproto`). Without the socket every function here
//! does nothing and [`ask`] returns `None`, so callers fall back to the terminal.

use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use promptproto::{LineReader, Status, ToLauncher, ToSession};

/// The socket, split: answers are read under `reader` (held for a whole question, so
/// questions from two threads take turns), and lines are written under `writer` (held
/// only for one write, so a status line never waits for a question to be answered).
struct Link {
    reader: Mutex<LineReader<Answers>>,
    writer: Mutex<UnixStream>,
    next_id: std::sync::atomic::AtomicU32,
}

/// The launcher's answers, waited for until the session is asked to end: a dialog left open
/// mustn't hold up its end (the launcher closes it once we have exited).
struct Answers {
    stream: UnixStream,
    cancel: fn() -> Option<RawFd>,
}

impl Read for Answers {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if !crate::signals::readable_unless(self.stream.as_raw_fd(), (self.cancel)())? {
            // (Not `Interrupted`, which asks for another try.)
            return Err(std::io::Error::other("the session is asked to end"));
        }
        self.stream.read(out)
    }
}

static LINK: Mutex<Option<std::sync::Arc<Link>>> = Mutex::new(None);

fn link() -> Option<std::sync::Arc<Link>> {
    // One link for all the tests, side by side in one process: a test that gets here
    // (from any of its threads) without the lock talks to another test's launcher.
    #[cfg(test)]
    if tests::LOCK.try_lock().is_ok() {
        panic!("a test uses the launcher's link without its lock (launcher::tests::alone)");
    }
    LINK.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
}

/// Take over the socket the launcher handed down (claimed in `main`), if any.
pub fn attach(stream: UnixStream) {
    let Ok(mut writer) = stream.try_clone() else {
        eprintln!("launcher: couldn't use its socket; asking on the terminal");
        return;
    };
    // The version first: a launcher that speaks another closes the socket, and our
    // questions then count as cancelled.
    let _ = writer.write_all(promptproto::hello().as_bytes());
    let l = Link { reader: Mutex::new(LineReader::new(Answers { stream, cancel: crate::signals::cancel_fd })), writer: Mutex::new(writer), next_id: 1.into() };
    *LINK.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(std::sync::Arc::new(l));
}

/// A launcher started us: its dialogs ask the questions.
pub fn present() -> bool {
    link().is_some()
}

/// Write one message; `false` if the launcher is gone.
fn send(l: &Link, m: &ToLauncher) -> bool {
    let line = m.encode();
    let mut w = l.writer.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    w.write_all(line.as_bytes()).and_then(|_| w.flush()).is_ok()
}

/// A question couldn't be asked, or not answered: the launcher was gone, or of another
/// version. Not one the user cancelled, nor one given up as the session ends.
static UNASKED: AtomicBool = AtomicBool::new(false);

/// What is said where that ended the connection. On stderr: the launcher that isn't
/// listening may still show the log's end.
pub const COULDNT_ASK: &str = "The connection needs an answer from you, and the rustytsc that would ask you is gone, or of another version: it was updated while it was open. Close all of its windows and start it again.";

/// A question of this connection failed for want of a launcher, and it hasn't connected
/// since.
pub fn unasked() -> bool {
    UNASKED.load(Ordering::Acquire)
}

fn went_unasked() {
    if !crate::signals::cancelled() {
        UNASKED.store(true, Ordering::Release);
    }
}

/// Tell the launcher how the connection goes (nothing without one).
pub fn status(s: Status) {
    if s == Status::Connected {
        UNASKED.store(false, Ordering::Release);
        crate::prompt::connected();
    }
    notify(&ToLauncher::Status(s));
}

/// Tell the launcher something that needs no answer (nothing without one).
pub fn notify(m: &ToLauncher) {
    if let Some(l) = link() {
        send(&l, m);
    }
}

/// Ask the launcher, `make` building the request from its id, and wait for the answer
/// to it. `None` without a launcher, or if it went away or answered nonsense: the caller
/// treats that as a cancel (fail closed). Nor is anything asked once the session is ending.
pub fn ask(make: impl FnOnce(u32) -> ToLauncher) -> Option<ToSession> {
    ask_while(make, None)
}

/// How often [`ask_unless`] looks whether its question is moot.
const MOOT_CHECK: std::time::Duration = std::time::Duration::from_millis(200);

/// [`ask`], given up (`None`) once `moot` says that no answer is needed any more; one that
/// comes all the same is skipped by the next question. Closing the dialog is the caller's to
/// see to.
pub fn ask_unless(make: impl FnOnce(u32) -> ToLauncher, moot: &mut dyn FnMut() -> bool) -> Option<ToSession> {
    ask_while(make, Some(moot))
}

fn ask_while(make: impl FnOnce(u32) -> ToLauncher, mut moot: Option<&mut dyn FnMut() -> bool>) -> Option<ToSession> {
    let l = link()?;
    let mut reader = l.reader.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    // (Looked at now: another thread's question may have been waited for.)
    if crate::signals::cancelled() {
        return None;
    }
    let id = l.next_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if !send(&l, &make(id)) {
        went_unasked();
        eprintln!("launcher: gone; the question counts as cancelled");
        return None;
    }
    loop {
        if let Some(moot) = moot.as_mut() {
            while !reader.has_line() && !crate::signals::ready_within(reader.get_ref().stream.as_raw_fd(), crate::signals::cancel_fd(), MOOT_CHECK) {
                if moot() {
                    return None;
                }
            }
        }
        match reader.read_line() {
            Ok(Some(line)) => match ToSession::decode(&line) {
                Some(a) if a.id() == id => return Some(a),
                // An answer to an older question (one we gave up on): skip it.
                Some(_) => continue,
                None => {
                    eprintln!("launcher: an answer that isn't one; the question counts as cancelled");
                    return None;
                }
            },
            Ok(None) => {
                went_unasked();
                eprintln!("launcher: gone; the question counts as cancelled");
                return None;
            }
            Err(e) => {
                went_unasked();
                eprintln!("launcher: no answer ({e}); the question counts as cancelled");
                return None;
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use promptproto::CertDecision;

    /// Held by every test that uses the process-wide link, or only gets to it: a session
    /// that connects says so to the launcher ([`link`] checks).
    pub(crate) static LOCK: Mutex<()> = Mutex::new(());

    /// Have the link to oneself, to the end of the test (declared before what uses it).
    pub(crate) fn alone() -> std::sync::MutexGuard<'static, ()> {
        LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A fake launcher on a thread: answers each request with `answer(request)`, and
    /// returns every line it got when the session side drops its link.
    pub(crate) fn fake_launcher(answer: impl Fn(&ToLauncher) -> Option<ToSession> + Send + 'static) -> std::thread::JoinHandle<Vec<ToLauncher>> {
        let (ours, theirs) = UnixStream::pair().unwrap();
        attach(ours);
        std::thread::spawn(move || {
            let mut w = theirs.try_clone().unwrap();
            let mut r = LineReader::new(theirs);
            let mut got = Vec::new();
            let hello = r.read_line().unwrap().expect("the version first");
            assert_eq!(promptproto::hello_version(&hello), Some(promptproto::VERSION));
            while let Ok(Some(l)) = r.read_line() {
                let m = ToLauncher::decode(&l).expect("a message");
                if let Some(a) = answer(&m) {
                    w.write_all(a.encode().as_bytes()).unwrap();
                }
                got.push(m);
            }
            got
        })
    }

    /// Drop the link, so the fake launcher sees the end of input.
    pub(crate) fn detach() {
        *LINK.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    #[test]
    fn questions_get_their_answers_and_status_goes_through() {
        let _g = alone();
        let t = fake_launcher(|m| match m {
            // An answer to some other question first: skipped.
            ToLauncher::Certificate { id, .. } => Some(ToSession::Certificate { id: *id, decision: CertDecision::Once }),
            _ => None,
        });
        assert!(present());
        status(Status::Connecting { host: "h".into() });
        let a = ask(|id| ToLauncher::Certificate {
            id,
            host: "h".into(),
            port: 3389,
            gateway: false,
            subject: String::new(),
            issuer: String::new(),
            fingerprint: String::new(),
            previous: String::new(),
            changed: false,
            mismatch: false,
            allow_always: true,
        });
        assert!(matches!(a, Some(ToSession::Certificate { decision: CertDecision::Once, .. })));
        detach();
        let got = t.join().unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], ToLauncher::Status(Status::Connecting { host: "h".into() }));
        assert!(!present());
    }

    #[test]
    fn a_question_is_given_up_when_the_session_is_asked_to_end() {
        use std::sync::OnceLock;
        static SIGNAL: OnceLock<(UnixStream, UnixStream)> = OnceLock::new();
        let (signal, _) = SIGNAL.get_or_init(|| UnixStream::pair().unwrap());
        let (stream, mut theirs) = UnixStream::pair().unwrap();
        let mut answers = LineReader::new(Answers { stream, cancel: || SIGNAL.get().map(|(_, watched)| watched.as_raw_fd()) });
        // Nothing asked the session to end: the answer is read.
        theirs.write_all(b"certificate\t1\tonce\n").unwrap();
        assert_eq!(answers.read_line().unwrap().unwrap().as_str(), "certificate\t1\tonce");
        // The dialog is still up, and no answer comes: without the signal this waits.
        let mut signal: &UnixStream = signal;
        signal.write_all(b"\x0f").unwrap();
        assert!(answers.read_line().is_err());
    }

    #[test]
    fn a_question_that_is_moot_is_given_up() {
        let _g = alone();
        // (Another test's question may have failed for want of a launcher.)
        status(Status::Connected);
        // The first gets no answer: its dialog is still open.
        let t = fake_launcher(|m| match m {
            ToLauncher::StillRestarting { id: 1 } => None,
            ToLauncher::StillRestarting { id } => Some(ToSession::StillRestarting { id: *id, wait: true }),
            _ => None,
        });
        let question = |id| ToLauncher::StillRestarting { id };
        let mut looks = 0;
        let moot = &mut || {
            looks += 1;
            looks == 2
        };
        assert_eq!(ask_unless(question, moot), None);
        assert_eq!(looks, 2);
        assert!(!unasked(), "nobody failed to ask");
        assert_eq!(ask_unless(question, &mut || false), Some(ToSession::StillRestarting { id: 2, wait: true }));
        detach();
        assert_eq!(t.join().unwrap().len(), 2);
    }

    #[test]
    fn a_launcher_that_goes_away_cancels() {
        let _g = alone();
        let (ours, theirs) = UnixStream::pair().unwrap();
        attach(ours);
        drop(theirs);
        let question = |id| ToLauncher::Credentials { id, kind: promptproto::AuthKind::Server, host: "h".into(), user: String::new(), retry: false, remember: false, privacy: promptproto::Privacy::Private, redirected: None, accepted: false, allow_always: false, also_for: None };
        let a = ask(question);
        assert_eq!(a, None);
        // Told from an answer of the user's: the session ends saying why, unless it got
        // connected all the same (review 2026-12-26 #2).
        assert!(unasked());
        status(Status::Connected);
        assert!(!unasked());
        detach();
        let t = fake_launcher(|m| match m {
            ToLauncher::Credentials { id, .. } => Some(ToSession::Credentials { id: *id, answer: None }),
            _ => None,
        });
        assert!(matches!(ask(question), Some(ToSession::Credentials { answer: None, .. })));
        assert!(!unasked());
        detach();
        t.join().unwrap();
        assert_eq!(ask(|_| ToLauncher::Status(Status::Connected)), None);
    }
}
