//! Prompts for credentials and certificates: the launcher's GTK dialogs when it started
//! the session (`--prompt-fd`, see `crate::launcher`), else the terminal. Without either
//! every prompt answers "cancel".

use std::collections::HashSet;
use std::io::{BufRead, Read, Write};

use freerdp::{AuthReason, AuthRequest, GatewayMessage};
use remote::{CertificateDecision, CertificateInfo, Credentials};
use zeroize::Zeroize;

/// Make text from the server or an untrusted file safe to print on a terminal. Control
/// characters (which start escape sequences that could repaint a prompt) and Unicode
/// bidi controls (which reorder what is shown) become `?`. Newlines survive only with
/// `multiline`.
/// The longest window title we pass on, in bytes: the compositor's messages are at most
/// 4 KB, and a longer title (a server can send 64 KB) ends the connection.
pub const MAX_TITLE: usize = 1024;

/// [`clean`] for a window title: one line, cut at [`MAX_TITLE`] bytes on a character.
pub fn title(s: &str) -> String {
    let mut t = clean(s, false);
    if t.len() > MAX_TITLE {
        let mut end = MAX_TITLE;
        while !t.is_char_boundary(end) {
            end -= 1;
        }
        t.truncate(end);
    }
    t
}

pub fn clean(s: &str, multiline: bool) -> String {
    s.chars()
        .map(|c| {
            let bidi = matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
            if (c == '\n' && multiline) || !(c.is_control() || bidi) {
                c
            } else {
                '?'
            }
        })
        .collect()
}

/// Read one line from `/dev/tty`. With `echo` false the typed text isn't shown (for
/// passwords). `None` without a terminal, on read errors, or for an empty answer.
/// A line that isn't valid UTF-8 (a character half erased) is asked again.
pub fn line(label: &str, echo: bool) -> Option<String> {
    use std::os::fd::AsRawFd;
    let tty = std::fs::OpenOptions::new().read(true).write(true).open("/dev/tty").ok()?;
    let mut out = tty.try_clone().ok()?;
    loop {
        write!(out, "{label}").ok()?;
        out.flush().ok()?;
        let mode = TtyMode::set(tty.as_raw_fd(), echo);
        let mut buf = Vec::new();
        // A signal asking the session to end cancels the question (see `signals`).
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
        if let Some(c) = cancel {
            let mut fds = [
                libc::pollfd { fd: tty.as_raw_fd(), events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: c, events: libc::POLLIN, revents: 0 },
            ];
            // Safety: two valid pollfd entries.
            if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                break Err(e);
            }
            if fds[1].revents != 0 {
                break Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "cancelled: the session is ending"));
            }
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
/// asks whether to remember them, which the flag answers.
pub fn credentials(req: &AuthRequest, remember_for: Option<&str>) -> Option<(Credentials, bool)> {
    if crate::launcher::present() {
        return from_launcher(req, remember_for.is_some());
    }
    let c = terminal_credentials(req)?;
    let remember = remember_for.is_some_and(|t| yes(&format!("Remember these credentials for {t} in the keyring? [y/N]: ")));
    Some((c, remember))
}

/// The kind of sign-in a request is.
fn auth_kind(req: &AuthRequest) -> promptproto::AuthKind {
    match req.reason {
        AuthReason::Gateway => promptproto::AuthKind::Gateway,
        AuthReason::SmartcardPin => promptproto::AuthKind::SmartcardPin,
        AuthReason::FidoPin => promptproto::AuthKind::FidoPin,
        _ => promptproto::AuthKind::Server,
    }
}

/// Ask the launcher (see [`credentials`]). The host and account it shows are cleaned:
/// they come from the file or the server.
fn from_launcher(req: &AuthRequest, remember: bool) -> Option<(Credentials, bool)> {
    let kind = auth_kind(req);
    let user = account(req.domain.as_deref(), req.username.as_deref()).map(|u| clean(&u, false)).unwrap_or_default();
    let host = req.host.as_deref().map(|h| clean(h, false)).unwrap_or_default();
    let retry = req.has_password || req.retry;
    let answer = crate::launcher::ask(|id| promptproto::ToLauncher::Credentials { id, kind, host, user, retry, remember });
    let Some(promptproto::ToSession::Credentials { answer: Some(mut a), .. }) = answer else {
        return None;
    };
    if a.password.as_str().is_empty() {
        return None;
    }
    // Moved out, not copied: the Secret left behind is empty.
    let password = std::mem::take(&mut *a.password.0);
    let (domain, username) = if kind.is_pin() || a.user.is_empty() {
        (req.domain.clone(), req.username.clone())
    } else {
        split_account(&a.user)
    };
    Some((Credentials { username, domain, password: Some(password) }, a.remember && remember))
}

/// Ask on the terminal (see [`credentials`]).
fn terminal_credentials(req: &AuthRequest) -> Option<Credentials> {
    let pin = matches!(req.reason, AuthReason::SmartcardPin | AuthReason::FidoPin);
    let what = match req.reason {
        AuthReason::Gateway => "gateway",
        AuthReason::SmartcardPin => "smart card",
        AuthReason::FidoPin => "security key",
        _ => "remote computer",
    };
    // Say where the password goes: the host comes from the file or a server redirection.
    if let (false, Some(h)) = (pin, &req.host) {
        tell(&format!("Signing in to the {what} {}", clean(h, false)));
    }
    if req.has_password || req.retry {
        tell("The credentials were not accepted. Try again.");
    }
    let current = account(req.domain.as_deref(), req.username.as_deref());
    let user = if pin {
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
/// they appear in no command line, environment value or file. Used once; later requests
/// (a rejected password) prompt as usual.
pub fn from_runner() -> Option<Credentials> {
    // Claimed at start-up (only if it is a pipe), and taken once.
    let mut file = crate::pipe::take_credentials()?;
    // Two lines, read without a BufReader (whose buffer isn't wiped), then wiped.
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 256];
    while buf.len() < 4096 && buf.iter().filter(|&&b| b == b'\n').count() < 2 {
        match file.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n.min(4096 - buf.len())]),
        }
    }
    chunk.zeroize();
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
        return match answer {
            Some(promptproto::ToSession::Certificate { decision: promptproto::CertDecision::Once, .. }) => CertificateDecision::AcceptThisSession,
            Some(promptproto::ToSession::Certificate { decision: promptproto::CertDecision::Always, .. }) if allow_store => CertificateDecision::AcceptPermanently,
            _ => CertificateDecision::Reject,
        };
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
    let q = if allow_store { "Connect anyway? [y]es once, [a]lways, [N]o: " } else { "Connect anyway? [y]es, [N]o: " };
    match line(q, true).map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("y" | "yes") => CertificateDecision::AcceptThisSession,
        Some("a" | "always") if allow_store => CertificateDecision::AcceptPermanently,
        _ => CertificateDecision::Reject,
    }
}

/// Show an RD Gateway's terms of use or service message: in the launcher's dialog when
/// it started us, else on the terminal. When the gateway needs consent, only a clear yes
/// agrees (no terminal: no). A message the gateway doesn't need shown is only logged.
pub fn gateway_message(msg: &GatewayMessage) -> bool {
    let text = gateway_text(&msg.text);
    let what = if msg.is_consent { "terms of use" } else { "message" };
    if !msg.display_mandatory && !msg.consent_mandatory {
        eprintln!("gateway: its {what}:\n{text}");
        return true;
    }
    if crate::launcher::present() {
        let consent = msg.is_consent;
        if !msg.consent_mandatory {
            crate::launcher::notify(&promptproto::ToLauncher::Gateway { id: 0, consent, text, ask: false });
            return true;
        }
        let answer = crate::launcher::ask(|id| promptproto::ToLauncher::Gateway { id, consent, text, ask: true });
        return matches!(answer, Some(promptproto::ToSession::Gateway { accepted: true, .. }));
    }
    tell(&format!("\nThe RD Gateway's {what}:\n{text}"));
    !msg.consent_mandatory || yes("I understand and agree to the terms of this policy. Connect? [y/N]: ")
}

/// The RD Gateway's messages this session already answered. FreeRDP opens a new tunnel
/// for each auto-reconnect attempt and the gateway sends its messages with every one.
#[derive(Default)]
pub struct GatewaySeen {
    /// Terms agreed to and messages shown: kind, whether consent was needed, and text.
    answered: HashSet<(bool, bool, String)>,
}

impl GatewaySeen {
    /// `show` the message (see [`gateway_message`]), unless this session already agreed
    /// to the same terms or showed the same message: then yes without asking again.
    pub fn answer(&mut self, msg: &GatewayMessage, show: impl FnOnce(&GatewayMessage) -> bool) -> bool {
        let key = (msg.is_consent, msg.consent_mandatory, msg.text.clone());
        if self.answered.contains(&key) {
            if msg.consent_mandatory {
                eprintln!("gateway: the same terms of use as before; agreed to earlier in this session");
            }
            return true;
        }
        let ok = show(msg);
        if ok {
            self.answered.insert(key);
        }
        ok
    }
}

/// Most bytes a gateway message's text takes on the launcher's line once escaped, well
/// under [`promptproto::MAX_LINE`] (the gateway may send 64 KiB of UTF-16).
const MAX_GATEWAY_TEXT: usize = 48 * 1024;

/// A gateway message's text, safe to show: Windows line ends become newlines, and other
/// control characters are defused (see [`clean`]). Cut short past [`MAX_GATEWAY_TEXT`].
fn gateway_text(text: &str) -> String {
    let mut s = clean(text.replace("\r\n", "\n").trim(), true);
    let mut size = 0;
    // A newline or backslash is escaped as two bytes.
    let cut = s.char_indices().find(|&(_, c)| {
        size += c.len_utf8() + usize::from(matches!(c, '\n' | '\\'));
        size > MAX_GATEWAY_TEXT
    });
    if let Some((at, _)) = cut {
        s.truncate(at);
        s.push_str("\n[...]");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::{clean, gateway_message, gateway_text, read_credentials, GatewaySeen};
    use crate::launcher::tests::{detach, fake_launcher, LOCK};
    use freerdp::GatewayMessage;
    use promptproto::{ToLauncher, ToSession};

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
    fn gateway_text_keeps_lines_and_defuses_escapes() {
        assert_eq!(gateway_text("Terms\r\n\r\n1. Be nice\x1b[2J\r\n"), "Terms\n\n1. Be nice?[2J");
    }

    #[test]
    fn long_gateway_text_fits_on_a_line() {
        for unit in ["\u{6761}", "\u{1F600}", "a\\\r\n", "xx"] {
            let text = gateway_text(&unit.repeat(32 * 1024));
            assert!(text.ends_with("\n[...]"), "{unit:?}");
            let m = ToLauncher::Gateway { id: 1, consent: true, text: text.clone(), ask: true };
            let line = m.encode();
            assert!(line.len() < promptproto::MAX_LINE, "{unit:?}: {}", line.len());
            assert_eq!(ToLauncher::decode(&line), Some(m), "{unit:?}");
        }
        let short = "\u{6761}".repeat(1000);
        assert_eq!(gateway_text(&short), short);
    }

    #[test]
    fn gateway_consent_takes_the_launchers_answer() {
        let _g = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let consent = GatewayMessage { is_consent: true, text: "Terms\r\nAgree?".into(), display_mandatory: true, consent_mandatory: true };
        let notice = GatewayMessage { is_consent: false, text: "Maintenance at 6".into(), display_mandatory: true, consent_mandatory: false };
        for accepted in [true, false] {
            let t = fake_launcher(move |m| match m {
                ToLauncher::Gateway { id, ask: true, .. } => Some(ToSession::Gateway { id: *id, accepted }),
                _ => None,
            });
            assert_eq!(gateway_message(&consent), accepted);
            // Shown without waiting for an answer.
            assert!(gateway_message(&notice));
            detach();
            let got = t.join().unwrap();
            assert!(matches!(&got[0], ToLauncher::Gateway { consent: true, ask: true, text, .. } if text == "Terms\nAgree?"));
            assert!(matches!(&got[1], ToLauncher::Gateway { consent: false, ask: false, .. }));
        }
    }

    #[test]
    fn gateway_messages_are_answered_once_per_session() {
        let terms = GatewayMessage { is_consent: true, text: "Terms".into(), display_mandatory: true, consent_mandatory: true };
        let notice = GatewayMessage { is_consent: false, text: "Maintenance at 6".into(), display_mandatory: true, consent_mandatory: false };
        let mut seen = GatewaySeen::default();
        let mut asked = Vec::new();
        let mut answer = |seen: &mut GatewaySeen, m: &GatewayMessage, yes: bool| seen.answer(m, |m| {
            asked.push(m.text.clone());
            yes
        });
        // Declined terms are asked again; agreed ones aren't.
        assert!(!answer(&mut seen, &terms, false));
        assert!(answer(&mut seen, &terms, true));
        assert!(answer(&mut seen, &terms, false));
        // Other terms are asked.
        let other = GatewayMessage { text: "New terms".into(), ..terms.clone() };
        assert!(!answer(&mut seen, &other, false));
        // A message is shown once.
        assert!(answer(&mut seen, &notice, true));
        assert!(answer(&mut seen, &notice, true));
        // The same text needing consent isn't covered by having been shown.
        let must = GatewayMessage { consent_mandatory: true, ..notice.clone() };
        assert!(!answer(&mut seen, &must, false));
        assert_eq!(asked, ["Terms", "Terms", "New terms", "Maintenance at 6", "Maintenance at 6"]);
    }

    #[test]
    fn gateway_consent_fails_closed_when_the_launcher_goes_away() {
        let _g = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        crate::launcher::attach(ours);
        drop(theirs);
        let consent = GatewayMessage { is_consent: true, text: "Terms".into(), display_mandatory: true, consent_mandatory: true };
        assert!(!gateway_message(&consent));
        detach();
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

    #[test]
    fn clean_defuses_escapes_and_bidi() {
        assert_eq!(clean("CN=\x1b[2J\x1b[Hok", false), "CN=?[2J?[Hok");
        assert_eq!(clean("a\u{202E}b\tc", false), "a?b?c");
        assert_eq!(clean("l1\nl2\r", true), "l1\nl2?");
        assert_eq!(clean("l1\nl2", false), "l1?l2");
        assert_eq!(clean("héllo 日本", false), "héllo 日本");
        // Titles are cut on a character, under the compositor's message size.
        let long = "é".repeat(super::MAX_TITLE);
        let t = super::title(&long);
        assert!(t.len() <= super::MAX_TITLE && t.len() >= super::MAX_TITLE - 1);
        assert_eq!(super::title("a\nb"), "a?b");
    }
}
