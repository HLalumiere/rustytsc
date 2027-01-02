//! Several RemoteApp programs in one session (docs/archive/REMOTEAPP-SHARING-PLAN.md): the question
//! a session puts to the app before it connects, whether one that is open can start its
//! program, over the same connection to the same account.
//!
//! What must be the same is every setting that isn't the program's own: a program must get no
//! redirection its file wasn't allowed, and lose none it needs. The app compares digests, so
//! no value leaves this process.

use std::collections::BTreeMap;

use promptproto::{Join, JoinAnswer, ToLauncher, ToSession, JOIN_NAME, JOIN_SETTINGS};
use rdpfile::catalog::{self, Protocol};
use rdpfile::RemoteAppConfig;
use rdpfile::RdpFile;

use crate::tunnel::Jump;
use crate::{cli, launcher, prompt};

/// Between a setting's value in the file and a switch's for it, and the like: in neither.
const SEP: char = '\u{1f}';

/// The program's arguments as the server gets them: the file to open goes after them, as
/// FreeRDP has it for a session's first program.
pub fn arguments(app: &RemoteAppConfig) -> String {
    match (&app.cmdline, &app.file) {
        (Some(c), Some(f)) => format!("{c} {f}"),
        (a, b) => a.as_ref().or(b.as_ref()).cloned().unwrap_or_default(),
    }
}

/// The question for `app`, to be started as `file` (as it is applied, the switches for the
/// computer and gateway in it) and `opts` say. `None`: nothing to ask with, no computer or no
/// program.
fn question(protocol: Protocol, opts: &cli::Options, file: &RdpFile, app: &RemoteAppConfig) -> Option<Join> {
    let at = protocol.target(file).filter(|a| !a.host.is_empty())?;
    if app.program.is_empty() {
        return None;
    }
    Some(Join {
        program: app.program.clone(),
        arguments: arguments(app),
        name: prompt::clean(app.name.as_deref().unwrap_or(&app.program), false),
        computer: computer(file, &at.host, at.port),
        account: account(opts, file),
        settings: settings(opts, file),
        alone: file.get_bool("disableconnectionsharing").unwrap_or(false),
    })
}

/// The question for a desktop: only where, and as whom.
fn desktop(opts: &cli::Options, file: &RdpFile) -> Option<Join> {
    let at = Protocol::Rdp.target(file).filter(|a| !a.host.is_empty())?;
    Some(Join { computer: computer(file, &at.host, at.port), account: account(opts, file), ..Join::default() })
}

/// The computer, as it is compared: behind an SSH tunnel the same name may be another's.
fn computer(file: &RdpFile, host: &str, port: u16) -> String {
    let host = Jump::of(file).ok().flatten().map_or_else(|| host.to_string(), |j| j.kept(host));
    prompt::clean(&format!("{}:{port}", host.to_lowercase()), false)
}

/// The account asked for, as it is compared.
fn account(opts: &cli::Options, file: &RdpFile) -> String {
    let given = |switch: &Option<String>, key: &str| switch.as_deref().or_else(|| file.get_str(key)).unwrap_or_default().trim().to_string();
    let user = given(&opts.user, "username");
    let domain = given(&opts.domain, "domain");
    promptproto::account_key(&user, &domain)
}

/// What has to be the same, by name, as digests.
fn settings(opts: &cli::Options, file: &RdpFile) -> Vec<(String, String)> {
    let mut all: BTreeMap<String, String> = BTreeMap::new();
    let mut add = |key: &str, value: &str| {
        let v = all.entry(key.to_ascii_lowercase()).or_default();
        v.push(SEP);
        v.push_str(value);
    };
    // The computer and the account are compared by themselves.
    const APART: &[&str] = &["full address", "alternate full address", "server port", "username", "domain", "disableconnectionsharing"];
    let program = file.get_str("remoteapplicationprogram").unwrap_or_default();
    // A key given more than once counts whole: the last one applies, and that may be the
    // default, as where a redirection the file wasn't allowed is turned off after it.
    let all_default = |key: &str| file.entries().filter(|e| e.key.eq_ignore_ascii_case(key)).all(catalog::is_default);
    for e in file.entries() {
        let key = e.key.to_ascii_lowercase();
        // Files made on a server name the program there too.
        let names_program = key == "alternate shell" && e.str_value().eq_ignore_ascii_case(program);
        if APART.contains(&key.as_str()) || names_program || catalog::may_differ_in_a_session(&key) || all_default(&key) {
            continue;
        }
        add(&key, &e.raw_value);
    }
    for (name, value) in switches(opts) {
        // By the setting's name, where it stands for one.
        let key = catalog::SETTINGS.iter().find(|s| s.option == Some(name) || s.switch == Some(name)).map_or(name, |s| s.key);
        add(key, &value);
    }
    let mut out: Vec<(String, String)> = Vec::new();
    let mut rest = String::new();
    for (key, value) in all {
        if out.len() + 1 < JOIN_SETTINGS {
            let digest = rdpfile::sign::digest(&format!("{key}{SEP}{value}"));
            // (The name is only shown: the digest has the key as it is.)
            out.push((prompt::clean(&key, false).chars().take(JOIN_NAME).collect(), digest));
        } else {
            rest += &format!("{key}{SEP}{value}{SEP}");
        }
    }
    if !rest.is_empty() {
        out.push(("other settings".into(), rdpfile::sign::digest(&rest)));
    }
    out
}

/// The switches given that shape the connection or how it is shown, by their name.
fn switches(o: &cli::Options) -> Vec<(&'static str, String)> {
    // Taken apart by name: a new option doesn't build until it is on one side or the other.
    let cli::Options {
        // The computer, the gateway and the account: in the file by now, or compared apart.
        server: _, gateway: _, user: _, domain: _,
        // In the settings as they are applied already.
        set: _, allow: _, app: _, app_args: _,
        // The file itself, and how far it is trusted: what it may do is in the settings.
        file: _, trust_file: _, connect_untrusted: _, title: _, title_untrusted: _,
        // Only print something and end.
        list: _, help: _, check: _, forget: _, version: _, capabilities: _, list_devices: _, arrange: _,
        // Logging, the app's own, and the test runner's.
        debug: _, log_level: _, log_filter: _, log_file: _, host_tab: _, credentials_fd: _, prompt_fd: _, host_fd: _, test_fd: _, logoff_after: _,
        from_elsewhere, admin, fullscreen, width, height, public, span, multimon, prompt, restricted_admin, remote_guard, location, cert_fingerprints,
        tcp_only, audio_latency, audio_delay, audio_backend, renderer, enlarge_filter, sharpen, decoder, copy_video, plain_windows, stats, test_drop, test_decoder_fail,
    } = o;
    let mut out = Vec::new();
    let on = [
        ("--from-elsewhere", from_elsewhere), ("/admin", admin), ("/f", fullscreen), ("/public", public), ("/span", span), ("/multimon", multimon), ("/prompt", prompt),
        ("/restrictedAdmin", restricted_admin), ("/remoteGuard", remote_guard), ("--tcp-only", tcp_only), ("--copy-video", copy_video), ("--stats", stats), ("--plain-windows", plain_windows),
        ("--test-decoder-fail", test_decoder_fail),
    ];
    out.extend(on.into_iter().filter(|(_, v)| **v).map(|(k, _)| (k, "1".to_string())));
    let numbers = [("/w", width), ("/h", height), ("--audio-latency", audio_latency), ("--audio-delay", audio_delay), ("--sharpen", sharpen)];
    out.extend(numbers.into_iter().filter_map(|(k, v)| Some((k, v.as_ref()?.to_string()))));
    if let Some(l) = location {
        out.push(("--location", format!("{l:?}")));
    }
    if !cert_fingerprints.is_empty() {
        let mut f = cert_fingerprints.clone();
        f.sort();
        out.push(("--cert-fingerprint", f.join(",")));
    }
    let d = cli::Options::default();
    out.extend((*audio_backend != d.audio_backend).then(|| ("--audio-backend", format!("{audio_backend:?}"))));
    out.extend((*renderer != d.renderer).then(|| ("--renderer", format!("{renderer:?}"))));
    out.extend((*enlarge_filter != d.enlarge_filter).then(|| ("--enlarge-filter", format!("{enlarge_filter:?}"))));
    out.extend(decoder.map(|v| ("--decoder", format!("{v:?}"))));
    out.extend(test_drop.as_ref().map(|v| ("--test-drop", v.clone())));
    out
}

/// What the app says to a program about to be started: whether to connect for it.
pub enum Next {
    Connect,
    /// It runs in a session that was open, or the user wants no second connection.
    Done,
    /// It didn't start there: why.
    Failed(String),
}

/// Ask the app that started us; connect, without one.
pub fn ask(protocol: Protocol, opts: &cli::Options, file: &RdpFile, app: &RemoteAppConfig) -> Next {
    if !launcher::present() {
        return Next::Connect;
    }
    let Some(join) = question(protocol, opts, file, app) else { return Next::Connect };
    // No server takes arguments this long, and the line that asks doesn't either.
    if freerdp::check_program(&join.program, &join.arguments).is_err() {
        return Next::Connect;
    }
    put(join)
}

/// The same for a desktop: a RemoteApp session to that computer that only waits for another
/// program ends first. Windows, with one session for each user, would ask in it, seconds later,
/// whether to let the desktop in, and sign both out if it logs off before.
pub fn ask_desktop(opts: &cli::Options, file: &RdpFile) -> Next {
    match desktop(opts, file) {
        Some(join) if launcher::present() => put(join),
        _ => Next::Connect,
    }
}

fn put(join: Join) -> Next {
    match launcher::ask(|id| ToLauncher::Join { id, join }) {
        Some(ToSession::Join { answer, .. }) => match answer {
            JoinAnswer::Connect => Next::Connect,
            JoinAnswer::Joined => {
                eprintln!("remoteapp: started in the session that is open");
                Next::Done
            }
            JoinAnswer::Cancelled => {
                launcher::status(promptproto::Status::Cancelled);
                eprintln!("remoteapp: not connecting: no second connection is wanted");
                Next::Done
            }
            JoinAnswer::Failed(why) => Next::Failed(prompt::clean(&why, false)),
        },
        // The app closed the question, or is gone.
        _ if launcher::unasked() => Next::Failed(launcher::COULDNT_ASK.into()),
        _ => Next::Done,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "full address:s:H.example\nusername:s:CORP\\Alice\nremoteapplicationmode:i:1\nremoteapplicationprogram:s:||word\n";

    fn asked(args: &[&str], text: &str) -> Join {
        let o = cli::parse(["f.rdp"].iter().chain(args).map(|a| a.to_string())).unwrap();
        let f = crate::with_switches(&o, &crate::applied_file(Some(&RdpFile::parse_str(text)), None, &o.set).unwrap());
        question(Protocol::Rdp, &o, &f, f.config().remote_app.as_ref().unwrap()).unwrap()
    }

    /// Whether two such starts can share a session.
    fn same(a: &Join, b: &Join) -> bool {
        (&a.computer, &a.account, &a.settings) == (&b.computer, &b.account, &b.settings)
    }

    #[test]
    fn programs_of_one_feed_share() {
        let word = asked(&[], FILE);
        assert_eq!((word.program.as_str(), word.name.as_str(), word.arguments.as_str()), ("||word", "||word", ""));
        assert_eq!((word.computer.as_str(), word.account.as_str(), word.alone), ("h.example:3389", "corp\\alice", false));
        let excel = FILE.replace("word", "excel")
            + "remoteapplicationname:s:Excel\nremoteapplicationcmdline:s:/n\nremoteapplicationfile:s:C:\\a b.xlsx\nalternate shell:s:||EXCEL\nsignature:s:AAAA\nsignscope:s:Full Address\nwinposstr:s:0,1,2,3,4,5\nrustytsc title:s:Books\nredirectclipboard:i:1\n";
        let excel = asked(&["--debug=rail", "--log-level=info"], &excel);
        assert!(same(&word, &excel), "{:?} {:?}", word.settings, excel.settings);
        assert_eq!((excel.name.as_str(), excel.arguments.as_str()), ("Excel", "/n C:\\a b.xlsx"));
        // By the command line, on the file's own connection: `rustytsc file.rdp --app=...`.
        let by_app = asked(&["--app=||excel", "--app-args=/n x", "--title=Excel"], FILE);
        assert!(same(&word, &by_app));
        assert_eq!((by_app.program.as_str(), by_app.arguments.as_str()), ("||excel", "/n x"));
        // The computer in other words, and the account.
        assert!(same(&word, &asked(&["/v:h.EXAMPLE:3389"], FILE)));
        assert!(same(&word, &asked(&["--user=alice", "--domain=corp"], FILE)));
    }

    #[test]
    fn what_shapes_the_connection_keeps_them_apart() {
        let word = asked(&[], FILE);
        for (args, line) in [
            (&["/v:other.example"][..], ""),
            (&["/v:h.example:3390"], ""),
            (&["--user=bob"], ""),
            (&["/g:gw.example"], ""),
            (&["/admin"], ""),
            (&["/public"], ""),
            (&["/prompt"], ""),
            (&["--tcp-only"], ""),
            (&["--location=1,2"], ""),
            (&["--cert-fingerprint=sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"], ""),
            (&["--sharpen=20"], ""),
            (&["--plain-windows"], ""),
            (&["--set=redirectprinters:i:0"], ""),
            (&[], "drivestoredirect:s:*\n"),
            (&[], "redirectclipboard:i:0\n"),
            (&[], "gatewayaccesstoken:s:abc\n"),
            (&[], "audiomode:i:2\n"),
            (&[], "alternate shell:s:cmd.exe\n"),
            (&[], "some future key:i:1\n"),
        ] {
            let other = asked(args, &format!("{FILE}{line}"));
            assert!(!same(&word, &other), "{args:?} {line}");
        }
        // The value counts, not only that there is one; and it isn't shown.
        let token = |v: &str| asked(&[], &format!("{FILE}gatewayaccesstoken:s:{v}\n"));
        assert!(same(&token("abc"), &token("abc")) && !same(&token("abc"), &token("abd")));
        assert!(!format!("{:?}", token("abc").settings).contains("abc"));
        assert!(asked(&[], &format!("{FILE}disableconnectionsharing:i:1\n")).alone);
    }

    /// What an untrusted file asks for twice and isn't allowed is off in it, by a second line:
    /// it must not pass for a session's that has it.
    #[test]
    fn a_key_given_twice_doesnt_hide_what_applies() {
        let open = asked(&[], &format!("{FILE}drivestoredirect:s:*\n"));
        let twice = RdpFile::parse_str(&format!("{FILE}drivestoredirect:s:*\ndrivestoredirect:s:*\n"));
        let denied = rdpfile::trust::restrict(&twice, &[rdpfile::trust::Redirection::Clipboard]);
        assert_eq!(denied.get_str("drivestoredirect"), Some(""));
        let of = |f: &RdpFile| settings(&cli::Options::default(), f).into_iter().find(|(k, _)| k == "drivestoredirect");
        assert!(of(&denied).is_some() && !open.settings.contains(&of(&denied).unwrap()));
        assert!(!same(&asked(&[], &format!("{FILE}redirectclipboard:i:0\nredirectclipboard:i:1\n")), &asked(&[], &format!("{FILE}redirectclipboard:i:0\n"))));
        assert!(same(&asked(&[], &format!("{FILE}redirectclipboard:i:1\nredirectclipboard:i:1\n")), &asked(&[], FILE)));
    }

    /// A desktop names the computer and the account as a program there does, and no program.
    #[test]
    fn a_desktop_asks_for_the_same_place() {
        let word = asked(&[], FILE);
        let o = cli::parse(["f.rdp".to_string()]).unwrap();
        let d = desktop(&o, &RdpFile::parse_str("full address:s:h.EXAMPLE\nusername:s:corp\\alice\n")).unwrap();
        assert_eq!((&d.computer, &d.account, d.program.as_str()), (&word.computer, &word.account, ""));
        assert!(desktop(&o, &RdpFile::parse_str("username:s:alice\n")).is_none());
    }

    #[test]
    fn what_is_shown_of_a_file_is_clean() {
        let j = asked(&[], &FILE.replace("H.example", "h\u{202e}x").replace("username", "od\u{202e}d:i:1\nusername"));
        assert_eq!(j.computer, "h?x:3389");
        assert!(j.settings.iter().any(|(k, _)| k == "od?d"), "{:?}", j.settings);
    }

    #[test]
    fn a_file_with_very_many_keys_is_compared_whole() {
        let many = |last: &str| asked(&[], &(FILE.to_string() + &(0..300).map(|i| format!("key {i:03} {}:i:{i}\n", "x".repeat(200))).collect::<String>() + last));
        let a = many("");
        assert_eq!(a.settings.len(), JOIN_SETTINGS);
        assert!(a.settings.iter().all(|(k, _)| k.chars().count() <= JOIN_NAME));
        assert!(same(&a, &many("")) && !same(&a, &many("zzz:i:1\n")));
    }

    #[test]
    fn asked_only_with_an_app_there() {
        let _g = launcher::tests::alone();
        let o = cli::parse(["f.rdp".to_string()]).unwrap();
        let f = RdpFile::parse_str(FILE);
        let ask = || super::ask(Protocol::Rdp, &o, &f, f.config().remote_app.as_ref().unwrap());
        assert!(matches!(ask(), Next::Connect));
        let answers = std::sync::Mutex::new(vec![JoinAnswer::Connect, JoinAnswer::Failed("no".into()), JoinAnswer::Joined, JoinAnswer::Cancelled]);
        let t = launcher::tests::fake_launcher(move |m| match m {
            ToLauncher::Join { id, .. } => Some(ToSession::Join { id: *id, answer: answers.lock().unwrap().pop()? }),
            _ => None,
        });
        assert!(matches!(ask(), Next::Done) && matches!(ask(), Next::Done));
        assert!(matches!(ask(), Next::Failed(w) if w == "no"));
        assert!(matches!(ask(), Next::Connect));
        launcher::tests::detach();
        let got = t.join().unwrap();
        // Declined is no failure, and the app hears of it as of a file declined.
        assert_eq!(got.iter().filter(|m| **m == ToLauncher::Status(promptproto::Status::Cancelled)).count(), 1);
    }
}
