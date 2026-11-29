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
pub mod keys;

pub use config::*;
pub use encoding::Encoding;

use std::fmt;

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
    fn from_char(c: &str) -> Option<Self> {
        match c {
            "s" | "S" => Some(Self::Str),
            "i" | "I" => Some(Self::Int),
            "b" | "B" => Some(Self::Binary),
            _ => None,
        }
    }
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
    pub fn value_type(&self) -> ValueType {
        match self {
            Value::Str(_) => ValueType::Str,
            Value::Int(_) => ValueType::Int,
            Value::Binary(_) => ValueType::Binary,
        }
    }
}

impl fmt::Display for Value {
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
    /// Parse the value according to its declared type.
    pub fn value(&self) -> Result<Value, String> {
        match self.ty {
            ValueType::Str => Ok(Value::Str(self.raw_value.clone())),
            ValueType::Int => self
                .raw_value
                .trim()
                .parse::<i64>()
                .map(Value::Int)
                .map_err(|e| e.to_string()),
            ValueType::Binary => decode_hex(self.raw_value.trim()).map(Value::Binary),
        }
    }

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

/// A parsed `.rdp` file that can be written back losslessly.
#[derive(Debug, Clone)]
pub struct RdpFile {
    encoding: Encoding,
    line_ending: &'static str,
    trailing_newline: bool,
    lines: Vec<Line>,
}

impl Default for RdpFile {
    /// An empty file in mstsc's native format (UTF-16LE + BOM, CRLF).
    fn default() -> Self {
        Self {
            encoding: Encoding::Utf16Le { bom: true },
            line_ending: "\r\n",
            trailing_newline: true,
            lines: Vec::new(),
        }
    }
}

impl RdpFile {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn read(path: impl AsRef<std::path::Path>) -> Result<Self, Error> {
        Self::parse_bytes(&std::fs::read(path)?)
    }

    pub fn write(&self, path: impl AsRef<std::path::Path>) -> Result<(), Error> {
        std::fs::write(path, self.to_bytes())?;
        Ok(())
    }

    /// Parse raw file bytes, detecting the encoding.
    pub fn parse_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let (encoding, text) = encoding::decode(bytes)?;
        let mut f = Self::parse_str(&text);
        f.encoding = encoding;
        Ok(f)
    }

    /// Parse already-decoded text. The file is written back as UTF-8 without BOM
    /// unless [`set_encoding`](Self::set_encoding) is called.
    pub fn parse_str(text: &str) -> Self {
        let line_ending = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let trailing_newline = text.ends_with('\n');
        let body = text
            .strip_suffix(line_ending)
            .or_else(|| text.strip_suffix('\n'))
            .unwrap_or(text);
        let lines = if text.is_empty() {
            Vec::new()
        } else {
            body.split('\n')
                .map(|l| parse_line(l.strip_suffix('\r').unwrap_or(l)))
                .collect()
        };
        Self {
            encoding: Encoding::Utf8 { bom: false },
            line_ending,
            trailing_newline,
            lines,
        }
    }

    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    pub fn set_encoding(&mut self, encoding: Encoding) {
        self.encoding = encoding;
    }

    /// Serialize to text (without BOM).
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for (i, line) in self.lines.iter().enumerate() {
            if i > 0 {
                out.push_str(self.line_ending);
            }
            match line {
                Line::Entry(e) => out.push_str(&e.render()),
                Line::Other(s) => out.push_str(s),
            }
        }
        if self.trailing_newline && !self.lines.is_empty() {
            out.push_str(self.line_ending);
        }
        out
    }

    /// Serialize to bytes in the file's encoding.
    pub fn to_bytes(&self) -> Vec<u8> {
        encoding::encode(self.encoding, &self.to_text())
    }

    /// Iterate over all entries in file order.
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.lines.iter().filter_map(|l| match l {
            Line::Entry(e) => Some(e),
            Line::Other(_) => None,
        })
    }

    /// The last entry with this key (mstsc uses the last one if a key repeats). Case-insensitive.
    pub fn get(&self, key: &str) -> Option<&Entry> {
        self.entries().filter(|e| e.key.eq_ignore_ascii_case(key)).last()
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.get(key).map(|e| e.raw_value.as_str())
    }

    /// Integer value. A string-typed entry that holds a number is accepted too, as mstsc does.
    pub fn get_int(&self, key: &str) -> Option<i64> {
        self.get(key).and_then(|e| e.raw_value.trim().parse().ok())
    }

    pub fn get_bool(&self, key: &str) -> Option<bool> {
        self.get_int(key).map(|v| v != 0)
    }

    /// Set a value. The last existing entry with this key is updated in place (keeping its
    /// position); otherwise a new entry is appended.
    pub fn set(&mut self, key: &str, value: Value) {
        let ty = value.value_type();
        let raw_value = value.to_string();
        let existing = self.lines.iter_mut().rev().find_map(|l| match l {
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
            None => self.lines.push(Line::Entry(Entry {
                key: key.to_string(),
                ty,
                raw_value,
                raw: None,
            })),
        }
    }

    pub fn set_str(&mut self, key: &str, v: impl Into<String>) {
        self.set(key, Value::Str(v.into()));
    }

    pub fn set_int(&mut self, key: &str, v: i64) {
        self.set(key, Value::Int(v));
    }

    /// Remove every entry with this key. Returns how many were removed.
    pub fn remove(&mut self, key: &str) -> usize {
        let before = self.lines.len();
        self.lines
            .retain(|l| !matches!(l, Line::Entry(e) if e.key.eq_ignore_ascii_case(key)));
        before - self.lines.len()
    }

    /// Parse the whole file into the typed configuration.
    pub fn config(&self) -> RdpConfig {
        RdpConfig::from_file(self)
    }
}

fn parse_line(line: &str) -> Line {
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

fn decode_hex(s: &str) -> Result<Vec<u8>, String> {
    if s.len() % 2 != 0 {
        return Err("odd number of hex digits".into());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|e| e.to_string()))
        .collect()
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
    fn new_file_is_mstsc_native() {
        let mut f = RdpFile::new();
        f.set_str("full address", "srv");
        assert_eq!(f.to_bytes(), utf16_bom("full address:s:srv\r\n"));
    }
}
