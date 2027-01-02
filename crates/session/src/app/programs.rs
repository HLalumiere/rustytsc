//! The programs of a RemoteApp session. The first is the connection's own; the app has more
//! of them started here, over the same connection (`ToSession::StartProgram`), as mstsc
//! does: Windows allows one session per user on its client editions, where a second
//! connection for a second program would end the first. (docs/archive/REMOTEAPP-SHARING-PLAN.md;
//! the queue, what holds the logoff and what a break loses are from Scarpy19's
//! `--app-control`, pull request 50.)
//!
//! A server says whether a program was started, by its name, but not which windows are
//! whose: a new window goes to the oldest program that waits for one, until the server names
//! the window's own process and file, as Windows does when asked. By those, a program is
//! known to be over when its last window has gone.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use freerdp::{RailApplication, RailCommand};
use hostproto::ToApp;
use rdpfile::RemoteAppRestore;
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};

use super::App;

/// How long a program just started keeps the session from being logged off, with no other
/// window left, until it shows one: Office can be slow to start.
pub(super) const WINDOW_WAIT: Duration = Duration::from_secs(30);
/// How long the server has to answer. (A program that Windows asks permission for is
/// answered only once the user has said yes to it there.)
const ANSWER_WAIT: Duration = Duration::from_secs(120);
/// How long a program must show no window to be over: it may swap one for another.
const OVER_AFTER: Duration = Duration::from_secs(5);
/// The session's first program, among the app's numbers.
pub(super) const FIRST: u32 = 0;
/// Most programs that wait or run at a time. More are refused.
const MAX_PROGRAMS: usize = 256;

/// A program of the session, until it is over.
#[derive(Debug)]
struct Program {
    /// The app's number for it, or [`FIRST`].
    id: u32,
    program: String,
    arguments: String,
    /// When the server was asked to start it: not yet, while the connection is down or the
    /// session is logging off.
    asked: Option<Instant>,
    /// The server started it.
    started: bool,
    /// The app knows what became of its start (all it waits for).
    told: bool,
    /// Its windows, and whether it ever had one.
    windows: HashSet<u32>,
    seen: bool,
    /// When its last window went.
    bare: Option<Instant>,
    /// The processes its windows are of, and their program, where the server says.
    processes: HashSet<u32>,
    image: String,
    /// It ran as the connection broke: in a new session it is started again.
    again: bool,
}

impl Program {
    fn new(id: u32, program: String, arguments: String) -> Self {
        Self { id, program, arguments, asked: None, started: false, told: id == FIRST, windows: HashSet::new(), seen: false, bare: None, processes: HashSet::new(), image: String::new(), again: true }
    }

    /// Whether it may still show its first window.
    fn awaits_window(&self, now: Instant) -> bool {
        !self.seen && self.asked.is_none_or(|t| now.saturating_duration_since(t) < WINDOW_WAIT)
    }

    /// Whether a window of program `name` is of its kind, by the names alone.
    fn is_named(&self, name: &str) -> bool {
        !name.is_empty() && (self.image == name || program_name(&self.program) == name)
    }

    /// Only a literal executable we requested can be repeated without a command line.
    /// A published alias may itself stand for a command. Never run a server-supplied path.
    fn confirmed(&self, a: &RailApplication) -> Option<String> {
        let path = if a.image.is_empty() { &a.id } else { &a.image };
        let path = path.to_ascii_lowercase();
        let (_, file) = path.rsplit_once('\\')?;
        let stem = file.strip_suffix(".exe")?;
        if stem.is_empty() || stem == APP_HOST || self.program.starts_with('|') {
            return None;
        }
        let requested = self.program.to_ascii_lowercase().replace('/', "\\");
        // A bare name such as "notepad" is fine. Don't mistake a script, a document
        // or a command with switches for an executable with its suffix left off.
        let bare = requested == stem && !stem.contains('.') && !stem.contains(char::is_whitespace);
        (requested == path || requested == file || bare).then_some(path)
    }

    fn takes(&mut self, window: u32) {
        self.windows.insert(window);
        (self.seen, self.bare) = (true, None);
    }
}

/// The bare name of a program, from its path or RemoteApp alias (`||word`): what tells it
/// from others, in lower case.
pub(super) fn program_name(program: &str) -> String {
    let name = program.trim_start_matches('|').rsplit(['\\', '/']).next().unwrap_or_default().to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

/// The name of the program that the server says a window is of. Empty when it names none: an
/// ID alone, which is no file's name.
pub(super) fn image_name(a: &RailApplication) -> String {
    let path = if a.image.is_empty() { a.id.as_str() } else { a.image.as_str() };
    // The host of all of Windows' own apps says nothing of which one it is.
    let name = if path.contains('\\') { program_name(path) } else { String::new() };
    if name == APP_HOST { String::new() } else { name }
}

/// What shows the windows of all of Windows' own (store) apps, in one process.
const APP_HOST: &str = "applicationframehost";

fn is_app_host(a: &RailApplication) -> bool {
    [&a.image, &a.id].into_iter().any(|p| program_name(p) == APP_HOST)
}

/// What the app is to hear of the program with this number.
#[derive(Debug, PartialEq)]
pub(super) enum Told {
    Started(u32),
    /// It didn't start: why.
    Failed(u32, String),
    Over(u32),
}

impl From<Told> for ToApp {
    fn from(t: Told) -> Self {
        match t {
            Told::Started(id) => ToApp::ProgramStarted { id, error: None },
            Told::Failed(id, mut why) => {
                why.truncate(why.floor_char_boundary(hostproto::MAX_STRING));
                ToApp::ProgramStarted { id, error: Some(why) }
            }
            Told::Over(id) => ToApp::ProgramEnded { id },
        }
    }
}

/// The programs asked for and not over, oldest first.
#[derive(Default)]
pub(super) struct Programs {
    list: Vec<Program>,
    pub(super) restore: RemoteAppRestore,
    /// The server takes programs: not before it is ready, nor while the connection is down.
    ready: bool,
    /// The connection was made again, and it isn't clear yet to which session: what is
    /// missing may only not be there yet.
    unsettled: bool,
    /// The server has said which program a window is of.
    names: bool,
    /// Counts the timers set, so that only the last one acts.
    round: u32,
}

impl Programs {
    /// The connection's own program: FreeRDP starts it.
    pub(super) fn first(program: &str, arguments: String) -> Self {
        Self { list: vec![Program::new(FIRST, program.into(), arguments)], ..Self::default() }
    }

    /// The server is ready, and was asked for the first program.
    pub(super) fn began(&mut self, now: Instant) {
        self.ready = true;
        for p in self.list.iter_mut().filter(|p| p.id == FIRST) {
            p.asked = Some(now);
        }
    }

    /// Start another, once it can be. The error says why it won't be.
    fn ask(&mut self, id: u32, program: String, arguments: String) -> Result<(), &'static str> {
        freerdp::check_program(&program, &arguments)?;
        // As `--app` does.
        if program.chars().chain(arguments.chars()).any(char::is_control) {
            return Err("the program's name or arguments hold control characters");
        }
        if self.list.iter().any(|p| p.id == id) {
            return Err("it was asked for already");
        }
        if self.list.len() >= MAX_PROGRAMS {
            return Err("the session has too many programs");
        }
        self.list.push(Program::new(id, program, arguments));
        Ok(())
    }

    /// Another program is asked for.
    #[cfg(test)]
    pub(super) fn ask_for_test(&mut self, id: u32) {
        self.ask(id, "||another".into(), String::new()).unwrap();
    }

    /// The server is asked for what waits.
    #[cfg(test)]
    pub(super) fn asks_now(&mut self) -> bool {
        !self.due(Instant::now()).is_empty()
    }

    /// Whether a program asked for may still show a window: no time to log off.
    pub(super) fn awaits_window(&self, now: Instant) -> bool {
        self.list.iter().any(|p| p.awaits_window(now))
    }

    /// The programs to ask the server for now.
    fn due(&mut self, now: Instant) -> Vec<(String, String)> {
        if !self.ready {
            return Vec::new();
        }
        let waiting = self.list.iter_mut().filter(|p| p.asked.is_none());
        waiting.map(|p| {
            p.asked = Some(now);
            (p.program.clone(), p.arguments.clone())
        }).collect()
    }

    /// The server's answer to the start of `program` (`failed`: why it didn't): what to tell
    /// the app, if it was one of these. `None`: it wasn't, or it is the first one, with
    /// nothing for the app to hear.
    pub(super) fn answered(&mut self, program: &str, failed: Option<&str>) -> Option<Told> {
        let open = |p: &&mut Program| p.asked.is_some() && !p.started;
        let i = self.list.iter().position(|p| p.asked.is_some() && !p.started && p.program.eq_ignore_ascii_case(program));
        // Named otherwise than it was asked for: the only one it can be.
        let i = i.or_else(|| {
            let logoff = program.eq_ignore_ascii_case(super::rail::LOGOFF_COMMAND.0);
            let one = !logoff && self.list.iter_mut().filter(open).count() == 1;
            self.list.iter().position(|p| one && p.asked.is_some() && !p.started)
        })?;
        let p = &mut self.list[i];
        let (id, told) = (p.id, std::mem::replace(&mut p.told, true));
        match failed {
            Some(why) => {
                self.list.remove(i);
                Some(Told::Failed(id, why.into()))
            }
            None => {
                p.started = true;
                (!told).then_some(Told::Started(id))
            }
        }
    }

    /// The connection broke. What the server was asked for and hasn't answered it may never
    /// have heard of, and it won't say: the app hears that. What comes now waits.
    pub(super) fn lost(&mut self) -> Vec<Told> {
        self.ready = false;
        let unanswered = self.list.extract_if(.., |p| p.asked.is_some() && !p.started && !p.told);
        unanswered.map(|p| Told::Failed(p.id, "the connection broke before the server answered".into())).collect()
    }

    /// The connection is made again, perhaps to another session, with the user having closed
    /// the windows `closing` just before.
    pub(super) fn reconnected<'a>(&mut self, closing: &HashSet<u32>, shown: impl Fn(u32) -> Option<&'a RailApplication>) {
        // Broken again before that was settled: it is as it was then.
        if !std::mem::replace(&mut self.unsettled, true) {
            let mut confirmed = HashSet::new();
            for p in &mut self.list {
                let mut open = p.windows.iter().filter(|w| !closing.contains(*w));
                p.again = match self.restore {
                    RemoteAppRestore::Repeat => !p.seen || open.next().is_some(),
                    RemoteAppRestore::Programs => {
                        p.started && open.filter_map(|&w| shown(w)).filter_map(|a| p.confirmed(a)).any(|path| confirmed.insert(path))
                    }
                    RemoteAppRestore::Never => false,
                };
            }
        }
    }

    /// The session is the one it was, as far as can be told, or it is left: `now` on, a
    /// program without windows is one that closed.
    pub(super) fn settled(&mut self) {
        self.ready = true;
        self.unsettled = false;
    }

    pub(super) fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Only now do we know the session is new. Requests that haven't gone out yet
    /// keep their arguments, even if they came after the snapshot.
    pub(super) fn anew(&mut self) -> Vec<Told> {
        self.settled();
        // The user closed all of them, or so it looks: the caller knows better.
        if self.restore == RemoteAppRestore::Repeat && !self.list.iter().any(|p| p.again) {
            self.list.iter_mut().for_each(|p| p.again = true);
        }
        let over = self.list.extract_if(.., |p| !p.again && (p.asked.is_some() || p.told)).map(|p| Told::Over(p.id)).collect();
        for p in &mut self.list {
            if self.restore == RemoteAppRestore::Programs && p.asked.is_some() {
                p.arguments.clear();
            }
            (p.asked, p.started, p.seen, p.bare) = (None, false, false, None);
            p.windows.clear();
            p.processes.clear();
        }
        over
    }

    /// A window of no other one came on screen: the oldest program that waits for one has
    /// it, as far as can be told; one the server says is started, first.
    pub(super) fn window_came(&mut self, window: u32, now: Instant) {
        if self.of(window).is_some() {
            return;
        }
        let waiting = |p: &&mut Program| p.asked.is_some() && p.awaits_window(now);
        if let Some(p) = self.list.iter_mut().filter(waiting).min_by_key(|p| !p.started) {
            p.takes(window);
        }
    }

    /// The server says which program `window` is of. It may be another's than it looked.
    pub(super) fn window_named(&mut self, window: u32, a: &RailApplication) {
        let name = image_name(a);
        // Nothing to go by; and the host of Windows' own apps is one process for them all.
        if name.is_empty() && (a.process.is_none() || is_app_host(a)) {
            return;
        }
        self.names = true;
        let runs = |p: &Program| match a.process {
            Some(id) => p.processes.contains(&id),
            None => p.image == name,
        };
        let now = self.list.iter().position(|p| p.windows.contains(&window));
        let host = self.list.iter().position(runs);
        // The same program started twice is one process, with a window for each.
        let stays = now.is_some_and(|i| {
            let p = &self.list[i];
            runs(p) || p.is_named(&name) || host.is_some_and(|h| self.list[h].program.eq_ignore_ascii_case(&p.program))
        });
        let to = if stays {
            now
        } else {
            // (One that has shown only windows the server hasn't named: they may be another's.)
            let named = self.list.iter().position(|p| (!p.seen || p.image.is_empty()) && p.asked.is_some() && p.is_named(&name));
            named.or(host).or(now)
        };
        let Some(to) = to else { return };
        if let Some(from) = now.filter(|&from| from != to) {
            let p = &mut self.list[from];
            p.windows.remove(&window);
            // It still waits for its own.
            p.seen = !p.windows.is_empty() || !p.processes.is_empty();
        }
        let p = &mut self.list[to];
        p.takes(window);
        p.processes.extend(a.process);
        if p.image.is_empty() {
            p.image = name;
        }
    }

    /// Window `window` is gone.
    pub(super) fn window_gone(&mut self, window: u32, now: Instant) {
        for p in &mut self.list {
            if p.windows.remove(&window) && p.windows.is_empty() {
                p.bare = Some(now);
            }
        }
    }

    /// What has run out by `now`: an answer that never came, and programs that are over.
    /// Only where the server names windows: a program may have had more than one, else.
    fn over(&mut self, now: Instant) -> Vec<Told> {
        let since = |t: Option<Instant>, d| t.is_some_and(|t| now.saturating_duration_since(t) >= d);
        let mut out: Vec<Told> = Vec::new();
        if !self.ready || self.unsettled {
            return out;
        }
        out.extend(self.list.extract_if(.., |p| !p.told && !p.started && !p.seen && since(p.asked, ANSWER_WAIT)).map(|p| Told::Failed(p.id, "the server didn't answer".into())));
        if self.names {
            // One that never showed a window brought an open one up, say.
            let over = |p: &mut Program| p.started && if p.seen { since(p.bare, OVER_AFTER) } else { since(p.asked, WINDOW_WAIT) };
            out.extend(self.list.extract_if(.., over).map(|p| Told::Over(p.id)));
        }
        out
    }

    /// When to look at [`over`](Self::over) next.
    fn next(&self, now: Instant) -> Option<Duration> {
        let at = |p: &Program| {
            let bare = p.bare.map(|t| t + OVER_AFTER);
            let asked = p.asked.filter(|_| !p.seen).map(|t| t + if p.started { WINDOW_WAIT } else { ANSWER_WAIT });
            [bare, asked].into_iter().flatten().filter(|t| *t > now).min()
        };
        self.list.iter().filter_map(at).min().map(|t| t.saturating_duration_since(now))
    }

    /// The program that has `window`, by the name its own file has, if the server told it.
    fn of(&self, window: u32) -> Option<&Program> {
        self.list.iter().find(|p| p.windows.contains(&window))
    }

    /// The number of the program that has `window`.
    pub(super) fn number_of(&self, window: u32) -> Option<u32> {
        self.of(window).map(|p| p.id)
    }

    /// Whether a program other than number `but` has a window that `hidden` says is.
    pub(super) fn another_has(&self, but: Option<u32>, hidden: impl Fn(u32) -> bool) -> bool {
        self.list.iter().any(|p| Some(p.id) != but && p.windows.iter().any(|w| hidden(*w)))
    }

    /// The name of the program that has `window`.
    pub(super) fn name_of(&self, window: u32) -> Option<String> {
        self.of(window).map(|p| program_name(&p.program))
    }
}

impl App {
    /// The app wants another program started here.
    pub(super) fn start_program(&mut self, id: u32, program: String, arguments: String) {
        let Some(rail) = self.rail.as_mut() else {
            self.tell_programs(vec![Told::Failed(id, "this connection shows no RemoteApp programs".into())]);
            return;
        };
        let shown = crate::prompt::clean(&program, false);
        match rail.programs.ask(id, program, arguments) {
            Ok(()) => {
                eprintln!("remoteapp: another program is wanted in this session: {shown}");
                self.start_programs();
            }
            Err(why) => {
                eprintln!("remoteapp: {shown} isn't started: {why}");
                self.tell_programs(vec![Told::Failed(id, why.into())]);
            }
        }
    }

    /// Start the programs that wait, unless the connection is down or the session is logging
    /// off (which a window may still hold up).
    pub(super) fn start_programs(&mut self) {
        let Some(rail) = self.rail.as_mut().filter(|r| !r.logging_off()) else { return };
        for (program, arguments) in rail.programs.due(Instant::now()) {
            eprintln!("remoteapp: starting {}", crate::prompt::clean(&program, false));
            self.rail_send(RailCommand::Execute { program, arguments, in_folder: true });
        }
        self.watch_programs();
    }

    /// Tell the app what became of its programs.
    pub(super) fn tell_programs(&mut self, told: Vec<Told>) {
        for m in told {
            self.host_send(m.into());
        }
    }

    /// See to the programs that ran out of time, and again when the next of them does. (Some
    /// may have while the connection was down, when nothing could be told of them.)
    pub(super) fn watch_programs(&mut self) {
        let Some(p) = self.rail.as_mut().map(|r| &mut r.programs) else { return };
        let told = p.over(Instant::now());
        self.tell_programs(told);
        let Some(p) = self.rail.as_mut().map(|r| &mut r.programs) else { return };
        let Some(after) = p.next(Instant::now()) else { return };
        p.round = p.round.wrapping_add(1);
        let round = p.round;
        let _ = self.loop_handle.insert_source(Timer::from_duration(after), move |_, _, app: &mut App| {
            if app.rail.as_ref().is_some_and(|r| r.programs.round == round) {
                app.watch_programs();
            }
            TimeoutAction::Drop
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started(id: u32) -> Option<Told> {
        Some(Told::Started(id))
    }

    fn windows_says(process: u32, path: &str) -> RailApplication {
        RailApplication { id: path.into(), process: Some(process), image: path.into() }
    }

    /// Word, on screen as window 1.
    fn word(now: Instant) -> Programs {
        let mut p = Programs::first("||word", String::new());
        p.began(now);
        assert_eq!(p.answered("||word", None), None, "the app asked for no answer");
        p.window_came(1, now);
        p
    }

    fn with(p: &mut Programs, id: u32, program: &str, now: Instant) {
        p.ask(id, program.into(), String::new()).unwrap();
        assert_eq!(p.due(now), [(program.to_string(), String::new())]);
    }

    /// The programs that didn't start.
    fn failed(told: &[Told]) -> Vec<u32> {
        told.iter().filter_map(|t| if let Told::Failed(id, _) = t { Some(*id) } else { None }).collect()
    }

    #[test]
    fn a_program_asked_for_holds_the_logoff_until_its_window() {
        let now = Instant::now();
        let mut p = word(now);
        assert!(!p.awaits_window(now));
        p.ask(1, "||excel".into(), "/n".into()).unwrap();
        assert!(p.awaits_window(now + WINDOW_WAIT * 9), "not the server's turn yet");
        assert_eq!(p.due(now), [("||excel".to_string(), "/n".to_string())]);
        assert!(p.due(now).is_empty(), "once");
        assert!(p.awaits_window(now) && !p.awaits_window(now + WINDOW_WAIT));
        assert_eq!(p.answered("||EXCEL", None), started(1), "in the server's letters");
        assert_eq!(p.answered("||excel", None), None, "one answer");
        assert!(p.awaits_window(now), "its window is still to come");
        p.window_came(2, now);
        assert!(!p.awaits_window(now));
        assert_eq!((p.name_of(1).as_deref(), p.name_of(2).as_deref()), (Some("word"), Some("excel")));
    }

    #[test]
    fn answers_go_to_the_program_they_name() {
        let now = Instant::now();
        let mut p = word(now);
        with(&mut p, 1, "||excel", now);
        with(&mut p, 2, "||paint", now);
        assert_eq!(p.answered("conhost.exe", None), None, "the logoff's");
        assert_eq!(p.answered("other", None), None, "either could be meant");
        assert_eq!(p.answered("||paint", Some("not found")), Some(Told::Failed(2, "not found".into())));
        assert_eq!(p.answered("conhost.exe", None), None, "the logoff's, with one open");
        assert_eq!(p.answered("C:\\excel.exe", None), started(1), "the only one it can be");
        // Twice the same: the oldest first.
        with(&mut p, 3, "||paint", now);
        with(&mut p, 4, "||paint", now);
        assert_eq!((p.answered("||paint", None), p.answered("||paint", None)), (started(3), started(4)));
        assert_eq!(p.ask(4, "x".into(), String::new()), Err("it was asked for already"));
        for (program, arguments) in [("", String::new()), ("a\nb", String::new()), ("a", "x\0".into()), ("a", "x".repeat(8001))] {
            assert!(p.ask(9, program.into(), arguments).is_err(), "{program:?}");
        }
        // A reason the protocol wouldn't take whole.
        let ToApp::ProgramStarted { error: Some(e), .. } = ToApp::from(Told::Failed(1, "é".repeat(4000))) else { panic!() };
        assert!(e.len() <= hostproto::MAX_STRING && e.len() > hostproto::MAX_STRING - 2);
    }

    #[test]
    fn a_window_is_the_programs_that_the_server_says() {
        let now = Instant::now();
        let mut p = word(now);
        p.window_named(1, &windows_says(10, r"C:\Office\WINWORD.EXE"));
        // Another document of Word's comes before Excel's window.
        with(&mut p, 1, "||excel", now);
        p.answered("||excel", None);
        p.window_came(2, now);
        assert_eq!(p.name_of(2).as_deref(), Some("excel"), "by its turn");
        p.window_named(2, &windows_says(10, r"C:\Office\WINWORD.EXE"));
        assert_eq!(p.name_of(2).as_deref(), Some("word"));
        assert!(p.awaits_window(now), "Excel's is still to come");
        p.window_came(3, now);
        p.window_named(3, &windows_says(11, r"C:\Office\EXCEL.EXE"));
        assert_eq!(p.name_of(3).as_deref(), Some("excel"));
        // Two started together, shown the other way round.
        with(&mut p, 2, r"C:\Windows\notepad.exe", now);
        with(&mut p, 3, "||mspaint", now);
        p.window_came(4, now);
        assert_eq!(p.name_of(4).as_deref(), Some("notepad"));
        p.window_named(4, &windows_says(12, r"C:\Windows\mspaint.exe"));
        assert_eq!(p.name_of(4).as_deref(), Some("mspaint"));
        p.window_came(5, now);
        assert_eq!(p.name_of(5).as_deref(), Some("notepad"));
        // Word again: one process, a window for each.
        with(&mut p, 4, "||word", now);
        p.window_came(6, now);
        p.window_named(6, &windows_says(10, r"C:\Office\WINWORD.EXE"));
        assert_eq!(p.of(6).map(|p| p.id), Some(4));
        assert!(!p.awaits_window(now));
        // A program nobody asked for here has none of these windows.
        p.window_came(7, now);
        p.window_named(7, &windows_says(99, r"C:\Windows\explorer.exe"));
        assert_eq!(p.name_of(7), None);
    }

    #[test]
    fn a_window_is_found_after_a_wrong_guess() {
        let now = Instant::now();
        let mut p = word(now);
        p.window_named(1, &windows_says(10, r"C:\WINWORD.EXE"));
        // Word shows one for a moment as Excel starts: gone before the server names it.
        with(&mut p, 1, "||excel", now);
        p.answered("||excel", None);
        p.window_came(2, now);
        p.window_gone(2, now);
        p.window_came(3, now);
        p.window_named(3, &windows_says(11, r"C:\EXCEL.EXE"));
        assert_eq!(p.number_of(3), Some(1));
        assert!(p.over(now + OVER_AFTER).is_empty(), "it is open");
    }

    #[test]
    fn windows_own_apps_arent_told_apart_by_their_host() {
        let now = Instant::now();
        let mut p = Programs::first("||calculator", String::new());
        p.began(now);
        p.answered("||calculator", None);
        let host = windows_says(20, r"C:\Windows\System32\ApplicationFrameHost.exe");
        p.window_came(1, now);
        p.window_named(1, &host);
        with(&mut p, 1, "||settings", now);
        p.answered("||settings", None);
        p.window_came(2, now);
        p.window_named(2, &host);
        assert_eq!((p.number_of(1), p.number_of(2)), (Some(FIRST), Some(1)));
        assert!(p.over(now + WINDOW_WAIT).is_empty());
    }

    #[test]
    fn a_program_hidden_away_is_known_from_the_one_that_closed() {
        let now = Instant::now();
        let mut p = word(now);
        with(&mut p, 1, "||excel", now);
        p.window_came(2, now);
        assert!(p.another_has(Some(1), |w| w == 1) && !p.another_has(Some(FIRST), |w| w == 1));
        assert!(!p.another_has(Some(1), |_| false));
    }

    #[test]
    fn a_program_that_closed_while_the_connection_was_down_is_over_after() {
        let now = Instant::now();
        let mut p = word(now);
        p.window_named(1, &windows_says(10, r"C:\WINWORD.EXE"));
        with(&mut p, 1, "||excel", now);
        p.answered("||excel", None);
        p.window_came(2, now);
        p.window_gone(2, now);
        p.lost();
        let later = now + OVER_AFTER * 2;
        assert!(p.over(later).is_empty());
        p.reconnected(&HashSet::new(), |_| None);
        p.settled();
        assert_eq!(p.next(later), None, "no timer would tell");
        assert_eq!(p.over(later), [Told::Over(1)]);
    }

    #[test]
    fn a_program_is_over_with_its_last_window() {
        let now = Instant::now();
        let mut p = word(now);
        with(&mut p, 1, "||excel", now);
        p.answered("||excel", None);
        p.window_came(2, now);
        p.window_gone(2, now);
        let later = now + OVER_AFTER;
        assert!(p.over(later).is_empty(), "the server doesn't say whose windows are whose");
        p.window_named(1, &windows_says(10, r"C:\WINWORD.EXE"));
        assert!(p.over(now).is_empty(), "it may show another");
        assert_eq!(p.next(now), Some(OVER_AFTER));
        assert_eq!(p.over(later), [Told::Over(1)]);
        assert!(p.over(later).is_empty() && p.next(later).is_none(), "once");
        // A splash, and the window after it.
        with(&mut p, 2, "||paint", now);
        p.answered("||paint", None);
        p.window_came(3, now);
        p.window_named(3, &windows_says(12, r"C:\paint.exe"));
        p.window_gone(3, now);
        p.window_came(4, now);
        p.window_named(4, &windows_says(12, r"C:\paint.exe"));
        assert!(p.over(later).is_empty());
        // One that only brought a window up that was there, and one never answered.
        with(&mut p, 3, "||word", now);
        p.answered("||word", None);
        with(&mut p, 4, "||slow", now);
        assert!(p.over(now + WINDOW_WAIT / 2).is_empty());
        assert_eq!(p.over(now + WINDOW_WAIT), [Told::Over(3)]);
        assert_eq!(p.over(now + ANSWER_WAIT), [Told::Failed(4, "the server didn't answer".into())]);
    }

    #[test]
    fn a_break_loses_only_what_the_server_was_just_asked() {
        let now = Instant::now();
        let mut p = word(now);
        with(&mut p, 1, "||excel", now);
        assert_eq!(failed(&p.lost()), [1]);
        assert_eq!(p.answered("||excel", None), None, "it isn't mistaken for a later one");
        p.ask(2, "||paint".into(), String::new()).unwrap();
        assert!(p.due(now).is_empty(), "nothing is asked for while it is down");
        p.reconnected(&HashSet::new(), |_| None);
        assert!(p.due(now).is_empty() && p.lost().is_empty(), "nor before the server is ready");
        p.settled();
        assert_eq!(p.due(now), [("||paint".to_string(), String::new())]);
        // Cut off before the server was ever ready.
        let mut p = Programs::first("||word", String::new());
        p.ask(1, "||excel".into(), String::new()).unwrap();
        assert!(p.lost().is_empty() && p.due(now).is_empty());
        p.began(now);
        assert_eq!(p.due(now), [("||excel".to_string(), String::new())], "the first is FreeRDP's to start");
    }

    #[test]
    fn a_new_session_gets_what_was_open() {
        let now = Instant::now();
        let mut p = word(now);
        for (id, program) in [(1, "||excel"), (2, "||paint")] {
            with(&mut p, id, program, now);
            p.answered(program, None);
            p.window_came(id + 1, now);
        }
        // Excel's window was asked to close just before the break. The old windows go before
        // it is known that the session is a new one.
        p.lost();
        p.reconnected(&HashSet::from([2]), |_| None);
        (1..=3).for_each(|w| p.window_gone(w, now));
        assert!(p.over(now + OVER_AFTER).is_empty(), "not settled yet");
        // Broken once more, before it was.
        p.lost();
        p.reconnected(&HashSet::new(), |_| None);
        assert_eq!(p.anew(), [Told::Over(1)]);
        assert_eq!(p.due(now).into_iter().map(|(p, _)| p).collect::<Vec<_>>(), ["||word", "||paint"]);
        assert_eq!(p.answered("||word", None), None);
        assert_eq!(p.answered("||paint", None), None, "the app knows of it");
        assert!(p.awaits_window(now));
        p.window_came(1, now);
        assert_eq!(p.name_of(1).as_deref(), Some("word"));
        // Failing this time, it is over; the app hears why.
        with(&mut p, 3, "||excel", now);
        p.answered("||excel", None);
        p.lost();
        p.reconnected(&HashSet::new(), |_| None);
        p.anew();
        p.due(now);
        assert_eq!(p.answered("||paint", Some("gone")), Some(Told::Failed(2, "gone".into())));
        // Nothing but closed ones: whoever calls has reasons to start them.
        let mut p = word(now);
        p.lost();
        p.reconnected(&HashSet::from([1]), |_| None);
        assert!(p.anew().is_empty());
        assert_eq!(p.due(now).len(), 1);
    }

    #[test]
    fn only_confirmed_executables_once_and_new_requests_intact() {
        let now = Instant::now();
        let path = r"C:\Program Files\Editor.exe";
        let editor = windows_says(1, path);
        let mut p = Programs::first(path, "old.txt".into());
        p.restore = RemoteAppRestore::Programs;
        p.began(now);
        p.answered(path, None);
        p.window_came(1, now);
        for (id, name) in [(1, "editor"), (2, "other.exe"), (3, "||editor"), (4, "cmd.exe /c run"), (5, "paint"), (6, "unknown")] {
            with(&mut p, id, name, now);
            p.answered(name, None);
            p.window_came(id + 1, now);
        }
        p.lost();
        p.ask(7, "paint".into(), "new.png".into()).unwrap();
        let paint = windows_says(2, r"C:\Windows\paint.exe");
        p.reconnected(&HashSet::from([6]), |id| match id {
            6 => Some(&paint),
            7 => None,
            _ => Some(&editor),
        });
        p.window_gone(1, now);
        p.lost();
        p.reconnected(&HashSet::new(), |_| None);
        assert_eq!(p.anew(), (1..=6).map(Told::Over).collect::<Vec<_>>());
        assert_eq!(p.due(now), [(path.into(), String::new()), ("paint".into(), "new.png".into())]);
        assert_eq!(p.answered("paint", None), started(7));
    }

    #[test]
    fn no_fallback_for_unconfirmed_or_disabled_restore() {
        let now = Instant::now();
        for restore in [RemoteAppRestore::Programs, RemoteAppRestore::Never] {
            let mut p = word(now);
            p.restore = restore;
            p.lost();
            p.reconnected(&HashSet::new(), |_| None);
            assert_eq!(p.anew(), [Told::Over(FIRST)]);
            assert!(p.is_empty());
        }
    }

    #[test]
    fn disabled_restore_keeps_the_old_session_and_new_requests() {
        let now = Instant::now();
        let mut p = word(now);
        p.restore = RemoteAppRestore::Never;
        p.lost();
        p.reconnected(&HashSet::new(), |_| None);
        p.settled();
        assert!(p.due(now).is_empty());
        assert_eq!(p.number_of(1), Some(FIRST));
        p.lost();
        p.reconnected(&HashSet::new(), |_| None);
        p.ask(1, "paint".into(), "new.png".into()).unwrap();
        assert_eq!(p.anew(), [Told::Over(FIRST)]);
        assert_eq!(p.due(now), [("paint".into(), "new.png".into())]);
    }

    #[test]
    fn names_of_programs() {
        for (program, name) in [("||WinWord", "winword"), (r"C:\Program Files\A b.EXE", "a b"), ("notepad", "notepad"), ("", "")] {
            assert_eq!(program_name(program), name);
        }
        let plain = |id: &str| image_name(&RailApplication { id: id.into(), ..Default::default() });
        assert_eq!(plain(r"C:\Windows\notepad.exe"), "notepad");
        assert_eq!(plain("Microsoft.Office.WINWORD.EXE.15"), "", "an ID, no file");
        assert_eq!(image_name(&windows_says(1, r"C:\Windows\System32\ApplicationFrameHost.exe")), "");
    }
}
