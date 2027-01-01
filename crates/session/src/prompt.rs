//! Prompts for credentials and certificates: the launcher's GTK dialogs when it started
//! the session (`--prompt-fd`, see `crate::launcher`), else the terminal. Without either
//! every prompt answers "cancel".

use std::io::{BufRead, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use remote::{CertificateDecision, CertificateInfo, Credentials};
use zeroize::{Zeroize, Zeroizing};

/// The longest window title we pass on, in bytes: the compositor's messages are at most
/// 4 KB, and a longer title (a server can send 64 KB) ends the connection.
pub const MAX_TITLE: usize = 1024;

/// [`clean`] for a window title: one line, cut at [`MAX_TITLE`] bytes on a character. The
/// joiners stay (U+200C, U+200D), which the writing of some languages needs, and emoji:
/// a title stands alone, with nothing beside it to be taken for something else.
pub fn title(s: &str) -> String {
    let mut t = s.split_inclusive(['\u{200C}', '\u{200D}']).fold(String::with_capacity(s.len()), |mut out, part| {
        let joiner = part.chars().next_back().filter(|c| matches!(c, '\u{200C}' | '\u{200D}'));
        out += &clean(&part[..part.len() - joiner.map_or(0, char::len_utf8)], false);
        out.extend(joiner);
        out
    });
    if t.len() > MAX_TITLE {
        let mut end = MAX_TITLE;
        while !t.is_char_boundary(end) {
            end -= 1;
        }
        t.truncate(end);
    }
    t
}

/// Make text from the server or an untrusted file safe to show, on a terminal or in a
/// dialog. Control characters (which start escape sequences that could repaint a prompt),
/// the other characters that break a line (which could add a line of the text's own to a
/// question), Unicode's bidi controls (which reorder what is shown) and characters that
/// show as nothing (which can make two names look alike) become `?`. Newlines survive
/// only with `multiline`.
pub fn clean(s: &str, multiline: bool) -> String {
    s.chars().map(|c| if (c == '\n' && multiline) || !(c.is_control() || deceives(c)) { c } else { '?' }).collect()
}

/// A character that breaks a line, reorders the text around it, or doesn't show.
fn deceives(c: char) -> bool {
    matches!(
        c,
        '\u{2028}' | '\u{2029}' // line and paragraph separators
            | '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' // bidi
            | '\u{00AD}' | '\u{180E}' | '\u{200B}'..='\u{200D}' | '\u{2060}'..='\u{2064}' | '\u{206A}'..='\u{206F}'
            | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}' | '\u{E0000}'..='\u{E007F}'
    )
}

/// A question had no terminal to be asked on, and no launcher.
static NO_TERMINAL: AtomicBool = AtomicBool::new(false);

/// What is said where that ended the connection.
pub const NOBODY_TO_ASK: &str = "The connection needs an answer from you, and there is no terminal to ask on.";

/// A question of this connection found nobody to ask, and it hasn't connected since: that
/// isn't the user's no.
pub fn nobody_to_ask() -> bool {
    NO_TERMINAL.load(Ordering::Acquire)
}

/// The connection is up: what couldn't be asked before no longer matters.
pub fn connected() {
    NO_TERMINAL.store(false, Ordering::Release);
}

/// Read one line from `/dev/tty`. With `echo` false the typed text isn't shown (for
/// passwords). `None` without a terminal, on read errors, for an empty answer, or once the
/// session is ending.
/// A line that isn't valid UTF-8 (a character half erased) is asked again.
pub fn line(label: &str, echo: bool) -> Option<String> {
    use std::os::fd::AsRawFd;
    if crate::signals::cancelled() {
        return None;
    }
    let Ok(tty) = std::fs::OpenOptions::new().read(true).write(true).open("/dev/tty") else {
        NO_TERMINAL.store(true, Ordering::Release);
        return None;
    };
    let mut out = tty.try_clone().ok()?;
    loop {
        // (Before the question: an answer may come at once, and a password isn't to be shown.)
        let mode = TtyMode::set(tty.as_raw_fd(), echo);
        write!(out, "{label}").ok()?;
        out.flush().ok()?;
        let mut buf = Vec::new();
        // The session's end cancels the question (see `signals`).
        let res = read_line(&tty, &mut buf, crate::signals::cancel_fd());
        drop(mode);
        if !echo {
            let _ = writeln!(out);
        }
        if !matches!(res, Ok(n) if n > 0) {
            buf.zeroize();
            return None;
        }
        match String::from_utf8(buf) {
            Ok(mut s) => {
                let value = s.trim_end_matches(['\r', '\n']).to_string();
                s.zeroize(); // may be a password
                return (!value.is_empty()).then_some(value);
            }
            Err(e) => {
                e.into_bytes().zeroize();
                let _ = writeln!(out, "That wasn't valid text (part of a character left after erasing?). Type it again.");
            }
        }
    }
}

/// Read up to and including a newline (or to end of input) into `out`, which is sized up
/// front so it never reallocates and leaves a copy behind. No `BufReader`: its buffer
/// would keep a password after it is freed, while this one is wiped. In canonical mode a
/// terminal read returns at most one line, so nothing past the newline is consumed.
/// Once `cancel` is readable, it gives up with an error instead of waiting.
fn read_line(mut tty: &std::fs::File, out: &mut Vec<u8>, cancel: Option<std::os::fd::RawFd>) -> std::io::Result<usize> {
    use std::os::fd::AsRawFd;
    const MAX: usize = 4096; // a terminal's line editor holds no more
    out.reserve_exact(MAX);
    let mut chunk = [0u8; 256];
    let res = loop {
        match crate::signals::readable_unless(tty.as_raw_fd(), cancel) {
            Ok(true) => {}
            Ok(false) => break Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "cancelled: the session is ending")),
            Err(e) => break Err(e),
        }
        match tty.read(&mut chunk) {
            Ok(0) => break Ok(out.len()),
            Ok(n) => {
                let room = MAX - out.len();
                out.extend_from_slice(&chunk[..n.min(room)]);
                if chunk[..n].contains(&b'\n') || out.len() == MAX {
                    break Ok(out.len());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => break Err(e),
        }
    };
    chunk.zeroize();
    res
}

/// Terminal settings for one prompt: IUTF8 on, so the line editor's Backspace erases a
/// whole UTF-8 character rather than one byte of it (terminals under WSL start with it
/// off), and echo off for passwords. Puts back what was there when dropped.
struct TtyMode {
    fd: std::os::fd::RawFd,
    saved: libc::termios,
}

impl TtyMode {
    fn set(fd: std::os::fd::RawFd, echo: bool) -> Option<Self> {
        // Safety: termios is plain data, filled by tcgetattr before use.
        let mut t: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(fd, &mut t) } != 0 {
            return None;
        }
        let saved = t;
        t.c_iflag |= libc::IUTF8;
        if !echo {
            t.c_lflag &= !libc::ECHO;
        }
        // Put back by the signal handlers too, should the process end during the prompt.
        crate::signals::tty_changed(fd, &saved);
        unsafe { libc::tcsetattr(fd, libc::TCSANOW, &t) };
        Some(Self { fd, saved })
    }
}

impl Drop for TtyMode {
    fn drop(&mut self) {
        unsafe { libc::tcsetattr(self.fd, libc::TCSANOW, &self.saved) };
        crate::signals::tty_restored();
    }
}

/// A question for credentials, in promptproto's terms: a module's glue asks it for its
/// protocol's sign-ins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// Who the credentials are for.
    pub kind: promptproto::AuthKind,
    /// Where they go: the gateway or the remote computer (which a server redirection
    /// may have changed since the start). Comes from the file or the server, so it is
    /// untrusted text.
    pub host: Option<String>,
    /// Current values, used to pre-fill the prompt.
    pub username: Option<String>,
    pub domain: Option<String>,
    /// What was given before wasn't accepted.
    pub retry: bool,
    /// The session won't be encrypted, or will be with a server nobody checked: the
    /// question says so, before anything is typed.
    pub privacy: promptproto::Privacy,
    /// They sign in to a remote computer a server redirected to, which the question says.
    pub redirected: Option<promptproto::Redirected>,
    /// The user goes on with what `privacy` says is missing: the app may answer with a
    /// password from its directory without asking about that.
    pub accepted: bool,
    /// They don't yet, and the app's question about it may offer not to ask again.
    pub allow_always: bool,
    /// The remote computer that is given the gateway's credentials too, which the question
    /// says. Untrusted text, as `host` is.
    pub also_for: Option<String>,
}

/// What a question for credentials was answered with.
pub struct Answer {
    pub credentials: Credentials,
    /// Save them in the keyring, once they are accepted.
    pub remember: bool,
    /// Don't ask again about what the connection lacks, for this server.
    pub always: bool,
}

/// What the terminal says of a session that won't be encrypted (the app's dialog has
/// its own line).
const NOT_ENCRYPTED: &str = "This connection is not encrypted: what you see and type can be read, and changed, by others on the network.";

/// And of one that is encrypted with a server nobody checked.
const NOT_CHECKED: &str = "This connection is encrypted, but the server doesn't show who it is: someone on the network who takes its place can read, and change, what you see and type.";

/// Whether a question on the terminal can be answered: there is one, and it is ours to
/// read (a session started in the background, with `&`, would be stopped by asking).
pub fn attended() -> bool {
    use std::os::fd::AsRawFd;
    let Ok(tty) = std::fs::File::open("/dev/tty") else { return false };
    // Safety: a descriptor we hold open, and our own process group.
    unsafe { libc::tcgetpgrp(tty.as_raw_fd()) == libc::getpgrp() }
}

/// Show `text` on the terminal the prompts use, so it stays with its question even when
/// stderr goes to a log (the live test runner); stderr without a terminal.
pub(crate) fn tell(text: &str) {
    match std::fs::OpenOptions::new().write(true).open("/dev/tty") {
        Ok(mut t) => {
            let _ = writeln!(t, "{text}");
        }
        Err(_) => eprintln!("{text}"),
    }
}

/// Ask for credentials, pre-filled from the request: in the launcher's dialog when it
/// started us, else on the terminal. `DOMAIN\user` splits into domain and user;
/// `user@realm` is passed whole. `None` if the user gives no password. With
/// `remember_for` (what a keyring entry would be for: "the remote computer host"), also
/// asks whether to remember them.
pub fn credentials(req: &Request, remember_for: Option<&str>) -> Option<Answer> {
    // Nothing is shown for a question that isn't asked any more (so in those below).
    if crate::signals::cancelled() {
        return None;
    }
    if crate::launcher::present() {
        return from_launcher(req, remember_for.is_some());
    }
    let credentials = terminal_credentials(req)?;
    let what = if req.kind == promptproto::AuthKind::Password { "this password" } else { "these credentials" };
    let remember = remember_for.is_some_and(|t| yes(&format!("Remember {what} for {t} in the keyring? [y/N]: ")));
    Some(Answer { credentials, remember, always: false })
}

/// Ask the launcher (see [`credentials`]). The host and account it shows are cleaned:
/// they come from the file or the server.
fn from_launcher(req: &Request, remember: bool) -> Option<Answer> {
    let kind = req.kind;
    let user = account(req.domain.as_deref(), req.username.as_deref()).map(|u| clean(&u, false)).unwrap_or_default();
    let host = req.host.as_deref().map(|h| clean(h, false)).unwrap_or_default();
    let also_for = req.also_for.as_deref().map(|h| clean(h, false));
    let (retry, privacy, redirected, accepted, allow_always) = (req.retry, req.privacy, req.redirected.clone(), req.accepted, req.allow_always);
    let answer = crate::launcher::ask(|id| promptproto::ToLauncher::Credentials { id, kind, host, user, retry, remember, privacy, redirected, accepted, allow_always, also_for });
    let Some(promptproto::ToSession::Credentials { answer: Some(mut a), .. }) = answer else {
        return None;
    };
    if a.password.as_str().is_empty() {
        return None;
    }
    // Moved out, not copied: the Secret left behind is empty.
    let password = std::mem::take(&mut *a.password.0);
    let (domain, username) = if !kind.has_user() || a.user.is_empty() {
        (req.domain.clone(), req.username.clone())
    } else {
        split_account(&a.user)
    };
    Some(Answer { credentials: Credentials { username, domain, password: Some(password) }, remember: a.remember && remember, always: a.always && allow_always })
}

/// Ask on the terminal (see [`credentials`]).
fn terminal_credentials(req: &Request) -> Option<Credentials> {
    use promptproto::AuthKind;
    let pin = req.kind.is_pin();
    // A PIN, or a password alone: no account's name is asked for.
    let alone = !req.kind.has_user();
    let what = match req.kind {
        AuthKind::Gateway => "gateway",
        AuthKind::SmartcardPin => "smart card",
        AuthKind::FidoPin => "security key",
        AuthKind::Server | AuthKind::Password => "remote computer",
    };
    // Say where the password goes: the host comes from the file or a server redirection.
    if let (false, Some(h)) = (pin, &req.host) {
        tell(&signing_in_to(what, h, req.also_for.as_deref()));
    }
    if let Some(r) = &req.redirected {
        tell(&r.text());
    }
    tell_privacy(req.privacy);
    if req.retry {
        tell(if req.kind == AuthKind::Password { "The password was not accepted. Try again." } else { "The credentials were not accepted. Try again." });
    }
    let current = account(req.domain.as_deref(), req.username.as_deref());
    let user = if alone {
        current
    } else {
        let label = match &current {
            Some(c) => format!("Username for the {what} [{}]: ", clean(c, false)),
            None => format!("Username for the {what} (DOMAIN\\user): "),
        };
        line(&label, true).or(current)
    };
    let password = line(if pin { "PIN: " } else { "Password: " }, false)?;
    let (domain, username) = match user.as_deref().and_then(|u| u.split_once('\\')) {
        Some((d, u)) => (Some(d.to_string()), Some(u.to_string())),
        None => (req.domain.clone().filter(|_| user == req.username), user),
    };
    Some(Credentials { username, domain, password: Some(password) })
}

/// What the terminal says before it asks: who the credentials are for (`also_for`: the
/// remote computer that gets the gateway's too).
fn signing_in_to(what: &str, host: &str, also_for: Option<&str>) -> String {
    let host = clean(host, false);
    match also_for {
        Some(computer) => format!("Signing in to the {what} {host} and to the remote computer {}, with the same credentials", clean(computer, false)),
        None => format!("Signing in to the {what} {host}"),
    }
}

/// The account as one would type it: `DOMAIN\user`, or the user alone (which may be
/// `user@realm`). `None` without a user.
pub fn account(domain: Option<&str>, user: Option<&str>) -> Option<String> {
    match (domain, user) {
        (Some(d), Some(u)) if !d.is_empty() => Some(format!("{d}\\{u}")),
        (_, u) => u.map(str::to_string),
    }
}

/// Split a typed account into domain and user: `DOMAIN\user` splits, `user` and
/// `user@realm` stay whole.
pub fn split_account(account: &str) -> (Option<String>, Option<String>) {
    match account.split_once('\\') {
        Some((d, u)) => (Some(d.to_string()), Some(u.to_string())),
        None => (None, Some(account.to_string())),
    }
}

/// Ask a yes/no question; only a clear yes is yes (no terminal: no).
pub fn yes(question: &str) -> bool {
    matches!(line(question, true).map(|s| s.to_ascii_lowercase()).as_deref(), Some("y" | "yes"))
}

/// The live test runner's credentials (`tests/live/run.sh`): with
/// `--credentials-fd=N`, the first sign-in reads `DOMAIN\user` and the password
/// (one line each) from descriptor N, a pipe the runner fills from a shell builtin, so
/// they appear in no command line, environment value or file. Each is used once: a later
/// request (a rejected password) takes the next account in the pipe, as the runner's
/// "wrong-then-right" cases give them, and with none left prompts as usual.
pub fn from_runner() -> Option<Credentials> {
    // Claimed at start-up (only if it is a pipe), and kept until it has no more.
    let mut file = crate::pipe::take_credentials()?;
    let c = next_credentials(&mut file)?;
    crate::pipe::return_credentials(file);
    Some(c)
}

/// The next two lines, and no byte past them. Read without a BufReader (whose buffer isn't
/// wiped), then wiped.
fn next_credentials(r: &mut impl Read) -> Option<Credentials> {
    let mut buf = Vec::with_capacity(4096);
    let mut byte = [0u8; 1];
    let mut lines = 0;
    while buf.len() < 4096 && lines < 2 && r.read_exact(&mut byte).is_ok() {
        lines += usize::from(byte[0] == b'\n');
        buf.push(byte[0]);
    }
    byte.zeroize();
    let c = read_credentials(&buf[..]);
    buf.zeroize();
    c
}

/// `DOMAIN\user` (or `user`, or `user@realm`) and the password, one line each.
fn read_credentials(mut r: impl BufRead) -> Option<Credentials> {
    let mut user = String::new();
    let mut password = String::new();
    let ok = r.read_line(&mut user).is_ok() && r.read_line(&mut password).is_ok();
    let user = user.trim_end_matches(['\r', '\n']).to_string();
    let len = password.trim_end_matches(['\r', '\n']).len();
    password.truncate(len);
    if !ok || user.is_empty() || password.is_empty() {
        password.zeroize();
        return None;
    }
    let (domain, username) = split_account(&user);
    Some(Credentials { username, domain, password: Some(password) })
}

/// Show a certificate (its fields sanitized, see [`clean`]) and ask whether to trust it. "Always" is offered only when
/// `allow_store` (not in `/public` mode). Anything but a clear yes rejects.
pub fn certificate(cert: &CertificateInfo, allow_store: bool) -> CertificateDecision {
    if crate::signals::cancelled() {
        return CertificateDecision::Reject;
    }
    if crate::launcher::present() {
        let c = |s: &str| clean(s, false);
        let answer = crate::launcher::ask(|id| promptproto::ToLauncher::Certificate {
            id,
            host: c(&cert.host),
            port: cert.port,
            gateway: cert.gateway,
            subject: c(&cert.subject),
            issuer: c(&cert.issuer),
            fingerprint: if cert.fingerprint_is_pem { String::new() } else { c(&cert.fingerprint) },
            previous: cert.old_fingerprint.as_deref().map(c).unwrap_or_default(),
            changed: cert.changed,
            mismatch: cert.mismatch,
            allow_always: allow_store,
        });
        return decided(answer, allow_store);
    }
    let target = if cert.gateway { "RD Gateway" } else { "remote computer" };
    tell(&format!("\nThe identity of the {target} {}:{} cannot be verified.", clean(&cert.host, false), cert.port));
    if cert.changed {
        tell("WARNING: its certificate CHANGED since the last connection.");
        if let Some(old) = &cert.old_fingerprint {
            tell(&format!("  previous sha256: {}", clean(old, false)));
        }
    }
    if cert.mismatch {
        tell("The certificate name does not match the computer name.");
    }
    tell(&format!("  subject: {}\n  issuer:  {}", clean(&cert.subject, false), clean(&cert.issuer, false)));
    if !cert.fingerprint_is_pem {
        tell(&format!("  sha256:  {}", clean(&cert.fingerprint, false)));
    }
    connect_anyway(allow_store)
}

/// Put a question of `ssh`'s (`text`, cleaned) to the user, while it makes a tunnel through
/// `jump`: what they typed, or for a `choice` "yes". `None` for a no, or nothing typed.
/// `retry`: the last answer to it wasn't accepted.
pub fn ssh(jump: &str, text: &str, choice: bool, retry: bool) -> Option<Zeroizing<String>> {
    if crate::signals::cancelled() {
        return None;
    }
    if crate::launcher::present() {
        let answer = crate::launcher::ask(|id| promptproto::ToLauncher::Ssh { id, jump: jump.to_string(), text: text.to_string(), choice, retry });
        let Some(promptproto::ToSession::Ssh { answer: Some(mut a), .. }) = answer else { return None };
        return Some(Zeroizing::new(std::mem::take(&mut *a.0))).filter(|a| !a.is_empty());
    }
    tell(&format!("The SSH tunnel through {jump}:"));
    if retry {
        tell("That was not accepted. Try again.");
    }
    if choice {
        tell(text);
        return yes("Connect? [y/N]: ").then(|| Zeroizing::new("yes".to_string()));
    }
    line(&format!("{text} "), false).map(Zeroizing::new)
}

/// The code of the account's second factor at `host`: `text` says which are taken, and
/// `retry` that the last one wasn't. `None` if the user gives none.
pub fn code(host: &str, text: &str, retry: bool) -> Option<Zeroizing<String>> {
    if crate::signals::cancelled() {
        return None;
    }
    let host = clean(host, false);
    if crate::launcher::present() {
        let answer = crate::launcher::ask(|id| promptproto::ToLauncher::Code { id, host, text: text.to_string(), retry });
        let Some(promptproto::ToSession::Code { answer: Some(mut a), .. }) = answer else { return None };
        return Some(Zeroizing::new(std::mem::take(&mut *a.0))).filter(|a| !a.is_empty());
    }
    tell(&format!("Second factor for {host}:"));
    if retry {
        tell("That was not accepted. Try again.");
    }
    tell(text);
    line("Code: ", false).map(Zeroizing::new)
}

/// `host` can't reach its domain to check the account by NLA: ask whether to try its own
/// sign-in, which gives it the password without NLA. Anything but a clear yes is no.
pub fn without_nla(host: &str) -> bool {
    if crate::signals::cancelled() {
        return false;
    }
    let host = clean(host, false);
    if crate::launcher::present() {
        let answer = crate::launcher::ask(|id| promptproto::ToLauncher::WithoutNla { id, host });
        return matches!(answer, Some(promptproto::ToSession::WithoutNla { go: true, .. }));
    }
    tell(&format!("\n{}", promptproto::without_nla(&host)));
    yes("Sign in without NLA? [y]es, [N]o: ")
}

/// A remote computer whose connection isn't protected, before it goes on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unprotected {
    pub host: String,
    pub port: u16,
    /// What the connection lacks.
    pub privacy: promptproto::Privacy,
    /// Connections to it were protected before, or its certificate or key is remembered.
    pub before: bool,
    /// A password the user didn't type now is sent if the connection goes on.
    pub password: bool,
}

/// Ask whether to go on with a connection that isn't protected. "Always" is offered only
/// when `allow_store`. Anything but a clear yes rejects.
pub fn unprotected(q: &Unprotected, allow_store: bool) -> CertificateDecision {
    if crate::signals::cancelled() {
        return CertificateDecision::Reject;
    }
    let host = clean(&q.host, false);
    let Unprotected { port, privacy, before, password, .. } = *q;
    if crate::launcher::present() {
        let answer = crate::launcher::ask(|id| promptproto::ToLauncher::Unprotected { id, host, port, privacy, before, password, allow_always: allow_store });
        return decided(answer, allow_store);
    }
    tell(&format!("\nThe connection to the remote computer {host}:{port} isn't protected."));
    tell_privacy(privacy);
    if before {
        tell("WARNING: connections to this computer were better protected before. Someone may be pretending to be this computer.");
    }
    if password {
        tell("If you go on, your password is sent without asking for it.");
    } else {
        tell("If you go on, a password saved for this computer may be sent without asking for it.");
    }
    connect_anyway(allow_store)
}

/// Say on the terminal what a connection lacks.
fn tell_privacy(privacy: promptproto::Privacy) {
    match privacy {
        promptproto::Privacy::Plain => tell(NOT_ENCRYPTED),
        promptproto::Privacy::Unchecked => tell(NOT_CHECKED),
        promptproto::Privacy::Private => {}
    }
}

/// The launcher's answer about a remote computer's identity. Anything but a clear yes
/// rejects, and "always" counts only where it was offered.
fn decided(answer: Option<promptproto::ToSession>, allow_store: bool) -> CertificateDecision {
    match answer {
        Some(promptproto::ToSession::Certificate { decision: promptproto::CertDecision::Once, .. }) => CertificateDecision::AcceptThisSession,
        Some(promptproto::ToSession::Certificate { decision: promptproto::CertDecision::Always, .. }) if allow_store => CertificateDecision::AcceptPermanently,
        _ => CertificateDecision::Reject,
    }
}

/// The terminal's question after what couldn't be verified was shown.
fn connect_anyway(allow_store: bool) -> CertificateDecision {
    let q = if allow_store { "Connect anyway? [y]es once, [a]lways, [N]o: " } else { "Connect anyway? [y]es, [N]o: " };
    match line(q, true).map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("y" | "yes") => CertificateDecision::AcceptThisSession,
        Some("a" | "always") if allow_store => CertificateDecision::AcceptPermanently,
        _ => CertificateDecision::Reject,
    }
}

/// A remote computer's key that nothing vouches for: no certificate names it, so the
/// user compares a fingerprint with the one the remote computer shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyInfo {
    pub host: String,
    pub port: u16,
    pub bits: u32,
    /// Its fingerprints, as `aa:bb:…`.
    pub sha1: String,
    pub sha256: String,
    /// The SHA-256 of the key (or certificate, which it then says) remembered for this
    /// place, when this one isn't it.
    pub previous: Option<String>,
}

/// Show a key (its fields sanitized) and ask whether to trust it, as [`certificate`]
/// does for a certificate. Anything but a clear yes rejects.
pub fn server_key(key: &KeyInfo, allow_store: bool) -> CertificateDecision {
    if crate::signals::cancelled() {
        return CertificateDecision::Reject;
    }
    let c = |s: &str| clean(s, false);
    if crate::launcher::present() {
        let answer = crate::launcher::ask(|id| promptproto::ToLauncher::Key {
            id,
            host: c(&key.host),
            port: key.port,
            bits: key.bits,
            sha1: c(&key.sha1),
            sha256: c(&key.sha256),
            previous: key.previous.as_deref().map(c).unwrap_or_default(),
            changed: key.previous.is_some(),
            allow_always: allow_store,
        });
        return decided(answer, allow_store);
    }
    tell(&format!("\nThe identity of the remote computer {}:{} cannot be verified: nothing vouches for its key.", c(&key.host), key.port));
    if let Some(old) = &key.previous {
        tell("WARNING: its key CHANGED since the last connection.");
        tell(&format!("  previous sha256: {}", c(old)));
    }
    tell(&format!("  RSA key, {} bits\n  sha1:    {}\n  sha256:  {}", key.bits, c(&key.sha1), c(&key.sha256)));
    tell("Compare a fingerprint with the one the remote computer shows.");
    connect_anyway(allow_store)
}

#[cfg(test)]
mod tests {
    use super::{clean, read_credentials};

    /// Review 2026-12-26 #19: the terminal names the computer that gets the gateway's
    /// credentials too.
    #[test]
    fn the_terminal_says_who_gets_the_credentials() {
        assert_eq!(super::signing_in_to("gateway", "gw", None), "Signing in to the gateway gw");
        assert_eq!(super::signing_in_to("gateway", "gw", Some("p\u{1b}c")), "Signing in to the gateway gw and to the remote computer p?c, with the same credentials");
    }

    /// Review 2026-12-20 #6: a question waiting for a line gives up once the cancel pipe
    /// is readable (a signal asked the session to end), and reads the line otherwise.
    #[test]
    fn a_waiting_question_is_cancelled() {
        use std::io::Write;
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        let pipe = || {
            let mut fds = [0; 2];
            assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
            unsafe { (std::fs::File::from(OwnedFd::from_raw_fd(fds[0])), std::fs::File::from(OwnedFd::from_raw_fd(fds[1]))) }
        };
        let (tty, mut typed) = pipe();
        let (cancel, mut signal) = pipe();
        // Nothing typed: without the cancel it would wait for ever.
        signal.write_all(b"\x02").unwrap();
        let mut buf = Vec::new();
        let err = super::read_line(&tty, &mut buf, Some(cancel.as_raw_fd())).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Interrupted);
        // No cancel: the line is read.
        typed.write_all(b"secret\n").unwrap();
        let (quiet, _keep) = pipe();
        let mut buf = Vec::new();
        assert_eq!(super::read_line(&tty, &mut buf, Some(quiet.as_raw_fd())).unwrap(), 7);
        assert_eq!(buf, b"secret\n");
    }

    #[test]
    fn runner_credentials_split_domain_and_need_a_password() {
        let c = read_credentials(&b"CORP\\alice\nsecret\n"[..]).unwrap();
        assert_eq!((c.domain.as_deref(), c.username.as_deref(), c.password.as_deref()), (Some("CORP"), Some("alice"), Some("secret")));
        let c = read_credentials(&b"bob@realm\r\npw"[..]).unwrap();
        assert_eq!((c.domain.as_deref(), c.username.as_deref(), c.password.as_deref()), (None, Some("bob@realm"), Some("pw")));
        assert!(read_credentials(&b"alice\n\n"[..]).is_none());
        assert!(read_credentials(&b""[..]).is_none());
    }

    /// A wrong account, then the right one, as the live test runner gives them.
    #[test]
    fn the_runners_accounts_come_one_at_a_time() {
        let mut pipe = &b"CORP\\alice\nwrong\nCORP\\alice\nright\n"[..];
        let mut password = || super::next_credentials(&mut pipe).and_then(|c| c.password.clone());
        assert_eq!((password().as_deref(), password().as_deref(), password()), (Some("wrong"), Some("right"), None));
    }

    #[test]
    fn clean_defuses_escapes_and_bidi() {
        assert_eq!(clean("CN=\x1b[2J\x1b[Hok", false), "CN=?[2J?[Hok");
        assert_eq!(clean("a\u{202E}b\tc", false), "a?b?c");
        assert_eq!(clean("l1\nl2\r", true), "l1\nl2?");
        assert_eq!(clean("l1\nl2", false), "l1?l2");
        assert_eq!(clean("a\u{2028}b\u{2029}c", true), "a?b?c");
        assert_eq!(clean("héllo 日本", false), "héllo 日本");
        // What breaks a line in a dialog, and what doesn't show, even where newlines may.
        assert_eq!(clean("Word\u{2028}Publisher: Contoso\u{2029}x", true), "Word?Publisher: Contoso?x");
        assert_eq!(clean("a\u{200B}b\u{200D}c\u{2060}d\u{FEFF}e\u{AD}f\u{E0041}g", true), "a?b?c?d?e?f?g");
        // A title keeps the joiners, and nothing else of those.
        assert_eq!(super::title("👩\u{200D}💻\u{200B}\u{2028}می\u{200C}خواهم"), "👩\u{200D}💻??می\u{200C}خواهم");
        // Titles are cut on a character, under the compositor's message size.
        let long = "é".repeat(super::MAX_TITLE);
        let t = super::title(&long);
        assert!(t.len() <= super::MAX_TITLE && t.len() >= super::MAX_TITLE - 1);
        assert_eq!(super::title("a\nb"), "a?b");
    }
}
