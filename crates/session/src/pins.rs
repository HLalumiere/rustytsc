//! The remote computers the user said to remember: "Don't ask me again" (on the
//! terminal, "always") at the question about a certificate that doesn't verify, or
//! about a key nothing vouches for, in a protocol whose module keeps no list of its own
//! (RDP's are FreeRDP's known hosts). The next connection to the same place that shows
//! the same one isn't asked about; one that shows another is asked, with a warning.
//!
//! Kept in `$XDG_CONFIG_HOME/rustytsc/servers` (else `~/.config/rustytsc/servers`), one
//! line per place and kind: the protocol's name, the host (lower case) with its port,
//! `certificate` or `key`, and the SHA-256 fingerprint as 64 hex digits
//! (tab-separated). Not read or written with `/public`.

use std::path::PathBuf;

/// What of a remote computer is remembered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Certificate,
    Key,
}

impl What {
    fn name(self) -> &'static str {
        match self {
            What::Certificate => "certificate",
            What::Key => "key",
        }
    }

    fn from_name(s: &str) -> Option<Self> {
        [What::Certificate, What::Key].into_iter().find(|w| w.name() == s)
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

fn parse(text: &str) -> Vec<(Place, String)> {
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            let [protocol, host, what, fingerprint] = f[..] else { return None };
            if !keepable(protocol) || !keepable(host) {
                return None;
            }
            Some((Place { protocol: protocol.to_string(), host: host.to_string(), what: What::from_name(what)? }, hex(fingerprint)?))
        })
        .collect()
}

fn format(kept: &[(Place, String)]) -> String {
    kept.iter().map(|(p, fingerprint)| format!("{}\t{}\t{}\t{fingerprint}\n", p.protocol, p.host, p.what.name())).collect()
}

/// Keep (or replace) what is remembered for a place.
fn put(kept: &mut Vec<(Place, String)>, place: Place, fingerprint: String) {
    kept.retain(|(p, _)| *p != place);
    kept.push((place, fingerprint));
}

fn path() -> Option<PathBuf> {
    Some(crate::remembered::folder()?.join("servers"))
}

/// Where the list is kept, for telling the user (the home folder as `~`).
pub fn shown_path() -> String {
    let Some(p) = path() else { return "rustytsc/servers in the settings folder".into() };
    crate::remembered::shown(&p, std::env::var_os("HOME").map(PathBuf::from).as_deref())
}

fn load() -> Vec<(Place, String)> {
    path().and_then(|p| std::fs::read_to_string(p).ok()).map(|t| parse(&t)).unwrap_or_default()
}

/// The fingerprint remembered for `place`, as hex.
pub fn lookup(place: &Place) -> Option<String> {
    load().into_iter().find(|(p, _)| p == place).map(|(_, fingerprint)| fingerprint)
}

/// Remember `fingerprint` (see [`hex`]) for `place`, in place of what was remembered.
pub fn save(place: Place, fingerprint: &str) -> Result<(), String> {
    let fingerprint = hex(fingerprint).ok_or("not a SHA-256 fingerprint")?;
    let p = path().ok_or("no home folder")?;
    let mut kept = load();
    put(&mut kept, place, fingerprint);
    crate::remembered::replace(&p, &format(&kept))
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
        let (a, b) = (digits("0a"), digits("1b"));
        let place = |what| Place::new("vnc", "h", 5901, what).unwrap();
        let mut kept = Vec::new();
        put(&mut kept, place(What::Certificate), a.clone());
        put(&mut kept, place(What::Key), a.clone());
        put(&mut kept, place(What::Certificate), b.clone());
        assert_eq!(kept, [(place(What::Key), a.clone()), (place(What::Certificate), b.clone())]);
        let text = format(&kept);
        assert_eq!(text, format!("vnc\th:5901\tkey\t{a}\nvnc\th:5901\tcertificate\t{b}\n"));
        assert_eq!(parse(&text), kept);
        // Lines that aren't ours are skipped: a field too many, a kind that is none, a
        // fingerprint that is none, an empty host.
        let odd = format!("vnc\th:1\tkey\t{a}\textra\nvnc\th:1\tpassword\t{a}\nvnc\th:1\tkey\tabcd\nvnc\t\tkey\t{a}\n\n{text}");
        assert_eq!(parse(&odd), kept);
    }
}
