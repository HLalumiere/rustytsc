//! Several RemoteApp programs in one session (docs/archive/REMOTEAPP-SHARING-PLAN.md). A session
//! asks, before it connects, whether one that is open can start its program
//! (`ToLauncher::Join`): that is decided here, where every session is known. Also what a
//! `rustytsc --wait` waits for: the program it started, in whichever session it runs.
//!
//! A desktop asks too. It can't join a session, but one whose last window closed, and that
//! only waits for another program, ends first: Windows would else ask in that one, seconds
//! later, whether to let the desktop in, and sign both out if it logs off before.
//!
//! Only sessions this app started can ask, over the socket they were given, and only this
//! app asks one to start a program; nothing the remote computer sends comes in here.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;
use hostproto::ToSession as ToHosted;
use promptproto::{Join, JoinAnswer, ToSession};

use super::{Launcher, Running};
use crate::prompts;

/// How long a desktop waits for the end of a session in its way, which takes 17 s where the
/// server doesn't log it off when asked. Longer, something is stuck, and it connects.
const DESKTOP_WAITS: std::time::Duration = std::time::Duration::from_secs(20);

/// Where a session is with its own question.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Stage {
    /// It hasn't asked: not that far, or it has nothing to ask.
    #[default]
    Unasked,
    /// Its question, by this number, waits: for a session that is on its way.
    Waiting(u32),
    /// The user is asked.
    Asked(u32),
    /// Session `to` was asked to start its program, as its program number `number`.
    Handed { question: u32, to: u32, number: u32 },
    /// It connects for itself, and may be asked to start others.
    Hosts,
    /// It has its answer, and goes.
    Done,
}

/// What a session has to do with others: what it asked, and the programs it runs.
#[derive(Default)]
pub struct Sharing {
    pub stage: Stage,
    pub join: Option<Join>,
    /// Its programs, the first (number 0) among them, while they run.
    pub programs: Vec<Program>,
    /// The last program number given.
    last: u32,
    /// Who waits for the session's own program, until that is one of `programs`.
    pub wait: Option<Rc<Wait>>,
    /// It has no window left, and waits a while for another program.
    unused: bool,
    /// It was asked to end for a desktop, since then.
    makes_way: bool,
    /// A desktop: how long it waits for another session is limited ([`DESKTOP_WAITS`]).
    limited: bool,
}

/// A program of a session.
pub struct Program {
    number: u32,
    pub name: String,
    /// The directory entry it was started from, if any.
    pub node: Option<directory::NodeId>,
    /// The server started it (or so the first one is taken, once connected).
    pub started: bool,
    wait: Option<Rc<Wait>>,
}

/// `rustytsc --wait`: its command line, kept open until what it started is over.
pub struct Wait {
    line: gio::ApplicationCommandLine,
    /// The status of this process, when it is the one that waits.
    own: Option<Rc<Cell<u8>>>,
}

impl Program {
    /// Whether it is the one the session connected for.
    pub fn is_first(&self) -> bool {
        self.number == 0
    }
}

impl Wait {
    pub fn new(line: &gio::ApplicationCommandLine, own: Rc<Cell<u8>>) -> Rc<Self> {
        let own = (!line.is_remote()).then_some(own);
        own.iter().for_each(|o| o.set(1));
        Rc::new(Self { line: line.clone(), own })
    }

    /// What it waited for is over. (It hears that once this is dropped; without this
    /// having been called, it is told that it failed.)
    fn over(&self, well: bool) {
        self.line.set_exit_code(if well { gtk::glib::ExitCode::SUCCESS } else { gtk::glib::ExitCode::FAILURE });
        self.own.iter().for_each(|o| o.set(u8::from(!well)));
    }

    /// Why it failed, on its own terminal.
    fn say(&self, why: &str) {
        let Ok(text) = std::ffi::CString::new(format!("rustytsc: {}\n", why.replace('\0', ""))) else { return };
        // SAFETY: a live object, and a format that takes the one string given.
        unsafe { gio::ffi::g_application_command_line_printerr(self.line.as_ptr(), c"%s".as_ptr(), text.as_ptr()) };
    }
}

/// A session a program might be started in, as [`choose`] sees it.
struct Open<'a> {
    id: u32,
    join: &'a Join,
    /// It is connected, and its programs can be added to.
    connected: bool,
    /// The user ended it, or it has ended: it is on its way out.
    leaving: bool,
    /// It can be asked to start one: its link to the app holds.
    reachable: bool,
    /// It has no window left, and only waits for another program.
    unused: bool,
}

/// What becomes of a session's question.
#[derive(Debug, PartialEq, Eq)]
enum Choice {
    Connect,
    /// Start the program in this session.
    Join(u32),
    /// One it may join, or that would be in its way, is connecting or ending.
    Wait,
    /// A desktop: this session is to end first.
    MakeWay(u32),
    /// Ask the user: a second connection may close this one, which it can't join for what
    /// these settings say.
    Ask(u32, Vec<String>),
}

/// Whether two accounts may be the same one: Windows allows one session for each, on its
/// client editions. (`corp\alice`, `alice` and `alice@corp.example`; or not known.)
fn may_be_same(a: &str, b: &str) -> bool {
    let bare = |s: &str| s.rsplit('\\').next().unwrap_or_default().split('@').next().unwrap_or_default().to_string();
    a.is_empty() || b.is_empty() || bare(a) == bare(b)
}

/// The settings by which two programs' connections differ, by their names here.
fn differences(a: &Join, b: &Join) -> Vec<String> {
    let mut out = Vec::new();
    if a.account != b.account {
        out.push("the account".to_string());
    }
    let has = |j: &Join, s: &(String, String)| j.settings.contains(s);
    let only = |a: &Join, b: &Join| a.settings.iter().filter(|s| !has(b, s)).map(|s| s.0.clone()).collect::<Vec<_>>();
    let mut keys = only(a, b);
    keys.extend(only(b, a));
    keys.sort();
    keys.dedup();
    let label = |key: String| rdpfile::catalog::SETTINGS.iter().find(|s| s.key == key).map_or(key, |s| s.label.to_string());
    for l in keys.into_iter().map(label) {
        if !out.contains(&l) {
            out.push(l);
        }
    }
    out
}

/// What to do about `new`'s question, with these sessions there, oldest first.
fn choose(new: &Join, open: &[Open]) -> Choice {
    let near: Vec<&Open> = open.iter().filter(|o| o.join.computer == new.computer && may_be_same(&o.join.account, &new.account)).collect();
    // A desktop: with windows open, Windows asks in that session, where the user sees it.
    if new.program.is_empty() {
        if near.iter().any(|o| o.leaving) {
            return Choice::Wait;
        }
        return near.iter().find(|o| o.unused && o.reachable).map_or(Choice::Connect, |o| Choice::MakeWay(o.id));
    }
    // It says itself that it wants a connection of its own.
    if new.alone {
        return Choice::Connect;
    }
    let same = |o: &&&Open| o.reachable && !o.join.alone && o.join.account == new.account && o.join.settings == new.settings;
    if let Some(o) = near.iter().filter(|o| !o.leaving && o.connected).find(same) {
        return Choice::Join(o.id);
    }
    // Connecting now, the program might land in the session that is ending.
    if near.iter().any(|o| o.leaving) || near.iter().filter(|o| !o.leaving).any(|o| same(&o)) {
        return Choice::Wait;
    }
    match near.first() {
        Some(o) => Choice::Ask(o.id, if o.join.alone || !o.reachable { Vec::new() } else { differences(new, o.join) }),
        None => Choice::Connect,
    }
}

/// `Word`, `Word and Excel`, `Word, Excel and 2 more`.
fn listed(names: &[String], most: usize) -> String {
    let short = |n: &String| if n.chars().count() > 60 { n.chars().take(60).chain(['…']).collect() } else { n.clone() };
    let mut shown: Vec<String> = names.iter().take(most).map(short).collect();
    if names.len() > most {
        shown.push(format!("{} more", names.len() - most));
    }
    match shown.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// The question before a second connection: `open`, the programs of the one there, and
/// `differ`, what keeps `program` out of it.
fn question(program: &str, computer: &str, open: &[String], differ: &[String]) -> String {
    let program = listed(&[program.to_string()], 1);
    let there = if open.is_empty() { "A RemoteApp session".to_string() } else { format!("A session with {}", listed(open, 4)) };
    let why = if differ.is_empty() { "that connection isn't shared".into() } else { format!("these settings of the two differ: {}", listed(differ, 6)) };
    format!("{there} is open on {computer}. {program} can't be started in it: {why}.\n\nWith a second connection, the remote computer may close the first one, and its programs then show in the new one.")
}

impl Launcher {
    /// `f` with session `id`, if there is one still. (Nothing of the app is called in it.)
    fn with_session<T>(&self, id: u32, f: impl FnOnce(&mut Running) -> T) -> Option<T> {
        self.sessions.borrow_mut().get_mut(&id).map(f)
    }

    /// What `f` finds in the sessions, oldest first.
    fn sharings<T>(&self, f: impl Fn(u32, &Running) -> Option<T>) -> Vec<T> {
        let sessions = self.sessions.borrow();
        let mut all: Vec<(&u32, &Running)> = sessions.iter().collect();
        all.sort_by_key(|(id, _)| **id);
        all.into_iter().filter_map(|(id, r)| f(*id, r)).collect()
    }

    /// Whether session `id` can be spoken to over its host socket.
    fn reaches(&self, id: u32) -> bool {
        self.views.borrow().get(&id).is_some_and(|(v, _)| !v.is_closed())
    }

    /// Have `wait` wait for what session `id` was started for.
    pub(crate) fn wait_for(&self, id: u32, wait: Option<Rc<Wait>>) {
        self.with_session(id, |r| r.sharing.wait = wait);
    }

    /// The link to session `id` broke. It ends in a moment, as a rule, and with it what was
    /// asked of it; if it goes on, that is decided anew.
    pub(crate) fn link_broke(&self, id: u32) {
        let me = self.me.clone();
        gtk::glib::timeout_add_local_once(super::DISCONNECT_GRACE, move || {
            let Some(l) = me.upgrade().filter(|l| l.sessions.borrow().contains_key(&id)) else { return };
            l.ask_again(id, |number| l.with_session(id, |r| r.sharing.programs.extract_if(.., |p| p.number == number).next()?.wait).flatten());
            l.settle_joins();
        });
    }

    /// What was asked of session `to` in vain is a question again, with who waits for it
    /// (`wait`, by the program's number).
    fn ask_again(&self, to: u32, mut wait: impl FnMut(u32) -> Option<Rc<Wait>>) {
        let undone = self.sharings(|o, r| match r.sharing.stage {
            Stage::Handed { question, to: t, number } if t == to => Some((o, question, number)),
            _ => None,
        });
        for (asker, question, number) in undone {
            let wait = wait(number);
            self.with_session(asker, |r| {
                r.sharing.stage = Stage::Waiting(question);
                r.sharing.wait = wait;
            });
        }
    }

    /// Session `id` asks (its question `q`) whether another can start its program.
    pub(crate) fn asked_to_join(&self, id: u32, q: u32, mut join: Join) {
        let ask = self.with_session(id, |r| {
            // Once, before it connects.
            if r.sharing.stage != Stage::Unasked || r.connected {
                return false;
            }
            // The directory's account is the one it will sign in with.
            if let Some((_, user, _)) = r.provided.iter().find(|(kind, ..)| *kind == promptproto::AuthKind::Server) {
                join.account = promptproto::account_key(user, "");
            }
            r.sharing.stage = Stage::Waiting(q);
            r.sharing.join = Some(join);
            true
        });
        if ask != Some(true) {
            return self.answer(id, &ToSession::Join { id: q, answer: JoinAnswer::Connect });
        }
        self.settle_joins();
    }

    /// Decide the questions that wait, now that a session came, connected or went.
    pub(crate) fn settle_joins(&self) {
        let waiting = self.sharings(|id, r| match r.sharing.stage {
            Stage::Waiting(q) if r.exit.is_none() && !r.stopped => Some((id, q)),
            _ => None,
        });
        for (id, q) in waiting {
            let choice = {
                let sessions = self.sessions.borrow();
                let Some(new) = sessions.get(&id).and_then(|r| r.sharing.join.as_ref()) else { continue };
                let hosts = sessions.iter().filter(|(o, r)| **o != id && r.sharing.stage == Stage::Hosts);
                let mut open: Vec<Open> = hosts
                    .filter_map(|(o, r)| Some(Open { id: *o, join: r.sharing.join.as_ref()?, connected: r.connected, leaving: r.stopped || r.ended.is_some() || r.exit.is_some(), reachable: self.reaches(*o), unused: r.sharing.unused }))
                    .collect();
                open.sort_by_key(|o| o.id);
                choose(new, &open)
            };
            if matches!(choice, Choice::Wait | Choice::MakeWay(_)) {
                self.limit_wait(id, q);
            }
            match choice {
                Choice::Wait => eprintln!("session {id}: waits for another session to this computer"),
                Choice::Connect => self.let_connect(id, q),
                Choice::Join(to) => self.hand_over(id, q, to),
                Choice::MakeWay(to) => self.make_way(id, to),
                Choice::Ask(to, differ) => self.ask_first(id, q, to, &differ),
            }
        }
    }

    /// Session `to`, which has no window left, is to end before session `id`, a desktop,
    /// connects. (That waits: for its end, or for a window that shows there after all.)
    fn make_way(&self, id: u32, to: u32) {
        if self.with_session(to, |r| std::mem::replace(&mut r.sharing.makes_way, true)) != Some(false) {
            return;
        }
        eprintln!("session {id}: a desktop: session {to}, with no window left, ends first");
        if let Some((v, _)) = self.views.borrow().get(&to) {
            v.send(&ToHosted::MakeWay);
        }
    }

    /// If session `id` is a desktop, it connects after [`DESKTOP_WAITS`] whatever is in its way.
    fn limit_wait(&self, id: u32, q: u32) {
        let desktop = |r: &mut Running| r.sharing.join.as_ref().is_some_and(|j| j.program.is_empty()) && !std::mem::replace(&mut r.sharing.limited, true);
        if self.with_session(id, desktop) != Some(true) {
            return;
        }
        let me = self.me.clone();
        gtk::glib::timeout_add_local_once(DESKTOP_WAITS, move || {
            let Some(l) = me.upgrade() else { return };
            if l.with_session(id, |r| r.sharing.stage == Stage::Waiting(q) && r.exit.is_none() && !r.stopped) == Some(true) {
                eprintln!("session {id}: a desktop: waited {} s for another session to end; connecting", DESKTOP_WAITS.as_secs());
                l.let_connect(id, q);
            }
        });
    }

    /// Session `id` has no window left, and waits for another program (`on`); or has one again.
    pub(crate) fn session_unused(&self, id: u32, on: bool) {
        self.with_session(id, |r| {
            r.sharing.unused = on;
            r.sharing.makes_way = false;
        });
        self.settle_joins();
    }

    /// Session `id` connects for its program, and may be asked to start others. (A desktop
    /// only connects.)
    fn let_connect(&self, id: u32, q: u32) {
        self.with_session(id, |r| {
            let s = &mut r.sharing;
            if s.join.as_ref().is_some_and(|j| j.program.is_empty()) {
                s.stage = Stage::Done;
                return;
            }
            s.stage = Stage::Hosts;
            let name = s.join.as_ref().map(|j| j.name.clone()).unwrap_or_default();
            s.programs.push(Program { number: 0, name, node: r.node, started: false, wait: s.wait.take() });
        });
        self.answer(id, &ToSession::Join { id: q, answer: JoinAnswer::Connect });
    }

    /// Have session `to` start the program of session `id`.
    fn hand_over(&self, id: u32, q: u32, to: u32) {
        let asked = self.with_session(id, |r| Some((r.sharing.join.clone()?, r.node, r.sharing.wait.take()))).flatten();
        let Some((join, node, wait)) = asked else { return };
        let number = self.with_session(to, |r| {
            r.sharing.last += 1;
            r.sharing.programs.push(Program { number: r.sharing.last, name: join.name.clone(), node, started: false, wait });
            r.sharing.last
        });
        let Some(number) = number else { return };
        self.with_session(id, |r| r.sharing.stage = Stage::Handed { question: q, to, number });
        eprintln!("session {id}: its program is to start in session {to}, as its program {number}");
        if let Some((v, _)) = self.views.borrow().get(&to) {
            v.send(&ToHosted::StartProgram { id: number, program: join.program, arguments: join.arguments });
        }
    }

    /// Ask the user before session `id` connects beside session `to`.
    fn ask_first(&self, id: u32, q: u32, to: u32, differ: &[String]) {
        let names = self.with_session(to, |r| r.sharing.programs.iter().map(|p| p.name.clone()).collect::<Vec<_>>()).unwrap_or_default();
        let Some((name, computer)) = self.with_session(id, |r| {
            r.sharing.stage = Stage::Asked(q);
            r.sharing.join.as_ref().map(|j| (j.name.clone(), j.computer.clone()))
        }).flatten() else { return };
        eprintln!("session {id}: asks before a second connection (session {to} differs in: {})", differ.join(", "));
        let d = prompts::second_connection(&question(&name, &computer, &names, differ));
        let me = self.me.clone();
        d.connect_response(None, move |_, answer| {
            let Some(l) = me.upgrade() else { return };
            if l.with_session(id, |r| r.sharing.stage) != Some(Stage::Asked(q)) {
                return;
            }
            if answer == "connect" {
                l.let_connect(id, q);
                // One that waited for the same may join this one now.
                l.settle_joins();
            } else {
                l.with_session(id, |r| r.sharing.stage = Stage::Done);
                l.answer(id, &ToSession::Join { id: q, answer: JoinAnswer::Cancelled });
            }
        });
        self.present_question(id, d);
    }

    /// Session `host` says what became of its program `number`: started, or why not.
    pub(crate) fn program_started(&self, host: u32, number: u32, error: Option<String>) {
        let asker = self.sharings(|id, r| match r.sharing.stage {
            Stage::Handed { question, to, number: n } if (to, n) == (host, number) => Some((id, question)),
            _ => None,
        });
        let asker = asker.first().copied();
        eprintln!("session {host}: its program {number} {}", if error.is_none() { "started" } else { "didn't start" });
        let known = self.with_session(host, |r| {
            let Some(i) = r.sharing.programs.iter().position(|p| p.number == number) else { return false };
            if error.is_none() {
                r.sharing.programs[i].started = true;
                return true;
            }
            let p = r.sharing.programs.remove(i);
            if let (Some(w), Some(why)) = (&p.wait, &error) {
                w.say(why);
                w.over(false);
            }
            true
        });
        match (asker, error) {
            (Some((id, question)), error) => {
                self.with_session(id, |r| {
                    r.sharing.stage = Stage::Done;
                    // As a connection that was made: its dialog doesn't come back.
                    if error.is_none() {
                        r.connected = true;
                        if let Some(host) = r.recent.take() {
                            crate::store::Recent::note(&host);
                        }
                    }
                });
                self.answer(id, &ToSession::Join { id: question, answer: error.map_or(JoinAnswer::Joined, JoinAnswer::Failed) });
            }
            // Nobody waits for it: the first program, or one started again after a break.
            // (One the app doesn't know isn't the session's to complain about.)
            (None, Some(why)) if known == Some(true) => self.show_error(&why, None, None),
            _ => {}
        }
        self.notify_manager();
    }

    /// Program `number` of session `host` is over, the session going on.
    pub(crate) fn program_over(&self, host: u32, number: u32) {
        self.with_session(host, |r| {
            for p in r.sharing.programs.extract_if(.., |p| p.number == number) {
                eprintln!("session {host}: its program {number} is over");
                if let Some(w) = &p.wait {
                    w.over(true);
                }
            }
        });
        self.notify_manager();
    }

    /// A session is gone, `well` or not (`why`: what the user is told), with what it had:
    /// those that waited for its programs hear it, and what was asked of it in vain is
    /// decided anew.
    pub(crate) fn sharing_over(&self, id: u32, mut s: Sharing, well: bool, why: Option<&str>) {
        self.ask_again(id, |number| s.programs.iter_mut().find(|p| p.number == number)?.wait.take());
        // (One whose own program went to another session waits there.)
        for w in s.programs.iter().filter_map(|p| p.wait.as_ref()).chain(&s.wait) {
            if let Some(why) = why.filter(|_| !well) {
                w.say(why);
            }
            w.over(well);
        }
        drop(s);
        self.settle_joins();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn join(account: &str, settings: &[(&str, &str)]) -> Join {
        let settings = settings.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Join { program: "||word".into(), arguments: String::new(), name: "Word".into(), computer: "h:3389".into(), account: account.into(), settings, alone: false }
    }

    fn at(id: u32, join: &Join, connected: bool, leaving: bool) -> Open<'_> {
        Open { id, join, connected, leaving, reachable: true, unused: false }
    }

    #[test]
    fn a_program_joins_the_session_that_matches() {
        let new = join("corp\\alice", &[("audiomode", "1")]);
        assert_eq!(choose(&new, &[]), Choice::Connect);
        let same = new.clone();
        assert_eq!(choose(&new, &[at(1, &same, true, false), at(2, &same, true, false)]), Choice::Join(1));
        // On its way here, or on its way out.
        assert_eq!(choose(&new, &[at(1, &same, false, false)]), Choice::Wait);
        assert_eq!(choose(&new, &[at(1, &same, true, true)]), Choice::Wait);
        assert_eq!(choose(&new, &[at(1, &same, true, true), at(2, &same, true, false)]), Choice::Join(2));
        // Another computer, or another account there.
        assert_eq!(choose(&new, &[at(1, &Join { computer: "other:3389".into(), ..new.clone() }, true, false)]), Choice::Connect);
        assert_eq!(choose(&new, &[at(1, &join("corp\\bob", &[("audiomode", "1")]), true, false)]), Choice::Connect);
        // Neither names one: the same question would be asked, for the same connection.
        let nobody = join("", &[]);
        assert_eq!(choose(&nobody, &[at(1, &nobody.clone(), true, false)]), Choice::Join(1));
    }

    #[test]
    fn a_session_that_differs_is_asked_about() {
        let new = join("corp\\alice", &[("redirectclipboard", "a"), ("x", "1")]);
        let other = join("corp\\alice", &[("redirectclipboard", "b")]);
        let clipboard = rdpfile::catalog::SETTINGS.iter().find(|s| s.key == "redirectclipboard").unwrap().label.to_string();
        assert_eq!(choose(&new, &[at(1, &other, true, false)]), Choice::Ask(1, vec![clipboard, "x".into()]));
        assert!(matches!(choose(&new, &[at(1, &other, false, false)]), Choice::Ask(1, _)), "it is there already");
        assert_eq!(choose(&new, &[at(1, &other, true, true)]), Choice::Wait, "it is going");
        // One that matches comes first.
        assert_eq!(choose(&new, &[at(1, &other, true, false), at(2, &new.clone(), true, false)]), Choice::Join(2));
        // The same account in other words, or one not known yet.
        for account in ["alice", "alice@corp.example", ""] {
            assert_eq!(choose(&new, &[at(1, &Join { account: account.into(), ..new.clone() }, true, false)]), Choice::Ask(1, vec!["the account".into()]), "{account}");
        }
        // Never shared: not asked when it is the new one's own wish, asked when the open
        // one's.
        let alone = Join { alone: true, ..new.clone() };
        assert_eq!(choose(&alone, &[at(1, &new, true, false)]), Choice::Connect);
        assert_eq!(choose(&new, &[at(1, &alone, true, false)]), Choice::Ask(1, vec![]));
        assert!(matches!(choose(&new, &[at(1, &alone, false, false)]), Choice::Ask(..)), "nothing to wait for");
        assert_eq!(choose(&new, &[Open { reachable: false, ..at(1, &new, true, false) }]), Choice::Ask(1, vec![]));
    }

    #[test]
    fn a_desktop_has_a_session_without_windows_end_first() {
        let word = join("corp\\alice", &[("audiomode", "1")]);
        let new = Join { program: String::new(), ..join("alice", &[]) };
        fn unused(id: u32, join: &Join, leaving: bool) -> Open<'_> {
            Open { unused: true, ..at(id, join, true, leaving) }
        }
        assert_eq!(choose(&new, &[]), Choice::Connect);
        assert_eq!(choose(&new, &[at(1, &word, true, false)]), Choice::Connect, "Windows asks there");
        assert_eq!(choose(&new, &[at(1, &word, true, false), unused(2, &word, false)]), Choice::MakeWay(2));
        // Never shared, it is in the way all the same; and so it is of such a desktop.
        assert_eq!(choose(&Join { alone: true, ..new.clone() }, &[unused(1, &Join { alone: true, ..word.clone() }, false)]), Choice::MakeWay(1));
        assert_eq!(choose(&new, &[unused(1, &word, true)]), Choice::Wait);
        // Out of reach, it isn't waited for; nor is one elsewhere.
        assert_eq!(choose(&new, &[Open { reachable: false, ..unused(1, &word, false) }]), Choice::Connect);
        assert_eq!(choose(&new, &[unused(1, &join("corp\\bob", &[]), false)]), Choice::Connect);
        assert_eq!(choose(&new, &[unused(1, &Join { computer: "other:3389".into(), ..word.clone() }, false)]), Choice::Connect);
    }

    #[test]
    fn the_question_names_what_is_open_and_what_differs() {
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!([listed(&names(&["a"]), 4), listed(&names(&["a", "b"]), 4), listed(&names(&["a", "b", "c", "d"]), 2)], ["a", "a and b", "a, b and 2 more"]);
        let q = question("Paint", "h:3389", &names(&["Word", "Excel"]), &names(&["Clipboard"]));
        assert!(q.starts_with("A session with Word and Excel is open on h:3389. Paint can't be started in it: these settings of the two differ: Clipboard.\n"), "{q}");
        assert!(question("Paint", "h", &[], &[]).contains("isn't shared"));
        assert!(question(&"x".repeat(5000), "h", &[], &[]).len() < 600);
    }
}
