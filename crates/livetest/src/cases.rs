//! The test catalogue (`tests/live/cases.toml`) and the connection files generated from
//! it: `.rdp` ones, and `.rustytsc` ones for the cases of another protocol (`protocol =
//! "vnc"`).
//!
//! Every file is written from scratch: the host (and gateway, and chosen monitors) the
//! runner asked for, then the case's own keys. Values may use `{host}`, `{gateway}`,
//! `{monitors}` (the chosen ids, comma-separated) and `{monitors_subset}` (the first two).
//!
//! A `[[session]]` holds one setup that several cases share: the runner connects once and
//! steps through its `cases` in order. Its setup is copied into each member case, so a
//! member names no setup of its own.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

/// The whole catalogue.
#[derive(Debug, Deserialize)]
pub struct Catalogue {
    #[serde(rename = "session", default)]
    pub sessions: Vec<Session>,
    #[serde(rename = "case")]
    pub cases: Vec<Case>,
}

/// One connection shared by several cases, in the order `cases` lists them.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Session {
    pub id: String,
    pub title: String,
    pub cases: Vec<String>,
    #[serde(default)]
    pub rdp: BTreeMap<String, String>,
    #[serde(default)]
    pub raw: Vec<String>,
    #[serde(default)]
    pub no_address: bool,
    #[serde(default = "utf16")]
    pub encoding: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default = "normal")]
    pub credentials: String,
    #[serde(default = "debug")]
    pub build: String,
    /// `rdp` (the default) or `vnc`. A VNC case connects to the VNC server the runner
    /// asks for apart from the RDP computer (or, with `test_server`, to an Xvnc the runner
    /// starts on this machine), and its file is a `.rustytsc` one, as the app saves a VNC
    /// connection.
    #[serde(default = "rdp")]
    pub protocol: String,
    /// Added to every member's own list.
    #[serde(default)]
    pub allow_errors: Vec<String>,
    /// Run against the test server (FreeRDP's Sample server, which the runner starts on
    /// this machine) instead of the remote computer: for what only our side decides. It
    /// takes any account, and its certificate is accepted ahead unless
    /// `certificate_question`.
    #[serde(default)]
    pub test_server: bool,
    /// With the test server: let its certificate be asked about, as for a new computer.
    #[serde(default)]
    pub certificate_question: bool,
    /// With the test server: the session's questions in its terminal and what the runner
    /// types for each, as `["Password:", "anything"]` (part of the question's
    /// text, then the answer). The questions and answers go to the log as `tty:` lines.
    #[serde(default)]
    pub answers: Vec<(String, String)>,
}

/// What the runner launches once: a session's cases, or one case alone.
#[derive(Debug, Clone)]
pub struct Unit<'a> {
    /// The session's id, or the lone case's group.
    pub id: String,
    pub title: String,
    pub cases: Vec<&'a Case>,
    pub shared: bool,
}

/// One live test case.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    pub id: String,
    pub area: String,
    pub title: String,
    /// The session it runs in (set from the catalogue's `[[session]]` lists).
    #[serde(skip)]
    pub session: Option<String>,
    /// The name of the group it runs alone in, such as `wrong-password`. Every case outside
    /// a session needs one; a session's members take the session's id.
    #[serde(default)]
    pub group: Option<String>,
    /// `.rdp` keys: `"screen mode id" = "i:2"` (type and value, as in the file).
    #[serde(default)]
    pub rdp: BTreeMap<String, String>,
    /// Raw lines appended as they are (odd or invalid lines, duplicates).
    #[serde(default)]
    pub raw: Vec<String>,
    /// Don't write `full address` (the case sets its own, or uses `/v:`).
    #[serde(default)]
    pub no_address: bool,
    /// `utf16` (mstsc's format, the default) or `utf8`.
    #[serde(default = "utf16")]
    pub encoding: String,
    /// Extra switches after the file.
    #[serde(default)]
    pub args: Vec<String>,
    /// Extra environment.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Capabilities the case needs (see `--capabilities`, plus the runner's own:
    /// `gateway`, `monitors2`, `monitors3`, `system-freerdp`, `not-built`).
    #[serde(default)]
    pub requires: Vec<String>,
    /// `normal` (the runner's credentials), `wrong-first` (a wrong password first, then
    /// the terminal prompt), `wrong-then-right` (a wrong password, then the runner's own
    /// when it is refused), `prompt` (none: you type them) or `none` (no connection).
    #[serde(default = "normal")]
    pub credentials: String,
    /// `debug`, `release` or `system` (the system-FreeRDP build).
    #[serde(default = "debug")]
    pub build: String,
    /// `rdp` (the default) or `vnc`. A VNC case connects to the VNC server the runner
    /// asks for apart from the RDP computer (or, with `test_server`, to an Xvnc the runner
    /// starts on this machine), and its file is a `.rustytsc` one, as the app saves a VNC
    /// connection.
    #[serde(default = "rdp")]
    pub protocol: String,
    /// Run this instead of connecting (e.g. `/l`); the file isn't used.
    #[serde(default)]
    pub no_connect: bool,
    /// For a launcher case: run `rustytsc` with these arguments first, to completion,
    /// with the case's environment and no terminal input (`{file}` is the case's file),
    /// for example `--import={file}` to fill a directory before `--connect`.
    #[serde(default)]
    pub before: Vec<String>,
    /// Start it through the `rustytsc` launcher (its dialogs ask the questions), with the
    /// file and switches passed on, the sessions' output in this case's log.
    #[serde(default)]
    pub launcher: bool,
    /// Start the launcher as a user would, so a later `rustytsc` hands it its command
    /// line. Otherwise the runner passes `--new-instance`, apart from any rustytsc you
    /// have open.
    #[serde(default)]
    pub shared_instance: bool,
    /// Let the session ask before connecting the file, as for a user. Otherwise the
    /// runner passes `--connect-untrusted` (the file stays restricted, but no question).
    #[serde(default)]
    pub consent: bool,
    /// A settings folder of its own (`XDG_CONFIG_HOME`), `local/livetest/config/NAME`:
    /// emptied at the start of each run and shared by the cases that name it, so what a
    /// case remembers (a consent answer kept with "don't ask again") is the run's own,
    /// never yours, and reaches the cases that name the same folder and no other. For a
    /// launcher case it replaces the launcher cases' shared folder.
    #[serde(default)]
    pub config: Option<String>,
    /// Sign the file with the run's throwaway certificate: `valid`, or `tampered` (signed,
    /// then a drive added outside the signature).
    #[serde(default)]
    pub sign: Option<String>,
    /// Run against the test server (FreeRDP's Sample server, which the runner starts on
    /// this machine) instead of the remote computer: for what only our side decides. It
    /// takes any account, and its certificate is accepted ahead unless
    /// `certificate_question`.
    #[serde(default)]
    pub test_server: bool,
    /// With the test server: let its certificate be asked about, as for a new computer.
    #[serde(default)]
    pub certificate_question: bool,
    /// With the test server: the session's questions in its terminal and what the runner
    /// types for each, as `["Password:", "anything"]` (part of the question's
    /// text, then the answer). The questions and answers go to the log as `tty:` lines.
    #[serde(default)]
    pub answers: Vec<(String, String)>,
    /// What to check, in order, each with the steps to see it when they aren't obvious.
    pub expect: Vec<Check>,
    /// Decided by the automatic checks alone: no verdict is asked, and the case isn't in
    /// the group guide. The runner waits for its `require_log` lines (up to 2 minutes),
    /// then judges; as a group's last case it closes the session itself.
    #[serde(default)]
    pub auto: bool,
    /// An automatic case that still needs your hands: a click in a dialog, a password typed
    /// into the keyring's prompt. `livetest run --unattended` leaves it out (and the cases
    /// that run after it).
    #[serde(default)]
    pub attended: bool,
    /// Cases whose effect this one needs (A26 signs in with what A25 saved). They run
    /// earlier in the catalogue, and the runner adds them when you pick this one alone.
    #[serde(default)]
    pub after: Vec<String>,
    /// For an automatic launcher case alone: once the connection is signed in, the runner
    /// kills (SIGKILL) `app` or its `session`, and checks that the other carries on.
    #[serde(default)]
    pub kill: Option<String>,
    /// Judged in the runner's terminal rather than the session's test panel: a case that
    /// tests how the session closes (its verdict comes after), or one without a window.
    #[serde(default)]
    pub terminal: bool,
    /// Log lines (substrings) that must appear, and that mustn't. In a session both are
    /// checked against the whole log so far, at the case's verdict.
    #[serde(default)]
    pub require_log: Vec<String>,
    #[serde(default)]
    pub forbid_log: Vec<String>,
    /// `ERROR` lines containing one of these don't fail the error check.
    #[serde(default)]
    pub allow_errors: Vec<String>,
    /// `zero`, `nonzero` or `any`. In a session only the last case's counts.
    #[serde(default = "zero")]
    pub exit: String,
    /// Sample the session's CPU for 15 s (after you press Enter) and fail above this
    /// share of one core, in percent.
    #[serde(default)]
    pub max_cpu: Option<f64>,
}

/// One thing to check, the steps that show it (none when they're obvious) and what to do
/// once it was seen (`then`). In the catalogue a plain string, or
/// `{ see = "…", do = ["…"], then = ["…"] }`.
#[derive(Debug, Clone, Deserialize)]
#[serde(from = "CheckEntry")]
pub struct Check {
    pub see: String,
    pub steps: Vec<String>,
    pub then: Vec<String>,
}

impl Check {
    /// Its lines in the order they are shown and done: the steps, what to see (`true`),
    /// what to do after.
    pub fn lines(&self) -> Vec<(bool, String)> {
        let step = |s: &String| (false, s.clone());
        self.steps.iter().map(step).chain([(true, self.see.clone())]).chain(self.then.iter().map(step)).collect()
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CheckEntry {
    Plain(String),
    WithSteps(CheckWithSteps),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckWithSteps {
    see: String,
    #[serde(rename = "do", default)]
    steps: Vec<String>,
    #[serde(default)]
    then: Vec<String>,
}

impl From<CheckEntry> for Check {
    fn from(e: CheckEntry) -> Self {
        match e {
            CheckEntry::Plain(see) => Check { see, steps: Vec::new(), then: Vec::new() },
            CheckEntry::WithSteps(c) => Check { see: c.see, steps: c.steps, then: c.then },
        }
    }
}

fn utf16() -> String {
    "utf16".into()
}
fn normal() -> String {
    "normal".into()
}
fn debug() -> String {
    "debug".into()
}
fn zero() -> String {
    "zero".into()
}
fn rdp() -> String {
    "rdp".into()
}

/// What the VNC server the runner asks for can be: the name a case requires it by
/// (`requires = ["vnc-apple"]`: the case is skipped on a server of another kind), and the
/// words for it. A case for any VNC server requires none.
pub const VNC_KINDS: [(&str, &str); 8] = [
    ("apple", "macOS Screen Sharing"),
    ("realvnc", "RealVNC Server"),
    ("tightvnc", "TightVNC Server"),
    ("ultravnc", "UltraVNC Server"),
    ("gnome", "GNOME Remote Desktop"),
    ("qemu", "QEMU's display, or a Proxmox console (which is QEMU's)"),
    ("wayvnc", "wayvnc, or another server built on neatvnc"),
    ("tigervnc", "TigerVNC (Xvnc, x0vncserver)"),
];

/// What the runner asked for, filled into every case.
#[derive(Debug, Clone, Default)]
pub struct Target {
    /// The run's throwaway signing certificate and key, for cases with `sign`.
    pub signer: Option<(openssl::x509::X509, openssl::pkey::PKey<openssl::pkey::Private>)>,
    /// `host` or `host:port`.
    pub host: String,
    pub gateway: Option<String>,
    /// Chosen monitor ids (as `/l` numbers them).
    pub monitors: Vec<u32>,
    /// `vid:pid` of a USB device plugged in here (not a hub), for `{usb_device}`.
    pub usb_device: Option<String>,
    /// For the test server: its certificate's `sha256:…` fingerprint and its PEM.
    pub server_certificate: Option<(String, String)>,
}

impl Target {
    /// `s` with the placeholders filled in.
    pub fn fill(&self, s: &str) -> String {
        let ids = |v: &[u32]| v.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        s.replace("{host}", &self.host)
            .replace("{gateway}", self.gateway.as_deref().unwrap_or(""))
            .replace("{monitors_subset}", &ids(&self.monitors[..self.monitors.len().min(2)]))
            .replace("{monitors}", &ids(&self.monitors))
            .replace("{usb_device}", self.usb_device.as_deref().unwrap_or(""))
    }
}

/// The launcher's directory options (crates/launcher/src/args.rs): each goes without a file.
const DIRECTORY_OPTIONS: [&str; 5] = ["--manager", "--list", "--connect", "--import", "--directory-password"];

impl Catalogue {
    /// Parse and check the catalogue: unique ids, known option values, and sessions whose
    /// members exist once each and carry no setup of their own.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut c: Catalogue = toml::from_str(text).map_err(|e| e.to_string())?;
        c.join_sessions()?;
        let mut seen = std::collections::BTreeSet::new();
        let mut groups: std::collections::BTreeSet<&str> = c.sessions.iter().map(|s| s.id.as_str()).collect();
        for case in &c.cases {
            if !seen.insert(case.id.as_str()) {
                return Err(format!("case {} appears twice", case.id));
            }
            if case.session.is_none() {
                let g = case.group.as_deref().ok_or_else(|| format!("case {} is in no session and names no group", case.id))?;
                if !groups.insert(g) {
                    return Err(format!("group {g} appears twice"));
                }
            }
            let check = |what: &str, v: &str, ok: &[&str]| {
                if ok.contains(&v) {
                    Ok(())
                } else {
                    Err(format!("case {}: {what} must be one of {ok:?}, not {v:?}", case.id))
                }
            };
            check("encoding", &case.encoding, &["utf16", "utf8"])?;
            check("credentials", &case.credentials, &["normal", "wrong-first", "wrong-then-right", "prompt", "none"])?;
            check("build", &case.build, &["debug", "release", "system"])?;
            check("exit", &case.exit, &["zero", "nonzero", "any"])?;
            check("protocol", &case.protocol, &["rdp", "vnc"])?;
            if case.is_vnc() && (case.sign.is_some() || case.certificate_question || case.build == "system") {
                return Err(format!("case {}: sign, certificate_question and the system build are RDP's", case.id));
            }
            for kind in case.requires.iter().filter_map(|r| r.strip_prefix("vnc-")) {
                if !VNC_KINDS.iter().any(|(k, _)| *k == kind) {
                    return Err(format!("case {}: no kind of VNC server is named {kind:?} (see VNC_KINDS)", case.id));
                }
                if !case.is_vnc() || case.test_server {
                    return Err(format!("case {}: vnc-{kind} is for a VNC case on the server you name", case.id));
                }
            }
            if (case.certificate_question || !case.answers.is_empty()) && !case.test_server {
                return Err(format!("case {}: certificate_question and answers are for the test server only", case.id));
            }
            if !case.answers.is_empty() && case.launcher {
                return Err(format!("case {}: answers are typed in a session's terminal, not the launcher's dialogs", case.id));
            }
            if let Some(s) = &case.sign {
                check("sign", s, &["valid", "tampered"])?;
            }
            if let Some(name) = &case.config {
                if name.is_empty() || !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
                    return Err(format!("case {}: config must be a name of a-z, 0-9 and -, not {name:?}", case.id));
                }
            }
            if case.attended && !case.auto {
                return Err(format!("case {}: attended is for an automatic case that still needs your hands", case.id));
            }
            if let Some(k) = &case.kill {
                check("kill", k, &["app", "session"])?;
                if !case.launcher || !case.auto || case.session.is_some() || case.no_connect {
                    return Err(format!("case {}: kill is for an automatic launcher case alone that connects its file", case.id));
                }
            }
            // The launcher takes a file or a directory option, not both (U25 once gave
            // --manager with its file, and the launcher ended at once).
            if case.launcher && !case.no_connect {
                if let Some(a) = case.args.iter().find(|a| DIRECTORY_OPTIONS.iter().any(|o| a == o || a.starts_with(&format!("{o}=")))) {
                    return Err(format!("case {}: {a} goes without the case's file: set no_connect = true", case.id));
                }
            }
            for v in case.rdp.values() {
                let ty = v.split_once(':').map(|(t, _)| t);
                if !matches!(ty, Some("s" | "i" | "b")) {
                    return Err(format!("case {}: rdp value {v:?} must start with s:, i: or b:", case.id));
                }
            }
        }
        // What a case runs after must run before it.
        let order: Vec<&str> = c.units().iter().flat_map(|u| u.cases.iter().map(|c| c.id.as_str())).collect();
        let at = |id: &str| order.iter().position(|o| *o == id);
        for case in &c.cases {
            for before in &case.after {
                match (at(before), at(&case.id)) {
                    (Some(b), Some(a)) if b < a => {}
                    (Some(_), _) => return Err(format!("case {} runs after {before}, which comes later", case.id)),
                    _ => return Err(format!("case {}: no case {before} to run after", case.id)),
                }
            }
        }
        Ok(c)
    }

    /// The chosen cases, with what they run after (see `after`), in no particular order.
    pub fn with_prerequisites<'a>(&'a self, chosen: impl IntoIterator<Item = &'a Case>) -> std::collections::BTreeSet<&'a str> {
        let mut out = std::collections::BTreeSet::new();
        let mut todo: Vec<&Case> = chosen.into_iter().collect();
        while let Some(case) = todo.pop() {
            if out.insert(case.id.as_str()) {
                todo.extend(case.after.iter().filter_map(|id| self.cases.iter().find(|c| &c.id == id)));
            }
        }
        out
    }

    /// For `--unattended`: the first case `case` runs after, directly or through others,
    /// that can't run with no one there, if any.
    pub fn unattended_blocker(&self, case: &Case) -> Option<&str> {
        let mut seen = std::collections::BTreeSet::new();
        let mut todo: Vec<&str> = case.after.iter().map(String::as_str).collect();
        while let Some(id) = todo.pop() {
            let Some(before) = self.cases.iter().find(|c| c.id == id) else { continue };
            if !seen.insert(id) {
                continue;
            }
            if !before.runs_unattended() {
                return Some(&before.id);
            }
            todo.extend(before.after.iter().map(String::as_str));
        }
        None
    }

    /// Copy each session's setup into its members.
    fn join_sessions(&mut self) -> Result<(), String> {
        let mut ids = std::collections::BTreeSet::new();
        for s in &self.sessions {
            if !ids.insert(s.id.as_str()) {
                return Err(format!("session {} appears twice", s.id));
            }
            if s.cases.is_empty() {
                return Err(format!("session {} has no cases", s.id));
            }
            let mut first = None;
            for id in &s.cases {
                let case = self.cases.iter_mut().find(|c| &c.id == id).ok_or_else(|| format!("session {}: no case {id}", s.id))?;
                if let Some(other) = &case.session {
                    return Err(format!("case {id} is in sessions {other} and {}", s.id));
                }
                if let Some(g) = &case.group {
                    return Err(format!("case {id} is in session {} but names its own group {g}", s.id));
                }
                let own = !case.rdp.is_empty()
                    || !case.raw.is_empty()
                    || case.no_address
                    || case.encoding != "utf16"
                    || !case.args.is_empty()
                    || !case.env.is_empty()
                    || case.credentials != "normal"
                    || case.build != "debug"
                    || case.protocol != "rdp"
                    || case.no_connect
                    || case.sign.is_some()
                    || case.test_server
                    || case.certificate_question
                    || !case.answers.is_empty()
                    || case.config.is_some();
                if own {
                    return Err(format!(
                        "case {id} is in session {} but sets its own setup (rdp, raw, args, env, encoding, credentials, build, protocol, no_connect, sign, test_server, certificate_question, answers or config)",
                        s.id
                    ));
                }
                // Which member starts the session isn't fixed (a run of some cases, a
                // reconnect), so how it starts must not depend on it.
                let start = (case.launcher, case.shared_instance, case.consent, case.before.clone());
                match &first {
                    None => first = Some((id, start)),
                    Some((other, same)) if *same != start => {
                        return Err(format!("cases {other} and {id} of session {} don't start it the same way (launcher, shared_instance, consent and before)", s.id));
                    }
                    Some(_) => {}
                }
                case.session = Some(s.id.clone());
                case.rdp = s.rdp.clone();
                case.raw = s.raw.clone();
                case.no_address = s.no_address;
                case.encoding = s.encoding.clone();
                case.args = s.args.clone();
                case.env = s.env.clone();
                case.credentials = s.credentials.clone();
                case.build = s.build.clone();
                case.protocol = s.protocol.clone();
                case.test_server = s.test_server;
                case.certificate_question = s.certificate_question;
                case.answers = s.answers.clone();
                case.allow_errors.extend(s.allow_errors.iter().cloned());
            }
        }
        Ok(())
    }

    /// The run order: each session where its first member appears in the file, with its
    /// cases in its own order; every other case alone, in file order.
    pub fn units(&self) -> Vec<Unit<'_>> {
        let mut out = Vec::new();
        let mut started = std::collections::BTreeSet::new();
        for case in &self.cases {
            match &case.session {
                None => out.push(Unit { id: case.group.clone().unwrap_or_else(|| case.id.clone()), title: case.title.clone(), cases: vec![case], shared: false }),
                Some(sid) => {
                    if !started.insert(sid.clone()) {
                        continue;
                    }
                    let s = self.sessions.iter().find(|s| &s.id == sid).expect("joined");
                    let cases = s.cases.iter().map(|id| self.cases.iter().find(|c| &c.id == id).expect("joined")).collect();
                    out.push(Unit { id: s.id.clone(), title: s.title.clone(), cases, shared: true });
                }
            }
        }
        out
    }

    /// `{host}` in the log lines the test servers' cases require or forbid, filled with
    /// the address of the one the case connects to (its port can change: see
    /// `testserver::port`): `host` for an RDP case, `vnc_host` for a VNC one. The remote
    /// computers' cases keep theirs as written: their names are never in a check.
    pub fn fill_test_server_logs(&mut self, host: &str, vnc_host: &str) {
        for case in self.cases.iter_mut().filter(|c| c.test_server) {
            let host = if case.is_vnc() { vnc_host } else { host };
            for line in case.require_log.iter_mut().chain(case.forbid_log.iter_mut()) {
                *line = line.replace("{host}", host);
            }
        }
    }

    /// `{repo}` in the steps, filled with the repository this run uses: a command to copy
    /// must reach this run's folders from any terminal, not those of another checkout
    /// (U29's changed the main checkout's directory instead, 2026-12-21).
    pub fn fill_steps(&mut self, repo: &Path) {
        let repo = repo.display().to_string();
        for check in self.cases.iter_mut().flat_map(|c| c.expect.iter_mut()) {
            for step in check.steps.iter_mut().chain(check.then.iter_mut()) {
                *step = step.replace("{repo}", &repo);
            }
        }
    }

    /// Read `path`.
    pub fn load(path: &Path) -> Result<Self, String> {
        Self::parse(&std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?)
    }
}

impl Case {
    /// Whether it reaches the remote computer, so the runner asks for one and an
    /// account: it connects, imports the case's file, or waits for a connection.
    pub fn needs_remote(&self) -> bool {
        !self.no_connect || !self.before.is_empty() || self.require_log.iter().any(|l| l.contains("connected"))
    }

    /// Whether its session signs in to the remote computer with what you typed.
    pub fn uses_typed_sign_in(&self) -> bool {
        self.credentials == "normal" && !self.is_vnc() && !self.test_server && !self.no_connect
    }

    /// Whether its connection is a VNC one.
    pub fn is_vnc(&self) -> bool {
        self.protocol == "vnc"
    }

    /// Whether it needs the remote computer you name (not a test server, nor the VNC
    /// server).
    pub fn needs_host(&self) -> bool {
        self.needs_remote() && !self.test_server && !self.is_vnc()
    }

    /// Whether it needs the VNC server you name.
    pub fn needs_vnc_server(&self) -> bool {
        self.needs_remote() && !self.test_server && self.is_vnc()
    }

    /// Whether it needs a test server on this machine, of either protocol.
    pub fn needs_test_server(&self) -> bool {
        self.needs_remote() && self.test_server
    }

    /// Whether it needs the RDP test server (FreeRDP's Sample server).
    pub fn needs_sample_server(&self) -> bool {
        self.needs_test_server() && !self.is_vnc()
    }

    /// Whether it needs the VNC test server (TigerVNC's Xvnc).
    pub fn needs_xvnc(&self) -> bool {
        self.needs_test_server() && self.is_vnc()
    }

    /// Whether `livetest run --unattended` runs it: automatic, needing no hands and no
    /// remote computer or VNC server (a test server, or no connection).
    pub fn runs_unattended(&self) -> bool {
        self.auto && !self.attended && !self.needs_host() && !self.needs_vnc_server()
    }

    /// Whether someone must be there: to judge it, or to lend it their hands.
    pub fn needs_someone(&self) -> bool {
        !self.auto || self.attended
    }

    /// Whether it uses the monitors picked for the multi-monitor cases.
    pub fn needs_monitors(&self) -> bool {
        self.requires.iter().any(|r| r.starts_with("monitors")) || self.rdp.values().chain(&self.raw).chain(&self.args).any(|v| v.contains("{monitors"))
    }

    /// The file's text for `target`.
    pub fn text(&self, target: &Target) -> String {
        let mut lines = Vec::new();
        if !self.no_address {
            lines.push(format!("full address:s:{}", target.host));
        }
        if self.is_vnc() {
            // As the app saves it: the address as typed, and the protocol beside it. A
            // case that names its own address names its protocol too, or leaves it to the
            // address (vnc://).
            if !self.no_address {
                lines.push(format!("{}:s:{}", rdpfile::catalog::PROTOCOL_KEY, self.protocol));
            }
        } else if let Some(g) = &target.gateway {
            if !g.is_empty() && !self.rdp.contains_key("gatewayhostname") {
                lines.push(format!("gatewayhostname:s:{g}"));
                lines.push("gatewayusagemethod:i:1".into());
            }
        }
        for (k, v) in &self.rdp {
            lines.push(format!("{k}:{}", target.fill(v)));
        }
        lines.extend(self.raw.iter().map(|l| target.fill(l)));
        lines.join("\r\n") + "\r\n"
    }

    /// Write the case's file into `dir` as `<id>.rdp`, or `<id>.rustytsc` for a case of
    /// another protocol (an `.rdp` file is an RDP connection, for mstsc as for us).
    pub fn write(&self, target: &Target, dir: &Path) -> Result<std::path::PathBuf, String> {
        let mut f = rdpfile::RdpFile::parse_str(&self.text(target));
        if let Some(mode) = &self.sign {
            let (cert, key) = target.signer.as_ref().ok_or("no signing certificate for this run")?;
            f = rdpfile::sign::sign(&f, cert, key)?;
            if mode == "tampered" {
                f.set_str("drivestoredirect", "*");
            }
        }
        f.set_encoding(if self.encoding == "utf8" { rdpfile::Encoding::Utf8 { bom: false } } else { rdpfile::Encoding::Utf16Le { bom: true } });
        let path = dir.join(format!("{}.{}", self.id, if self.is_vnc() { rdpfile::catalog::EXTENSION } else { "rdp" }));
        f.write(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(path)
    }

    /// The switches, filled in.
    pub fn args(&self, target: &Target) -> Vec<String> {
        self.args.iter().map(|a| target.fill(a)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalogue() -> Catalogue {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/live/cases.toml");
        Catalogue::load(&path).expect("catalogue parses")
    }

    #[test]
    fn every_case_generates_a_file_that_parses_back() {
        let signer = Some(rdpfile::sign::self_signed("rustytsc live test").unwrap());
        let target = Target { host: "test-host.example:3390".into(), gateway: Some("gw.example".into()), monitors: vec![0, 1, 2], usb_device: Some("0bda:5856".into()), signer, server_certificate: None };
        let dir = std::env::temp_dir().join(format!("livetest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = catalogue();
        assert!(c.cases.len() >= 40, "{} cases", c.cases.len());
        for case in &c.cases {
            let path = case.write(&target, &dir).unwrap();
            let f = rdpfile::RdpFile::read(&path).unwrap();
            if !case.no_address {
                assert_eq!(f.get_str("full address"), Some("test-host.example:3390"), "{}", case.id);
                // The file is of the case's protocol, by its key and by its name: an
                // .rdp file never holds a VNC connection.
                assert_eq!(rdpfile::catalog::Protocol::of_file(&f).name(), case.protocol, "{}", case.id);
                assert_eq!(f.get_str("gatewayhostname").is_some(), !case.is_vnc(), "{}: a gateway is RDP's", case.id);
            }
            assert_eq!(path.extension().and_then(|e| e.to_str()), Some(if case.is_vnc() { "rustytsc" } else { "rdp" }), "{}", case.id);
            for (k, v) in &case.rdp {
                let (_, want) = v.split_once(':').unwrap();
                let want = target.fill(want);
                let got = f.get(k).map(|e| e.str_value().to_string());
                assert_eq!(got.as_deref(), Some(want.as_str()), "case {} key {k}", case.id);
            }
            match case.sign.as_deref() {
                Some("valid") => assert!(matches!(rdpfile::sign::check(&f), rdpfile::sign::Signature::Valid { .. }), "case {} should verify", case.id),
                Some("tampered") => assert!(matches!(rdpfile::sign::check(&f), rdpfile::sign::Signature::Invalid(_)), "case {} should fail", case.id),
                _ => {}
            }
            let utf8 = matches!(f.encoding(), rdpfile::Encoding::Utf8 { .. });
            assert_eq!(utf8, case.encoding == "utf8", "case {} encoding", case.id);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Steps and checks stay readable: short lines, at least one check. A line starting
    /// `$ ` is a command to copy, as long as it needs.
    #[test]
    fn steps_and_checks_are_short_lines() {
        for case in &catalogue().cases {
            assert!(!case.expect.is_empty(), "{}: nothing to check", case.id);
            assert!(case.expect.len() <= 20, "{}: over 20 checks", case.id);
            for (_, line) in case.expect.iter().flat_map(|c| c.lines()) {
                assert!(!line.trim().is_empty(), "{}: an empty line", case.id);
                assert!(line.starts_with("$ ") || line.chars().count() <= 100, "{}: over 100 characters: {line}", case.id);
            }
        }
    }

    /// Commands to copy name this run's repository, and no step leaves which one open.
    #[test]
    fn steps_name_the_repository() {
        let mut c = catalogue();
        let lines = |c: &Catalogue| c.cases.iter().flat_map(|c| c.expect.iter().flat_map(|e| e.lines())).map(|(_, l)| l).collect::<Vec<_>>();
        assert!(!lines(&c).iter().any(|l| l.contains("repository folder")));
        // A command with a path in local/ comes after a cd there, in the same check.
        for case in &c.cases {
            for check in &case.expect {
                let commands: Vec<_> = check.lines().into_iter().map(|(_, l)| l).filter(|l| l.starts_with("$ ")).collect();
                if commands.iter().any(|l| l.contains("local/livetest")) {
                    assert_eq!(commands[0], "$ cd '{repo}'", "{}", case.id);
                }
            }
        }
        let step = "[[case]]\nid=\"X\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"g\"\nexpect=[{see=\"p\",do=[\"$ cd '{repo}'\"]}]\n";
        c.cases.extend(Catalogue::parse(step).unwrap().cases);
        c.fill_steps(Path::new("/x/y"));
        assert!(lines(&c).iter().any(|l| l == "$ cd '/x/y'"));
        assert!(!lines(&c).iter().any(|l| l.contains("{repo}")));
    }

    #[test]
    fn placeholders_fill_in() {
        let t = Target { host: "h:1".into(), gateway: None, monitors: vec![2, 0, 1], usb_device: None, signer: None, server_certificate: None };
        assert_eq!(t.fill("/v:{host} {monitors} {monitors_subset}"), "/v:h:1 2,0,1 2,0");
    }

    #[test]
    fn bad_catalogues_are_rejected() {
        let one = "[[case]]\nid=\"X\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"g\"\nexpect=[\"p\",{see=\"q\",do=[\"s\"]}]\n";
        assert!(Catalogue::parse(one).is_ok());
        assert!(Catalogue::parse(&format!("{one}{one}")).is_err(), "duplicate ids");
        assert!(Catalogue::parse(&one.replace("group=\"g\"\n", "")).is_err(), "a lone case without a group");
        assert!(Catalogue::parse(&format!("{one}{}", one.replace("\"X\"", "\"Y\""))).is_err(), "duplicate groups");
        assert!(Catalogue::parse(&one.replace("expect", "build=\"fast\"\nexpect")).is_err());
        assert!(Catalogue::parse(&one.replace("expect", "rdp={k=\"x:1\"}\nexpect")).is_err());
        assert!(Catalogue::parse(&one.replace("expect", "colour=\"red\"\nexpect")).is_err(), "unknown field");
        assert!(Catalogue::parse(&one.replace("do=", "steps=")).is_err(), "a check's unknown field");
        let member = one.replace("group=\"g\"\n", "");
        let session = "[[session]]\nid=\"s\"\ntitle=\"t\"\ncases=[\"X\"]\nargs=[\"/w:1\"]\n";
        assert!(Catalogue::parse(&format!("{session}{member}")).is_ok());
        assert!(Catalogue::parse(&format!("{session}{one}")).is_err(), "member with its own group");
        assert!(Catalogue::parse(&format!("{}{member}", session.replace("\"X\"", "\"Y\""))).is_err(), "unknown member");
        assert!(Catalogue::parse(&format!("{session}{}", member.replace("expect", "args=[\"/h:1\"]\nexpect"))).is_err(), "member with its own setup");
        // Members that would start the shared session differently: every one says so, or none.
        let two = |a: &str, b: &str| Catalogue::parse(&format!("{}{}{}", session.replace("[\"X\"]", "[\"X\",\"Y\"]"), member.replace("expect", &format!("{a}\nexpect")), member.replace("\"X\"", "\"Y\"").replace("expect", &format!("{b}\nexpect"))));
        for start in ["launcher=true", "launcher=true\nshared_instance=true", "consent=true", "launcher=true\nbefore=[\"--import={file}\"]"] {
            assert!(two(start, start).is_ok(), "{start}");
            assert!(two(start, "").unwrap_err().contains("X and Y"), "{start}");
        }
        assert!(Catalogue::parse(&format!("{session}{}{member}", session.replace("id=\"s\"", "id=\"s2\""))).is_err(), "member twice");
        assert!(Catalogue::parse(&format!("{session}{member}{}", one.replace("\"X\"", "\"Y\"").replace("\"g\"", "\"s\""))).is_err(), "a group named like a session");
    }

    #[test]
    fn the_test_server_and_its_answers() {
        let one = "[[case]]\nid=\"X\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"g\"\nexpect=[\"p\"]\n";
        let with = |extra: &str| one.replace("expect", &format!("{extra}\nexpect"));
        let answers = "answers=[[\"Password:\", \"x\"]]";
        let c = Catalogue::parse(&with(&format!("test_server=true\n{answers}"))).unwrap();
        let case = &c.cases[0];
        assert!(case.needs_test_server() && !case.needs_host());
        assert_eq!(case.answers, [("Password:".to_string(), "x".to_string())]);
        assert!(Catalogue::parse(one).unwrap().cases[0].needs_host());
        // Typing answers or skipping the certificate is for the test server only, and
        // answers go to a session's terminal, not the launcher's dialogs.
        assert!(Catalogue::parse(&with(answers)).is_err());
        assert!(Catalogue::parse(&with("certificate_question=true")).is_err());
        assert!(Catalogue::parse(&with(&format!("test_server=true\nlauncher=true\n{answers}"))).is_err());
        // The runner kills a part only in an automatic launcher case that connects.
        assert!(Catalogue::parse(&with("launcher=true\nauto=true\nkill=\"app\"")).is_ok());
        assert!(Catalogue::parse(&with("launcher=true\nauto=true\nkill=\"server\"")).is_err());
        assert!(Catalogue::parse(&with("launcher=true\nkill=\"session\"")).is_err(), "not automatic");
        assert!(Catalogue::parse(&with("auto=true\nkill=\"session\"")).is_err(), "not the launcher");
        // A directory option goes without the case's file: only with no_connect.
        assert!(Catalogue::parse(&with("launcher=true\nargs=[\"--manager\"]")).is_err());
        assert!(Catalogue::parse(&with("launcher=true\nargs=[\"--connect=U1\"]")).is_err());
        assert!(Catalogue::parse(&with("launcher=true\nno_connect=true\nargs=[\"--manager\"]")).is_ok());
        assert!(Catalogue::parse(&with("launcher=true\nargs=[\"--managerial\"]")).is_ok(), "not a directory option");
        // A session's members take it from the session, and set none of their own.
        let member = one.replace("group=\"g\"\n", "");
        let session = format!("[[session]]\nid=\"s\"\ntitle=\"t\"\ncases=[\"X\"]\ntest_server=true\n{answers}\n");
        let c = Catalogue::parse(&format!("{session}{member}")).unwrap();
        assert!(c.cases[0].test_server && c.cases[0].answers.len() == 1);
        assert!(Catalogue::parse(&format!("{session}{}", member.replace("expect", "test_server=true\nexpect"))).is_err());
    }

    #[test]
    fn settings_folders_and_the_test_servers_address() {
        let one = "[[case]]\nid=\"X\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"g\"\ntest_server=true\nrequire_log=[\"for {host}\"]\nforbid_log=[\"not {host}\"]\nexpect=[\"p\"]\n";
        let with = |extra: &str| one.replace("expect", &format!("{extra}\nexpect"));
        assert_eq!(Catalogue::parse(&with("config=\"consent-kdc\"")).unwrap().cases[0].config.as_deref(), Some("consent-kdc"));
        // A plain name: it becomes a folder under local/livetest/config.
        for bad in ["\"\"", "\"../x\"", "\"A\"", "\"a/b\""] {
            assert!(Catalogue::parse(&with(&format!("config={bad}"))).is_err(), "{bad}");
        }
        // A session's members take their folder from no one: they share the connection.
        let member = one.replace("group=\"g\"\n", "").replace("test_server=true\n", "");
        let session = "[[session]]\nid=\"s\"\ntitle=\"t\"\ncases=[\"X\"]\n";
        assert!(Catalogue::parse(&format!("{session}{}", member.replace("expect", "config=\"c\"\nexpect"))).is_err());
        // {host} in the test server's checks is its address; elsewhere it stays.
        let mut c = Catalogue::parse(&format!("{one}{}", one.replace("\"X\"", "\"Y\"").replace("\"g\"", "\"h\"").replace("test_server=true\n", ""))).unwrap();
        c.fill_test_server_logs("127.0.0.1:1234", "127.0.0.1:5975");
        assert_eq!((c.cases[0].require_log[0].as_str(), c.cases[0].forbid_log[0].as_str()), ("for 127.0.0.1:1234", "not 127.0.0.1:1234"));
        assert_eq!(c.cases[1].require_log[0], "for {host}");
        // A VNC case's test server is the VNC one.
        let mut c = Catalogue::parse(&with("protocol=\"vnc\"")).unwrap();
        c.fill_test_server_logs("127.0.0.1:1234", "127.0.0.1:5975");
        assert_eq!(c.cases[0].require_log[0], "for 127.0.0.1:5975");
    }

    /// A VNC case: which server it needs, what its file is, and what only an RDP case
    /// may ask for.
    #[test]
    fn a_vnc_case_has_its_own_server_and_file() {
        let case = |extra: &str| format!("[[case]]\nid=\"X\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"g\"\nprotocol=\"vnc\"\n{extra}expect=[\"p\"]\n");
        let c = Catalogue::parse(&case("auto=true\n")).unwrap();
        let x = &c.cases[0];
        // The VNC server you name: not the remote computer, not a test server, and so
        // not for a run with nobody there.
        assert!(x.is_vnc() && x.needs_vnc_server() && !x.needs_host() && !x.needs_test_server() && !x.runs_unattended());
        let target = Target { host: "mac.example:5901".into(), gateway: Some("gw.example".into()), ..Default::default() };
        assert_eq!(x.text(&target), "full address:s:mac.example:5901\r\nrustytsc protocol:s:vnc\r\n");
        // On the runner's Xvnc it needs no one.
        let c = Catalogue::parse(&case("auto=true\ntest_server=true\n")).unwrap();
        let x = &c.cases[0];
        assert!(x.needs_xvnc() && !x.needs_sample_server() && !x.needs_vnc_server() && x.runs_unattended());
        // An RDP case on the test server is the Sample's.
        let c = Catalogue::parse(&case("test_server=true\n").replace("protocol=\"vnc\"\n", "")).unwrap();
        assert!(c.cases[0].needs_sample_server() && !c.cases[0].needs_xvnc());
        // One kind of server: a kind there is, on a VNC case, on the server you name.
        assert!(Catalogue::parse(&case("requires=[\"vnc-apple\"]\n")).is_ok());
        for bad in ["requires=[\"vnc-amiga\"]\n", "requires=[\"vnc-apple\"]\ntest_server=true\n", "sign=\"valid\"\n", "build=\"system\"\n", "protocol=\"spice\"\n"] {
            let text = if bad.starts_with("protocol") { case("").replace("protocol=\"vnc\"\n", bad) } else { case(bad) };
            assert!(Catalogue::parse(&text).is_err(), "{bad}");
        }
        assert!(Catalogue::parse(&case("requires=[\"vnc-apple\"]\n").replace("protocol=\"vnc\"\n", "")).is_err(), "a kind of VNC server on an RDP case");
        // A session's protocol is its members'; a member names none.
        let member = "[[case]]\nid=\"X\"\narea=\"a\"\ntitle=\"t\"\nexpect=[\"p\"]\n";
        let session = "[[session]]\nid=\"s\"\ntitle=\"t\"\nprotocol=\"vnc\"\ncases=[\"X\"]\n";
        assert!(Catalogue::parse(&format!("{session}{member}")).unwrap().cases[0].is_vnc());
        assert!(Catalogue::parse(&format!("{session}{}", member.replace("expect", "protocol=\"vnc\"\nexpect"))).is_err());
    }

    #[test]
    fn prerequisites_run_first_and_are_added() {
        let case = |id: &str, after: &str| format!("[[case]]\nid=\"{id}\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"{id}\"\nafter=[{after}]\nexpect=[\"p\"]\n");
        let text = format!("{}{}{}", case("A", ""), case("B", "\"A\""), case("C", "\"B\""));
        let c = Catalogue::parse(&text).unwrap();
        let picked = c.with_prerequisites(c.cases.iter().filter(|x| x.id == "C"));
        assert_eq!(picked.into_iter().collect::<Vec<_>>(), ["A", "B", "C"]);
        assert!(Catalogue::parse(&format!("{}{}", case("B", "\"A\""), case("A", ""))).is_err(), "after a later case");
        assert!(Catalogue::parse(&case("B", "\"Z\"")).is_err(), "after no case");
    }

    #[test]
    fn unattended_runs_automatic_cases_that_need_no_one() {
        let case = |id: &str, extra: &str| format!("[[case]]\nid=\"{id}\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"{id}\"\ntest_server=true\n{extra}\nexpect=[\"p\"]\n");
        let text = [case("A", "auto=true\nattended=true"), case("B", "auto=true\nafter=[\"A\"]"), case("C", "auto=true\nafter=[\"B\"]"), case("D", "auto=true"), case("E", "")].concat();
        let c = Catalogue::parse(&text).unwrap();
        let get = |id: &str| c.cases.iter().find(|x| x.id == id).unwrap();
        let runs: Vec<&str> = c.cases.iter().filter(|x| x.runs_unattended()).map(|x| x.id.as_str()).collect();
        assert_eq!(runs, ["B", "C", "D"], "not attended A, nor E that asks for a verdict");
        assert_eq!(c.unattended_blocker(get("C")), Some("A"), "through B");
        assert_eq!(c.unattended_blocker(get("D")), None);
        // A case on the remote computer needs someone to name it.
        assert!(!Catalogue::parse(&case("R", "auto=true").replace("test_server=true\n", "")).unwrap().cases[0].runs_unattended());
        assert!(Catalogue::parse(&case("X", "attended=true")).is_err(), "attended but not automatic");
    }

    #[test]
    fn sessions_share_their_setup_and_run_in_order() {
        let case = |id: &str| format!("[[case]]\nid=\"{id}\"\narea=\"a\"\ntitle=\"t\"\nexpect=[\"p\",{{see=\"q\",do=[\"s\"]}}]\n");
        let alone = case("Y").replace("expect", "group=\"why\"\nexpect");
        let text = format!("[[session]]\nid=\"s\"\ntitle=\"t\"\ncases=[\"Z\",\"X\"]\nargs=[\"/w:1\"]\nallow_errors=[\"e\"]\n{}{alone}{}", case("X"), case("Z"));
        let c = Catalogue::parse(&text).unwrap();
        let units = c.units();
        let order: Vec<Vec<&str>> = units.iter().map(|u| u.cases.iter().map(|c| c.id.as_str()).collect()).collect();
        assert_eq!(order, vec![vec!["Z", "X"], vec!["Y"]]);
        assert!(units[0].shared && !units[1].shared);
        assert_eq!((units[0].id.as_str(), units[1].id.as_str()), ("s", "why"));
        assert_eq!(units[0].cases[1].args, vec!["/w:1"]);
        assert_eq!(units[0].cases[1].allow_errors, vec!["e"]);
    }

    /// The cases that need someone come before the automatic ones, so a run lets you go
    /// once yours are done: after the last group with one of them, none asks for anything.
    #[test]
    fn the_cases_that_need_you_come_first() {
        let c = catalogue();
        let units = c.units();
        let needs = |u: &Unit| u.cases.iter().any(|c| c.needs_someone());
        let last = units.iter().rposition(needs).unwrap();
        let early: Vec<&str> = units[..last].iter().filter(|u| !needs(u)).map(|u| u.id.as_str()).collect();
        assert!(early.is_empty(), "automatic groups before the last one that needs you: {early:?}");
    }

    /// A case that needs the launcher is started through it (U1 to U6 once weren't, and
    /// the session refused `/edit`).
    #[test]
    fn only_cases_that_connect_need_the_computer() {
        let cat = Catalogue::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/live/cases.toml"))).unwrap();
        let case = |id: &str| cat.cases.iter().find(|c| c.id == id).unwrap();
        // The app's look needs nothing; the manager connects what it imported.
        assert!(!case("U8").needs_remote() && !case("U8").needs_monitors());
        assert!(case("U14").needs_remote());
        assert!(cat.cases.iter().any(Case::needs_monitors));
    }

    #[test]
    fn launcher_cases_start_the_launcher() {
        let c = catalogue();
        for u in c.units() {
            for case in &u.cases {
                let needs = case.requires.iter().any(|r| r == "launcher");
                assert_eq!(case.launcher, needs, "{}: requires launcher but launcher = {}", case.id, case.launcher);
            }
        }
    }

    #[test]
    fn the_group_guide_covers_every_group_and_case() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/LIVE-TEST-GROUPS.md");
        let guide = std::fs::read_to_string(&path).expect("docs/LIVE-TEST-GROUPS.md");
        let c = catalogue();
        let units = c.units();
        for (n, u) in units.iter().enumerate() {
            let heading = format!("\n## {}. ", n + 1);
            let at = guide.find(&heading).unwrap_or_else(|| panic!("no heading {heading:?} for {}", u.id)) + 1;
            let line = guide[at..].lines().next().unwrap();
            assert!(line.contains(&format!("`{}`", u.id)), "group {} should be {:?}, the guide has {line:?}", n + 1, u.id);
            let end = guide[at..].find("\n## ").map_or(guide.len(), |e| at + e);
            let section = &guide[at..end];
            // Every group lists its cases that need you, by their titles, and not the
            // automatic ones, which ask nothing of you.
            for case in &u.cases {
                let listed = section.contains(&format!("**{}**", case.id));
                if case.auto {
                    assert!(!listed, "group {} ({}) lists automatic case {}", n + 1, u.id, case.id);
                } else {
                    assert!(listed, "group {} ({}) doesn't list case {}", n + 1, u.id, case.id);
                    let line = format!("**{}** {}", case.id, case.title);
                    assert!(section.contains(&line), "group {} ({}): {} should read {line:?}", n + 1, u.id, case.id);
                }
            }
            if !u.shared && u.cases[0].auto {
                assert!(section.contains("Automatic"), "group {} ({}) is automatic; say so", n + 1, u.id);
            }
        }
        assert!(!guide.contains(&format!("\n## {}. ", units.len() + 1)), "the guide has more groups than the catalogue ({})", units.len());
        // Its counts at the top, and the runner's "Group N/…".
        let auto = c.cases.iter().filter(|c| c.auto).count();
        for said in [format!("{} groups, one connection each", units.len()), format!("The other {auto} cases are **automatic**"), format!("Group N/{}", units.len())] {
            assert!(guide.contains(&said), "the guide should say {said:?}");
        }
    }
}
