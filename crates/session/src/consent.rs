//! Asking before an `.rdp` file connects: in the launcher's dialog when it started the
//! session, else on the terminal. A file from an email or a download decides where the session goes and what it
//! can reach, so, as mstsc does, the user sees what it asks for and agrees first. Its
//! redirections are off unless the user allows them (here, or with `--allow`); files made
//! by the user themselves skip all this with `--trust-file`.

use rdpfile::catalog::Protocol;
use rdpfile::sign::Signature;
use rdpfile::trust::{Assessment, Redirection};
use rdpfile::RdpFile;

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

/// What says which program a file starts on the remote computer, and what it is given:
/// the keys, and how the summary names them.
const STARTS: [(&str, &str); 6] = [
    ("remoteapplicationprogram", "Program"),
    ("remoteapplicationcmdline", "Arguments"),
    ("remoteapplicationfile", "File to open"),
    ("remoteapplicationguid", "Program ID"),
    ("alternate shell", "Starts instead of the desktop"),
    ("shell working directory", "Start in"),
];
/// And how the server reads the arguments and the folder.
const EXPANDS: [&str; 2] = ["remoteapplicationexpandcmdline", "remoteapplicationexpandworkingdir"];

/// Whether `file` starts a program instead of the desktop. (Only RDP has that.)
fn starts_a_program(file: &RdpFile) -> bool {
    Protocol::of_file(file) == Protocol::Rdp && (file.get_int("remoteapplicationmode").unwrap_or(0) != 0 || file.get_str("alternate shell").is_some_and(|s| !s.trim().is_empty()))
}

/// The program `file` starts, with all it is given, as a remembered answer is kept for
/// ([`crate::remembered::Place`]): two that differ in anything are two texts. Empty for
/// the desktop.
pub fn starts(file: &RdpFile) -> String {
    if !starts_a_program(file) {
        return String::new();
    }
    let texts = STARTS.iter().filter_map(|(key, _)| Some((*key, file.get_str(key).filter(|v| !v.is_empty())?.to_string())));
    let numbers = ["remoteapplicationmode"].iter().chain(&EXPANDS).filter_map(|key| Some((*key, file.get_int(key)?.to_string())));
    texts.chain(numbers).map(|(key, value)| format!("{key}={}", value.replace('\\', "\\\\").replace(';', "\\;"))).collect::<Vec<_>>().join(";")
}

/// The longest value of a file's the summary shows, and the longest list of what a
/// redirection shares, in characters. A file can hold a megabyte: the lines that say who
/// made it and what it asks for must not be lost behind one value.
const LONGEST: usize = 300;
const LONGEST_LIST: usize = 1000;

/// `s`, cut (and marked so) when it is too long to show. Sets `cut` then.
fn shorten(s: &str, cut: &mut bool) -> String {
    match s.char_indices().nth(LONGEST) {
        Some((end, _)) => {
            *cut = true;
            format!("{} [... {} more characters]", &s[..end], s[end..].chars().count())
        }
        None => s.to_string(),
    }
}

/// What `file` would do, in words, one line for each thing, its values cut to a length
/// that can be shown; and whether any was: the user then hasn't seen all of it, and no
/// answer is kept.
pub fn summary(a: &Assessment, file: &RdpFile) -> (String, bool) {
    let (a, mut cut) = shown(a);
    let mut text = a.to_string();
    if starts_a_program(file) {
        for (key, label) in STARTS {
            if let Some(value) = file.get_str(key).filter(|v| !v.is_empty()) {
                text += &format!("\n{label}: {}", clean(&shorten(value, &mut cut), false));
            }
        }
    }
    (clean(&text, true), cut)
}

/// `a` with its values cut to a length that can be shown, and whether any was.
fn shown(a: &Assessment) -> (Assessment, bool) {
    let (mut a, mut cut) = (a.clone(), false);
    for address in [&mut a.target, &mut a.full_address].into_iter().flatten() {
        address.host = shorten(&address.host, &mut cut);
    }
    for value in [&mut a.gateway, &mut a.kdc_proxy, &mut a.remote_app, &mut a.machine, &mut a.proxy, &mut a.tunnel, &mut a.subject].into_iter().flatten() {
        *value = shorten(value, &mut cut);
    }
    match &mut a.signature {
        Signature::Valid { signer: text, .. } | Signature::Invalid(text) => *text = shorten(text, &mut cut),
        Signature::Unsigned | Signature::Unverified => {}
    }
    // ("*" is everything, whatever else is named.)
    for (_, items) in a.scopes.iter_mut().filter(|(_, items)| !items.iter().any(|i| i == "*")) {
        let (all, mut room) = (items.len(), LONGEST_LIST);
        let mut some = Vec::new();
        for item in items.iter() {
            let item = shorten(item, &mut cut);
            let Some(left) = room.checked_sub(item.chars().count()) else { break };
            room = left;
            some.push(item);
        }
        if some.len() < all {
            cut = true;
            some.push(format!("and {} more", all - some.len()));
        }
        *items = some;
    }
    (a, cut)
}

/// The computer `a` names, for a question's text.
fn computer(a: &Assessment) -> Option<String> {
    shown(a).0.target.map(|t| clean(&t.ticket().unwrap_or(t.host), false))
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
/// offers "don't ask again for this computer", where all of what the file does fits in
/// the question. `file`: what `a` was made of.
pub fn ask(a: &Assessment, file: &RdpFile, preset: Option<&[Redirection]>, can_remember: bool) -> Consent {
    let (summary, cut) = summary(a, file);
    let can_remember = can_remember && !cut;
    if crate::launcher::present() {
        return from_launcher(a, summary, preset, can_remember);
    }
    tell(&format!("\n{}\n{summary}", heading(a)));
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
    let host = computer(a).unwrap_or_else(|| "the remote computer".into());
    match line(&format!("Connect to {host}? [y/N]: "), true).map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("y" | "yes") => {
            let remember = can_remember && yes(&format!("Don't ask again for connections to {host} that ask for no more than this? [y/N]: "));
            Consent::Connect { allowed, remember }
        }
        _ => Consent::Refuse,
    }
}

/// Ask the launcher (see [`ask`]). What it allows is kept to what the file asks for.
fn from_launcher(a: &Assessment, summary: String, preset: Option<&[Redirection]>, can_remember: bool) -> Consent {
    let requested = &a.redirections;
    let names = |v: &mut dyn Iterator<Item = &Redirection>| v.map(|r| r.name().to_string()).collect::<Vec<_>>();
    let req_names = names(&mut requested.iter());
    let preset_names = names(&mut requested.iter().filter(|r| preset.is_some_and(|p| p.contains(r))));
    let host = computer(a).unwrap_or_default();
    let answer = crate::launcher::ask(|id| promptproto::ToLauncher::Consent {
        id,
        heading: heading(a).to_string(),
        summary,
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
    fn the_summary_names_the_program_and_all_it_is_given() {
        let said = |text: &str| {
            let f = RdpFile::parse_str(text);
            summary(&rdpfile::trust::assess(&f), &f).0
        };
        let app = said("full address:s:h\nremoteapplicationmode:i:1\nremoteapplicationname:s:Word\nremoteapplicationprogram:s:powershell.exe\nremoteapplicationcmdline:s:-enc AAAA\n");
        assert!(app.contains("RemoteApp: Word\n") && app.ends_with("\nProgram: powershell.exe\nArguments: -enc AAAA"), "{app}");
        let shell = said("full address:s:h\nalternate shell:s:cmd.exe\nshell working directory:s:C:\\x\n");
        assert!(shell.ends_with("\nStarts instead of the desktop: cmd.exe\nStart in: C:\\x"), "{shell}");
        // Nothing started, nothing said: not RDP's keys in a VNC file, nor a program
        // without the switch that starts it.
        for text in ["full address:s:h\n", "full address:s:vnc://h\nalternate shell:s:x\n", "full address:s:h\nremoteapplicationprogram:s:x\n"] {
            assert!(!said(text).contains("Program") && !said(text).contains("Starts"), "{text}");
            assert_eq!(starts(&RdpFile::parse_str(text)), "");
        }
    }

    #[test]
    fn what_is_started_reads_one_way_only() {
        let app = |program: &str, args: &str| starts(&RdpFile::parse_str(&format!("full address:s:h\nremoteapplicationmode:i:1\nremoteapplicationprogram:s:{program}\nremoteapplicationcmdline:s:{args}\n")));
        assert_eq!(app("a", "b"), "remoteapplicationprogram=a;remoteapplicationcmdline=b;remoteapplicationmode=1");
        assert_ne!(app("a;remoteapplicationcmdline=b", ""), app("a", "b"));
        assert_ne!(app("a\\;remoteapplicationcmdline=b", ""), app("a\\", "b"));
    }

    #[test]
    fn a_long_value_hides_nothing_and_isnt_remembered() {
        let _g = crate::launcher::tests::alone();
        let launcher = crate::launcher::tests::fake_launcher(|m| match m {
            promptproto::ToLauncher::Consent { id, .. } => Some(promptproto::ToSession::Consent { id: *id, allowed: Some(vec![]), remember: true }),
            _ => None,
        });
        let long = "é\\".repeat(30_000);
        let usb: Vec<String> = (0..500).map(|i| format!("0x{i:04x}:0x0001")).collect();
        let texts = [
            format!("full address:s:h\nremoteapplicationmode:i:1\nremoteapplicationname:s:{long}\nremoteapplicationprogram:s:{long}\nremoteapplicationcmdline:s:{long}\ngatewayhostname:s:{long}\nkdcproxyname:s:{long}\nusbdevicestoredirect:s:{}\n", usb.join(";")),
            "full address:s:h\n".to_string(),
        ];
        let answers: Vec<Consent> = texts.iter().map(|t| RdpFile::parse_str(t)).map(|f| ask(&rdpfile::trust::assess(&f), &f, None, true)).collect();
        crate::launcher::tests::detach();
        let asked = launcher.join().unwrap();
        let promptproto::ToLauncher::Consent { summary, remember, .. } = &asked[0] else { panic!("{:?}", asked[0]) };
        for line in ["\nPublisher: unknown\n", "\nRequests access to: ", "0x0000:0x0001", " more", "\nProgram: ", "\nArguments: "] {
            assert!(summary.contains(line), "{line}");
        }
        assert!(!remember && summary.len() < promptproto::MAX_LINE / 2, "{}", summary.len());
        // "Don't ask again" wasn't offered, so it isn't taken either.
        assert_eq!(answers[0], Consent::Connect { allowed: vec![], remember: false });
        assert_eq!(answers[1], Consent::Connect { allowed: vec![], remember: true });
    }

    #[test]
    fn headings_follow_the_signature() {
        let mut a = rdpfile::trust::assess(&rdpfile::RdpFile::parse_str("full address:s:h\n"));
        assert!(heading(&a).starts_with("The publisher of this connection file can't be identified"));
        a.signature = Signature::Invalid("x".into());
        assert!(heading(&a).contains("changed after signing"));
    }
}
