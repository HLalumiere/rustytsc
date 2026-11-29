use crate::Error;

/// On-disk text encoding of an `.rdp` file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf16Le { bom: bool },
    Utf8 { bom: bool },
    /// Not valid UTF-8 and no BOM: treated as Windows-1252/Latin-1 (old tools write this).
    Latin1,
}

/// Detect the encoding and decode. Order: UTF-16LE BOM, UTF-8 BOM, BOM-less UTF-16LE
/// (heuristic), valid UTF-8, else Latin-1. Fails only on invalid UTF-16 (odd length or
/// unpaired surrogates); invalid UTF-8 after a UTF-8 BOM is replaced, not rejected.
pub(crate) fn decode(bytes: &[u8]) -> Result<(Encoding, String), Error> {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return Ok((Encoding::Utf16Le { bom: true }, decode_utf16le(rest)?));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return Ok((Encoding::Utf8 { bom: true }, String::from_utf8_lossy(rest).into_owned()));
    }
    if looks_like_utf16le(bytes) {
        return Ok((Encoding::Utf16Le { bom: false }, decode_utf16le(bytes)?));
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => Ok((Encoding::Utf8 { bom: false }, s.to_string())),
        Err(_) => Ok((Encoding::Latin1, bytes.iter().map(|&b| b as char).collect())),
    }
}

/// Encode `text` (adding the BOM when the encoding has one). Never fails; characters
/// above U+00FF become `?` in Latin-1.
pub(crate) fn encode(enc: Encoding, text: &str) -> Vec<u8> {
    match enc {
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
        Encoding::Latin1 => text
            .chars()
            .map(|c| if (c as u32) < 256 { c as u8 } else { b'?' })
            .collect(),
    }
}

/// Strict UTF-16LE decode (no BOM expected). Odd byte counts and unpaired surrogates fail.
fn decode_utf16le(bytes: &[u8]) -> Result<String, Error> {
    if !bytes.len().is_multiple_of(2) {
        return Err(Error::InvalidUtf16);
    }
    let units = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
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
    let high_nul = sample.chunks_exact(2).filter(|c| c[1] == 0 && c[0] != 0).count();
    high_nul * 10 >= pairs * 9
}
