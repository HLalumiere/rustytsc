//! Terminal prompts for credentials and certificates. They stand in until the launcher's
//! GTK dialogs exist. Without a controlling terminal every prompt answers "cancel".

use std::io::{BufRead, Read, Write};

use freerdp::{AuthReason, AuthRequest, CertificateDecision, CertificateInfo, Credentials};
use zeroize::Zeroize;

/// Make text from the server or an untrusted file safe to print on a terminal. Control
/// characters (which start escape sequences that could repaint a prompt) and Unicode
/// bidi controls (which reorder what is shown) become `?`. Newlines survive only with
/// `multiline`.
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
pub fn line(label: &str, echo: bool) -> Option<String> {
    let tty = std::fs::OpenOptions::new().read(true).write(true).open("/dev/tty").ok()?;
    let stty = |arg: &str| {
        if let Ok(t) = tty.try_clone() {
            let _ = std::process::Command::new("stty").arg(arg).stdin(t).status();
        }
    };
    let mut out = tty.try_clone().ok()?;
    write!(out, "{label}").ok()?;
    out.flush().ok()?;
    if !echo {
        stty("-echo");
    }
    let mut buf = String::new();
    let res = std::io::BufReader::new(tty.try_clone().ok()?).read_line(&mut buf);
    if !echo {
        stty("echo");
        let _ = writeln!(out);
    }
    let value = buf.trim_end_matches(['\r', '\n']).to_string();
    buf.zeroize(); // may be a password
    res.ok()?;
    (!value.is_empty()).then_some(value)
}

/// Show `text` on the terminal the prompts use, so it stays with its question even when
/// stderr goes to a log (the live test runner); stderr without a terminal.
fn tell(text: &str) {
    match std::fs::OpenOptions::new().write(true).open("/dev/tty") {
        Ok(mut t) => {
            let _ = writeln!(t, "{text}");
        }
        Err(_) => eprintln!("{text}"),
    }
}

/// Ask for credentials, pre-filled from the request. `DOMAIN\user` splits into domain
/// and user; `user@realm` is passed whole. `None` if the user gives no password.
pub fn credentials(req: &AuthRequest) -> Option<Credentials> {
    let pin = matches!(req.reason, AuthReason::SmartcardPin | AuthReason::FidoPin);
    if !pin {
        if let Some(c) = from_runner() {
            return Some(c);
        }
    }
    let what = match req.reason {
        AuthReason::Gateway => "gateway",
        AuthReason::SmartcardPin => "smart card",
        AuthReason::FidoPin => "security key",
        _ => "remote computer",
    };
    if req.has_password || req.retry {
        tell("The credentials were not accepted. Try again.");
    }
    let current = match (&req.domain, &req.username) {
        (Some(d), Some(u)) if !d.is_empty() => Some(format!("{d}\\{u}")),
        (_, u) => u.clone(),
    };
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

/// The live test runner's credentials (`tests/live/run.sh`): with
/// `RUSTYTSC_CREDENTIALS_FD=N`, the first sign-in reads `DOMAIN\user` and the password
/// (one line each) from descriptor N, a pipe the runner fills from a shell builtin, so
/// they appear in no command line, environment value or file. Used once; later requests
/// (a rejected password) prompt as usual.
fn from_runner() -> Option<Credentials> {
    use std::os::fd::FromRawFd;
    use std::sync::atomic::{AtomicBool, Ordering};
    static USED: AtomicBool = AtomicBool::new(false);
    let fd: i32 = std::env::var("RUSTYTSC_CREDENTIALS_FD").ok()?.parse().ok().filter(|&fd| fd > 2)?;
    if USED.swap(true, Ordering::SeqCst) {
        return None;
    }
    // Safety: the descriptor is ours to consume (the runner opened it for us); it is read
    // once and closed when the File drops.
    let file = unsafe { std::fs::File::from_raw_fd(fd) };
    read_credentials(std::io::BufReader::new(file).take(4096))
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
    let (domain, username) = match user.split_once('\\') {
        Some((d, u)) => (Some(d.to_string()), Some(u.to_string())),
        None => (None, Some(user)),
    };
    Some(Credentials { username, domain, password: Some(password) })
}

/// Show a certificate (its fields sanitized, see [`clean`]) and ask whether to trust it. "Always" is offered only when
/// `allow_store` (not in `/public` mode). Anything but a clear yes rejects.
pub fn certificate(cert: &CertificateInfo, allow_store: bool) -> CertificateDecision {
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

#[cfg(test)]
mod tests {
    use super::{clean, read_credentials};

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
    }
}
