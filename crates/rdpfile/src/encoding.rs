use crate::Error;

/// On-disk text encoding of an `.rdp` file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf16Le { bom: bool },
    Utf8 { bom: bool },
    /// Not valid UTF-8 and no BOM: read as Windows-1252 (old tools write this), which is
    /// Latin-1 except that 0x80-0x9F hold characters such as €, ’, “ ” and –.
    Latin1,
}

pub(crate) const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];

/// What Windows-1252 puts at 0x80-0x9F. The five bytes it leaves undefined (0x81, 0x8D,
/// 0x8F, 0x90, 0x9D) keep the C1 control character of the same value, as Windows does.
const CP1252_HIGH: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

/// One Windows-1252 byte as a char.
fn cp1252_char(b: u8) -> char {
    match b {
        0x80..=0x9F => CP1252_HIGH[usize::from(b - 0x80)],
        _ => char::from(b),
    }
}

/// The Windows-1252 byte for `c`, if it has one.
fn cp1252_byte(c: char) -> Option<u8> {
    match u32::from(c) {
        0..=0x7F | 0xA0..=0xFF => Some(c as u8),
        _ => CP1252_HIGH.iter().position(|&h| h == c).map(|i| 0x80 + i as u8),
    }
}

/// Detect the encoding and decode. Order: UTF-16LE BOM, UTF-8 BOM, BOM-less UTF-16LE
/// (heuristic), valid UTF-8, else Windows-1252. Fails only on invalid UTF-16 (odd length
/// or unpaired surrogates).
///
/// After a UTF-8 BOM, text that isn't all valid UTF-8 is still read as UTF-8 wherever it
/// is valid, and each stray byte as its Windows-1252 character, so one bad byte doesn't
/// change how every other line reads. The third value then says so: those characters
/// don't encode back to their bytes, so the caller keeps the bytes of the lines that hold
/// one to write them back unchanged.
pub(crate) fn decode(bytes: &[u8]) -> Result<(Encoding, String, bool), Error> {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return Ok((Encoding::Utf16Le { bom: true }, decode_utf16le(rest)?, false));
    }
    if let Some(rest) = bytes.strip_prefix(&UTF8_BOM) {
        let mut text = String::with_capacity(rest.len());
        let mut stray = false;
        for chunk in rest.utf8_chunks() {
            text.push_str(chunk.valid());
            stray |= !chunk.invalid().is_empty();
            text.extend(chunk.invalid().iter().map(|&b| cp1252_char(b)));
        }
        return Ok((Encoding::Utf8 { bom: true }, text, stray));
    }
    if looks_like_utf16le(bytes) {
        return Ok((Encoding::Utf16Le { bom: false }, decode_utf16le(bytes)?, false));
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => Ok((Encoding::Utf8 { bom: false }, s.to_string(), false)),
        Err(_) => Ok((Encoding::Latin1, bytes.iter().map(|&b| cp1252_char(b)).collect(), false)),
    }
}

/// The encoding `text` is actually written in: `enc`, except that text Windows-1252 can't
/// hold is written as UTF-16LE with a BOM (mstsc's own format) rather than losing
/// characters.
pub(crate) fn effective(enc: Encoding, text: &str) -> Encoding {
    match enc {
        Encoding::Latin1 if text.chars().any(|c| cp1252_byte(c).is_none()) => Encoding::Utf16Le { bom: true },
        _ => enc,
    }
}

/// Encode `text` (adding the BOM when the encoding has one) in its
/// [`effective`] encoding. Never fails and never loses a character.
pub(crate) fn encode(enc: Encoding, text: &str) -> Vec<u8> {
    match effective(enc, text) {
        Encoding::Utf16Le { bom } => {
            let mut v = Vec::with_capacity(text.len() * 2 + 2);
            if bom {
                v.extend_from_slice(&[0xFF, 0xFE]);
            }
            for u in text.encode_utf16() {
                v.extend_from_slice(&u.to_le_bytes());
            }
            v
        }
        Encoding::Utf8 { bom } => {
            let mut v = Vec::with_capacity(text.len() + 3);
            if bom {
                v.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
            }
            v.extend_from_slice(text.as_bytes());
            v
        }
        // effective() has checked that every character has a byte.
        Encoding::Latin1 => text.chars().filter_map(cp1252_byte).collect(),
    }
}

/// Strict UTF-16LE decode (no BOM expected). Odd byte counts and unpaired surrogates fail.
fn decode_utf16le(bytes: &[u8]) -> Result<String, Error> {
    if !bytes.len().is_multiple_of(2) {
        return Err(Error::InvalidUtf16);
    }
    let units = bytes.as_chunks().0.iter().map(|c| u16::from_le_bytes(*c));
    char::decode_utf16(units)
        .collect::<Result<String, _>>()
        .map_err(|_| Error::InvalidUtf16)
}

/// BOM-less UTF-16LE: even length, and most odd-index bytes are NUL (ASCII-range text).
fn looks_like_utf16le(bytes: &[u8]) -> bool {
    if bytes.len() < 4 || !bytes.len().is_multiple_of(2) {
        return false;
    }
    let sample = &bytes[..bytes.len().min(512)];
    let pairs = sample.len() / 2;
    let high_nul = sample.as_chunks().0.iter().filter(|[low, high]| *high == 0 && *low != 0).count();
    high_nul * 10 >= pairs * 9
}
