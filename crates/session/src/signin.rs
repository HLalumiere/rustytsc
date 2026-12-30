//! The sign-in's questions, for the protocols whose module leaves them to the session
//! (VNC, SPICE): what a server is asked about, what is remembered of it, and when a
//! password nobody typed may be sent. RDP's are FreeRDP's callbacks (`crate::bridge`).

use std::sync::{Arc, Mutex, PoisonError};

use promptproto::{AuthKind, Privacy};
use rdpfile::catalog::Protocol;
use remote::{CertificateDecision, CertificateInfo, Credentials, EndReason};

use crate::keyring::{self, Found, Kind, Target};
use crate::pins::{self, Open, What};
use crate::prompt;

/// A line of the protocol's `--debug` topic.
macro_rules! trace {
    ($sign_in:expr, $($arg:tt)*) => {
        if crate::flags::debug($sign_in.protocol.name()) {
            eprintln!("{:9.3} {}: {}", crate::flags::elapsed(), $sign_in.protocol.name(), format!($($arg)*));
        }
    };
}

/// The first screen's sign-in, for a further screen of the same computer
/// (VNC's `vnc heads`): what signed the first in is tried before anyone is asked again.
#[derive(Clone)]
pub struct Lead {
    /// What the keyring holds for the first screen's connection.
    pub held: Arc<Mutex<Option<keyring::Held>>>,
    /// The first screen's port, which a saved password is under.
    pub port: u16,
}

/// Why the user is asked whether to go on without some protection.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Why {
    /// The server showed more of who it is before.
    LessThanBefore,
    /// A password nobody typed now is sent if they do.
    SendsPassword,
}

/// The sign-in's questions, answered: by the runner's pipe, the keyring, the servers
/// the user said to remember, and at last the user (the app's dialogs, or the
/// terminal). A server is signed in to once a connection, so a password the server turns down is
/// asked for again on a new one ([`SignIn::again`]), and what was accepted on the first
/// isn't asked about on the next. No password is kept here once the server has
/// answered. One that was typed is held in the keyring for the session's length
/// ([`keyring::Held`]: in the keyring's memory, never on disk), so that a session
/// brought back after its connection broke signs in again with nobody asked, and is
/// removed from there when the session has ended. A saved one is read again. Where
/// neither can be (`/public`, no keyring), the user is asked again.
///
/// A password nobody typed for this connection (saved, held, the first screen's) goes to
/// a server that isn't checked, or over a connection that isn't encrypted, only where the
/// user goes on with that for this server: they said yes when asked, or typed one there
/// in this session, seeing what it lacks. (Having it remembered says nothing for the next
/// session, which asks before it sends it.) A server known by its certificate or key, or
/// that this session reached with more, is asked about as soon as it shows less.
pub struct SignIn {
    /// Whose servers these are: what is remembered and saved of them is kept under it.
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    /// The SSH computer the way goes through.
    pub through: Option<crate::tunnel::Jump>,
    /// The way there is protected by something else (SSH, to its end): what the protocol
    /// itself lacks doesn't matter.
    pub protected: bool,
    /// Nothing is kept on this machine (`/public`): no keyring, no remembered server.
    pub public: bool,
    /// Someone else's file says who may answer for the server here: whose certificates to
    /// trust, for whom, or the proxy to go through. That one does says only that the file
    /// sent us there, so no saved password goes to it, and none is saved for it.
    pub vouched_by_file: bool,
    /// Ask even when a password is saved (`/prompt`); saving is still offered.
    pub always_prompt: bool,
    /// `--cert-fingerprint` was given: `only` names the certificates and keys to
    /// accept, and nobody is asked about another.
    pub pinned: bool,
    pub only: Vec<String>,
    /// The name to offer where the server wants one (`--user`, the file's).
    pub user: Option<String>,
    /// What the connection under way lacks, which the password's question says; `None`
    /// for one that is encrypted, with a server that showed who it is.
    pub open: Option<Open>,
    /// What the log said last that a connection lacks.
    pub said: Option<Open>,
    /// What the user goes on without in this session, by the port it was said of: a
    /// password they typed on such a connection, or a yes to the question. (Shared with
    /// the computer's further screens.)
    pub going_on: Arc<Mutex<Vec<(u16, Open)>>>,
    /// The user typed the password for the connection under way (or the runner gave it),
    /// having been told what it lacks.
    pub typed: bool,
    /// What this session's last connection that signed in lacked; the outer `None` before
    /// there was one.
    pub was_in: Option<Option<Open>>,
    /// Why the connection was given up, where the crate has no word for it.
    pub why: Option<String>,
    /// How often the server turned the sign-in down.
    pub refused: u32,
    /// The password came from the runner's pipe: it has no other to give.
    pub given: bool,
    /// The keyring's password was offered once; asked again, it was refused.
    pub tried_saved: bool,
    /// The note that there is no keyring was shown.
    pub said_unavailable: bool,
    /// What was typed and is to be remembered, once the server takes it.
    pub to_save: Option<(Target, keyring::Saved)>,
    /// The certificates and keys accepted so far, by their SHA-256 in hex.
    pub accepted: Vec<String>,
    /// The session is being brought back: its new connection signs in as a first one.
    pub back: bool,
    /// What the sign-in under way was given, if it wasn't the keyring's saved one: to
    /// be held in the keyring once the server takes it.
    pub to_hold: Option<keyring::Saved>,
    /// The password that signed the session in, held in the keyring until it ends.
    /// (Shared with the computer's further screens, which read it from there: [`Lead`].)
    pub held: Arc<Mutex<Option<keyring::Held>>>,
    /// This is a further screen of a computer: its first screen's sign-in.
    pub lead: Option<Lead>,
    /// The first screen's password was offered once.
    pub tried_lead: bool,
}

impl SignIn {
    /// Sign-ins the server may turn down before we stop asking (RDP's count).
    const MAX_TRIES: u32 = 3;

    /// A sign-in to a server of `protocol`, of which nothing else is said yet.
    pub fn new(protocol: Protocol) -> Self {
        Self {
            protocol,
            host: String::new(),
            port: protocol.default_port(),
            through: None,
            protected: false,
            public: false,
            vouched_by_file: false,
            always_prompt: false,
            pinned: false,
            only: Vec::new(),
            user: None,
            open: None,
            said: None,
            going_on: Arc::default(),
            typed: false,
            was_in: None,
            why: None,
            refused: 0,
            given: false,
            tried_saved: false,
            said_unavailable: false,
            to_save: None,
            accepted: Vec::new(),
            back: false,
            to_hold: None,
            held: Arc::default(),
            lead: None,
            tried_lead: false,
        }
    }

    /// The server as the questions name it: its port too, unless it is the protocol's own.
    pub fn place(&self) -> String {
        if let Some(machine) = (rdpfile::Address { host: self.host.clone(), port: self.port }).ticket() {
            return machine;
        }
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        let place = if self.port == self.protocol.default_port() { host } else { format!("{host}:{}", self.port) };
        self.through.as_ref().map_or(place.clone(), |jump| format!("{place} (through {jump})"))
    }

    /// The host that what is remembered of the server is kept under.
    fn kept(&self) -> String {
        self.through.as_ref().map_or_else(|| self.host.clone(), |jump| jump.kept(&self.host))
    }

    /// Whether to say in the log that the connection lacks `open`: not again when it was
    /// the last thing said of it.
    pub fn says(&mut self, open: Open) -> bool {
        self.said.replace(open) != Some(open)
    }

    /// What the questions say of the connection.
    fn privacy(&self) -> Privacy {
        match self.open {
            None => Privacy::Private,
            Some(Open::Unchecked) => Privacy::Unchecked,
            Some(Open::Keyed | Open::Plain) => Privacy::Plain,
        }
    }

    /// A new connection is made: nothing is known of it yet.
    pub fn reached(&mut self) {
        self.open = None;
        self.typed = false;
        self.why = None;
    }

    /// The connection lacks `open`: whether to go on. A session one asked for isn't
    /// refused for it, unless `--cert-fingerprint` names who the server must be; the
    /// user is asked where more was seen of this server before: its certificate or key is
    /// remembered, or this session's last connection to it lacked less.
    pub fn unprotected(&mut self, open: Open) -> bool {
        self.open = Some(open);
        // (A server that shows its key is judged by that, next: `judge`.)
        let shows = open == Open::Keyed;
        if self.protected && !self.pinned {
            self.open = None;
            return true;
        }
        if self.pinned && !shows {
            return self.refuse(format!("{} shows neither a certificate nor a key, and --cert-fingerprint names the one to accept", prompt::clean(&self.place(), false)));
        }
        let known = !shows && [What::Certificate, What::Key].into_iter().any(|what| self.pin(what).and_then(|p| pins::lookup(&p)).is_some());
        let had_more = self.was_in.is_some_and(|was| !was.is_some_and(|was| was.covers(open)));
        if self.goes_on(open, known) || !(known || had_more) {
            return true;
        }
        self.ask_to_go_on(open, Why::LessThanBefore)
    }

    /// Where the list of servers keeps `what` for this one; `None` with `/public`.
    fn pin(&self, what: What) -> Option<pins::Place> {
        if self.public {
            return None;
        }
        pins::Place::new(self.protocol.name(), &self.kept(), self.port, what)
    }

    /// Whether the user goes on without `open`: said in this session, or remembered. Of
    /// a further screen, what was said of the computer's first one holds too, unless
    /// only its `own` counts.
    fn goes_on(&self, open: Open, own: bool) -> bool {
        let first = self.lead.as_ref().filter(|_| !own).map(|l| l.port);
        let mut ports = std::iter::once(self.port).chain(first);
        let said = self.going_on.lock().unwrap_or_else(PoisonError::into_inner);
        ports.any(|port| said.iter().any(|(p, o)| *p == port && o.covers(open)) || (!self.public && pins::accepted(self.protocol.name(), &self.kept(), port).is_some_and(|o| o.covers(open))))
    }

    /// The user goes on without `open`, for the rest of the session.
    fn went_on(&self, open: Open) {
        let mut said = self.going_on.lock().unwrap_or_else(PoisonError::into_inner);
        if !said.contains(&(self.port, open)) {
            said.push((self.port, open));
        }
    }

    /// Whether a password nobody typed now may be sent over the connection under way:
    /// the user is asked, unless they go on with what it lacks already.
    fn may_send(&mut self) -> bool {
        match self.open {
            Some(open) => self.goes_on(open, false) || self.ask_to_go_on(open, Why::SendsPassword),
            None => true,
        }
    }

    /// Ask the user whether to go on, and say why it's asked.
    fn ask_to_go_on(&mut self, open: Open, why: Why) -> bool {
        let question = prompt::Unprotected { host: self.host.clone(), port: self.port, privacy: self.privacy(), before: why == Why::LessThanBefore, password: why == Why::SendsPassword };
        let decision = prompt::unprotected(&question, self.pin(What::Unprotected).is_some());
        if decision == CertificateDecision::Reject {
            return self.refuse(format!("the connection to {} isn't protected, and wasn't accepted", prompt::clean(&self.place(), false)));
        }
        if decision == CertificateDecision::AcceptPermanently {
            self.always(open);
        }
        self.went_on(open);
        true
    }

    /// Keep that the user goes on without `open`, for the sessions to come.
    fn always(&self, open: Open) {
        if self.pin(What::Unprotected).is_some() {
            match pins::accept(self.protocol.name(), &self.kept(), self.port, open) {
                Ok(()) => eprintln!("{}: {}'s connections are accepted as they are from now on (kept in {})", self.protocol.name(), prompt::clean(&self.place(), false), prompt::clean(&pins::shown_path(), false)),
                Err(e) => eprintln!("{}: the answer couldn't be remembered ({})", self.protocol.name(), prompt::clean(&e, false)),
            }
        }
    }

    /// Give the connection up, and say why. Always `false`.
    fn refuse(&mut self, why: String) -> bool {
        eprintln!("{}: {why}", self.protocol.name());
        self.why = Some(why);
        false
    }

    /// The session's end in our words, where the crate knows only that we said no. (Not
    /// where the question was cancelled because the session is asked to end.)
    pub fn end(&mut self, reason: EndReason) -> EndReason {
        match self.why.take() {
            Some(why) if reason == EndReason::Local && !crate::signals::cancelled() => EndReason::Error(why),
            _ => reason,
        }
    }

    /// The password, and the name where `name` says the server wants one: the runner's,
    /// else the one held for this session (when it is brought back), else the keyring's
    /// saved one (once a connection made or made again), else typed, with the offer to
    /// remember it.
    pub fn credentials(&mut self, name: bool) -> Option<Credentials> {
        let place = if self.public { None } else { Target::at(Kind::of(self.protocol), &self.kept(), self.port) };
        // (What is held for this session alone goes back to whom it was given to, the file's
        // server too: only a saved password isn't for that one.)
        let target = place.clone().filter(|_| !self.vouched_by_file);
        // Asked again: what was given was turned down.
        self.to_hold = None;
        let hold = |c: &Credentials| c.password.as_ref().filter(|_| place.is_some()).map(|p| keyring::Saved { user: c.username.clone().unwrap_or_default(), password: p.clone() });
        if let Some(c) = prompt::from_runner() {
            self.given = true;
            self.typed = true;
            self.to_hold = hold(&c);
            return Some(c);
        }
        if self.public && !std::mem::replace(&mut self.said_unavailable, true) {
            eprintln!("keyring: not used (/public)");
        } else if self.vouched_by_file {
            eprintln!("keyring: not used (the connection file says who may answer for the computer)");
        }
        if self.back && self.refused == 0 && place.is_some() && self.held().is_some() && !self.may_send() {
            return None;
        }
        if let (true, 0, Some(t), Some(saved)) = (self.back, self.refused, &place, self.held().as_ref().and_then(keyring::Held::read)) {
            eprintln!("keyring: signing in again to {} with the password held for this session", t.describe());
            let username = Some(saved.user.clone()).filter(|u| name && !u.is_empty());
            return Some(Credentials { username, domain: None, password: Some(saved.password.clone()) });
        }
        let user = self.user.clone().filter(|_| name);
        let mut can_save = false;
        if let Some(t) = &target {
            // Asked again: what was given was turned down.
            self.to_save = None;
            let first = !std::mem::replace(&mut self.tried_saved, true);
            match keyring::lookup(t, user.as_deref()) {
                Found::Yes(saved) if first && !self.always_prompt && self.refused == 0 => {
                    if !self.may_send() {
                        return None;
                    }
                    let whose = if name && !saved.user.is_empty() { format!(" as {}", prompt::clean(&saved.user, false)) } else { String::new() };
                    eprintln!("keyring: signing in to {}{whose} with the saved password", t.describe());
                    let username = Some(saved.user.clone()).filter(|u| name && !u.is_empty());
                    return Some(Credentials { username, domain: None, password: Some(saved.password.clone()) });
                }
                Found::Yes(_) | Found::No => can_save = true,
                Found::Unavailable(why) if !self.said_unavailable => {
                    self.said_unavailable = true;
                    eprintln!("keyring: not available, so the password can't be saved ({})", prompt::clean(&why, false));
                }
                Found::Unavailable(_) => {}
            }
        }
        // A further screen of the same computer: what signed its first screen in is
        // tried once before anyone is asked (what the keyring holds for it, else what
        // is saved for it), and held for this connection if the server takes it.
        if let (Some(lead), Some(t), false, 0) = (self.lead.clone(), &target, self.tried_lead, self.refused) {
            self.tried_lead = true;
            let held = lead.held.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(keyring::Held::read);
            let saved = || match Target::at(Kind::of(self.protocol), &self.kept(), lead.port).map(|first| keyring::lookup(&first, user.as_deref())) {
                Some(Found::Yes(saved)) if !self.always_prompt => Some(saved),
                _ => None,
            };
            if let Some(found) = held.or_else(saved) {
                if !self.may_send() {
                    return None;
                }
                eprintln!("keyring: signing in to {} with the password of the computer's first screen", t.describe());
                let given = Credentials { username: Some(found.user.clone()).filter(|u| name && !u.is_empty()), domain: None, password: Some(found.password.clone()) };
                self.to_hold = hold(&given);
                return Some(given);
            }
        }
        if self.back && self.refused == 0 {
            eprintln!("{}: asking for the password, to sign in again: the session keeps none, and none is held for it in the keyring", self.protocol.name());
        }
        let kind = if name { AuthKind::Server } else { AuthKind::Password };
        // The app may have a password in its directory, which nobody types either: whether
        // it asks before it gives that is ours to say, as for one from the keyring.
        let accepted = self.open.is_some_and(|open| self.goes_on(open, false));
        let allow_always = self.open.is_some() && !accepted && self.pin(What::Unprotected).is_some();
        let request = prompt::Request { kind, host: Some(self.place()), username: user, domain: None, retry: self.refused > 0, privacy: self.privacy(), redirected: None, accepted, allow_always, also_for: None };
        let offer = target.as_ref().filter(|_| can_save).map(Target::describe);
        let prompt::Answer { credentials: typed, remember, always } = prompt::credentials(&request, offer.as_deref())?;
        if let (true, Some(open)) = (always, self.open) {
            self.always(open);
            self.went_on(open);
        }
        self.typed = true;
        // These servers' names have no domains: what was typed goes as it was typed.
        let username = prompt::account(typed.domain.as_deref(), typed.username.as_deref()).filter(|_| name);
        let given = Credentials { username, domain: None, password: typed.password.clone() };
        self.to_hold = hold(&given);
        if let (true, Some(t), Some(password)) = (remember, target, &typed.password) {
            self.to_save = Some((t, keyring::Saved { user: given.username.clone().unwrap_or_default(), password: password.clone() }));
        }
        Some(given)
    }

    /// The connection broke and a new one is made: its sign-in is a first one again,
    /// with the keyring's password offered once more and the tries counted from none.
    pub fn anew(&mut self) {
        self.back = true;
        self.tried_saved = false;
        self.tried_lead = false;
        self.refused = 0;
        self.to_save = None;
    }

    /// What the keyring holds for this session, if anything.
    fn held(&self) -> std::sync::MutexGuard<'_, Option<keyring::Held>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The session has ended: what the keyring held for it is removed.
    pub fn ended(&mut self) {
        self.to_hold = None;
        if self.held().take().is_some() {
            trace!(self, "the password held in the keyring for this session is removed");
        }
    }

    /// The server turned the sign-in down: whether to ask again, on a new connection.
    pub fn again(&mut self) -> bool {
        self.refused += 1;
        self.to_save = None;
        // (What was held is no longer the server's password either.)
        self.to_hold = None;
        *self.held() = None;
        !self.given && self.refused < Self::MAX_TRIES
    }

    /// Signed in: what was typed is good. It is held in the keyring for the session's
    /// length, and remembered there for the next ones if the user said so (on a thread:
    /// the keyring may ask to be unlocked).
    pub fn signed_in(&mut self) {
        self.back = false;
        self.was_in = Some(self.open);
        // (A server that asked for nothing, or got a password nobody typed, was agreed to
        // where it was asked about, and only there.)
        if let (true, Some(open)) = (std::mem::take(&mut self.typed), self.open) {
            self.went_on(open);
        }
        if let Some(given) = self.to_hold.take() {
            let held = Target::at(Kind::of(self.protocol), &self.kept(), self.port).ok_or_else(|| "the server has no name to hold it under".to_string()).and_then(|t| keyring::hold(&t, &given.user, &given.password));
            match held {
                Ok(held) => {
                    trace!(self, "the password is held in the keyring until the session ends");
                    *self.held() = Some(held);
                }
                Err(why) => {
                    *self.held() = None;
                    eprintln!("keyring: the password can't be held for this session ({}): it is asked for again if the connection breaks", prompt::clean(&why, false));
                }
            }
        }
        if let Some((t, s)) = self.to_save.take() {
            keyring::saving(format!("the password for {}", t.describe()), move || match keyring::save(&t, &s.user, &s.password) {
                Ok(()) => eprintln!("keyring: saved the password for {}", t.describe()),
                Err(e) => eprintln!("keyring: couldn't save the password for {}: {}", t.describe(), prompt::clean(&e, false)),
            });
        }
    }

    /// Whether to go on with a certificate or key the connection can't vouch for, by
    /// its SHA-256: accepted before in this session, named by `--cert-fingerprint`, or
    /// remembered for this server, else `ask`ed of the user (with the one remembered,
    /// when this is another, and whether "always" may be offered).
    fn judge(&mut self, what: What, sha256: &str, ask: impl FnOnce(Option<String>, bool) -> CertificateDecision) -> bool {
        let noun = if what == What::Key { "key" } else { "certificate" };
        let Some(hex) = pins::hex(sha256) else {
            eprintln!("{noun} refused: its fingerprint can't be read ({})", prompt::clean(sha256, false));
            return false;
        };
        if self.accepted.contains(&hex) {
            return true;
        }
        if self.pinned {
            let named = self.only.contains(&hex);
            if !named {
                eprintln!("{noun} refused: {}'s {noun} (sha256 {}) isn't one --cert-fingerprint names", prompt::clean(&self.place(), false), pins::colons(&hex));
            }
            return named;
        }
        let place = self.pin(what);
        let kept = place.as_ref().and_then(pins::lookup);
        if kept.as_deref() == Some(hex.as_str()) {
            trace!(self, "the {noun} is the one remembered for this server");
            self.accepted.push(hex);
            return true;
        }
        // A server known by the other of the two has changed as well, and may be another.
        let previous = kept.map(|k| pins::colons(&k)).or_else(|| {
            let (other, noun) = if what == What::Key { (What::Certificate, "certificate") } else { (What::Key, "key") };
            Some(format!("{} (its {noun})", pins::colons(&pins::lookup(&self.pin(other)?)?)))
        });
        let decision = ask(previous, place.is_some());
        if decision == CertificateDecision::Reject {
            return false;
        }
        if let (CertificateDecision::AcceptPermanently, Some(place)) = (decision, place) {
            match pins::save(place, &hex) {
                Ok(()) => eprintln!("{noun}: remembered for {} (in {})", prompt::clean(&self.place(), false), pins::shown_path()),
                Err(e) => eprintln!("{noun}: couldn't be remembered ({})", prompt::clean(&e, false)),
            }
        }
        self.accepted.push(hex);
        true
    }

    pub fn certificate(&mut self, c: &tls::Certificate) -> bool {
        let (host, port) = (self.host.clone(), self.port);
        self.judge(What::Certificate, &c.fingerprint, |previous, keep| {
            let info = CertificateInfo {
                host,
                port,
                common_name: c.common_name.clone(),
                subject: c.subject.clone(),
                issuer: c.issuer.clone(),
                fingerprint: c.fingerprint.clone(),
                fingerprint_is_pem: false,
                changed: previous.is_some(),
                old_subject: None,
                old_issuer: None,
                old_fingerprint: previous,
                mismatch: c.mismatch,
                gateway: false,
                redirect: false,
            };
            prompt::certificate(&info, keep)
        })
    }

    pub fn server_key(&mut self, k: &rfb::ServerKey) -> bool {
        let (host, port) = (self.host.clone(), self.port);
        self.judge(What::Key, &k.sha256, |previous, keep| {
            prompt::server_key(&prompt::KeyInfo { host, port, bits: k.bits, sha1: k.sha1.clone(), sha256: k.sha256.clone(), previous }, keep)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launcher::tests::{alone, detach, fake_launcher};
    use promptproto::{CertDecision, CredAnswer, Secret, ToLauncher, ToSession};
    use std::sync::atomic::Ordering;

    /// A sign-in that keeps nothing on this machine: the tests' keyring and list of
    /// servers are the developer's own.
    fn public() -> SignIn {
        SignIn { host: "h.example".into(), port: 5901, public: true, said_unavailable: true, ..SignIn::new(Protocol::Vnc) }
    }

    /// Answers a question for a password with "typed", and one about a connection that
    /// isn't protected with `decision`.
    fn asked_about_protection(decision: CertDecision, remember: bool) -> std::thread::JoinHandle<Vec<ToLauncher>> {
        fake_launcher(move |m| match m {
            ToLauncher::Credentials { id, .. } => Some(ToSession::Credentials { id: *id, answer: Some(CredAnswer { user: String::new(), password: Secret::new("typed".into()), remember, always: false }) }),
            ToLauncher::Unprotected { id, .. } | ToLauncher::Certificate { id, .. } | ToLauncher::Key { id, .. } => Some(ToSession::Certificate { id: *id, decision }),
            _ => None,
        })
    }

    /// What was asked, in short: a password's question and what it says is missing, or
    /// the question about that, with whether more was seen before and a password goes.
    fn asked(launcher: std::thread::JoinHandle<Vec<ToLauncher>>) -> Vec<String> {
        detach();
        let short = |m: &ToLauncher| match m {
            ToLauncher::Credentials { privacy, accepted, allow_always, .. } => format!("password {privacy:?}{}{}", if *accepted { " accepted" } else { "" }, if *allow_always { " always?" } else { "" }),
            ToLauncher::Unprotected { privacy, before, password, allow_always, .. } => format!("{privacy:?} before={before} password={password} always={allow_always}"),
            other => format!("{other:?}"),
        };
        launcher.join().unwrap().iter().map(short).collect()
    }

    /// What is kept for `localhost` behind one SSH computer is not for another's, and a way
    /// that SSH protects is asked nothing about.
    #[test]
    fn a_tunnels_far_end_is_a_place_of_its_own() {
        let through = |jump: &str| SignIn { host: "localhost".into(), through: crate::tunnel::Jump::parse(jump), protected: true, ..public() };
        let (mut a, b) = (through("ada@lab:2222"), through("other"));
        assert_eq!(a.place(), "localhost:5901 (through ada@lab:2222)");
        assert!(a.kept() != b.kept() && a.kept() != public().kept());
        assert!(keyring::Target::at(Kind::Vnc, &a.kept(), 5901).is_some());
        assert!(a.unprotected(Open::Plain) && a.open.is_none());
        a.pinned = true;
        assert!(!a.unprotected(Open::Plain));
    }

    #[test]
    fn a_password_is_asked_for_alone_and_again_after_a_refusal() {
        let _g = alone();
        let launcher = fake_launcher(|m| match m {
            ToLauncher::Credentials { id, retry, .. } => {
                let password = Secret::new(if *retry { "second".into() } else { "first".into() });
                Some(ToSession::Credentials { id: *id, answer: Some(CredAnswer { user: "CORP\\typed".into(), password, remember: true, always: false }) })
            }
            _ => None,
        });
        let mut s = public();
        assert!(s.says(Open::Unchecked) && !s.says(Open::Unchecked), "said once");
        assert!(s.says(Open::Plain) && !s.says(Open::Plain), "said once");
        assert!(s.unprotected(Open::Plain), "a server one knows nothing of isn't refused");
        // A password alone: whatever name the dialog sends back isn't used.
        let c = s.credentials(false).unwrap();
        assert_eq!((c.username.as_deref(), c.domain.as_deref(), c.password.as_deref()), (None, None, Some("first")));
        // Turned down: asked again, as a retry, up to three times in all.
        assert!(s.again());
        let c = s.credentials(false).unwrap();
        assert_eq!(c.password.as_deref(), Some("second"));
        assert!(s.again() && !s.again());
        // Where the server wants a name: the one given is offered, and what is typed
        // goes whole (a VNC server has no domains).
        let mut named = SignIn { user: Some("ada".into()), ..public() };
        let c = named.credentials(true).unwrap();
        assert_eq!((c.username.as_deref(), c.domain.as_deref()), (Some("CORP\\typed"), None));
        // Nothing is kept with /public, whatever the dialog answers.
        assert!(s.to_save.is_none() && named.to_save.is_none());
        detach();
        let asked: Vec<_> = launcher.join().unwrap();
        let line = |kind, user: &str, retry| ToLauncher::Credentials { id: 0, kind, host: "h.example:5901".into(), user: user.into(), retry, remember: false, privacy: promptproto::Privacy::Plain, redirected: None, accepted: false, allow_always: false, also_for: None };
        let same = |got: &ToLauncher, want: ToLauncher| match (got, want) {
            (ToLauncher::Credentials { kind, host, user, retry, remember, privacy, .. }, ToLauncher::Credentials { kind: k, host: h, user: u, retry: r, remember: m, privacy: p, .. }) => {
                assert_eq!((*kind, host, user, *retry, *remember, *privacy), (k, &h, &u, r, m, p))
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(asked.len(), 3);
        same(&asked[0], line(AuthKind::Password, "", false));
        same(&asked[1], line(AuthKind::Password, "", true));
        // (The second sign-in never heard that it wouldn't be encrypted.)
        match &asked[2] {
            ToLauncher::Credentials { kind: AuthKind::Server, user, retry: false, privacy: promptproto::Privacy::Private, .. } => assert_eq!(user, "ada"),
            other => panic!("{other:?}"),
        }
    }

    /// A sign-in that may use the keyring (the tests' stand-in for it: nothing saved
    /// there, and what a session holds kept in a list).
    fn kept(host: &str) -> SignIn {
        SignIn { host: host.into(), port: 5901, said_unavailable: true, ..SignIn::new(Protocol::Vnc) }
    }

    #[test]
    fn a_session_brought_back_signs_in_with_what_the_keyring_holds_for_it() {
        let _g = alone();
        let launcher = fake_launcher(|m| match m {
            ToLauncher::Credentials { id, retry, .. } => {
                let password = Secret::new(if *retry { "second".into() } else { "first".into() });
                Some(ToSession::Credentials { id: *id, answer: Some(CredAnswer { user: "ada".into(), password, remember: false, always: false }) })
            }
            _ => None,
        });
        let held = || keyring::held_for("held-a.example:5901");
        let mut s = kept("held-a.example");
        // Turned down once, then signed in with the second: only that one is held, and
        // only once the server took it.
        assert_eq!(s.credentials(true).unwrap().password.as_deref(), Some("first"));
        assert!(s.again());
        assert_eq!(s.credentials(true).unwrap().password.as_deref(), Some("second"));
        assert_eq!(held(), 0);
        s.signed_in();
        assert_eq!(held(), 1);
        assert!(s.to_hold.is_none() && s.to_save.is_none());
        // The connection broke, twice: each new one signs in with what is held, the
        // name with it where the server wants one, and nobody is asked.
        for name in [true, false] {
            s.anew();
            let c = s.credentials(name).unwrap();
            assert_eq!((c.username.as_deref(), c.password.as_deref()), (name.then_some("ada"), Some("second")));
            s.signed_in();
            assert_eq!(held(), 1);
        }
        // The server has another password by then: what was held goes, the user is
        // asked, and what signs in now is held in its place.
        s.anew();
        assert_eq!(s.credentials(true).unwrap().password.as_deref(), Some("second"));
        assert!(s.again());
        assert_eq!(held(), 0);
        assert_eq!(s.credentials(true).unwrap().password.as_deref(), Some("second"));
        s.signed_in();
        assert_eq!(held(), 1);
        // The session ends: nothing of it stays in the keyring.
        s.ended();
        assert_eq!(held(), 0);
        // And one that is dropped without a word leaves nothing either.
        let mut other = kept("held-a.example");
        assert_eq!(other.credentials(true).unwrap().password.as_deref(), Some("first"));
        other.signed_in();
        assert_eq!(held(), 1);
        drop(other);
        assert_eq!(held(), 0);
        detach();
        let asked = launcher.join().unwrap();
        let retries: Vec<bool> = asked.iter().map(|m| matches!(m, ToLauncher::Credentials { retry: true, .. })).collect();
        assert_eq!(retries, [false, true, true, false]);
    }

    #[test]
    fn a_further_screen_signs_in_with_what_signed_the_first_one_in() {
        let _g = alone();
        let launcher = fake_launcher(|m| match m {
            ToLauncher::Credentials { id, retry, .. } => {
                let password = Secret::new(if *retry { "second".into() } else { "first".into() });
                Some(ToSession::Credentials { id: *id, answer: Some(CredAnswer { user: String::new(), password, remember: false, always: false }) })
            }
            _ => None,
        });
        let held = |port: u16| keyring::held_for(&format!("heads-a.example:{port}"));
        let mut first = kept("heads-a.example");
        assert_eq!(first.credentials(false).unwrap().password.as_deref(), Some("first"));
        first.signed_in();
        assert_eq!(held(5901), 1);
        let lead = Lead { held: first.held.clone(), port: 5901 };
        let further = |port| SignIn { port, lead: Some(lead.clone()), ..kept("heads-a.example") };
        // The second screen: nobody is asked. What the server took is held for this
        // connection too, so that it comes back by itself.
        let mut second = further(5902);
        assert_eq!(second.credentials(false).unwrap().password.as_deref(), Some("first"));
        assert_eq!(held(5902), 0);
        second.signed_in();
        assert_eq!((held(5901), held(5902)), (1, 1));
        second.anew();
        assert_eq!(second.credentials(false).unwrap().password.as_deref(), Some("first"));
        second.signed_in();
        // A screen with a password of its own: the first's is tried once, then the
        // user is asked, and the first screen's stays held.
        let mut third = further(5903);
        assert_eq!(third.credentials(false).unwrap().password.as_deref(), Some("first"));
        assert!(third.again());
        assert_eq!(third.credentials(false).unwrap().password.as_deref(), Some("second"));
        third.signed_in();
        assert_eq!((held(5901), held(5902), held(5903)), (1, 1, 1));
        // Each connection's end takes its own away.
        first.ended();
        assert_eq!((held(5901), held(5902), held(5903)), (0, 1, 1));
        // With nothing held for the first screen any more, a further one asks.
        let mut fourth = further(5904);
        assert_eq!(fourth.credentials(false).unwrap().password.as_deref(), Some("first"));
        drop((second, third, fourth));
        assert_eq!((held(5902), held(5903), held(5904)), (0, 0, 0));
        detach();
        let asked = launcher.join().unwrap();
        let hosts: Vec<(String, bool)> = asked.iter().filter_map(|m| if let ToLauncher::Credentials { host, retry, .. } = m { Some((host.clone(), *retry)) } else { None }).collect();
        assert_eq!(hosts, [("heads-a.example:5901".to_string(), false), ("heads-a.example:5903".to_string(), true), ("heads-a.example:5904".to_string(), false)]);
    }

    #[test]
    fn a_saved_password_goes_unasked_only_where_the_user_goes_on_without_protection() {
        let _g = alone();
        let host = "saved-a.example";
        keyring::save_in_tests(&Target::at(Kind::Vnc, host, 5901).unwrap(), "", "saved");
        let password = |s: &mut SignIn| s.credentials(false).map(|c| c.password.clone().unwrap());
        // Encrypted, with a server that showed who it is: as saved, nobody asked.
        let launcher = asked_about_protection(CertDecision::Reject, false);
        assert_eq!(password(&mut kept(host)).as_deref(), Some("saved"));
        // Anything less: asked, and a no sends nothing and says why the session ends.
        for open in [Open::Plain, Open::Unchecked, Open::Keyed] {
            let mut s = kept(host);
            assert!(s.unprotected(open), "no reason yet to ask");
            assert_eq!(password(&mut s), None);
            assert!(matches!(s.end(EndReason::Local), EndReason::Error(why) if why.contains("isn't protected")));
            assert_eq!(s.end(EndReason::Local), EndReason::Local);
        }
        assert_eq!(asked(launcher), ["Plain before=false password=true always=true", "Unchecked before=false password=true always=true", "Plain before=false password=true always=true"]);
        // Yes, for this session: asked once in it, and again by the next.
        let launcher = asked_about_protection(CertDecision::Once, false);
        for _ in 0..2 {
            let mut s = kept(host);
            for _ in 0..2 {
                assert!(s.unprotected(Open::Plain));
                assert_eq!(password(&mut s).as_deref(), Some("saved"));
                s.signed_in();
                s.anew();
                s.reached();
            }
        }
        assert_eq!(asked(launcher).len(), 2);
        // Always: not asked again, but for a server that shows even less.
        let launcher = asked_about_protection(CertDecision::Always, false);
        for (open, questions) in [(Open::Unchecked, 1), (Open::Unchecked, 0), (Open::Plain, 1), (Open::Plain, 0), (Open::Unchecked, 0)] {
            let before = pins::accepted("vnc", host, 5901);
            let mut s = kept(host);
            assert!(s.unprotected(open));
            assert_eq!(password(&mut s).as_deref(), Some("saved"));
            assert_eq!(usize::from(before != pins::accepted("vnc", host, 5901)), questions, "{open:?}");
        }
        assert_eq!(asked(launcher).len(), 2);
    }

    #[test]
    fn a_password_typed_and_remembered_accepts_nothing_for_the_next_session() {
        let _g = alone();
        for known in [false, true] {
            let host = if known { "known-a.example" } else { "typed-a.example" };
            if known {
                pins::save(pins::Place::new("vnc", host, 5901, What::Certificate).unwrap(), &["0a"; 32].join(":")).unwrap();
            }
            let before = |before: bool| format!("Plain before={before} password={} always=true", !before);
            // (One saved before, and `/prompt`: asked for, with the offer to remember it.)
            let target = Target::at(Kind::Vnc, host, 5901).unwrap();
            keyring::save_in_tests(&target, "", "older");
            let launcher = asked_about_protection(CertDecision::Once, true);
            let mut s = SignIn { always_prompt: true, ..kept(host) };
            assert!(s.unprotected(Open::Plain));
            assert_eq!(s.credentials(false).unwrap().password.as_deref(), Some("typed"));
            s.signed_in();
            // Brought back over the same kind of connection: what is held goes, unasked.
            s.anew();
            s.reached();
            assert!(s.unprotected(Open::Plain));
            assert_eq!(s.credentials(false).unwrap().password.as_deref(), Some("typed"));
            assert!(keyring::finish(std::time::Duration::from_secs(20)).is_empty());
            let (offered, once) = ("password Plain always?".to_string(), "password Plain accepted".to_string());
            assert_eq!(asked(launcher), if known { vec![before(true), once] } else { vec![offered] });
            // The next session finds the password, and nothing that lets it go unasked.
            assert!(matches!(keyring::lookup(&target, None), Found::Yes(saved) if *saved.password == *"typed"));
            assert_eq!(pins::accepted("vnc", host, 5901), None);
            let launcher = asked_about_protection(CertDecision::Reject, true);
            let mut s = kept(host);
            assert!(!s.unprotected(Open::Plain) || s.credentials(false).is_none());
            assert_eq!(asked(launcher), [before(known)]);
        }
    }

    #[test]
    fn a_server_that_asked_for_nothing_wasnt_agreed_to() {
        let _g = alone();
        let host = "open-a.example";
        for port in [5901, 5902] {
            keyring::save_in_tests(&Target::at(Kind::Vnc, host, port).unwrap(), "", "saved");
        }
        let launcher = asked_about_protection(CertDecision::Reject, false);
        let mut s = kept(host);
        s.reached();
        assert!(s.unprotected(Open::Plain));
        s.signed_in();
        // Back, as weak as before: nothing to ask, until a password nobody typed is to go.
        s.anew();
        s.reached();
        assert!(s.unprotected(Open::Plain));
        assert!(s.credentials(false).is_none());
        // Nor is another port of the computer agreed to by what was said of this one.
        s.went_on(Open::Plain);
        let mut other = SignIn { port: 5902, going_on: s.going_on.clone(), ..kept(host) };
        assert!(other.unprotected(Open::Plain) && other.credentials(false).is_none());
        assert_eq!(asked(launcher), vec!["Plain before=false password=true always=true"; 2]);
    }

    #[test]
    fn a_session_brought_back_with_less_protection_asks_first() {
        let _g = alone();
        let launcher = asked_about_protection(CertDecision::Reject, false);
        let mut s = kept("back-a.example");
        assert_eq!(s.credentials(false).unwrap().password.as_deref(), Some("typed"));
        s.signed_in();
        s.anew();
        s.reached();
        assert!(!s.unprotected(Open::Unchecked));
        // The computer's further screens: the first one's password stays here too.
        let mut second = SignIn { port: 5902, lead: Some(Lead { held: s.held.clone(), port: 5901 }), going_on: s.going_on.clone(), ..kept("back-a.example") };
        assert!(second.unprotected(Open::Plain));
        assert!(second.credentials(false).is_none());
        assert_eq!(asked(launcher), ["password Private", "Unchecked before=true password=false always=true", "Plain before=false password=true always=true"]);
        // Said yes to for the first, the others go the same way. (Nobody is left to ask.)
        s.went_on(Open::Plain);
        let mut third = SignIn { port: 5903, lead: Some(Lead { held: s.held.clone(), port: 5901 }), going_on: s.going_on.clone(), ..kept("back-a.example") };
        assert!(third.unprotected(Open::Plain));
        assert_eq!(third.credentials(false).unwrap().password.as_deref(), Some("typed"));
    }

    #[test]
    fn what_a_connection_lacks_is_agreed_to_once_a_sign_in() {
        let _g = alone();
        let place = pins::Place::new("vnc", "agreed-a.example", 5901, What::Certificate).unwrap();
        pins::save(place, &["0a"; 32].join(":")).unwrap();
        let launcher = asked_about_protection(CertDecision::Once, true);
        let mut s = kept("agreed-a.example");
        // The question said it all: the password's says it too, and that it is accepted,
        // so the app doesn't ask again before it gives one from its directory.
        s.reached();
        assert!(s.unprotected(Open::Plain) && s.credentials(false).is_some());
        // Turned down: a new connection, whose question says it as ever.
        assert!(s.again());
        s.reached();
        assert!(s.unprotected(Open::Plain) && s.credentials(false).is_some());
        assert_eq!(asked(launcher), ["Plain before=true password=false always=true", "password Plain accepted", "password Plain accepted"]);
    }

    #[test]
    fn what_is_accepted_in_the_apps_question_is_kept_as_in_ours() {
        let _g = alone();
        // The app's directory has a password: it asks where it isn't told that the user
        // goes on already, and passes on "don't ask me again".
        let directory = || {
            fake_launcher(|m| match m {
                ToLauncher::Credentials { id, .. } => Some(ToSession::Credentials { id: *id, answer: Some(CredAnswer { user: String::new(), password: Secret::new("saved".into()), remember: false, always: true }) }),
                _ => None,
            })
        };
        let launcher = directory();
        let ask = |port, open: Option<Open>| {
            let mut s = SignIn { port, ..kept("app-a.example") };
            s.reached();
            assert!(open.is_none_or(|open| s.unprotected(open)));
            assert!(s.credentials(false).is_some());
        };
        // Kept for what was shown: not for less, nor for another server of the computer.
        ask(5901, Some(Open::Unchecked));
        assert_eq!(pins::accepted("vnc", "app-a.example", 5901), Some(Open::Unchecked));
        ask(5901, Some(Open::Unchecked));
        ask(5901, Some(Open::Plain));
        assert_eq!(pins::accepted("vnc", "app-a.example", 5901), Some(Open::Plain));
        ask(5901, Some(Open::Unchecked));
        ask(5902, Some(Open::Plain));
        assert_eq!(pins::accepted("rdp", "app-a.example", 5901), None);
        // A connection that lacks nothing has nothing to accept, whatever comes back.
        ask(5903, None);
        assert_eq!(pins::accepted("vnc", "app-a.example", 5903), None);
        // With /public nothing is offered, and nothing kept.
        let mut s = SignIn { public: true, port: 5904, ..kept("app-a.example") };
        s.reached();
        assert!(s.unprotected(Open::Plain) && s.credentials(false).is_some());
        assert_eq!(pins::accepted("vnc", "app-a.example", 5904), None);
        assert_eq!(
            asked(launcher),
            ["password Unchecked always?", "password Unchecked accepted", "password Plain always?", "password Unchecked accepted", "password Plain always?", "password Private", "password Plain"]
        );
    }

    #[test]
    fn a_server_known_by_its_certificate_or_key_is_asked_about_when_it_shows_another_kind_or_none() {
        let _g = alone();
        let (a, b) = (["0a"; 32].join(":"), ["1b"; 32].join(":"));
        let place = |host: &str, what| pins::Place::new("vnc", host, 5901, what).unwrap();
        let key = |sha256: &str| rfb::ServerKey { host: "h".into(), bits: 2048, sha1: "aa:bb".into(), sha256: sha256.into() };
        pins::save(place("cert-a.example", What::Certificate), &a).unwrap();
        pins::save(place("key-a.example", What::Key), &a).unwrap();
        let launcher = asked_about_protection(CertDecision::Reject, false);
        for host in ["cert-a.example", "key-a.example"] {
            assert!(!kept(host).unprotected(Open::Plain) && !kept(host).unprotected(Open::Unchecked));
        }
        // A key that follows is what the server is judged by; where a certificate was
        // known, it is shown as a change, with what was known.
        let mut s = kept("cert-a.example");
        assert!(s.unprotected(Open::Keyed) && !s.server_key(&key(&b)));
        let mut s = kept("key-a.example");
        assert!(s.unprotected(Open::Keyed) && s.server_key(&key(&a)));
        detach();
        let asked = launcher.join().unwrap();
        assert_eq!(asked.len(), 5, "{asked:?}");
        assert!(asked[..4].iter().all(|m| matches!(m, ToLauncher::Unprotected { before: true, password: false, .. })), "{asked:?}");
        match &asked[4] {
            ToLauncher::Key { previous, changed: true, .. } => assert_eq!(previous, &format!("{a} (its certificate)")),
            other => panic!("{other:?}"),
        }
        // --cert-fingerprint: a server that shows nothing isn't the one named, and nobody
        // is asked.
        let mut named = SignIn { pinned: true, only: vec!["0a".repeat(32)], ..kept("new-a.example") };
        assert!(!named.unprotected(Open::Plain));
        assert!(matches!(named.end(EndReason::Local), EndReason::Error(why) if why.contains("--cert-fingerprint")));
        assert!(!named.unprotected(Open::Unchecked) && named.unprotected(Open::Keyed) && !named.server_key(&key(&b)));
    }

    #[test]
    fn with_nothing_kept_on_this_machine_a_session_brought_back_asks_again() {
        let _g = alone();
        let launcher = fake_launcher(|m| match m {
            ToLauncher::Credentials { id, retry, .. } => {
                let password = Secret::new(if *retry { "second".into() } else { "first".into() });
                Some(ToSession::Credentials { id: *id, answer: Some(CredAnswer { user: String::new(), password, remember: false, always: false }) })
            }
            _ => None,
        });
        // /public: no keyring, so nothing is held either.
        let mut s = public();
        assert_eq!(s.credentials(false).unwrap().password.as_deref(), Some("first"));
        assert!(s.to_hold.is_none());
        s.signed_in();
        assert!(s.held().is_none());
        // The connection broke: the new one's sign-in is a first one, asked of the
        // user as that was (not as a try after a refusal), and turned down as often.
        s.anew();
        assert!(s.back && s.refused == 0 && !s.tried_saved);
        assert_eq!(s.credentials(false).unwrap().password.as_deref(), Some("first"));
        assert!(s.again());
        assert_eq!(s.credentials(false).unwrap().password.as_deref(), Some("second"));
        assert!(s.again());
        assert!(!s.again(), "the third refusal is the last");
        s.anew();
        assert_eq!(s.credentials(false).unwrap().password.as_deref(), Some("first"));
        s.signed_in();
        assert!(!s.back && s.to_save.is_none() && s.held().is_none());
        detach();
        let asked = launcher.join().unwrap();
        let retries: Vec<bool> = asked.iter().map(|m| matches!(m, ToLauncher::Credentials { retry: true, .. })).collect();
        assert_eq!(retries, [false, false, true, false]);
    }

    #[test]
    fn the_runners_password_is_the_only_one_it_has() {
        // (No runner in a test: the flag is what its pipe sets.)
        let mut s = SignIn { given: true, ..public() };
        assert!(!s.again(), "a refusal of the runner's password is the result");
    }

    #[test]
    fn a_certificate_or_key_is_asked_about_once_and_never_when_fingerprints_are_named() {
        let _g = alone();
        let (a, b) = (["0a"; 32].join(":"), ["1b"; 32].join(":"));
        let certificate = |fingerprint: &str| tls::Certificate {
            host: "h.example".into(),
            der: Vec::new(),
            common_name: "h.example".into(),
            subject: "CN=h.example".into(),
            issuer: "CN=h.example".into(),
            fingerprint: fingerprint.into(),
            problem: "self-signed certificate".into(),
            mismatch: false,
        };
        let key = |sha256: &str| rfb::ServerKey { host: "h.example".into(), bits: 2048, sha1: "aa:bb".into(), sha256: sha256.into() };
        // The launcher says yes to the first of each, and no after.
        let seen = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let count = seen.clone();
        let launcher = fake_launcher(move |m| {
            let nth = count.fetch_add(1, Ordering::SeqCst);
            // ("Always", which wasn't offered, would count as a no.)
            let decision = if nth < 2 { CertDecision::Once } else { CertDecision::Reject };
            match m {
                ToLauncher::Certificate { id, .. } | ToLauncher::Key { id, .. } => Some(ToSession::Certificate { id: *id, decision }),
                _ => None,
            }
        });
        let mut s = public();
        // Accepted, and not asked about again on the next connection of this session;
        // another one is asked about, and refused.
        assert!(s.certificate(&certificate(&a)) && s.certificate(&certificate(&a)));
        assert!(s.server_key(&key(&b)) && s.server_key(&key(&b)));
        assert!(!s.certificate(&certificate(&b.replace("1b", "2c"))));
        assert!(!s.server_key(&key(&a.replace("0a", "3d"))));
        // What isn't a fingerprint is refused with nobody asked.
        assert!(!s.certificate(&certificate("-----BEGIN CERTIFICATE-----")));
        // --cert-fingerprint: the ones named, and nobody is asked about another.
        let mut pinned = SignIn { pinned: true, only: vec!["0a".repeat(32)], ..public() };
        assert!(pinned.certificate(&certificate(&a)) && pinned.server_key(&key(&a.to_uppercase())));
        assert!(!pinned.certificate(&certificate(&b)) && !pinned.server_key(&key(&b)));
        // Named, but none readable: still nobody is asked.
        assert!(!SignIn { pinned: true, ..public() }.certificate(&certificate(&a)));
        detach();
        let asked = launcher.join().unwrap();
        assert_eq!(asked.len(), 4, "{asked:?}");
        // With /public nothing is remembered, so "always" isn't offered; the first
        // connection has no certificate before it to differ from.
        match &asked[0] {
            ToLauncher::Certificate { host, port, fingerprint, changed, mismatch, allow_always, gateway, .. } => {
                assert_eq!((host.as_str(), *port, fingerprint, *changed, *mismatch, *allow_always, *gateway), ("h.example", 5901, &a, false, false, false, false))
            }
            other => panic!("{other:?}"),
        }
        match &asked[1] {
            ToLauncher::Key { host, port, bits, sha1, sha256, previous, changed, allow_always, .. } => {
                assert_eq!((host.as_str(), *port, *bits, sha1.as_str(), sha256, previous.as_str(), *changed, *allow_always), ("h.example", 5901, 2048, "aa:bb", &b, "", false, false))
            }
            other => panic!("{other:?}"),
        }
    }
}
