//! Asking before an `.rdp` file connects: in the launcher's dialog when it started the
//! session, else on the terminal. A file from an email or a download decides where the session goes and what it
//! can reach, so, as mstsc does, the user sees what it asks for and agrees first. Its
//! redirections are off unless the user allows them (here, or with `--allow`); files made
//! by the user themselves skip all this with `--trust-file`.

use rdpfile::sign::Signature;
use rdpfile::trust::{Assessment, Redirection};

use crate::prompt::{clean, line, tell, yes};

/// What the user decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Consent {
    /// Connect, with these redirections (a subset of what the file asks for).
    /// `remember`: don't ask again for this computer (see `crate::remembered`).
    Connect { allowed: Vec<Redirection>, remember: bool },
    /// Don't connect (a no, an empty answer, or no terminal to ask on).
    Refuse,
}

/// The sentence above the summary, by what the signature says.
fn heading(a: &Assessment) -> &'static str {
    match &a.signature {
        Signature::Valid { trusted: true, .. } => "This connection file is signed by a publisher this machine trusts. A signature says who made the file, not that its remote computer is safe: check that you expected to connect there.",
        Signature::Invalid(_) => "This connection file's signature doesn't hold: it was changed after signing. Don't connect unless you made the change.",
        _ => "The publisher of this connection file can't be identified. A file from an email or a download can send your session, and what you let it reach, to someone else's computer.",
    }
}

/// Ask, in the launcher's dialog when it started us, else on the terminal. `preset` is
/// `--allow` from the command line, which answers the question about redirections (the
/// dialog shows them ticked); the user still confirms the connection. `can_remember`
/// offers "don't ask again for this computer".
pub fn ask(a: &Assessment, preset: Option<&[Redirection]>, can_remember: bool) -> Consent {
    if crate::launcher::present() {
        return from_launcher(a, preset, can_remember);
    }
    tell(&format!("\n{}\n{}", heading(a), clean(&a.to_string(), true)));
    let requested = &a.redirections;
    let allowed: Vec<Redirection> = match preset {
        Some(p) => requested.iter().copied().filter(|r| p.contains(r)).collect(),
        None if requested.is_empty() => Vec::new(),
        None => {
            tell("\nThese stay off unless you allow them:");
            for (i, r) in requested.iter().enumerate() {
                tell(&format!("  {}. {}", i + 1, r.label()));
            }
            loop {
                let Some(answer) = line("Allow which? Numbers separated by commas, \"all\", or Enter for none: ", true) else {
                    break Vec::new();
                };
                match parse_choice(&answer, requested) {
                    Ok(v) => break v,
                    Err(e) => tell(&e),
                }
            }
        }
    };
    let names: Vec<&str> = allowed.iter().map(|r| r.label()).collect();
    tell(&format!("Allowed: {}", if names.is_empty() { "nothing".into() } else { names.join(", ") }));
    let host = a.target.as_ref().map_or_else(|| "the remote computer".into(), |t| clean(&t.host, false));
    match line(&format!("Connect to {host}? [y/N]: "), true).map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("y" | "yes") => {
            let remember = can_remember && yes(&format!("Don't ask again for connections to {host} that ask for no more than this? [y/N]: "));
            Consent::Connect { allowed, remember }
        }
        _ => Consent::Refuse,
    }
}

/// Ask the launcher (see [`ask`]). What it allows is kept to what the file asks for.
fn from_launcher(a: &Assessment, preset: Option<&[Redirection]>, can_remember: bool) -> Consent {
    let requested = &a.redirections;
    let names = |v: &mut dyn Iterator<Item = &Redirection>| v.map(|r| r.name().to_string()).collect::<Vec<_>>();
    let req_names = names(&mut requested.iter());
    let preset_names = names(&mut requested.iter().filter(|r| preset.is_some_and(|p| p.contains(r))));
    let host = a.target.as_ref().map(|t| clean(&t.host, false)).unwrap_or_default();
    let answer = crate::launcher::ask(|id| promptproto::ToLauncher::Consent {
        id,
        heading: heading(a).to_string(),
        summary: clean(&a.to_string(), true),
        host,
        requested: req_names,
        preset: preset_names,
        remember: can_remember,
    });
    match answer {
        Some(promptproto::ToSession::Consent { allowed: Some(v), remember, .. }) => Consent::Connect {
            allowed: requested.iter().copied().filter(|r| v.iter().any(|n| n == r.name())).collect(),
            remember: remember && can_remember,
        },
        _ => Consent::Refuse,
    }
}

/// The redirections an answer picks from `requested`: 1-based numbers separated by commas
/// or spaces, or "all". An empty answer picks none.
pub fn parse_choice(answer: &str, requested: &[Redirection]) -> Result<Vec<Redirection>, String> {
    let answer = answer.trim();
    if answer.eq_ignore_ascii_case("all") {
        return Ok(requested.to_vec());
    }
    let mut out = Vec::new();
    for part in answer.split([',', ' ']).filter(|p| !p.is_empty()) {
        let n: usize = part.parse().map_err(|_| format!("\"{}\" isn't a number from the list.", clean(part, false)))?;
        let r = n.checked_sub(1).and_then(|i| requested.get(i)).ok_or_else(|| format!("{n} isn't in the list (1 to {}).", requested.len()))?;
        if !out.contains(r) {
            out.push(*r);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Redirection as R;

    #[test]
    fn choices() {
        let req = [R::Clipboard, R::Drives, R::Printers];
        assert_eq!(parse_choice("", &req), Ok(vec![]));
        assert_eq!(parse_choice("all", &req), Ok(req.to_vec()));
        assert_eq!(parse_choice(" 3, 1 1", &req), Ok(vec![R::Printers, R::Clipboard]));
        assert!(parse_choice("4", &req).is_err());
        assert!(parse_choice("0", &req).is_err());
        assert!(parse_choice("drives", &req).is_err());
    }

    #[test]
    fn headings_follow_the_signature() {
        let mut a = rdpfile::trust::assess(&rdpfile::RdpFile::parse_str("full address:s:h\n"));
        assert!(heading(&a).starts_with("The publisher of this connection file can't be identified"));
        a.signature = Signature::Invalid("x".into());
        assert!(heading(&a).contains("changed after signing"));
    }
}
