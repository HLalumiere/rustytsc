//! The remote computers the user said to remember: "Don't ask me again" (on the
//! terminal, "always") at the question about a certificate that doesn't verify, or
//! about a key nothing vouches for, in a protocol whose module keeps no list of its own
//! (RDP's are FreeRDP's known hosts). The next connection to the same place that shows
//! the same one isn't asked about; one that shows another is asked, with a warning.
//! Also kept is what the user said to go on with where a server's connections aren't
//! protected ([`Open`]), so that a password saved for it is sent without asking anew.
//!
//! Kept in `$XDG_CONFIG_HOME/rustytsc/servers` (else `~/.config/rustytsc/servers`), one
//! line per place and kind: the protocol's name, the host (lower case) with its port,
//! `certificate` or `key`, and the SHA-256 fingerprint as 64 hex digits
//! (tab-separated); or `unprotected` and [`Open`]'s name. Not read or written with
//! `/public`.

use std::path::{Path, PathBuf};

use crate::kept;

/// What of a remote computer is remembered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Certificate,
    Key,
    /// That its connections aren't protected, and the user goes on all the same.
    Unprotected,
}

/// What a connection lacks that keeps a session, and the password that starts it, from
/// others on the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Open {
    /// Encrypted, with a server that shows nothing of who it is.
    Unchecked,
    /// The server shows its key and the password goes under it; the session after it
    /// isn't encrypted.
    Keyed,
    /// Neither: not encrypted, and nothing says who the server is.
    Plain,
}

impl Open {
    fn name(self) -> &'static str {
        match self {
            Open::Unchecked => "unchecked",
            Open::Keyed => "keyed",
            Open::Plain => "plain",
        }
    }

    fn from_name(s: &str) -> Option<Self> {
        [Open::Unchecked, Open::Keyed, Open::Plain].into_iter().find(|o| o.name() == s)
    }

    /// Whether who goes on with this goes on with `other` too: only where `other` lacks
    /// nothing more.
    pub fn covers(self, other: Open) -> bool {
        self == other || self == Open::Plain
    }
}

impl What {
    fn name(self) -> &'static str {
        match self {
            What::Certificate => "certificate",
            What::Key => "key",
            What::Unprotected => "unprotected",
        }
    }

    fn from_name(s: &str) -> Option<Self> {
        [What::Certificate, What::Key, What::Unprotected].into_iter().find(|w| w.name() == s)
    }
}

/// Where a remembered fingerprint belongs: a protocol, a host and port, and which of
/// the two it is (a server may show a certificate one day and a bare key another).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    protocol: String,
    /// `host:port`, lower case, an IPv6 address in brackets.
    host: String,
    what: What,
}

/// Whether a name can be kept in a field of a line.
fn keepable(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(|c| c.is_control() || c.is_whitespace())
}

impl Place {
    /// `None` for a host that can't be kept on a line (empty, or with a space or a
    /// control character): nothing is remembered for it.
    pub fn new(protocol: &str, host: &str, port: u16, what: What) -> Option<Self> {
        let host = host.trim().trim_end_matches('.').to_lowercase();
        if !keepable(&host) || !keepable(protocol) {
            return None;
        }
        let host = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
        Some(Self { protocol: protocol.to_string(), host, what })
    }
}

/// A SHA-256 fingerprint as its 64 hex digits, lower case, however it is written
/// (`sha256:AA:BB:…`, `aa bb …`, `aabb…`); `None` for what isn't one.
pub fn hex(fingerprint: &str) -> Option<String> {
    let f = fingerprint.trim();
    let f = match f.get(..7) {
        Some(prefix) if prefix.eq_ignore_ascii_case("sha256:") => &f[7..],
        _ => f,
    };
    let digits: String = f.chars().filter(|c| !matches!(c, ':' | ' ' | '-')).map(|c| c.to_ascii_lowercase()).collect();
    (digits.len() == 64 && digits.chars().all(|c| c.is_ascii_hexdigit())).then_some(digits)
}

/// Hex digits as `aa:bb:…`, for showing.
pub fn colons(hex: &str) -> String {
    hex.as_bytes().chunks(2).map(|pair| String::from_utf8_lossy(pair).into_owned()).collect::<Vec<_>>().join(":")
}

/// A line's place and what is kept for it: a fingerprint (see [`hex`]), or [`Open`]'s
/// name. `None` for a line that isn't one of ours.
fn parse(line: &str) -> Option<(Place, String)> {
    let f: Vec<&str> = line.split('\t').collect();
    let [protocol, host, what, value] = f[..] else { return None };
    if !keepable(protocol) || !keepable(host) {
        return None;
    }
    let what = What::from_name(what)?;
    let value = if what == What::Unprotected { Open::from_name(value)?.name().to_string() } else { hex(value)? };
    Some((Place { protocol: protocol.to_string(), host: host.to_string(), what }, value))
}

fn format(place: &Place, value: &str) -> String {
    format!("{}\t{}\t{}\t{value}\n", place.protocol, place.host, place.what.name())
}

fn path() -> Option<PathBuf> {
    Some(kept::folder()?.join("servers"))
}

/// Where the list is kept, for telling the user (the home folder as `~`).
pub fn shown_path() -> String {
    let Some(p) = path() else { return "rustytsc/servers in the settings folder".into() };
    kept::shown(&p, std::env::var_os("HOME").map(PathBuf::from).as_deref())
}

fn lookup_in(file: &Path, place: &Place) -> Option<String> {
    kept::load(file, parse).into_iter().find(|(p, _)| p == place).map(|(_, value)| value)
}

/// The fingerprint remembered for `place`, as hex.
pub fn lookup(place: &Place) -> Option<String> {
    lookup_in(&path()?, place)
}

/// What the user goes on with at the protocol's server on `host` and `port`, though its
/// connections aren't protected.
pub fn accepted(protocol: &str, host: &str, port: u16) -> Option<Open> {
    Open::from_name(&lookup(&Place::new(protocol, host, port, What::Unprotected)?)?)
}

/// Remember `fingerprint` (see [`hex`]) for `place`, in place of what was remembered.
/// From then on the server shows who it is: that its connections weren't protected is
/// forgotten, so one that isn't is asked about.
pub fn save(place: Place, fingerprint: &str) -> Result<(), String> {
    save_in(&path().ok_or("no home folder")?, &place, fingerprint)
}

fn save_in(file: &Path, place: &Place, fingerprint: &str) -> Result<(), String> {
    let fingerprint = hex(fingerprint).ok_or("not a SHA-256 fingerprint")?;
    let unprotected = Place { what: What::Unprotected, ..place.clone() };
    kept::change(file, |l| parse(l).is_some_and(|(p, _)| p == *place || p == unprotected), &format(place, &fingerprint))
}

/// Remember that the user goes on with `open` at the protocol's server on `host` and
/// `port`. (What it showed of who it is stays remembered.)
pub fn accept(protocol: &str, host: &str, port: u16, open: Open) -> Result<(), String> {
    accept_in(&path().ok_or("no home folder")?, &Place::new(protocol, host, port, What::Unprotected).ok_or("the server has no name to keep it under")?, open)
}

fn accept_in(file: &Path, place: &Place, open: Open) -> Result<(), String> {
    kept::change(file, |l| parse(l).is_some_and(|(p, _)| p == *place), &format(place, open.name()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digits(pair: &str) -> String {
        pair.repeat(32)
    }

    #[test]
    fn a_fingerprint_is_its_digits_however_written() {
        let d = digits("ab");
        let with_colons = ["ab"; 32].join(":");
        assert_eq!(hex(&with_colons), Some(d.clone()));
        assert_eq!(hex(&format!("sha256:{}", with_colons.to_uppercase())), Some(d.clone()));
        assert_eq!(hex(&format!("  SHA256:{d} ")), Some(d.clone()));
        assert_eq!(hex(&["ab"; 32].join("-")), Some(d.clone()));
        assert_eq!(colons(&d), with_colons);
        // A SHA-1, a digit too many, a letter that is no digit, a prefix that is another's.
        for bad in [["ab"; 20].join(":"), format!("{d}a"), digits("ag"), format!("sha1:{d}"), String::new(), "é".repeat(32)] {
            assert_eq!(hex(&bad), None, "{bad}");
        }
    }

    #[test]
    fn places_are_a_protocol_a_host_with_its_port_and_a_kind() {
        let p = Place::new("vnc", " Host.Example. ", 5901, What::Certificate).unwrap();
        assert_eq!(p.host, "host.example:5901");
        assert_eq!(Place::new("vnc", "FE80::1", 5900, What::Key).unwrap().host, "[fe80::1]:5900");
        assert_ne!(Place::new("vnc", "h", 5900, What::Key), Place::new("vnc", "h", 5901, What::Key));
        assert_ne!(Place::new("vnc", "h", 5900, What::Key), Place::new("vnc", "h", 5900, What::Certificate));
        assert_ne!(Place::new("vnc", "h", 5900, What::Key), Place::new("spice", "h", 5900, What::Key));
        for bad in ["", " ", "a b", "a\tb", "a\nb", "a\u{1b}[0m"] {
            assert!(Place::new("vnc", bad, 5900, What::Key).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn the_list_is_read_back_as_written_and_a_place_keeps_one_fingerprint() {
        let dir = kept::tests::Folder::new("pins");
        let file = dir.0.join("servers");
        let (a, b) = (digits("0a"), digits("1b"));
        let place = |what| Place::new("vnc", "h", 5901, what).unwrap();
        save_in(&file, &place(What::Certificate), &a).unwrap();
        save_in(&file, &place(What::Key), &a).unwrap();
        save_in(&file, &place(What::Certificate), &b).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text, format!("vnc\th:5901\tkey\t{a}\nvnc\th:5901\tcertificate\t{b}\n"));
        assert_eq!((lookup_in(&file, &place(What::Certificate)), lookup_in(&file, &place(What::Key))), (Some(b.clone()), Some(a.clone())));
        // Lines that aren't ours are skipped, and stay: a field too many, a kind that is
        // none, a fingerprint that is none, an empty host, bytes that are no text.
        let odd = format!("vnc\th:1\tkey\t{a}\textra\nvnc\th:1\tpassword\t{a}\nvnc\th:1\tkey\tabcd\nvnc\t\tkey\t{a}\n\n");
        let odd = [odd.as_bytes(), b"\xff\n"].concat();
        std::fs::write(&file, [&odd, text.as_bytes()].concat()).unwrap();
        assert_eq!(kept::load(&file, parse).len(), 2);
        assert_eq!(lookup_in(&file, &Place::new("vnc", "h", 1, What::Key).unwrap()), None);
        save_in(&file, &place(What::Key), &b).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), [&odd, format!("vnc\th:5901\tcertificate\t{b}\nvnc\th:5901\tkey\t{b}\n").as_bytes()].concat());
    }

    #[test]
    fn going_on_unprotected_is_remembered_until_the_server_shows_who_it_is() {
        let dir = kept::tests::Folder::new("unprotected");
        let file = dir.0.join("servers");
        let place = |port, what| Place::new("vnc", "h", port, what).unwrap();
        let open = |port| lookup_in(&file, &place(port, What::Unprotected)).and_then(|v| Open::from_name(&v));
        accept_in(&file, &place(1, What::Unprotected), Open::Unchecked).unwrap();
        accept_in(&file, &place(2, What::Unprotected), Open::Unchecked).unwrap();
        accept_in(&file, &place(1, What::Unprotected), Open::Plain).unwrap();
        assert_eq!((open(1), open(2), open(3)), (Some(Open::Plain), Some(Open::Unchecked), None));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "vnc\th:2\tunprotected\tunchecked\nvnc\th:1\tunprotected\tplain\n");
        // A certificate accepted for always ends it, for its own server only.
        save_in(&file, &place(1, What::Certificate), &digits("0a")).unwrap();
        assert_eq!((open(1), open(2)), (None, Some(Open::Unchecked)));
        // The other way round, the certificate stays known.
        accept_in(&file, &place(1, What::Unprotected), Open::Plain).unwrap();
        assert!(lookup_in(&file, &place(1, What::Certificate)).is_some());
        // A fingerprint is no such word, nor the word a fingerprint.
        assert!(parse(&format!("vnc\th:1\tunprotected\t{}", digits("0a"))).is_none() && parse("vnc\th:1\tkey\tplain").is_none());
        // Going on with nothing at all covers the rest, and only that does.
        assert!(Open::Plain.covers(Open::Unchecked) && Open::Plain.covers(Open::Keyed) && Open::Unchecked.covers(Open::Unchecked));
        assert!(!Open::Unchecked.covers(Open::Plain) && !Open::Keyed.covers(Open::Plain) && !Open::Unchecked.covers(Open::Keyed) && !Open::Keyed.covers(Open::Unchecked));
    }
}
