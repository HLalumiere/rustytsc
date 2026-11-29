//! Terminal prompts for credentials and certificates. They stand in until the launcher's
//! GTK dialogs exist. Without a controlling terminal every prompt answers "cancel".

use std::io::{BufRead, Write};

use freerdp::{AuthReason, AuthRequest, CertificateDecision, CertificateInfo, Credentials};
use zeroize::Zeroize;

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

/// Ask for credentials, pre-filled from the request. `DOMAIN\user` splits into domain
/// and user; `user@realm` is passed whole. `None` if the user gives no password.
pub fn credentials(req: &AuthRequest) -> Option<Credentials> {
    let what = match req.reason {
        AuthReason::Gateway => "gateway",
        AuthReason::SmartcardPin => "smart card",
        AuthReason::FidoPin => "security key",
        _ => "remote computer",
    };
    if req.has_password {
        eprintln!("The credentials were not accepted. Try again.");
    }
    let current = match (&req.domain, &req.username) {
        (Some(d), Some(u)) if !d.is_empty() => Some(format!("{d}\\{u}")),
        (_, u) => u.clone(),
    };
    let pin = matches!(req.reason, AuthReason::SmartcardPin | AuthReason::FidoPin);
    let user = if pin {
        current
    } else {
        let label = match &current {
            Some(c) => format!("Username for the {what} [{c}]: "),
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

/// Show a certificate and ask whether to trust it. "Always" is offered only when
/// `allow_store` (not in `/public` mode). Anything but a clear yes rejects.
pub fn certificate(cert: &CertificateInfo, allow_store: bool) -> CertificateDecision {
    let target = if cert.gateway { "RD Gateway" } else { "remote computer" };
    eprintln!("\nThe identity of the {target} {}:{} cannot be verified.", cert.host, cert.port);
    if cert.changed {
        eprintln!("WARNING: its certificate CHANGED since the last connection.");
        if let Some(old) = &cert.old_fingerprint {
            eprintln!("  previous sha256: {old}");
        }
    }
    if cert.mismatch {
        eprintln!("The certificate name does not match the computer name.");
    }
    eprintln!("  subject: {}\n  issuer:  {}", cert.subject, cert.issuer);
    if !cert.fingerprint_is_pem {
        eprintln!("  sha256:  {}", cert.fingerprint);
    }
    let q = if allow_store { "Connect anyway? [y]es once, [a]lways, [N]o: " } else { "Connect anyway? [y]es, [N]o: " };
    match line(q, true).map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("y" | "yes") => CertificateDecision::AcceptThisSession,
        Some("a" | "always") if allow_store => CertificateDecision::AcceptPermanently,
        _ => CertificateDecision::Reject,
    }
}
