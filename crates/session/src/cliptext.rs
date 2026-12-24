//! Text conversion between the Wayland clipboard (UTF-8, LF line ends) and Windows
//! clipboard formats (CF_UNICODETEXT: UTF-16LE; CF_TEXT: 8-bit; both CRLF, NUL-terminated).

/// MIME types we read from or offer to other Wayland clients, best first.
pub const TEXT_MIMES: [&str; 5] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "TEXT", "STRING"];

/// Marks a selection as our own (offered on behalf of the remote side): the shared
/// [`hostproto::OWNER_MIME`] with this process's id, so another session's copy isn't
/// taken for ours.
pub fn owner_mime() -> &'static str {
    static MIME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    MIME.get_or_init(|| {
        use std::hash::{BuildHasher, Hasher};
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u32(std::process::id());
        format!("{}-{:016x}", hostproto::OWNER_MIME, h.finish())
    })
}

/// `s` with LF (or CRLF) line ends made CRLF, a character at a time (as replacing the one
/// by the other twice would, without building the string twice: text can be tens of MB).
fn crlf_lines(s: &str) -> impl Iterator<Item = char> + '_ {
    let mut before = '\0';
    s.chars().flat_map(move |c| {
        let cr = (c == '\n' && before != '\r').then_some('\r');
        before = c;
        cr.into_iter().chain([c])
    })
}

/// UTF-8 text to CF_UNICODETEXT bytes, NUL-terminated.
pub fn to_unicode_text(s: &str) -> Vec<u8> {
    // Room for ASCII, the longest for its UTF-8, with some CRs added.
    let mut out = Vec::with_capacity(s.len() * 2 + s.len() / 16 + 2);
    for c in crlf_lines(s) {
        for u in c.encode_utf16(&mut [0; 2]) {
            out.extend_from_slice(&u.to_le_bytes());
        }
    }
    out.extend_from_slice(&[0, 0]);
    out
}

/// UTF-8 text to CF_TEXT bytes, NUL-terminated. Characters beyond Latin-1 become `?`
/// (Windows converts CF_UNICODETEXT itself when that matters).
pub fn to_ansi_text(s: &str) -> Vec<u8> {
    let mut out: Vec<u8> = crlf_lines(s).map(|c| if (c as u32) < 256 { c as u8 } else { b'?' }).collect();
    out.push(0);
    out
}

/// CF_UNICODETEXT bytes to UTF-8 with LF line ends. Stops at the first NUL; an odd
/// trailing byte and invalid surrogates are replaced, never rejected.
pub fn from_unicode_text(b: &[u8]) -> String {
    let units = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0);
    lf_lines(char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)))
}

/// CF_TEXT bytes (read as Latin-1) to UTF-8 with LF line ends. Stops at the first NUL.
pub fn from_ansi_text(b: &[u8]) -> String {
    lf_lines(b.iter().take_while(|&&c| c != 0).map(|&c| c as char))
}

/// `chars` as a string with each CRLF made LF, in one pass (as `replace("\r\n", "\n")`
/// would, without building the string twice: remote text can be tens of MB).
fn lf_lines(chars: impl Iterator<Item = char>) -> String {
    let mut out = String::new();
    let mut cr = false;
    for c in chars {
        if cr && c != '\n' {
            out.push('\r');
        }
        cr = c == '\r';
        if !cr {
            out.push(c);
        }
    }
    if cr {
        out.push('\r');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn our_mark_is_ours_alone() {
        let m = owner_mime();
        assert!(hostproto::is_owner_mime(m) && m != hostproto::OWNER_MIME);
        assert_eq!(owner_mime(), m);
        assert!(!hostproto::is_owner_mime("text/plain"));
    }

    #[test]
    fn unicode_round_trip_with_line_ends() {
        let s = "héllo\nwörld 🎉\r\nend";
        let w = to_unicode_text(s);
        assert_eq!(&w[w.len() - 2..], &[0, 0]);
        assert_eq!(&w[..4], &[b'h', 0, 0xE9, 0]);
        assert_eq!(from_unicode_text(&w), "héllo\nwörld 🎉\nend");
        // "\r\n" inside: one CRLF, not CRCRLF.
        let crlf: Vec<u16> = to_unicode_text("a\r\nb").chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        assert_eq!(crlf, [b'a' as u16, 13, 10, b'b' as u16, 0]);
    }

    #[test]
    fn unicode_stops_at_nul_and_tolerates_junk() {
        assert_eq!(from_unicode_text(&[b'a', 0, 0, 0, b'b', 0]), "a");
        assert_eq!(from_unicode_text(&[b'a', 0, b'b']), "a");
        assert_eq!(from_unicode_text(&[0x00, 0xD8, b'x', 0]), "\u{FFFD}x");
        assert_eq!(from_unicode_text(&[]), "");
    }

    #[test]
    fn ansi() {
        assert_eq!(to_ansi_text("é\n€"), vec![0xE9, b'\r', b'\n', b'?', 0]);
        assert_eq!(from_ansi_text(&[0xE9, b'\r', b'\n', b'x', 0, b'y']), "é\nx");
    }

    /// Review 2026-12-20 #68: the one-pass CRLF to LF gives what `replace` gives, lone
    /// CRs and runs of them included.
    #[test]
    fn line_ends_as_replace_makes_them() {
        for s in ["", "\r", "\n", "\r\n", "\r\r\n", "\r\n\r\n", "a\rb", "a\r\r", "x\r\n\ry\r", "\n\r", "é\r\n🎉\r"] {
            assert_eq!(lf_lines(s.chars()), s.replace("\r\n", "\n"), "{s:?}");
            let w: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
            assert_eq!(from_unicode_text(&w), s.replace("\r\n", "\n"), "{s:?}");
        }
    }

    /// Review 2026-12-24 R38: and the other way.
    #[test]
    fn line_ends_to_windows_as_replace_makes_them() {
        for s in ["", "\r", "\n", "\r\n", "\r\r\n", "\r\n\r\n", "\n\n", "a\rb", "a\r\r", "x\r\n\ry\r", "\n\r", "é\n🎉\r\n€", "\0\n"] {
            let old = s.replace("\r\n", "\n").replace('\n', "\r\n");
            let wide: Vec<u8> = old.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
            assert_eq!(to_unicode_text(s), wide, "{s:?}");
            let ansi: Vec<u8> = old.chars().map(|c| u8::try_from(c as u32).unwrap_or(b'?')).chain([0]).collect();
            assert_eq!(to_ansi_text(s), ansi, "{s:?}");
        }
    }

}
