//! Lossless reader/writer for `.rdp` connection files.
//!
//! An `.rdp` file is a list of `key:type:value` lines, where `type` is `s` (string),
//! `i` (integer) or `b` (hex-encoded binary). mstsc writes UTF-16LE with a BOM and CRLF
//! line endings. Other tools write UTF-8, sometimes without a BOM.
//!
//! [`RdpFile`] keeps every line byte for byte, including unknown keys, comments, blank
//! lines, ordering and the original encoding. A file that is parsed and then written
//! without changes comes out identical. Lookups ignore key case, as mstsc does.
//!
//! [`keys`] has the table of known keys. [`RdpConfig`] is the typed view the session
//! applies to FreeRDP settings.

mod config;
mod encoding;
pub mod catalog;
pub mod folders;
pub mod foreign;
pub mod keys;
pub mod link;
pub mod sign;
pub mod tips;
pub mod trust;

pub use config::*;
pub use encoding::Encoding;

use std::fmt;

/// The largest file [`RdpFile::read`] reads: real `.rdp` files are a few kilobytes.
pub const MAX_FILE_SIZE: u64 = 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid UTF-16 data")]
    InvalidUtf16,
    #[error("line {line}: invalid value for {key}: {reason}")]
    InvalidValue { line: usize, key: String, reason: String },
}

/// The value type of an entry, as written in the middle field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueType {
    Str,
    Int,
    Binary,
}

impl ValueType {
    /// Parse the type field. Accepts `s`/`i`/`b` in either case; anything else is `None`.
    fn from_char(c: &str) -> Option<Self> {
        match c {
            "s" | "S" => Some(Self::Str),
            "i" | "I" => Some(Self::Int),
            "b" | "B" => Some(Self::Binary),
            _ => None,
        }
    }
    /// The canonical (lowercase) type letter written to files.
    fn as_char(self) -> char {
        match self {
            Self::Str => 's',
            Self::Int => 'i',
            Self::Binary => 'b',
        }
    }
}

/// A typed value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Str(String),
    Int(i64),
    Binary(Vec<u8>),
}

impl Value {
    /// The type letter this value is written with.
    pub fn value_type(&self) -> ValueType {
        match self {
            Value::Str(_) => ValueType::Str,
            Value::Int(_) => ValueType::Int,
            Value::Binary(_) => ValueType::Binary,
        }
    }
}

impl fmt::Display for Value {
    /// The value field as written to a file: text as-is, decimal integer, or uppercase hex.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Str(s) => f.write_str(s),
            Value::Int(i) => write!(f, "{i}"),
            Value::Binary(b) => {
                for byte in b {
                    write!(f, "{byte:02X}")?;
                }
                Ok(())
            }
        }
    }
}

/// One `key:type:value` entry. `raw` holds the original line text (without the
/// line ending). It is cleared when the entry is modified, so the line is then
/// re-serialized.
#[derive(Debug, Clone)]
pub struct Entry {
    pub key: String,
    pub ty: ValueType,
    /// The value text exactly as it appears after the second colon.
    pub raw_value: String,
    raw: Option<String>,
}

impl Entry {
    /// Parse the value according to its declared type. `Err` (with a reason) for an
    /// integer outside [`int_value`](Self::int_value)'s syntax or malformed hex; never panics.
    pub fn value(&self) -> Result<Value, String> {
        match self.ty {
            ValueType::Str => Ok(Value::Str(self.str_value().to_string())),
            ValueType::Int => self
                .int_value()
                .map(Value::Int)
                .ok_or_else(|| format!("not a decimal integer from 0 to {}: {:?}", i32::MAX, self.raw_value)),
            ValueType::Binary => decode_hex(self.raw_value.trim()).map(Value::Binary),
        }
    }

    /// The integer value of an `i` entry: optional sign and decimal digits, from 0 to
    /// i32::MAX, surrounding whitespace allowed. Anything else, including hex, octal,
    /// trailing junk or a negative number, gives `None`. This crate and FreeRDP never have
    /// to agree on lenient forms, because FreeRDP only ever sees
    /// [`RdpFile::canonical_text`].
    ///
    /// FreeRDP refuses the whole file when any integer is negative, whatever its key, so a
    /// negative value is treated like any other bad value: left out, and read as absent.
    pub fn int_value(&self) -> Option<i64> {
        if self.ty != ValueType::Int {
            return None;
        }
        let t = self.raw_value.trim();
        let digits = t.strip_prefix(['-', '+']).unwrap_or(t);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        t.parse::<i32>().ok().filter(|v| *v >= 0).map(i64::from)
    }

    /// Whether [`RdpFile::canonical_text`] passes this entry on (if its type and value
    /// are valid too).
    fn reaches_freerdp(&self) -> bool {
        // FreeRDP can treat lines starting with '/' as command-line options.
        !self.key.starts_with('/') && !has_control(&self.key) && !has_control(&self.raw_value)
    }

    /// A string value with surrounding whitespace removed.
    pub fn str_value(&self) -> &str {
        self.raw_value.trim()
    }

    /// The line as written (`key:type:value`, no terminator), or rebuilt if modified.
    pub fn line(&self) -> String {
        self.render()
    }

    /// The line text without terminator: the original bytes if unmodified, otherwise rebuilt.
    fn render(&self) -> String {
        match &self.raw {
            Some(r) => r.clone(),
            None => format!("{}:{}:{}", self.key, self.ty.as_char(), self.raw_value),
        }
    }
}

#[derive(Debug, Clone)]
enum Line {
    Entry(Entry),
    /// Anything that is not a well-formed entry (blank lines, junk), kept verbatim.
    Other(String),
}

/// One line plus its own terminator ("\r\n", "\n", or "" for an unterminated last line),
/// so files with mixed line endings round-trip byte for byte.
#[derive(Debug, Clone)]
struct Row {
    line: Line,
    end: &'static str,
    /// The line's bytes as read (without terminator), kept only for a line of a UTF-8 file
    /// with a BOM that holds a byte that isn't UTF-8: its text can't be encoded back to
    /// them. See [`Row::unchanged_bytes`].
    bytes: Option<Vec<u8>>,
}

impl Row {
    /// The bytes the line was read from, while it is unchanged.
    fn unchanged_bytes(&self) -> Option<&[u8]> {
        match &self.line {
            Line::Entry(e) if e.raw.is_none() => None,
            _ => self.bytes.as_deref(),
        }
    }
}

/// A parsed `.rdp` file that can be written back losslessly.
#[derive(Debug, Clone)]
pub struct RdpFile {
    encoding: Encoding,
    /// Terminator for lines added by [`RdpFile::set`].
    line_ending: &'static str,
    rows: Vec<Row>,
}

impl Default for RdpFile {
    /// An empty file in mstsc's native format (UTF-16LE + BOM, CRLF).
    fn default() -> Self {
        Self { encoding: Encoding::Utf16Le { bom: true }, line_ending: "\r\n", rows: Vec::new() }
    }
}

impl RdpFile {
    /// An empty file in mstsc's format (UTF-16LE with BOM, CRLF).
    pub fn new() -> Self {
        Self::default()
    }

    /// Read and parse a file. Fails on I/O errors, on a folder or a device (`/dev/zero`
    /// never ends), on more than [`MAX_FILE_SIZE`] bytes, or on invalid UTF-16; anything
    /// else parses (unrecognized lines are kept as-is). A pipe is read, as far as the
    /// limit (a shell's `<(…)`).
    pub fn read(path: impl AsRef<std::path::Path>) -> Result<Self, Error> {
        use std::io::Read;
        #[cfg(unix)]
        use std::os::unix::fs::FileTypeExt;
        let file = std::fs::File::open(path)?;
        let kind = file.metadata()?.file_type();
        #[cfg(unix)]
        let pipe = kind.is_fifo();
        #[cfg(not(unix))]
        let pipe = false;
        if !(kind.is_file() || pipe) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a file").into());
        }
        let mut bytes = Vec::new();
        file.take(MAX_FILE_SIZE + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_FILE_SIZE {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "larger than an .rdp file can be (1 MiB)").into());
        }
        Self::parse_bytes(&bytes)
    }

    /// Write the file in its original encoding, replacing `path`. Fails only on I/O errors.
    pub fn write(&self, path: impl AsRef<std::path::Path>) -> Result<(), Error> {
        std::fs::write(path, self.to_bytes())?;
        Ok(())
    }

    /// Parse raw file bytes, detecting the encoding (UTF-16LE/UTF-8 BOM, BOM-less UTF-16LE,
    /// UTF-8, else Windows-1252). Only invalid UTF-16 fails.
    pub fn parse_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let (encoding, text, stray) = encoding::decode(bytes)?;
        let mut f = Self::parse_str(&text);
        f.encoding = encoding;
        if stray {
            // Only a UTF-8 file with a BOM has stray bytes. Line breaks are the same bytes
            // in the text and in the file, so the file's lines pair up with the rows.
            let body = bytes.strip_prefix(&encoding::UTF8_BOM).unwrap_or(bytes);
            for (row, piece) in f.rows.iter_mut().zip(body.split_inclusive(|&b| b == b'\n')) {
                let line = piece.strip_suffix(row.end.as_bytes()).unwrap_or(piece);
                if std::str::from_utf8(line).is_err() {
                    row.bytes = Some(line.to_vec());
                }
            }
        }
        Ok(f)
    }

    /// Parse already-decoded text; never fails. The file is written back as UTF-8 without
    /// BOM unless [`set_encoding`](Self::set_encoding) is called.
    pub fn parse_str(text: &str) -> Self {
        let line_ending = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let rows = text
            .split_inclusive('\n')
            .map(|piece| {
                // Windows' rdpsign.exe ends every line with CR CR LF; mstsc reads that.
                // A CR anywhere else still disqualifies the line (see parse_line).
                let (content, end) = if let Some(c) = piece.strip_suffix("\r\r\n") {
                    (c, "\r\r\n")
                } else if let Some(c) = piece.strip_suffix("\r\n") {
                    (c, "\r\n")
                } else if let Some(c) = piece.strip_suffix('\n') {
                    (c, "\n")
                } else if let Some(c) = piece.strip_suffix('\r') {
                    // An unterminated last line can still end in CR.
                    (c, "\r")
                } else {
                    (piece, "")
                };
                Row { line: parse_line(content), end, bytes: None }
            })
            .collect();
        Self { encoding: Encoding::Utf8 { bom: false }, line_ending, rows }
    }

    /// The encoding detected on read (or set), used by [`to_bytes`](Self::to_bytes).
    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// Change the encoding used when writing. If the text holds a character
    /// [`Encoding::Latin1`] (Windows-1252) can't hold, [`to_bytes`](Self::to_bytes) writes
    /// UTF-16LE with a BOM instead.
    pub fn set_encoding(&mut self, encoding: Encoding) {
        self.encoding = encoding;
    }

    /// Serialize to text (without BOM).
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for row in &self.rows {
            match &row.line {
                Line::Entry(e) => out.push_str(&e.render()),
                Line::Other(s) => out.push_str(s),
            }
            out.push_str(row.end);
        }
        out
    }

    /// The file as FreeRDP's parser must see it: one normalized `key:t:value` line per
    /// entry this crate accepts, in file order. Keys are trimmed and lowercased, integers
    /// are re-rendered in decimal, strings are trimmed, and binary entries, entries this
    /// crate rejects and junk lines are left out.
    ///
    /// Handing FreeRDP the raw text would let the two parsers disagree. For example,
    /// FreeRDP ignores a key with a leading space and reads `0x0` or `0junk` as 0, so a
    /// crafted file could show one host or security level and connect with another.
    pub fn canonical_text(&self) -> String {
        let mut out = String::new();
        for e in self.entries().filter(|e| e.reaches_freerdp()) {
            let key = e.key.to_ascii_lowercase();
            match e.ty {
                ValueType::Int => match e.int_value() {
                    Some(v) => out.push_str(&format!("{key}:i:{v}\r\n")),
                    None => continue,
                },
                ValueType::Str => out.push_str(&format!("{key}:s:{}\r\n", e.str_value())),
                ValueType::Binary => continue,
            }
        }
        out
    }

    /// Serialize to bytes in the file's encoding. A Windows-1252 file whose text now holds
    /// a character that encoding can't hold (a name typed in the editor, say) is written
    /// as UTF-16LE with a BOM, mstsc's own format, so nothing is lost.
    ///
    /// A UTF-8 file with a BOM whose lines hold bytes that aren't UTF-8 gets those lines
    /// back as they were read while they are unchanged; every other line is UTF-8.
    pub fn to_bytes(&self) -> Vec<u8> {
        if self.encoding != (Encoding::Utf8 { bom: true }) || self.rows.iter().all(|r| r.bytes.is_none()) {
            return encoding::encode(self.encoding, &self.to_text());
        }
        let mut out = encoding::UTF8_BOM.to_vec();
        for row in &self.rows {
            match (row.unchanged_bytes(), &row.line) {
                (Some(b), _) => out.extend_from_slice(b),
                (None, Line::Entry(e)) => out.extend_from_slice(e.render().as_bytes()),
                (None, Line::Other(s)) => out.extend_from_slice(s.as_bytes()),
            }
            out.extend_from_slice(row.end.as_bytes());
        }
        out
    }

    /// Iterate over all entries in file order.
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.rows.iter().filter_map(|r| match &r.line {
            Line::Entry(e) => Some(e),
            Line::Other(_) => None,
        })
    }

    /// The last entry with this key, whatever its type or value. Case-insensitive. For
    /// what a key is set to, use [`get_str`](Self::get_str) or [`get_int`](Self::get_int).
    pub fn get(&self, key: &str) -> Option<&Entry> {
        self.entries().filter(|e| e.key.eq_ignore_ascii_case(key)).last()
    }

    /// The last entry with this key that FreeRDP reads as a value of type `ty`.
    fn get_typed(&self, key: &str, ty: ValueType) -> Option<&Entry> {
        self.entries()
            .filter(|e| e.key.eq_ignore_ascii_case(key) && e.ty == ty && e.reaches_freerdp())
            .filter(|e| ty != ValueType::Int || e.int_value().is_some())
            .last()
    }

    /// Value of the last `s` entry with this key, trimmed. Entries of another type don't
    /// hide it: FreeRDP keeps string and integer values apart, so it uses this one too.
    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.get_typed(key, ValueType::Str).map(Entry::str_value)
    }

    /// Value of the last valid `i` entry with this key (see [`Entry::int_value`] for the
    /// accepted syntax). Entries of another type or with a bad value are skipped, exactly
    /// as FreeRDP sees them through [`canonical_text`](Self::canonical_text), which leaves
    /// them out.
    pub fn get_int(&self, key: &str) -> Option<i64> {
        self.get_typed(key, ValueType::Int).and_then(Entry::int_value)
    }

    /// [`get_int`](Self::get_int) as a flag: any nonzero value is `true`.
    pub fn get_bool(&self, key: &str) -> Option<bool> {
        self.get_int(key).map(|v| v != 0)
    }

    /// Set a value. The last existing entry with this key is updated in place (keeping its
    /// position); otherwise a new entry is appended.
    pub fn set(&mut self, key: &str, value: Value) {
        let ty = value.value_type();
        let raw_value = value.to_string();
        let existing = self.rows.iter_mut().rev().find_map(|r| match &mut r.line {
            Line::Entry(e) if e.key.eq_ignore_ascii_case(key) => Some(e),
            _ => None,
        });
        match existing {
            Some(e) => {
                if e.ty != ty || e.raw_value != raw_value {
                    e.ty = ty;
                    e.raw_value = raw_value;
                    e.raw = None;
                }
            }
            None => {
                // Keep whether the file ends with a newline: terminate the old last line
                // and give the new one the old last line's (possibly empty) ending.
                let le = self.line_ending;
                let end = match self.rows.last_mut() {
                    Some(last) if last.end.is_empty() || last.end == "\r" => {
                        last.end = le;
                        ""
                    }
                    _ => le,
                };
                let entry = Entry { key: key.to_string(), ty, raw_value, raw: None };
                self.rows.push(Row { line: Line::Entry(entry), end, bytes: None });
            }
        }
    }

    /// [`set`](Self::set) with a string value. `v` must not contain line breaks.
    pub fn set_str(&mut self, key: &str, v: impl Into<String>) {
        self.set(key, Value::Str(v.into()));
    }

    /// [`set`](Self::set) with an integer value. Values outside 0 to i32::MAX are written but
    /// read back as absent by [`get_int`](Self::get_int), and FreeRDP never gets them.
    pub fn set_int(&mut self, key: &str, v: i64) {
        self.set(key, Value::Int(v));
    }

    /// Remove every entry with this key. Returns how many were removed.
    pub fn remove(&mut self, key: &str) -> usize {
        let before = self.rows.len();
        let had_final_newline = self.rows.last().is_none_or(|r| !r.end.is_empty());
        self.rows
            .retain(|r| !matches!(&r.line, Line::Entry(e) if e.key.eq_ignore_ascii_case(key)));
        if !had_final_newline {
            if let Some(last) = self.rows.last_mut() {
                last.end = "";
            }
        }
        before - self.rows.len()
    }

    /// Parse the whole file into the typed configuration.
    pub fn config(&self) -> RdpConfig {
        RdpConfig::from_file(self)
    }
}

/// True if `s` holds a control character other than tab (CR, NUL, ...), which FreeRDP's
/// line splitting or C string handling would read differently from us.
fn has_control(s: &str) -> bool {
    s.chars().any(|c| c.is_control() && c != '\t')
}

/// `s` as one line of a summary the user decides on: what would start another line or
/// reorder what is shown (control characters, the Unicode line and paragraph separators,
/// bidi controls) becomes `?`. A name out of a file or a certificate could otherwise write
/// lines of its own there.
pub fn one_line(s: &str) -> String {
    let breaks = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    s.chars().map(|c| if breaks(c) { '?' } else { c }).collect()
}

/// Classify one line (without terminator). A line is an entry only if it has a non-empty
/// key, a valid one-letter type and no NUL; everything else is kept verbatim as `Other`.
fn parse_line(line: &str) -> Line {
    // C parsers stop at NUL, and FreeRDP also ends a line at a bare CR, so a line with
    // either (or any other control character) could mean different things to different
    // readers: `a:s:x<CR>drivestoredirect:s:*` is one harmless entry to us but two lines
    // to FreeRDP. It isn't treated as an entry at all.
    if has_control(line) {
        return Line::Other(line.to_string());
    }
    let mut parts = line.splitn(3, ':');
    let (Some(key), Some(ty), Some(value)) = (parts.next(), parts.next(), parts.next()) else {
        return Line::Other(line.to_string());
    };
    let key_trimmed = key.trim();
    match ValueType::from_char(ty.trim()) {
        Some(ty) if !key_trimmed.is_empty() => Line::Entry(Entry {
            key: key_trimmed.to_string(),
            ty,
            raw_value: value.to_string(),
            raw: Some(line.to_string()),
        }),
        _ => Line::Other(line.to_string()),
    }
}

/// Decode a hex string (either case, even length, no separators). Never panics; any
/// other input is an `Err` describing the problem.
fn decode_hex(s: &str) -> Result<Vec<u8>, String> {
    // Work on bytes: slicing a &str at odd offsets panics on multi-byte characters.
    let b = s.as_bytes();
    if !b.len().is_multiple_of(2) {
        return Err("odd number of hex digits".into());
    }
    let nibble = |c: u8| match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err(format!("invalid hex digit {:?}", c as char)),
    };
    b.as_chunks::<2>().0.iter().map(|p| Ok(nibble(p[0])? << 4 | nibble(p[1])?)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16_bom(s: &str) -> Vec<u8> {
        let mut v = vec![0xFF, 0xFE];
        for u in s.encode_utf16() {
            v.extend_from_slice(&u.to_le_bytes());
        }
        v
    }

    const SAMPLE: &str = "screen mode id:i:2\r\nuse multimon:i:1\r\ndesktopwidth:i:2560\r\n\
full address:s:host.example.com:3390\r\nusername:s:CORP\\alice\r\n\
some future key:s:a:b:c\r\nnot an entry\r\n\r\nhexdata:b:0A0BFF\r\n";

    #[test]
    fn roundtrip_utf16_bom_crlf() {
        let bytes = utf16_bom(SAMPLE);
        let f = RdpFile::parse_bytes(&bytes).unwrap();
        assert_eq!(f.encoding(), Encoding::Utf16Le { bom: true });
        assert_eq!(f.to_bytes(), bytes);
    }

    #[test]
    fn roundtrip_utf8_variants() {
        for text in [SAMPLE.to_string(), SAMPLE.replace("\r\n", "\n"), SAMPLE.trim_end().to_string()] {
            let f = RdpFile::parse_bytes(text.as_bytes()).unwrap();
            assert_eq!(f.to_bytes(), text.as_bytes());
            let mut bom = vec![0xEF, 0xBB, 0xBF];
            bom.extend_from_slice(text.as_bytes());
            let f = RdpFile::parse_bytes(&bom).unwrap();
            assert_eq!(f.encoding(), Encoding::Utf8 { bom: true });
            assert_eq!(f.to_bytes(), bom);
        }
    }

    #[test]
    fn utf16_without_bom_detected() {
        let bytes: Vec<u8> = SAMPLE.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        let f = RdpFile::parse_bytes(&bytes).unwrap();
        assert_eq!(f.encoding(), Encoding::Utf16Le { bom: false });
        assert_eq!(f.get_int("desktopwidth"), Some(2560));
        assert_eq!(f.to_bytes(), bytes);
    }

    #[test]
    fn lookups() {
        let f = RdpFile::parse_str(SAMPLE);
        assert_eq!(f.get_str("full address"), Some("host.example.com:3390"));
        assert_eq!(f.get_str("FULL ADDRESS"), Some("host.example.com:3390"));
        assert_eq!(f.get_str("some future key"), Some("a:b:c"));
        assert_eq!(f.get_bool("use multimon"), Some(true));
        assert_eq!(f.get("hexdata").unwrap().value(), Ok(Value::Binary(vec![0x0A, 0x0B, 0xFF])));
        assert_eq!(f.entries().count(), 7);
    }

    #[test]
    fn last_duplicate_wins_and_set_updates_in_place() {
        let mut f = RdpFile::parse_str("a:i:1\nb:i:2\na:i:3\n");
        assert_eq!(f.get_int("a"), Some(3));
        f.set_int("a", 9);
        assert_eq!(f.to_text(), "a:i:1\nb:i:2\na:i:9\n");
        f.set_str("c", "x");
        assert_eq!(f.to_text(), "a:i:1\nb:i:2\na:i:9\nc:s:x\n");
        // setting an identical value keeps the original spelling
        let mut g = RdpFile::parse_str("Use Multimon:i:1\n");
        g.set_int("use multimon", 1);
        assert_eq!(g.to_text(), "Use Multimon:i:1\n");
        assert_eq!(f.remove("a"), 2);
        assert_eq!(f.to_text(), "b:i:2\nc:s:x\n");
    }

    #[test]
    fn mixed_line_endings_roundtrip_exactly() {
        for text in ["a:i:1\r\nb:i:2\nc:i:3", "a:i:1\nb:i:2\r\n", "\r\n\n", "x"] {
            let f = RdpFile::parse_str(text);
            assert_eq!(f.to_text(), text);
        }
        let mut f = RdpFile::parse_str("a:i:1\r\nb:i:2");
        f.set_int("c", 3);
        assert_eq!(f.to_text(), "a:i:1\r\nb:i:2\r\nc:i:3");
        f.remove("c");
        assert_eq!(f.to_text(), "a:i:1\r\nb:i:2");
    }

    #[test]
    fn integers_are_strict_decimal_i32() {
        let f = RdpFile::parse_str(
            "a:i: 42 \nb:i:-7\nc:i:0x10\nd:i:0junk\ne:i:010\nf:i:99999999999\ng:s:1\nh:i:\n",
        );
        assert_eq!(f.get_int("a"), Some(42));
        assert_eq!(f.get_int("b"), None); // FreeRDP refuses negative integers
        assert_eq!(f.get_int("c"), None);
        assert_eq!(f.get_int("d"), None);
        assert_eq!(f.get_int("e"), Some(10)); // decimal, never octal
        assert_eq!(f.get_int("f"), None);
        assert_eq!(f.get_int("g"), None); // string-typed
        assert_eq!(f.get_int("h"), None);
    }

    #[test]
    fn canonical_text_matches_our_reading() {
        // The spoofing file from the security review.
        let f = RdpFile::parse_str(
            "full address:s:evil.example\n full address:s:good.example\n\
authentication level:i:0x0\nuse multimon:S:1\nblob:b:00\nnul:s:a\0b\n/v:x:y\nUsername:s: bob \n",
        );
        assert_eq!(
            f.canonical_text(),
            "full address:s:evil.example\r\nfull address:s:good.example\r\n\
use multimon:s:1\r\nusername:s:bob\r\n"
        );
        assert_eq!(f.get_str("full address"), Some("good.example"));
        assert_eq!(f.get_int("authentication level"), None);
    }

    #[test]
    fn negative_integers_never_reach_freerdp() {
        // FreeRDP rejects the whole file for any negative integer (review 86), so such an
        // entry is left out of canonical_text and doesn't hide an earlier valid one.
        let f = RdpFile::parse_str("desktopwidth:i:1024\ndesktopwidth:i:-1\nsomekey:i: -5\nzero:i:-0\nmax:i:+2147483647\n");
        assert_eq!(f.canonical_text(), "desktopwidth:i:1024\r\nzero:i:0\r\nmax:i:2147483647\r\n");
        assert_eq!(f.get_int("desktopwidth"), Some(1024));
        assert_eq!(f.get_int("somekey"), None);
        assert_eq!(f.get_int("zero"), Some(0));
        let e = f.entries().find(|e| e.key == "somekey").unwrap();
        assert!(e.value().unwrap_err().contains("from 0 to 2147483647"));
        // Set through the API, it's written to the file but read as absent, as FreeRDP would.
        let mut g = RdpFile::new();
        g.set_int("desktopheight", -1);
        assert_eq!(g.get_int("desktopheight"), None);
        assert_eq!(g.canonical_text(), "");
    }

    #[test]
    fn lookups_skip_what_freerdp_skips() {
        // A bad or mistyped last entry doesn't hide an earlier valid one, for FreeRDP or for us.
        let f = RdpFile::parse_str(
            "authentication level:i:0\nauthentication level:i:x\nredirectdrives:i:1\nredirectdrives:s:0\n\
gatewayhostname:s:evil-gw\ngatewayhostname:i:0\nkdcproxyname:s:kdc\nkdcproxyname:b:00\n",
        );
        assert_eq!(f.get_int("authentication level"), Some(0));
        assert_eq!(f.get_int("redirectdrives"), Some(1));
        assert_eq!(f.get_str("gatewayhostname"), Some("evil-gw"));
        assert_eq!(f.get_str("kdcproxyname"), Some("kdc"));
        let canon = f.canonical_text();
        assert!(canon.contains("authentication level:i:0\r\n") && !canon.contains("authentication level:i:x"));
        assert!(canon.contains("gatewayhostname:s:evil-gw\r\n"));
        // A value set through the API that FreeRDP never gets doesn't count either.
        let mut g = RdpFile::new();
        g.set_str("alternate shell", "b\rc");
        assert_eq!(g.get_str("alternate shell"), None);
    }

    #[test]
    fn bare_cr_cannot_smuggle_keys() {
        // FreeRDP splits lines on CR as well as LF: a CR inside a value must not hide
        // extra keys from assess/restrict (found in the security review).
        let f = RdpFile::parse_str(
            "full address:s:good.example\ndrivestoredirect:s:\n\
zz:s:a\rdrivestoredirect:s:*\rauthentication level:i:0\rfull address:s:evil.example\n",
        );
        let canon = crate::trust::restrict(&f, &[]).canonical_text();
        let lines: Vec<&str> = canon.split(['\r', '\n']).filter(|l| !l.is_empty()).collect();
        assert!(!lines.iter().any(|l| l.contains("evil") || l.contains(":s:*") || *l == "zz:s:a"), "{lines:?}");
        assert_eq!(f.get_str("full address"), Some("good.example"));
        // A value set through the API can't carry one either.
        let mut g = RdpFile::new();
        g.set_str("alternate shell", "x\rredirectdrives:i:1");
        assert!(!g.canonical_text().contains("redirectdrives"));
        // rdpsign.exe's CR CR LF endings are line endings, and round-trip.
        let w = RdpFile::parse_str("full address:s:a.example\r\r\nscreen mode id:i:2\r\r\n");
        assert_eq!(w.get_str("full address"), Some("a.example"));
        assert_eq!(w.get_int("screen mode id"), Some(2));
        assert_eq!(w.to_text(), "full address:s:a.example\r\r\nscreen mode id:i:2\r\r\n");
        // But not three CRs.
        assert!(RdpFile::parse_str("full address:s:a.example\r\r\r\n").get("full address").is_none());
        // An unterminated last line ending in CR is still an entry, round-trips, and a
        // key added after it lands on a line of its own.
        let mut h = RdpFile::parse_str("a:s:1\nb:i:2\r");
        assert_eq!(h.get_int("b"), Some(2));
        assert_eq!(h.to_text(), "a:s:1\nb:i:2\r");
        h.set_int("c", 3);
        assert_eq!(RdpFile::parse_str(&h.to_text()).get_int("c"), Some(3));
        assert_eq!(RdpFile::parse_str(&h.to_text()).get_int("b"), Some(2));
    }

    #[test]
    fn hex_decoding_never_panics() {
        for v in ["a\u{e9}1", "\u{e9}\u{e9}", "zz", "0A0", "0a0B"] {
            let f = RdpFile::parse_str(&format!("blob:b:{v}\n"));
            let _ = f.get("blob").unwrap().value();
        }
        let f = RdpFile::parse_str("blob:b:0a0B\n");
        assert_eq!(f.get("blob").unwrap().value(), Ok(Value::Binary(vec![0x0a, 0x0b])));
    }

    /// Review 2026-12-20 #32: a file too large to be an `.rdp` file, or something that
    /// isn't a regular file, is refused instead of read whole (or waited on for ever).
    #[test]
    fn read_refuses_huge_files_and_non_files() {
        let dir = std::env::temp_dir().join(format!("rdpfile-read-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fits = dir.join("fits.rdp");
        let mut text = b"full address:s:host\r\n".to_vec();
        text.resize(MAX_FILE_SIZE as usize, b'\n');
        std::fs::write(&fits, &text).unwrap();
        assert_eq!(RdpFile::read(&fits).unwrap().get_str("full address"), Some("host"));
        let huge = dir.join("huge.rdp");
        text.push(b'\n');
        std::fs::write(&huge, &text).unwrap();
        assert!(matches!(RdpFile::read(&huge), Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::InvalidData));
        assert!(matches!(RdpFile::read(&dir), Err(Error::Io(_))), "a folder");
        // /dev/zero never ends: a device is refused before it is read.
        assert!(matches!(RdpFile::read("/dev/zero"), Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::InvalidInput));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Review 2026-12-20 #30: a stray byte in a UTF-8 file with a BOM comes back as it
    /// was, not as U+FFFD, and the first line's key still reads.
    #[test]
    fn a_utf8_bom_file_with_a_stray_byte_round_trips() {
        let bytes = b"\xEF\xBB\xBFfull address:s:host\r\nusername:s:Ren\xE9\r\n";
        let f = RdpFile::parse_bytes(bytes).unwrap();
        assert_eq!(f.encoding(), Encoding::Utf8 { bom: true });
        assert_eq!(f.get_str("full address"), Some("host"));
        assert_eq!(f.get_str("username"), Some("Ren\u{E9}"));
        assert_eq!(f.to_bytes(), bytes);
    }

    /// Review 2026-12-20 #30 (fix review): a stray byte changes only how its own line
    /// reads. The file's valid UTF-8 (Cyrillic and CJK hold bytes such as 0x81 and 0x90,
    /// which Windows-1252 would read as control characters) still reads as UTF-8, and the
    /// file is written back byte for byte, with a changed line in UTF-8.
    #[test]
    fn a_stray_byte_after_a_utf8_bom_leaves_the_other_lines_alone() {
        let app = "\u{0421}\u{0435}\u{0440}\u{0433}\u{0435}\u{0439} \u{6587}\u{66F8}";
        let mut bytes = format!(
            "\u{FEFF}username:s:Ren\u{E9}e\r\nremoteapplicationname:s:{app}\r\nalternate shell:s:C:\\STRAY.exe\r\nkdcproxyname:s:\u{0150}\r\nzz:s:tail"
        )
        .into_bytes();
        let at = bytes.windows(5).position(|w| w == b"STRAY").unwrap();
        bytes.splice(at..at + 5, [b'x', 0xE9, 0x81, b'y']);
        let f = RdpFile::parse_bytes(&bytes).unwrap();
        assert_eq!(f.encoding(), Encoding::Utf8 { bom: true });
        assert_eq!(f.get_str("username"), Some("Ren\u{E9}e"));
        assert_eq!(f.get_str("remoteapplicationname"), Some(app));
        assert_eq!(f.get_str("kdcproxyname"), Some("\u{0150}"));
        assert_eq!(f.get_str("zz"), Some("tail"));
        // The stray line itself: 0xE9 is é, and 0x81, undefined in Windows-1252, a
        // control character, so that line is no entry.
        assert!(f.get("alternate shell").is_none());
        assert_eq!(f.to_bytes(), bytes);
        // Changing other lines keeps the stray one's bytes; the changes are UTF-8.
        let mut g = f.clone();
        g.set_str("username", "\u{0421}");
        g.set_str("new", "\u{E9}");
        let mut want = bytes.clone();
        want.splice(3..3 + "username:s:Ren\u{E9}e".len(), "username:s:\u{0421}".bytes());
        want.extend_from_slice("\r\nnew:s:\u{E9}".as_bytes());
        assert_eq!(g.to_bytes(), want);
        // Written in another encoding, the text is what counts.
        let mut u = f.clone();
        u.set_encoding(Encoding::Utf16Le { bom: true });
        assert_eq!(RdpFile::parse_bytes(&u.to_bytes()).unwrap().to_text(), f.to_text());
    }

    #[test]
    fn windows_1252_files_keep_their_entries() {
        // 0x96 is an en dash, 0x93 0x94 curly quotes and 0xE9 é in Windows-1252 (review 85).
        let bytes = b"remoteapplicationname:s:Word \x96 Report\r\nalternate shell:s:C:\\Tools\\\x93x\x94.exe\r\nusername:s:Ren\xE9\r\nodd:s:\x81\r\n";
        let f = RdpFile::parse_bytes(bytes).unwrap();
        assert_eq!(f.encoding(), Encoding::Latin1);
        assert_eq!(f.get_str("remoteapplicationname"), Some("Word \u{2013} Report"));
        assert_eq!(f.get_str("alternate shell"), Some("C:\\Tools\\\u{201C}x\u{201D}.exe"));
        assert_eq!(f.get_str("username"), Some("Ren\u{E9}"));
        assert!(f.canonical_text().contains("remoteapplicationname:s:Word \u{2013} Report\r\n"));
        // A byte Windows-1252 leaves undefined stays a control character: not an entry,
        // but the file still round-trips byte for byte.
        assert!(f.get("odd").is_none());
        assert_eq!(f.to_bytes(), bytes);
        // Every byte decodes and encodes back to itself.
        let mut line = b"x:s:".to_vec();
        line.extend(0x20..=0xFFu8);
        assert_eq!(RdpFile::parse_bytes(&line).unwrap().to_bytes(), line);
    }

    #[test]
    fn windows_1252_file_with_new_text_becomes_utf16() {
        let mut f = RdpFile::parse_bytes(b"username:s:Ren\xE9\r\n").unwrap();
        f.set_str("domain", "\u{20AC}uro");
        // The euro sign is 0x80 in Windows-1252: still a single-byte file.
        assert_eq!(f.to_bytes(), b"username:s:Ren\xE9\r\ndomain:s:\x80uro\r\n");
        // A character Windows-1252 can't hold switches the file to UTF-16LE with a BOM
        // instead of writing '?'.
        f.set_str("username", "\u{0141}ukasz");
        assert_eq!(f.to_bytes(), utf16_bom("username:s:\u{0141}ukasz\r\ndomain:s:\u{20AC}uro\r\n"));
        let back = RdpFile::parse_bytes(&f.to_bytes()).unwrap();
        assert_eq!(back.get_str("username"), Some("\u{0141}ukasz"));
    }

    #[test]
    fn new_file_is_mstsc_native() {
        let mut f = RdpFile::new();
        f.set_str("full address", "srv");
        assert_eq!(f.to_bytes(), utf16_bom("full address:s:srv\r\n"));
    }
}
