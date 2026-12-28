//! `--app-control=PATH`: more programs in an open RemoteApp session. Windows allows one
//! session per user on its client editions, so a second connection for a second program
//! would end the first; this starts it in the session there is, as mstsc does.
//!
//! PATH is a Unix datagram socket, made before connecting. A datagram is `PROGRAM`, or
//! `PROGRAM NUL ARGUMENTS`, as `--app` and `--app-args` take them. Those that come before
//! the server is ready wait for it, and so do those that come while the connection is
//! down, or during the logoff, which a window may still hold up.
//!
//! A sender whose own socket has an address gets an answer: `ok` once the server started
//! the program, else why it didn't, or that the connection broke before the server said.
//! No answer by the session's end: it wasn't started.

use std::io::{Error, ErrorKind};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use smithay_client_toolkit::reexports::calloop::{generic::Generic, Interest, Mode, PostAction};

use super::App;

/// How long a program asked for keeps the session from being logged off, with no other
/// window left, until it shows one.
const WINDOW_WAIT: Duration = Duration::from_secs(30);

/// What FreeRDP sends of a program and of its arguments, in UTF-16 units: more is an error
/// there, and the server would never answer.
const PROGRAM_MAX: usize = 260;
const ARGUMENTS_MAX: usize = 8000;

/// The socket; its file goes with it.
pub struct Control {
    path: PathBuf,
    /// Until it is listened to.
    socket: Option<UnixDatagram>,
    /// To answer with.
    answers: UnixDatagram,
    /// Oldest first, until each failed or a window came.
    asked: Vec<Asked>,
    /// The connection is down: what is asked for waits.
    away: bool,
}

/// A program asked for.
struct Asked {
    program: String,
    arguments: String,
    from: SocketAddr,
    /// When the server was asked.
    sent: Option<Instant>,
    /// The server started it.
    started: bool,
}

impl Control {
    /// Make the socket, for this user alone. One that an ended session left is replaced;
    /// one in use, or a file of another kind, is an error.
    pub fn bind(path: &Path) -> Result<Self, String> {
        let bad = |e: Error| format!("--app-control: {}: {e}", path.display());
        match std::fs::symlink_metadata(path) {
            Ok(m) if !m.file_type().is_socket() => return Err(bad(Error::new(ErrorKind::AlreadyExists, "not a socket"))),
            Ok(_) => match UnixDatagram::unbound().and_then(|s| s.connect(path)) {
                Err(e) if e.kind() == ErrorKind::ConnectionRefused => std::fs::remove_file(path).map_err(bad)?,
                Err(e) => return Err(bad(e)),
                Ok(()) => return Err(bad(ErrorKind::AddrInUse.into())),
            },
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(bad(e)),
        }
        let socket = UnixDatagram::bind(path).map_err(bad)?;
        socket.set_nonblocking(true).map_err(bad)?;
        let answers = socket.try_clone().map_err(bad)?;
        let control = Self { path: path.to_path_buf(), socket: Some(socket), answers, asked: Vec::new(), away: false };
        std::fs::set_permissions(path, PermissionsExt::from_mode(0o600)).map_err(bad)?;
        Ok(control)
    }

    /// Whether a program asked for may still show a window: no time to log off.
    pub(super) fn awaits_window(&self, now: Instant) -> bool {
        self.asked.iter().any(|a| a.sent.is_none_or(|t| now.saturating_duration_since(t) < WINDOW_WAIT))
    }

    /// The server's answer to a program's start (`failed`: why it didn't). Whether it was
    /// one asked for here.
    pub(super) fn answered(&mut self, program: &str, failed: Option<&str>) -> bool {
        let Some(i) = self.asked.iter().position(|a| a.sent.is_some() && !a.started && a.program == program) else { return false };
        // (A sender without an address, or gone, asked for no answer.)
        let _ = self.answers.send_to_addr(failed.unwrap_or("ok").as_bytes(), &self.asked[i].from);
        if failed.is_some() {
            self.asked.remove(i);
        } else {
            self.asked[i].started = true;
        }
        true
    }

    /// The connection broke: what the server was asked for and hasn't answered it may never
    /// have heard of, and it won't say. Those that come now wait for [`Control::back`].
    pub(super) fn lost(&mut self) {
        self.away = true;
        for a in self.asked.extract_if(.., |a| a.sent.is_some() && !a.started) {
            let _ = self.answers.send_to_addr(b"the connection broke before the server answered", &a.from);
        }
    }

    /// The server takes programs again.
    pub(super) fn back(&mut self) {
        self.away = false;
    }

    /// The programs to ask the server for now. One started that showed no window in time
    /// is forgotten.
    fn due(&mut self, now: Instant) -> Vec<(String, String)> {
        if self.away {
            return Vec::new();
        }
        self.asked.retain(|a| !a.started || a.sent.is_none_or(|t| now.saturating_duration_since(t) < WINDOW_WAIT));
        self.asked.iter_mut().filter(|a| a.sent.is_none()).map(|a| {
            a.sent = Some(now);
            (a.program.clone(), a.arguments.clone())
        }).collect()
    }

    /// A window came: the oldest program started has it, as far as can be told.
    pub(super) fn window_came(&mut self) {
        if let Some(i) = self.asked.iter().position(|a| a.started) {
            self.asked.remove(i);
        }
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// A datagram's program and arguments, or why it is refused. Control characters are, as in
/// `--app`.
fn request(data: &[u8]) -> Result<(String, String), &'static str> {
    let text = std::str::from_utf8(data).map_err(|_| "the request isn't UTF-8")?;
    let (program, arguments) = text.split_once('\0').unwrap_or((text, ""));
    let longer = |s: &str, max| s.encode_utf16().count() > max;
    if program.is_empty() {
        Err("the request names no program")
    } else if program.chars().chain(arguments.chars()).any(char::is_control) {
        Err("the request holds control characters")
    } else if longer(program, PROGRAM_MAX) || longer(arguments, ARGUMENTS_MAX) {
        Err("the request is too long")
    } else {
        Ok((program.to_string(), arguments.to_string()))
    }
}

impl App {
    /// The server takes programs from now on: start those asked for. (It says so again in
    /// a new session after a reconnect; the socket is listened to once.)
    pub(super) fn control_listen(&mut self) {
        // A connection that broke before this one has nothing more to say.
        if let Some(c) = self.app_control.as_mut() {
            c.back();
        }
        let Some(socket) = self.app_control.as_mut().and_then(|c| c.socket.take()) else { return };
        let added = self.loop_handle.insert_source(Generic::new(socket, Interest::READ, Mode::Level), |_, socket, app: &mut App| {
            // More than Windows takes of a program and its arguments together.
            let mut buf = vec![0u8; 65536];
            while let Ok((n, from)) = socket.recv_from(&mut buf) {
                let Some(c) = app.app_control.as_mut() else { break };
                match request(&buf[..n]) {
                    Ok((program, arguments)) => {
                        c.asked.push(Asked { program, arguments, from, sent: None, started: false });
                    }
                    Err(why) => {
                        eprintln!("remoteapp: --app-control: {why}");
                        let _ = c.answers.send_to_addr(why.as_bytes(), &from);
                    }
                }
            }
            app.control_start();
            Ok(PostAction::Continue)
        });
        if let Err(e) = added {
            eprintln!("remoteapp: --app-control: {e}");
        }
    }

    /// Start the programs asked for and not started yet, unless the connection is down or
    /// the session is logging off.
    pub(super) fn control_start(&mut self) {
        if self.rail_logging_off() {
            return;
        }
        let Some(c) = self.app_control.as_mut() else { return };
        for (program, arguments) in c.due(Instant::now()) {
            eprintln!("remoteapp: starting another program: {program}");
            self.rail_start_program(program, arguments);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_name_a_program_and_its_arguments() {
        let some = |p: &str, a: &str| Ok((p.to_string(), a.to_string()));
        assert_eq!(request(b"||excel"), some("||excel", ""));
        assert_eq!(request(b"C:\\a b.exe\0\"x y\""), some("C:\\a b.exe", "\"x y\""));
        for bad in [&b""[..], b"\0x", b"a\nb", b"a\0b\0c", b"\xff"] {
            assert!(request(bad).is_err(), "{bad:?}");
        }
        assert!(request("é".repeat(PROGRAM_MAX).as_bytes()).is_ok());
        assert!(request("é".repeat(PROGRAM_MAX + 1).as_bytes()).is_err());
        assert!(request(format!("a\0{}", "b".repeat(ARGUMENTS_MAX + 1)).as_bytes()).is_err());
    }

    #[test]
    fn a_program_asked_for_is_answered_and_holds_the_logoff_until_its_window() {
        let dir = std::env::temp_dir().join(format!("rustytsc-asked-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut c = Control::bind(&dir.join("socket")).unwrap();
        let sender = UnixDatagram::bind(dir.join("sender")).unwrap();
        sender.set_nonblocking(true).unwrap();
        let answer = || {
            let mut b = [0; 64];
            sender.recv(&mut b).ok().map(|n| String::from_utf8_lossy(&b[..n]).into_owned())
        };
        let now = Instant::now();
        let ask = |program: &str, sent| Asked { program: program.into(), arguments: String::new(), from: sender.local_addr().unwrap(), sent, started: false };
        assert!(!c.awaits_window(now));
        c.asked.push(ask("a", None));
        assert!(c.awaits_window(now + WINDOW_WAIT * 9), "held back: not the server's turn yet");
        assert!(!c.answered("a", None), "an answer to someone else's");
        c.asked[0].sent = Some(now);
        assert!(c.awaits_window(now) && !c.awaits_window(now + WINDOW_WAIT));
        assert!(!c.answered("b", None));
        c.window_came();
        assert!(c.awaits_window(now), "another program's window");
        assert!(c.answered("a", None));
        assert_eq!(answer().as_deref(), Some("ok"));
        assert!(c.awaits_window(now), "its window is still to come");
        c.window_came();
        assert!(!c.awaits_window(now));
        c.asked.push(ask("a", Some(now)));
        assert!(c.answered("a", Some("not found")));
        assert_eq!(answer().as_deref(), Some("not found"));
        assert!(!c.awaits_window(now), "none will come");

        // The connection breaks: one asked for is told, the others stay.
        c.asked.push(ask("a", Some(now)));
        c.asked.push(ask("b", Some(now)));
        assert!(c.answered("b", None));
        assert_eq!(answer().as_deref(), Some("ok"));
        c.lost();
        assert!(answer().is_some_and(|a| a.contains("connection")));
        assert!(!c.answered("a", None), "it isn't mistaken for a later one");
        c.asked.push(ask("a", None));
        assert!(c.due(now).is_empty(), "nothing is asked for while it is down");
        c.back();
        assert_eq!(c.due(now), [("a".to_string(), String::new())]);
        assert!(c.due(now).is_empty(), "once");
        assert!(c.answered("a", None));
        assert_eq!(answer().as_deref(), Some("ok"));
        assert!(c.due(now + WINDOW_WAIT).is_empty() && c.asked.is_empty(), "started, and no window came");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_socket_replaces_only_a_dead_one() {
        let dir = std::env::temp_dir().join(format!("rustytsc-control-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("socket");
        let live = Control::bind(&path).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(Control::bind(&path).is_err(), "in use");
        drop(live);
        assert!(!path.exists(), "it goes with the session");
        drop(UnixDatagram::bind(&path).unwrap());
        assert!(path.exists());
        drop(Control::bind(&path).expect("a dead one is replaced"));
        std::fs::write(&path, "mine").unwrap();
        assert!(Control::bind(&path).is_err(), "a file");
        assert_eq!(std::fs::read(&path).unwrap(), b"mine");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
