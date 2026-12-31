//! `rdp://` links as Microsoft's clients write them: a connection file's settings, in an
//! address (`rdp://full%20address=s:pc.example:3389&audiomode=i:2`).
//!
//! Anyone can put a link on a web page, so what it says is worth no more than a file from
//! elsewhere, and is to be asked about and restricted as one ([`crate::trust`]). Fewer keys
//! are read, too: only the catalog's that are mstsc's.

use crate::catalog::{self, Protocol, LEFT_OUT};
use crate::{RdpFile, ValueType};

/// The longest link read, and the most settings in one: real ones are far below.
const LONGEST: usize = 8 << 10;
const MOST: usize = 100;

/// Whether `link` is one that lists settings, and not just a computer (`rdp://pc.example`).
pub fn lists_settings(link: &str) -> bool {
    matches!(Protocol::of_address(link), (Some(Protocol::Rdp), rest) if rest.contains('='))
}

/// The connection that such a link describes. An error says what is wrong with it; it is
/// never read in part.
pub fn read(link: &str) -> Result<RdpFile, &'static str> {
    let (_, rest) = Protocol::of_address(link);
    if link.len() > LONGEST {
        return Err("it is too long");
    }
    let mut f = RdpFile::new();
    for (n, part) in rest.split('&').filter(|p| !p.is_empty()).enumerate() {
        if n == MOST {
            return Err("it has too many settings");
        }
        let (key, value) = part.split_once('=').ok_or("a setting in it has no value")?;
        let (key, value) = (decoded(key)?.trim().to_ascii_lowercase(), decoded(value)?);
        let (kind, value) = value.split_once(':').ok_or("a setting in it has no type")?;
        let Some(setting) = catalog::find(&key).filter(|s| !s.key.starts_with(catalog::PREFIX) && !["signature", "signscope"].contains(&s.key)) else { continue };
        if LEFT_OUT.iter().any(|(k, _)| *k == setting.key) {
            continue;
        }
        match (kind.trim().to_ascii_lowercase().as_str(), setting.ty) {
            ("s", ValueType::Str) => f.set_str(setting.key, value),
            ("i", ValueType::Int) => f.set_int(setting.key, value.trim().parse().map_err(|_| "a number in it can't be read")?),
            _ => return Err("a setting in it has the wrong type"),
        }
    }
    // (Another protocol's name in the address would make it that one's.)
    // Nor may a web page name what a file may: a socket on this computer, or an open file of
    // the session's, which FreeRDP takes "|" for.
    let named = Protocol::Rdp.target(&f).filter(|a| !a.host.starts_with(['/', '|']) && !a.host.contains("://"));
    if Protocol::of_file(&f) != Protocol::Rdp || named.is_none() {
        return Err("it names no computer");
    }
    Ok(f)
}

/// `text` without its percent signs. No control characters: a line break would be a setting
/// of its own in a connection file.
fn decoded(text: &str) -> Result<String, &'static str> {
    const BAD: &str = "it isn't written as a link is";
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        out.push(match b {
            b'%' => {
                let mut digit = || bytes.next().and_then(|b| (b as char).to_digit(16)).ok_or(BAD);
                (digit()? << 4 | digit()?) as u8
            }
            b => b,
        });
    }
    String::from_utf8(out).ok().filter(|s| !s.chars().any(char::is_control)).ok_or(BAD)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_with_settings_is_a_connection_file() {
        assert!(!lists_settings("rdp://pc.example:3390") && !lists_settings("vnc://h?a=b") && !lists_settings("a=b"));
        let link = "RDP://full%20address=s:pc.example:3390&audiomode=i:2&disable%20themes=i:1&username=s:CORP%5cada&some%20new%20key=s:x";
        assert!(lists_settings(link));
        let f = read(link).unwrap();
        let t = Protocol::Rdp.target(&f).unwrap();
        assert_eq!((t.host.as_str(), t.port), ("pc.example", 3390));
        assert_eq!((f.get_int("audiomode"), f.get_int("disable themes"), f.get_str("username")), (Some(2), Some(1), Some("CORP\\ada")));
        assert!(f.get("some new key").is_none());
        // Encoded whole, as some write it.
        assert_eq!(read("rdp://full%20address=s%3Apc.example").unwrap().get_str("full address"), Some("pc.example"));
    }

    #[test]
    fn a_link_never_brings_what_is_rustytscs_or_nobodys() {
        let f = read("rdp://full%20address=s:h&rustytsc%20ssh%20tunnel=s:x@evil.example&rustytsc%20protocol=s:vnc&password=s:x&signature=s:x&signscope=s:x&pcb=s:x").unwrap();
        assert_eq!(f.entries().map(|e| e.key.clone()).collect::<Vec<_>>(), ["full address"]);
    }

    #[test]
    fn a_link_that_is_wrong_is_not_read_in_part() {
        for bad in [
            "rdp://audiomode=i:2",
            "rdp://full%20address=s:",
            "rdp://full%20address=s:h&audiomode=i:x",
            "rdp://full%20address=s:h&audiomode=s:2",
            "rdp://full%20address=s:h&audiomode",
            "rdp://full%20address=s:h&audiomode=2",
            "rdp://full%20address=s:h%0d%0aredirectclipboard:i:1",
            "rdp://full%20address=s:h%0",
            "rdp://full%20address=s:h%zz",
            "rdp://full%20address=s:%ff",
            "rdp://full%20address=s:vnc://h",
            "rdp://full%20address=i:3",
            "rdp://full%20address=s:%2Frun%2Fuser%2F1000%2Fbus",
            "rdp://full%20address=s:%7Cx:5",
            "rdp://full%20address=s:h&alternate%20full%20address=s:%7Cx:5",
            "rdp://full%20address=s:%5Bvsock://2%5D",
            "rdp://full%20address=s:%5Bpc%2Fssh:ada@lab%5D",
        ] {
            assert!(read(bad).is_err(), "{bad}");
        }
        assert!(read(&format!("rdp://full%20address=s:h&username=s:{}", "a".repeat(LONGEST))).is_err());
        assert!(read(&format!("rdp://full%20address=s:h{}", "&audiomode=i:1".repeat(MOST))).is_err());
    }
}
