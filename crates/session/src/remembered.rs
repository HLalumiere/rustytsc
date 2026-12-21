//! mstsc's "Don't ask me again for remote connections to this computer": the answer to
//! an untrusted file's consent prompt, kept per remote computer, gateway and KDC proxy,
//! so the next file for the same place that asks for no more than was asked then
//! connects without the question, with the same redirections allowed.
//!
//! Kept in `$XDG_CONFIG_HOME/rustytsc/consent` (else `~/.config/rustytsc/consent`), one
//! line per place: host, gateway, what was asked for, what was allowed, KDC proxy
//! (tab-separated; redirections by name, comma-separated; a line without the KDC proxy
//! has none). Not read or written with `/public`.

use std::path::PathBuf;

use rdpfile::trust::{Assessment, Redirection};

/// Where a file connects and signs in: its computer (lower case, with the port unless
/// 3389), its gateway (lower case, empty for none) and its KDC proxy (as written, empty
/// for none), which gets the Kerberos requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub host: String,
    pub gateway: String,
    pub kdc_proxy: String,
}

impl Place {
    /// The place a file goes to; `None` without a computer, or with names that can't be
    /// stored on one line (control characters: nothing is remembered for those).
    pub fn of(a: &Assessment) -> Option<Self> {
        let t = a.target.as_ref()?;
        let host = if t.port == rdpfile::DEFAULT_PORT { t.host.to_lowercase() } else { format!("{}:{}", t.host.to_lowercase(), t.port) };
        let gateway = a.gateway.as_deref().unwrap_or("").to_lowercase();
        let kdc_proxy = a.kdc_proxy.clone().unwrap_or_default();
        let ok = |s: &str| !s.is_empty() && !s.chars().any(char::is_control);
        let ok_or_empty = |s: &str| s.is_empty() || ok(s);
        (ok(&host) && ok_or_empty(&gateway) && ok_or_empty(&kdc_proxy)).then_some(Self { host, gateway, kdc_proxy })
    }
}

/// One remembered answer.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Answer {
    place: Place,
    requested: Vec<Redirection>,
    allowed: Vec<Redirection>,
}

fn names(v: &[Redirection]) -> String {
    v.iter().map(|r| r.name()).collect::<Vec<_>>().join(",")
}

fn parse_names(s: &str) -> Option<Vec<Redirection>> {
    s.split(',').filter(|n| !n.is_empty()).map(Redirection::from_name).collect()
}

fn parse(text: &str) -> Vec<Answer> {
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            let (host, gateway, requested, allowed, kdc_proxy) = match f[..] {
                [h, g, r, a] => (h, g, r, a, ""),
                [h, g, r, a, k] => (h, g, r, a, k),
                _ => return None,
            };
            Some(Answer {
                place: Place { host: host.to_string(), gateway: gateway.to_string(), kdc_proxy: kdc_proxy.to_string() },
                requested: parse_names(requested)?,
                allowed: parse_names(allowed)?,
            })
        })
        .collect()
}

fn format(answers: &[Answer]) -> String {
    answers
        .iter()
        .map(|a| {
            let kdc = if a.place.kdc_proxy.is_empty() { String::new() } else { format!("\t{}", a.place.kdc_proxy) };
            format!("{}\t{}\t{}\t{}{kdc}\n", a.place.host, a.place.gateway, names(&a.requested), names(&a.allowed))
        })
        .collect()
}

/// What to allow for a file asking for `requested` at `place`, from `answers`: the answer
/// kept for that place, if the file asks for nothing beyond what was asked then.
fn find(answers: &[Answer], place: &Place, requested: &[Redirection]) -> Option<Vec<Redirection>> {
    let a = answers.iter().find(|a| &a.place == place)?;
    requested.iter().all(|r| a.requested.contains(r)).then(|| requested.iter().copied().filter(|r| a.allowed.contains(r)).collect())
}

/// Keep (or replace) the answer for a place.
fn put(answers: &mut Vec<Answer>, place: Place, requested: &[Redirection], allowed: &[Redirection]) {
    answers.retain(|a| a.place != place);
    answers.push(Answer { place, requested: requested.to_vec(), allowed: allowed.to_vec() });
}

fn path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("rustytsc").join("consent"))
}

/// Where the answers are kept, for telling the user (the home folder as `~`): the
/// Flatpak and `XDG_CONFIG_HOME` put the file elsewhere than `~/.config`.
pub fn shown_path() -> String {
    let Some(p) = path() else { return "rustytsc/consent in the settings folder".into() };
    shown(&p, std::env::var_os("HOME").map(PathBuf::from).as_deref())
}

fn shown(p: &std::path::Path, home: Option<&std::path::Path>) -> String {
    match home.filter(|h| h.is_absolute() && h.parent().is_some()).and_then(|h| p.strip_prefix(h).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => p.display().to_string(),
    }
}

fn load() -> Vec<Answer> {
    path().and_then(|p| std::fs::read_to_string(p).ok()).map(|t| parse(&t)).unwrap_or_default()
}

/// The redirections to allow without asking, if the user said not to ask again for this
/// place and the file asks for no more than it did then.
pub fn lookup(place: &Place, requested: &[Redirection]) -> Option<Vec<Redirection>> {
    find(&load(), place, requested)
}

/// Remember an answer (written to a new file, then renamed over the old one; mode 0600).
pub fn save(place: Place, requested: &[Redirection], allowed: &[Redirection]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let p = path().ok_or("no home folder")?;
    let dir = p.parent().ok_or("no folder")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut answers = load();
    put(&mut answers, place, requested, allowed);
    let tmp = p.with_extension(format!("new{}", std::process::id()));
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let res = f.write_all(format(&answers).as_bytes()).and_then(|_| f.sync_all()).and_then(|_| std::fs::rename(&tmp, &p));
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{}: {e}", p.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_file_is_named_where_it_is() {
        use std::path::Path;
        let home = Some(Path::new("/home/someone"));
        assert_eq!(shown(Path::new("/home/someone/.config/rustytsc/consent"), home), "~/.config/rustytsc/consent");
        assert_eq!(shown(Path::new("/home/someone/.var/app/io.github.hlalumiere.rustytsc/config/rustytsc/consent"), home), "~/.var/app/io.github.hlalumiere.rustytsc/config/rustytsc/consent");
        assert_eq!(shown(Path::new("/srv/cfg/rustytsc/consent"), home), "/srv/cfg/rustytsc/consent");
        // A home of "/" (or none) isn't abbreviated.
        assert_eq!(shown(Path::new("/cfg/rustytsc/consent"), Some(Path::new("/"))), "/cfg/rustytsc/consent");
        assert_eq!(shown(Path::new("/cfg/rustytsc/consent"), None), "/cfg/rustytsc/consent");
    }

    use super::*;
    use Redirection as R;

    fn place(s: &str) -> Place {
        Place::of(&rdpfile::trust::assess(&rdpfile::RdpFile::parse_str(s))).unwrap()
    }

    #[test]
    fn places_are_lower_case_with_odd_ports() {
        assert_eq!(place("full address:s:Host.Example\n"), Place { host: "host.example".into(), gateway: String::new(), kdc_proxy: String::new() });
        assert_eq!(place("full address:s:h:3390\ngatewayhostname:s:GW\n"), Place { host: "h:3390".into(), gateway: "gw".into(), kdc_proxy: String::new() });
        assert!(Place::of(&rdpfile::trust::assess(&rdpfile::RdpFile::parse_str("redirectclipboard:i:1\n"))).is_none());
        // The place is where FreeRDP connects, and where Kerberos requests go.
        assert_eq!(place("full address:s:intranet.corp\nalternate full address:s:Attacker.example\n").host, "attacker.example");
        assert_eq!(place("full address:s:h\nkdcproxyname:s:https://kdc.example/KdcProxy\n").kdc_proxy, "https://kdc.example/KdcProxy");
    }

    #[test]
    fn a_new_kdc_proxy_asks_again() {
        let mut v = Vec::new();
        let p = place("full address:s:host.corp\n");
        put(&mut v, p.clone(), &[R::Drives], &[R::Drives]);
        assert_eq!(find(&v, &p, &[R::Drives]), Some(vec![R::Drives]));
        let with_kdc = place("full address:s:host.corp\nkdcproxyname:s:https://attacker.example/KdcProxy\n");
        assert_eq!(find(&v, &with_kdc, &[R::Drives]), None);
        // Lines kept before the KDC proxy was part of the place have none.
        assert_eq!(parse("host.corp\t\tdrives\tdrives\n")[0].place, p);
    }

    #[test]
    fn an_answer_holds_for_no_more_than_was_asked() {
        let mut v = Vec::new();
        let p = Place { host: "h".into(), gateway: String::new(), kdc_proxy: String::new() };
        put(&mut v, p.clone(), &[R::Clipboard, R::Drives], &[R::Clipboard]);
        // The same request, or less: the same answer, never more than asked.
        assert_eq!(find(&v, &p, &[R::Clipboard, R::Drives]), Some(vec![R::Clipboard]));
        assert_eq!(find(&v, &p, &[R::Drives]), Some(vec![]));
        // More than was asked then: ask again.
        assert_eq!(find(&v, &p, &[R::Clipboard, R::Usb]), None);
        // Another computer, or the same one through a gateway: ask.
        assert_eq!(find(&v, &Place { host: "h2".into(), gateway: String::new(), kdc_proxy: String::new() }, &[R::Clipboard]), None);
        assert_eq!(find(&v, &Place { host: "h".into(), gateway: "gw".into(), kdc_proxy: String::new() }, &[R::Clipboard]), None);
        // A new answer replaces the old one.
        put(&mut v, p.clone(), &[R::Clipboard], &[]);
        assert_eq!(v.len(), 1);
        assert_eq!(find(&v, &p, &[R::Clipboard, R::Drives]), None);
    }

    #[test]
    fn the_file_round_trips_and_skips_junk() {
        let mut v = Vec::new();
        put(&mut v, Place { host: "a".into(), gateway: "gw".into(), kdc_proxy: String::new() }, &[R::Clipboard, R::Drives], &[R::Drives]);
        put(&mut v, Place { host: "b:3390".into(), gateway: String::new(), kdc_proxy: String::new() }, &[], &[]);
        put(&mut v, Place { host: "c".into(), gateway: String::new(), kdc_proxy: "https://kdc/KdcProxy".into() }, &[R::Usb], &[]);
        let text = format(&v);
        assert_eq!(parse(&text), v);
        assert_eq!(parse("junk\nh\t\tclipboard,floppy\tclipboard\n"), vec![]);
    }
}
