//! mstsc's "Don't ask me again for remote connections to this computer": the answer to
//! an untrusted file's consent prompt, kept per remote computer, gateway and KDC proxy,
//! so the next file for the same place that asks for no more than was asked then
//! connects without the question, with the same redirections allowed.
//!
//! Kept in `$XDG_CONFIG_HOME/rustytsc/consent` (else `~/.config/rustytsc/consent`), one
//! line per place: host, gateway, what was asked for, what was allowed, KDC proxy, then
//! `scope` and what each list redirection shared then, as `name=item;item` (tab-separated;
//! redirections by name, comma-separated; a line without the KDC proxy has none; an
//! answer whose items hold a tab, a line break or a `;` isn't kept). A line
//! from before scopes were kept holds for no list redirection: a file asking for drives,
//! devices or cameras is asked about again. Not read or written with `/public`.

use std::path::PathBuf;

use rdpfile::trust::{Assessment, Redirection};

/// Where a file connects and signs in: its computer (lower case, with the port unless
/// 3389, an IPv6 address always in brackets), its gateway (lower case, empty for none)
/// and its KDC proxy (as written, empty for none), which gets the Kerberos requests.
/// Another protocol's server is another place than RDP's on the same computer and
/// port: its name comes first, as in an address, and its port is always said
/// (`vnc://host:5900`).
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
        // An IPv6 host is always bracketed, its port after it unless 3389, so
        // `[fd00::5]:3390` and the host `fd00::5:3390` on 3389 (`[fd00::5:3390]`) are two
        // places. Older builds kept IPv6 places unbracketed, as `fd00::5:3390` for either
        // of them: no key made now equals one of those, so they ask again. Names and IPv4
        // addresses keep the form they were kept in before.
        let host = match (t.host.contains(':'), t.port) {
            (true, rdpfile::DEFAULT_PORT) => format!("[{}]", t.host),
            (true, port) => format!("[{}]:{port}", t.host),
            (false, _) => t.to_string(),
        }
        .to_lowercase();
        let host = match a.protocol {
            rdpfile::catalog::Protocol::Rdp => host,
            other if t.host.contains(':') => format!("{}://[{}]:{}", other.name(), t.host.to_lowercase(), t.port),
            other => format!("{}://{}:{}", other.name(), t.host.to_lowercase(), t.port),
        };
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
    /// What each list redirection shared then (see [`Redirection::scope`]); `None` for a
    /// line kept before scopes were.
    scopes: Option<Scopes>,
}

/// What list redirections share: drives, devices, cameras.
type Scopes = Vec<(Redirection, Vec<String>)>;

/// The field that starts the scopes on a line.
const SCOPE: &str = "scope";

/// Whether a scope item can be kept on a line: tabs and line breaks end fields and
/// lines, and `;` separates items, so an item holding one would read back as other
/// items, or as another redirection's scope (a device named `x<TAB>usb=*` would widen
/// the USB answer to every device). Such an answer isn't remembered.
fn storable(item: &str) -> bool {
    !item.contains(';') && !item.chars().any(char::is_control)
}

/// Whether a file asking for `asked` stays within `kept`: `*` covers everything.
fn within(asked: &[String], kept: &[String]) -> bool {
    kept.iter().any(|k| k == "*") || asked.iter().all(|a| kept.contains(a))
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
            let (host, gateway, requested, allowed, kdc_proxy, scopes) = match f[..] {
                [h, g, r, a] => (h, g, r, a, "", None),
                [h, g, r, a, k] => (h, g, r, a, k, None),
                [h, g, r, a, k, SCOPE, ref rest @ ..] => (h, g, r, a, k, Some(rest)),
                _ => return None,
            };
            let requested = parse_names(requested)?;
            let scopes = match scopes {
                Some(rest) => Some(
                    rest.iter()
                        .map(|s| {
                            let (name, items) = s.split_once('=')?;
                            Some((Redirection::from_name(name)?, items.split(';').filter(|i| !i.is_empty()).map(str::to_string).collect()))
                        })
                        .collect::<Option<Scopes>>()?,
                ),
                None => None,
            };
            // Each scope belongs to a redirection that was asked for, once: a line that
            // names one twice, or one not asked for, wasn't written by `format`, and
            // `find` would read the first as the answer.
            if let Some(scopes) = &scopes {
                let mut seen = Vec::new();
                for (r, _) in scopes {
                    if seen.contains(r) || !requested.contains(r) {
                        return None;
                    }
                    seen.push(*r);
                }
            }
            Some(Answer {
                place: Place { host: host.to_string(), gateway: gateway.to_string(), kdc_proxy: kdc_proxy.to_string() },
                requested,
                allowed: parse_names(allowed)?,
                scopes,
            })
        })
        .collect()
}

fn format(answers: &[Answer]) -> String {
    answers
        .iter()
        .map(|a| {
            let rest = match &a.scopes {
                Some(scopes) => {
                    let fields: String = scopes.iter().map(|(r, items)| format!("\t{}={}", r.name(), items.join(";"))).collect();
                    format!("\t{}\t{SCOPE}{fields}", a.place.kdc_proxy)
                }
                None if a.place.kdc_proxy.is_empty() => String::new(),
                None => format!("\t{}", a.place.kdc_proxy),
            };
            format!("{}\t{}\t{}\t{}{rest}\n", a.place.host, a.place.gateway, names(&a.requested), names(&a.allowed))
        })
        .collect()
}

/// What to allow for a file asking for `requested` at `place`, from `answers`: the answer
/// kept for that place, if the file asks for nothing beyond what was asked then, and each
/// list redirection (drives, devices, cameras) for nothing beyond what it shared then.
fn find(answers: &[Answer], place: &Place, requested: &[Redirection], scopes: &[(Redirection, Vec<String>)]) -> Option<Vec<Redirection>> {
    let a = answers.iter().find(|a| &a.place == place)?;
    if !requested.iter().all(|r| a.requested.contains(r)) {
        return None;
    }
    for (r, asked) in scopes.iter().filter(|(r, _)| requested.contains(r)) {
        let kept = a.scopes.as_ref()?.iter().find(|(k, _)| k == r)?;
        if !within(asked, &kept.1) {
            return None;
        }
    }
    Some(requested.iter().copied().filter(|r| a.allowed.contains(r)).collect())
}

/// Keep (or replace) the answer for a place; an error, and nothing changed, when a
/// scope item can't be kept (see [`storable`]).
fn put(answers: &mut Vec<Answer>, place: Place, requested: &[Redirection], scopes: &[(Redirection, Vec<String>)], allowed: &[Redirection]) -> Result<(), String> {
    let scopes: Scopes = scopes.iter().filter(|(r, _)| requested.contains(r)).cloned().collect();
    if let Some((r, _)) = scopes.iter().find(|(_, items)| !items.iter().all(|i| storable(i))) {
        return Err(format!("a name in the {} list holds a tab, a line break or a ';', which the kept answers can't hold", r.label()));
    }
    answers.retain(|a| a.place != place);
    answers.push(Answer { place, requested: requested.to_vec(), allowed: allowed.to_vec(), scopes: Some(scopes) });
    Ok(())
}

/// rustytsc's folder of settings: `$XDG_CONFIG_HOME/rustytsc`, else `~/.config/rustytsc`.
pub(crate) fn folder() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("rustytsc"))
}

fn path() -> Option<PathBuf> {
    Some(folder()?.join("consent"))
}

/// Make `text` the file `p`: written to a new file, then renamed over the old one
/// (mode 0600), its folder made first.
pub(crate) fn replace(p: &std::path::Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let dir = p.parent().ok_or("no folder")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let tmp = p.with_extension(format!("new{}", std::process::id()));
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let res = f.write_all(text.as_bytes()).and_then(|_| f.sync_all()).and_then(|_| std::fs::rename(&tmp, p));
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{}: {e}", p.display()));
    }
    Ok(())
}

/// Where the answers are kept, for telling the user (the home folder as `~`): the
/// Flatpak and `XDG_CONFIG_HOME` put the file elsewhere than `~/.config`.
pub fn shown_path() -> String {
    let Some(p) = path() else { return "rustytsc/consent in the settings folder".into() };
    shown(&p, std::env::var_os("HOME").map(PathBuf::from).as_deref())
}

pub(crate) fn shown(p: &std::path::Path, home: Option<&std::path::Path>) -> String {
    match home.filter(|h| h.is_absolute() && h.parent().is_some()).and_then(|h| p.strip_prefix(h).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => p.display().to_string(),
    }
}

fn load() -> Vec<Answer> {
    path().and_then(|p| std::fs::read_to_string(p).ok()).map(|t| parse(&t)).unwrap_or_default()
}

/// The redirections to allow without asking, if the user said not to ask again for this
/// place and the file asks for no more than it did then (`scopes`: what its list
/// redirections share).
pub fn lookup(place: &Place, requested: &[Redirection], scopes: &[(Redirection, Vec<String>)]) -> Option<Vec<Redirection>> {
    find(&load(), place, requested, scopes)
}

/// Remember an answer (written to a new file, then renamed over the old one; mode 0600).
pub fn save(place: Place, requested: &[Redirection], scopes: &[(Redirection, Vec<String>)], allowed: &[Redirection]) -> Result<(), String> {
    let p = path().ok_or("no home folder")?;
    let mut answers = load();
    put(&mut answers, place, requested, scopes, allowed)?;
    replace(&p, &format(&answers))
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
        // A VNC server is a place of its own, whatever its port, and never RDP's there.
        assert_eq!(place("full address:s:vnc://Host.Example\n").host, "vnc://host.example:5900");
        assert_eq!(place("full address:s:vnc://h:3389\n").host, "vnc://h:3389");
        assert_eq!(place("full address:s:vnc://[FD00::5]:5901\n").host, "vnc://[fd00::5]:5901");
        assert_eq!(place("full address:s:h:5900\n").host, "h:5900");
        // RDP's gateway in a VNC file is nothing of the place.
        assert_eq!(place("full address:s:vnc://h\ngatewayhostname:s:gw.example\n").gateway, "");
        // The place is where FreeRDP connects, and where Kerberos requests go.
        assert_eq!(place("full address:s:intranet.corp\nalternate full address:s:Attacker.example\n").host, "attacker.example");
        assert_eq!(place("full address:s:h\nkdcproxyname:s:https://kdc.example/KdcProxy\n").kdc_proxy, "https://kdc.example/KdcProxy");
    }

    /// Review 2026-12-20 #26 (fix review): two IPv6 addresses that connect to different
    /// computers are two places; names and IPv4 addresses keep the key they had.
    #[test]
    fn ipv6_places_are_bracketed() {
        assert_eq!(place("full address:s:[FD00::5]:3390\n").host, "[fd00::5]:3390");
        assert_eq!(place("full address:s:fd00::5:3390\n").host, "[fd00::5:3390]");
        assert_eq!(place("full address:s:[fd00::5]\n").host, "[fd00::5]");
        assert_eq!(place("full address:s:[fd00::5]:3389\n").host, "[fd00::5]");
        assert_eq!(place("full address:s:10.0.0.5:3390\n").host, "10.0.0.5:3390");
        assert_eq!(place("full address:s:10.0.0.5:3389\n").host, "10.0.0.5");
        assert_eq!(place("full address:s:Host.Corp:3390\n").host, "host.corp:3390");
        // An answer kept for one doesn't hold for the other.
        let mut v = Vec::new();
        put(&mut v, place("full address:s:[fd00::5]:3390\n"), &[R::Clipboard], &[], &[R::Clipboard]).unwrap();
        assert_eq!(find(&v, &place("full address:s:fd00::5:3390\n"), &[R::Clipboard], &[]), None);
        assert_eq!(find(&v, &place("full address:s:[fd00::5]:3390\n"), &[R::Clipboard], &[]), Some(vec![R::Clipboard]));
        // Answers kept before still match names and IPv4 addresses.
        let old = parse("host.corp:3390\t\tclipboard\tclipboard\n10.0.0.5\t\tclipboard\tclipboard\n");
        assert_eq!(find(&old, &place("full address:s:HOST.corp:3390\n"), &[R::Clipboard], &[]), Some(vec![R::Clipboard]));
        assert_eq!(find(&old, &place("full address:s:10.0.0.5\n"), &[R::Clipboard], &[]), Some(vec![R::Clipboard]));
        // Review 2026-12-20 #26 (fix review 2): an IPv6 answer kept unbracketed by an
        // older build (`fd00::5:3390` stood for `[fd00::5]:3390`) can't be told from the
        // host `fd00::5:3390` on 3389: it matches neither, and both ask again.
        let old = parse("fd00::5:3390\t\tdrives\tdrives\nfd00::5\t\tdrives\tdrives\n");
        assert_eq!(old.len(), 2);
        for file in ["full address:s:fd00::5:3390\n", "full address:s:[fd00::5]:3390\n", "full address:s:[fd00::5]\n", "full address:s:fd00::5\n"] {
            assert_eq!(find(&old, &place(file), &[R::Drives], &[]), None, "{file}");
        }
        // An answer kept bracketed with its port (as the first fix kept it) still holds.
        let kept = parse("[fd00::5]:3390\t\tclipboard\tclipboard\n");
        assert_eq!(find(&kept, &place("full address:s:[fd00::5]:3390\n"), &[R::Clipboard], &[]), Some(vec![R::Clipboard]));
        assert_eq!(find(&kept, &place("full address:s:fd00::5:3390\n"), &[R::Clipboard], &[]), None);
    }

    #[test]
    fn a_new_kdc_proxy_asks_again() {
        let mut v = Vec::new();
        let p = place("full address:s:host.corp\n");
        put(&mut v, p.clone(), &[R::Drives], &[], &[R::Drives]).unwrap();
        assert_eq!(find(&v, &p, &[R::Drives], &[]), Some(vec![R::Drives]));
        let with_kdc = place("full address:s:host.corp\nkdcproxyname:s:https://attacker.example/KdcProxy\n");
        assert_eq!(find(&v, &with_kdc, &[R::Drives], &[]), None);
        // Lines kept before the KDC proxy was part of the place have none.
        assert_eq!(parse("host.corp\t\tdrives\tdrives\n")[0].place, p);
    }

    #[test]
    fn an_answer_holds_for_no_more_than_was_asked() {
        let mut v = Vec::new();
        let p = Place { host: "h".into(), gateway: String::new(), kdc_proxy: String::new() };
        put(&mut v, p.clone(), &[R::Clipboard, R::Drives], &[], &[R::Clipboard]).unwrap();
        // The same request, or less: the same answer, never more than asked.
        assert_eq!(find(&v, &p, &[R::Clipboard, R::Drives], &[]), Some(vec![R::Clipboard]));
        assert_eq!(find(&v, &p, &[R::Drives], &[]), Some(vec![]));
        // More than was asked then: ask again.
        assert_eq!(find(&v, &p, &[R::Clipboard, R::Usb], &[]), None);
        // Another computer, or the same one through a gateway: ask.
        assert_eq!(find(&v, &Place { host: "h2".into(), gateway: String::new(), kdc_proxy: String::new() }, &[R::Clipboard], &[]), None);
        assert_eq!(find(&v, &Place { host: "h".into(), gateway: "gw".into(), kdc_proxy: String::new() }, &[R::Clipboard], &[]), None);
        // A new answer replaces the old one.
        put(&mut v, p.clone(), &[R::Clipboard], &[], &[]).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(find(&v, &p, &[R::Clipboard, R::Drives], &[]), None);
    }

    #[test]
    fn the_file_round_trips_and_skips_junk() {
        let mut v = Vec::new();
        put(&mut v, Place { host: "a".into(), gateway: "gw".into(), kdc_proxy: String::new() }, &[R::Clipboard, R::Drives], &[], &[R::Drives]).unwrap();
        put(&mut v, Place { host: "b:3390".into(), gateway: String::new(), kdc_proxy: String::new() }, &[], &[], &[]).unwrap();
        put(&mut v, Place { host: "c".into(), gateway: String::new(), kdc_proxy: "https://kdc/KdcProxy".into() }, &[R::Usb], &[], &[]).unwrap();
        let text = format(&v);
        assert_eq!(parse(&text), v);
        assert_eq!(parse("junk\nh\t\tclipboard,floppy\tclipboard\n"), vec![]);
    }

    /// Review 2026-12-20 #7, #69: an answer holds for no more than each list redirection
    /// shared then: more folders, or all devices after one, asks again.
    #[test]
    fn an_answer_holds_for_no_wider_scope() {
        let mut v = Vec::new();
        let p = place("full address:s:host.corp\n");
        let drives = |items: &[&str]| vec![(R::Drives, items.iter().map(|s| s.to_string()).collect::<Vec<_>>())];
        put(&mut v, p.clone(), &[R::Drives], &drives(&["DynamicDrives"]), &[R::Drives]).unwrap();
        assert_eq!(find(&v, &p, &[R::Drives], &drives(&["DynamicDrives"])), Some(vec![R::Drives]));
        assert_eq!(find(&v, &p, &[R::Drives], &drives(&["%", "/home/u/.ssh"])), None);
        assert_eq!(find(&v, &p, &[R::Drives], &drives(&["DynamicDrives", "/"])), None);
        // Less is fine; `*` covers everything.
        put(&mut v, p.clone(), &[R::Drives, R::Usb], &[(R::Drives, vec!["%".into(), "DynamicDrives".into()]), (R::Usb, vec!["*".into()])], &[R::Drives, R::Usb]).unwrap();
        assert_eq!(find(&v, &p, &[R::Drives], &drives(&["%"])), Some(vec![R::Drives]));
        assert_eq!(find(&v, &p, &[R::Usb], &[(R::Usb, vec!["0x046d:0x0825".into()])]), Some(vec![R::Usb]));
        put(&mut v, p.clone(), &[R::Usb], &[(R::Usb, vec!["0x046d:0x0825".into()])], &[R::Usb]).unwrap();
        assert_eq!(find(&v, &p, &[R::Usb], &[(R::Usb, vec!["*".into()])]), None);
        // The scopes round-trip through the file.
        assert_eq!(parse(&format(&v)), v);
        // A line kept before scopes were holds only for redirections without a list.
        let old = parse("host.corp\t\tclipboard,drives\tclipboard,drives\n");
        assert_eq!(find(&old, &p, &[R::Clipboard], &[]), Some(vec![R::Clipboard]));
        assert_eq!(find(&old, &p, &[R::Drives], &drives(&["%"])), None);
    }

    /// Review 2026-12-20 #7: the drive list a file asks for, as rustytsc shares it.
    #[test]
    fn drive_scopes_are_normalised() {
        let scope = |text: &str| rdpfile::trust::assess(&rdpfile::RdpFile::parse_str(text)).scope(R::Drives).map(<[String]>::to_vec);
        assert_eq!(scope("drivestoredirect:s:*\n"), Some(vec!["%".to_string(), "DynamicDrives".to_string()]));
        assert_eq!(scope("redirectdrives:i:1\n"), Some(vec!["%".to_string(), "DynamicDrives".to_string()]));
        assert_eq!(scope("drivestoredirect:s:dynamicdrives;%;/data\n"), Some(vec!["DynamicDrives".to_string(), "%".to_string(), "/data".to_string()]));
        assert_eq!(scope("redirectclipboard:i:1\n"), None);
    }

    /// Review 2026-12-20 #7 (fix review): a device name holding a tab can't add a wider
    /// scope to the answer kept, and a line naming a scope twice isn't read.
    #[test]
    fn a_hostile_name_cant_widen_the_scope() {
        let a = rdpfile::trust::assess(&rdpfile::RdpFile::parse_str("full address:s:host.corp\ndevicestoredirect:s:x\tusb=*\nusbdevicestoredirect:s:0x046d:0x0825\n"));
        assert_eq!(a.scope(R::PlugAndPlay), Some(&["x\tusb=*".to_string()][..]));
        let p = Place::of(&a).unwrap();
        let mut v = Vec::new();
        assert!(put(&mut v, p.clone(), &a.redirections, &a.scopes, &a.redirections).is_err());
        assert!(v.is_empty());
        // A line break or a `;` in a name (a folder's real path) isn't kept either.
        for item in ["/srv/x\nevil.example", "/srv/a;b"] {
            assert!(put(&mut v, p.clone(), &[R::Drives], &[(R::Drives, vec![item.into()])], &[R::Drives]).is_err());
        }
        assert!(v.is_empty());
        // What the hostile name would have written: USB named twice, the first wider.
        let line = "host.corp\t\tpnp,usb\tpnp,usb\t\tscope\tpnp=x\tusb=*\tusb=0x046d:0x0825\n";
        assert_eq!(parse(line), vec![]);
        // A scope for a redirection that wasn't asked for isn't read either.
        assert_eq!(parse("host.corp\t\tpnp\tpnp\t\tscope\tpnp=x\tcameras=*\n"), vec![]);
        // Without the tab, the same answer is kept and read back, and holds for no more.
        put(&mut v, p.clone(), &[R::PlugAndPlay, R::Usb], &[(R::PlugAndPlay, vec!["x".into()]), (R::Usb, vec!["0x046d:0x0825".into()])], &[R::PlugAndPlay, R::Usb]).unwrap();
        assert_eq!(parse(&format(&v)), v);
        assert_eq!(find(&v, &p, &[R::Usb], &[(R::Usb, vec!["*".into()])]), None);
    }
}
