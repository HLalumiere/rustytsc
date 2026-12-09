//! The running launcher: its sessions, their questions shown as dialogs, and what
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

use crate::spawn::{self, Launch};
use crate::{prompts, store};

/// One running session.
struct Running {
    host: String,
    /// Our end of its socket, for answers.
    writer: UnixStream,
    log: Option<PathBuf>,
    /// A connection file written for it, removed when it ends.
    temp: Option<PathBuf>,
    /// Started from the dialog, which shows again if it fails.
    from_dialog: bool,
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
    /// The connection dialog, once built.
    pub window: RefCell<Option<Rc<crate::window::Dialog>>>,
    me: Weak<Launcher>,
}

impl Launcher {
    pub fn new(app: adw::Application, binary: PathBuf, inherit_output: bool) -> Rc<Self> {
        Rc::new_cyclic(|me| Self { app, binary, inherit_output, sessions: Default::default(), next: Cell::new(1), window: Default::default(), me: me.clone() })
    }

    /// The session binary (it also lists the devices the pickers offer).
    pub fn session_binary(&self) -> &std::path::Path {
        &self.binary
    }

    /// The dialog's window when it shows (prompts go over it).
    fn parent(&self) -> Option<gtk::Window> {
        self.window.borrow().as_ref().map(|d| d.window()).filter(|w| w.is_visible())
    }

    /// Start a session. `host` names its log; `temp` is a file to remove when it ends.
    /// Errors are shown (over the dialog when it shows).
    pub fn start(&self, launch: Launch, host: &str, temp: Option<PathBuf>, from_dialog: bool) -> bool {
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
                self.show_error(&format!("Couldn't start {}: {e}", self.binary.display()), None, from_dialog);
                return false;
            }
        };
        let pid = started.child.id();
        eprintln!("session {id}: started {} (pid {pid}){}", self.binary.display(), log.as_ref().map_or(String::new(), |l| format!(", log {}", l.display())));
        let Ok(reader) = started.socket.try_clone() else {
            self.show_error("Couldn't set up the session's socket.", log, from_dialog);
            return false;
        };
        self.sessions.borrow_mut().insert(
            id,
            Running {
                host: host.to_string(),
                writer: started.socket,
                log,
                temp,
                from_dialog,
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
        prompts::present(&dialog, self.parent().as_ref());
        // Only open dialogs are kept, to be closed if the session ends first: one closed
        // already must not be closed again (libadwaita 1.5 then calls gtk_window_close on
        // its freed window; the launcher crashed so after U2). `is_visible` stays true
        // after a dialog closes, so the `closed` signal says when it goes.
        {
            let me = self.me.clone();
            dialog.connect_closed(move |d| {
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
        for d in &r.dialogs {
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
        let failed = message.is_some() && !r.connected;
        match message {
            Some(m) => self.show_error(&m, r.log.clone(), r.from_dialog && failed),
            // Declined, or a failure before connecting: back to the dialog.
            None if r.from_dialog && !r.connected => self.show_dialog(),
            None => self.maybe_quit(),
        }
    }

    /// Show the connection dialog again.
    pub fn show_dialog(&self) {
        if let Some(d) = self.window.borrow().as_ref() {
            d.window().present();
        }
    }

    /// Show an error; with `back_to_dialog`, over the dialog, shown again.
    pub fn show_error(&self, message: &str, log: Option<PathBuf>, back_to_dialog: bool) {
        if back_to_dialog {
            self.show_dialog();
        }
        let hold = self.app.hold();
        let me = self.me.clone();
        let d = prompts::error(message, log, move || {
            let _ = &hold;
            if let Some(l) = me.upgrade() {
                // Released after this runs, so the app may end once the dialog is gone.
                glib::idle_add_local_once(move || l.maybe_quit());
            }
        });
        prompts::present(&d, self.parent().as_ref());
    }

    /// With no session left and the dialog hidden, end (as mstsc does when its last
    /// connection closes).
    fn maybe_quit(&self) {
        if !self.sessions.borrow().is_empty() || self.parent().is_some() {
            return;
        }
        if let Some(d) = self.window.borrow_mut().take() {
            d.window().close();
        }
    }
}
