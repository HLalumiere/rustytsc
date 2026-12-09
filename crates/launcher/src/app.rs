//! The running launcher: one per user (a later `rustytsc` hands it its command line),
//! its connection dialogs, its sessions, their questions shown as dialogs, and what
//! happens when one ends (mstsc's error dialog, the connection dialog shown again).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gio, glib};
use promptproto::{LineReader, Status, ToLauncher, ToSession};

use crate::args::Action;
use crate::spawn::{self, Launch};
use crate::window::Dialog;
use crate::{prompts, store};

/// One running session.
struct Running {
    host: String,
    /// Our end of its socket, for answers.
    writer: UnixStream,
    log: Option<PathBuf>,
    /// A connection file written for it, removed when it ends.
    temp: Option<PathBuf>,
    /// The dialog it was started from, which shows again if it fails.
    dialog: Option<Weak<Dialog>>,
    connected: bool,
    cancelled: bool,
    ended: Option<(bool, String)>,
    /// Its open questions, closed if it goes away.
    dialogs: Vec<adw::AlertDialog>,
    _hold: gio::ApplicationHoldGuard,
}

/// The launcher.
pub struct Launcher {
    pub app: adw::Application,
    binary: PathBuf,
    /// Sessions write to our stdout and stderr, not a log each (`--session-output=inherit`).
    inherit_output: bool,
    sessions: RefCell<HashMap<u32, Running>>,
    next: Cell<u32>,
    /// The connection dialogs: shown, or hidden while their session runs.
    dialogs: RefCell<Vec<Rc<Dialog>>>,
    me: Weak<Launcher>,
}

impl Launcher {
    pub fn new(app: adw::Application, binary: PathBuf, inherit_output: bool) -> Rc<Self> {
        Rc::new_cyclic(|me| Self { app, binary, inherit_output, sessions: Default::default(), next: Cell::new(1), dialogs: Default::default(), me: me.clone() })
    }

    /// The session binary (it also lists the devices the pickers offer).
    pub fn session_binary(&self) -> &std::path::Path {
        &self.binary
    }

    /// Do what a command line asks (this start's, or one handed over by a later start).
    pub fn open(self: &Rc<Self>, action: &Action, pass: &[String]) {
        match action {
            Action::Dialog(file) => self.dialog(file.clone(), pass.to_vec()),
            Action::Connect(file) => crate::connect_now(self, file.as_deref(), pass),
            Action::Help | Action::Version => {}
        }
    }

    /// Show a connection dialog for `file` (else Default.rdp): the one showing it already,
    /// else a new one. (A hidden dialog belongs to its session, and stays so.)
    fn dialog(self: &Rc<Self>, file: Option<PathBuf>, switches: Vec<String>) {
        let file = file.map(|f| std::fs::canonicalize(&f).unwrap_or(f));
        let open = self.dialogs.borrow().iter().find(|d| d.window().is_visible() && same_dialog(d.path().as_deref(), d.switches(), file.as_deref(), &switches)).cloned();
        if let Some(d) = open {
            d.window().present();
            return;
        }
        let d = Dialog::new(self, file, switches);
        // Closed by the user (or by `tidy`): forgotten.
        {
            let me = self.me.clone();
            let dw = Rc::downgrade(&d);
            d.window().connect_close_request(move |_| {
                if let (Some(l), Some(d)) = (me.upgrade(), dw.upgrade()) {
                    if let Ok(mut v) = l.dialogs.try_borrow_mut() {
                        v.retain(|x| !Rc::ptr_eq(x, &d));
                    }
                }
                glib::Propagation::Proceed
            });
        }
        d.window().present();
        self.dialogs.borrow_mut().push(d);
    }

    /// Where a session's questions go: over its dialog when that shows, else over any
    /// dialog showing.
    fn parent(&self, of: Option<&Weak<Dialog>>) -> Option<gtk::Window> {
        let own = of.and_then(Weak::upgrade).map(|d| d.window()).filter(|w| w.is_visible());
        own.or_else(|| self.dialogs.borrow().iter().map(|d| d.window()).find(|w| w.is_visible()))
    }

    /// Start a session (from `dialog`, if it came from one). `host` names its log; `temp`
    /// is a file to remove when it ends. Errors are shown (over the dialog when it shows).
    pub fn start(&self, launch: Launch, host: &str, temp: Option<PathBuf>, dialog: Option<&Rc<Dialog>>) -> bool {
        let dialog = dialog.map(Rc::downgrade);
        let id = self.next.get();
        self.next.set(id + 1);
        let log = store::log_dir().filter(|_| !self.inherit_output).and_then(|d| {
            std::fs::DirBuilder::new().recursive(true).create(&d).ok()?;
            spawn::prune_logs(&d, 30);
            let stamp = glib::DateTime::now_local().ok()?.format("%Y%m%d-%H%M%S").ok()?;
            Some(d.join(spawn::log_name(&format!("{stamp}-{id}"), host)))
        });
        let started = match spawn::start(&self.binary, &launch, log.as_deref()) {
            Ok(s) => s,
            Err(e) => {
                if let Some(t) = &temp {
                    let _ = std::fs::remove_file(t);
                }
                self.show_error(&format!("Couldn't start {}: {e}", self.binary.display()), None, dialog.as_ref());
                return false;
            }
        };
        let pid = started.child.id();
        eprintln!("session {id}: started {} (pid {pid}){}", self.binary.display(), log.as_ref().map_or(String::new(), |l| format!(", log {}", l.display())));
        let Ok(reader) = started.socket.try_clone() else {
            self.show_error("Couldn't set up the session's socket.", log, dialog.as_ref());
            return false;
        };
        self.sessions.borrow_mut().insert(
            id,
            Running {
                host: host.to_string(),
                writer: started.socket,
                log,
                temp,
                dialog,
                connected: false,
                cancelled: false,
                ended: None,
                dialogs: Vec::new(),
                _hold: self.app.hold(),
            },
        );
        // Lines from the session, read on a thread and handled here.
        let (tx, rx) = async_channel::unbounded::<ToLauncher>();
        std::thread::spawn(move || {
            let mut r = LineReader::new(reader);
            while let Ok(Some(line)) = r.read_line() {
                match ToLauncher::decode(&line) {
                    Some(m) => {
                        if tx.send_blocking(m).is_err() {
                            break;
                        }
                    }
                    None => eprintln!("session {id}: a line that isn't a message"),
                }
            }
        });
        let me = self.me.clone();
        glib::spawn_future_local(async move {
            while let Ok(m) = rx.recv().await {
                let Some(l) = me.upgrade() else { break };
                l.on_message(id, m);
            }
        });
        // `started.child` isn't waited on: GLib reaps it and tells us here.
        let me = self.me.clone();
        glib::child_watch_add_local(glib::Pid(pid as i32), move |_, status| {
            if let Some(l) = me.upgrade() {
                l.on_exit(id, status);
            }
        });
        true
    }

    /// Write an answer to session `id`.
    fn answer(&self, id: u32, a: &ToSession) {
        if let Some(s) = self.sessions.borrow_mut().get_mut(&id) {
            let line = a.encode();
            if let Err(e) = s.writer.write_all(line.as_bytes()) {
                eprintln!("session {id}: couldn't answer: {e}");
            }
        }
    }

    fn on_message(&self, id: u32, m: ToLauncher) {
        let me = self.me.clone();
        let reply = move |a: ToSession| {
            if let Some(l) = me.upgrade() {
                l.answer(id, &a);
            }
        };
        let dialog = match m {
            ToLauncher::Status(s) => {
                let mut sessions = self.sessions.borrow_mut();
                let Some(r) = sessions.get_mut(&id) else { return };
                match s {
                    Status::Connecting { host } => eprintln!("session {id}: connecting to {host}"),
                    Status::Connected => {
                        r.connected = true;
                        eprintln!("session {id}: connected");
                    }
                    Status::Reconnecting { attempt, max } => eprintln!("session {id}: reconnecting ({attempt} of {max})"),
                    Status::Cancelled => {
                        r.cancelled = true;
                        eprintln!("session {id}: not connecting (the file wasn't accepted)");
                    }
                    Status::Ended { ok, message } => {
                        eprintln!("session {id}: ended{}", if message.is_empty() { String::new() } else { format!(": {message}") });
                        r.ended = Some((ok, message));
                    }
                }
                return;
            }
            ToLauncher::Credentials { id: q, kind, host, user, retry, remember } => {
                eprintln!("session {id}: asks for credentials ({})", if kind.is_pin() { "a PIN" } else { "an account" });
                prompts::credentials(q, kind, &host, &user, retry, remember, reply)
            }
            ToLauncher::Certificate { id: q, host, port, gateway, subject, issuer, fingerprint, previous, changed, mismatch, allow_always } => {
                eprintln!("session {id}: asks about a certificate");
                prompts::certificate(q, &host, port, gateway, &subject, &issuer, &fingerprint, &previous, changed, mismatch, allow_always, reply)
            }
            ToLauncher::Consent { id: q, heading, summary, host, requested, preset, remember } => {
                eprintln!("session {id}: asks before connecting an untrusted file");
                prompts::consent(q, &heading, &summary, &host, &requested, &preset, remember, reply)
            }
        };
        let parent = {
            let sessions = self.sessions.borrow();
            let of = sessions.get(&id).and_then(|r| r.dialog.clone());
            drop(sessions);
            self.parent(of.as_ref())
        };
        prompts::present(&dialog, parent.as_ref());
        // Only open dialogs are kept, to be closed if the session ends first: one closed
        // already must not be closed again (libadwaita 1.5 then calls gtk_window_close on
        // its freed window; the launcher crashed so after U2 and U7). Answered, it goes
        // from the list; `closed` never fires here (probe, 2026-12-09) and `is_visible`
        // stays true, so `on_exit` also checks that it's still in a window.
        {
            let me = self.me.clone();
            dialog.connect_response(None, move |d, _| {
                let Some(l) = me.upgrade() else { return };
                if let Ok(mut sessions) = l.sessions.try_borrow_mut() {
                    if let Some(r) = sessions.get_mut(&id) {
                        r.dialogs.retain(|x| x != d);
                    }
                };
            });
        }
        if let Some(r) = self.sessions.borrow_mut().get_mut(&id) {
            r.dialogs.push(dialog);
        }
    }

    fn on_exit(&self, id: u32, status: i32) {
        let Some(r) = self.sessions.borrow_mut().remove(&id) else { return };
        for d in r.dialogs.iter().filter(|d| d.root().is_some()) {
            d.force_close();
        }
        if let Some(t) = &r.temp {
            let _ = std::fs::remove_file(t);
        }
        let code = libc::WIFEXITED(status).then(|| libc::WEXITSTATUS(status));
        eprintln!("session {id}: exited ({})", code.map_or_else(|| format!("signal {}", libc::WTERMSIG(status)), |c| format!("status {c}")));
        let message = match (&r.ended, r.cancelled) {
            (_, true) => None,
            (Some((_, m)), _) if !m.is_empty() => Some(m.clone()),
            (Some(_), _) => None,
            (None, _) if code == Some(0) => None,
            (None, _) => {
                let tail = r.log.as_ref().and_then(|l| std::fs::read_to_string(l).ok()).map(|t| spawn::tail(&t, 4)).unwrap_or_default();
                Some(if tail.is_empty() {
                    format!("The connection to {} ended unexpectedly.", r.host)
                } else {
                    format!("The connection to {} ended unexpectedly:\n\n{tail}", r.host)
                })
            }
        };
        // A failure before connecting goes back to the dialog it came from.
        let back = r.dialog.as_ref().filter(|_| !r.connected);
        match message {
            Some(m) => self.show_error(&m, r.log.clone(), back),
            // Declined, or ended before connecting: back to the dialog.
            None => match back.and_then(Weak::upgrade) {
                Some(d) => d.window().present(),
                None => self.tidy(),
            },
        }
    }

    /// Show an error; with `back_to`, over that dialog, shown again.
    pub fn show_error(&self, message: &str, log: Option<PathBuf>, back_to: Option<&Weak<Dialog>>) {
        let back = back_to.and_then(Weak::upgrade);
        if let Some(d) = &back {
            d.window().present();
        }
        let hold = self.app.hold();
        let me = self.me.clone();
        let d = prompts::error(message, log, move || {
            let _ = &hold;
            if let Some(l) = me.upgrade() {
                // Released after this runs, so the app may end once the dialog is gone.
                glib::idle_add_local_once(move || l.tidy());
            }
        });
        let parent = back.map(|d| d.window()).or_else(|| self.parent(None));
        prompts::present(&d, parent.as_ref());
    }

    /// Close the dialogs hidden for a session that has gone (as mstsc's process ends with
    /// its connection). With no window, session or open error left, the app ends.
    fn tidy(&self) {
        let used: Vec<Weak<Dialog>> = self.sessions.borrow().values().filter_map(|r| r.dialog.clone()).collect();
        let gone: Vec<Rc<Dialog>> = {
            let mut v = self.dialogs.borrow_mut();
            let (gone, keep) = v.drain(..).partition(|d| !d.window().is_visible() && !used.iter().any(|w| std::ptr::eq(w.as_ptr(), Rc::as_ptr(d))));
            *v = keep;
            gone
        };
        for d in gone {
            d.window().close();
        }
    }
}

/// Whether a dialog showing `open` (opened with `open_switches`) is the one a start for
/// `file` with `switches` asks for: the same file, and no switches of its own that differ
/// (a plain `rustytsc /edit pc.rdp` brings forward the dialog opened with `/f`).
fn same_dialog(open: Option<&std::path::Path>, open_switches: &[String], file: Option<&std::path::Path>, switches: &[String]) -> bool {
    open == file && (switches.is_empty() || switches == open_switches)
}

#[cfg(test)]
mod tests {
    use super::same_dialog;
    use std::path::Path;

    #[test]
    fn the_same_file_brings_its_dialog_forward() {
        let pc = Some(Path::new("/home/me/pc.rdp"));
        let f = ["/f".to_string()];
        assert!(same_dialog(pc, &[], pc, &[]));
        // Opened with switches (as the live test runner does); a plain start finds it.
        assert!(same_dialog(pc, &f, pc, &[]));
        assert!(same_dialog(pc, &f, pc, &f));
        // Switches of its own that differ: a dialog of its own.
        assert!(!same_dialog(pc, &[], pc, &f));
        assert!(!same_dialog(pc, &[], Some(Path::new("/home/me/other.rdp")), &[]));
        assert!(!same_dialog(None, &[], pc, &[]));
        assert!(same_dialog(None, &[], None, &[]));
    }
}
