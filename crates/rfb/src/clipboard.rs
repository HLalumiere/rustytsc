//! The Extended Clipboard (the community specification, "Extended Clipboard
//! Pseudo-Encoding"): the cut-text messages with a negative length carry flags that say
//! what to do (what each side can take, what its clipboard holds, a request for it,
//! the data) and with which formats: UTF-8 text, RTF, HTML, a Windows bitmap.
//!
//! We take nothing unasked (every size we name is 0, as the text recommends): the
//! server says what its clipboard holds, and the data comes when we ask.
use crate::decode::inflate::Inflater;
use crate::error::{protocol, Error, Result};
use crate::wire::Wire;
use std::io::Read;

/// The most bytes of one format we take, and the most of a message's compressed data.
pub const MAX_BYTES: usize = 16 << 20;

const CAPS: u32 = 1 << 24;
const REQUEST: u32 = 1 << 25;
const PEEK: u32 = 1 << 26;
const NOTIFY: u32 = 1 << 27;
const PROVIDE: u32 = 1 << 28;
const ACTIONS: u32 = 0xff00_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// UTF-8. On the wire its lines end in CR LF and a NUL ends it; here they end in LF.
    Text,
    /// Microsoft's Rich Text Format.
    Rtf,
    /// Microsoft's HTML clipboard format.
    Html,
    /// A Windows bitmap (a version 5 header and its pixels, no file header).
    Dib,
}

impl Format {
    pub const ALL: [Format; 4] = [Format::Text, Format::Rtf, Format::Html, Format::Dib];
    fn bit(self) -> u32 {
        1 << self as u32
    }
}

/// A set of formats.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Formats(u32);

impl Formats {
    pub const NONE: Formats = Formats(0);
    pub const ALL: Formats = Formats(0xf);
    pub fn of(formats: &[Format]) -> Self {
        Self(formats.iter().fold(0, |bits, f| bits | f.bit()))
    }
    pub fn has(self, format: Format) -> bool {
        self.0 & format.bit() != 0
    }
    /// The formats of both sets.
    pub fn and(self, other: Formats) -> Self {
        Self(self.0 & other.0)
    }
    /// The formats as the wire has them: a bit each, text the lowest.
    pub fn bits(self) -> u32 {
        self.0
    }
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
    pub fn iter(self) -> impl Iterator<Item = Format> {
        Format::ALL.into_iter().filter(move |f| self.has(*f))
    }
}

/// What one side takes of the Extended Clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub formats: Formats,
    /// It answers a request with the data.
    pub request: bool,
    /// It answers a peek with what its clipboard holds.
    pub peek: bool,
    /// It takes word of what the other clipboard holds.
    pub notify: bool,
    /// It takes data.
    pub provide: bool,
    /// The most bytes of each format (in [`Format::ALL`]'s order) it takes unasked.
    pub sizes: [u32; 4],
}

/// What we say we take: every format, every action, nothing unasked.
pub(crate) const OURS: Caps = Caps { formats: Formats::ALL, request: true, peek: true, notify: true, provide: true, sizes: [0; 4] };

/// A clipboard's content, in the formats it came or goes in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Clip {
    pub text: Option<String>,
    pub rtf: Option<Vec<u8>>,
    pub html: Option<Vec<u8>>,
    pub dib: Option<Vec<u8>>,
}

impl Clip {
    pub fn formats(&self) -> Formats {
        let has = [self.text.is_some(), self.rtf.is_some(), self.html.is_some(), self.dib.is_some()];
        Formats(Format::ALL.into_iter().zip(has).filter(|(_, has)| *has).fold(0, |bits, (f, _)| bits | f.bit()))
    }
}

/// An extended message, read.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Message {
    Caps(Caps),
    /// The sender wants these formats of our clipboard.
    Request(Formats),
    /// The sender wants to know what our clipboard holds.
    Peek,
    /// The sender's clipboard holds these formats.
    Notify(Formats),
    Provide(Clip),
    /// Data of this many bytes, past [`MAX_BYTES`]: read, and dropped.
    TooLong(usize),
}

/// Text off the wire: up to its NUL, its lines ending in LF.
fn text_in(bytes: &[u8]) -> String {
    let bytes = bytes.split(|b| *b == 0).next().unwrap_or_default();
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

/// Text for the wire: its lines ending in CR LF, and a NUL after it.
fn text_out(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() + 16);
    let mut before = 0;
    for b in text.bytes().filter(|b| *b != 0) {
        if b == b'\n' && before != b'\r' {
            out.push(b'\r');
        }
        out.push(b);
        before = b;
    }
    out.push(0);
    out
}

/// The rest of an extended message whose length field said `length` bytes (the flags
/// with them).
pub(crate) fn read<S: Read>(wire: &mut Wire<S>, length: usize) -> Result<Message> {
    const WHAT: &str = "a clipboard message";
    if length < 4 {
        return protocol(format!("a message of the Extended Clipboard too short for its flags ({length} of 4 bytes)"));
    }
    let (flags, rest) = (wire.u32(WHAT)?, length - 4);
    let formats = Formats(flags & Formats::ALL.0);
    // What the sender takes: a size for each format named, the lowest bit's first.
    if flags & CAPS != 0 {
        let named = (flags & 0xffff).count_ones() as usize;
        if rest != named * 4 {
            return protocol(format!("what the server's clipboard takes, with {rest} bytes for the sizes of {named} formats"));
        }
        let mut sizes = [0; 4];
        for bit in (0..16).filter(|bit| flags & 1 << bit != 0) {
            let size = wire.u32(WHAT)?;
            if let Some(slot) = sizes.get_mut(bit) {
                *slot = size;
            }
        }
        return Ok(Message::Caps(Caps {
            formats,
            request: flags & REQUEST != 0,
            peek: flags & PEEK != 0,
            notify: flags & NOTIFY != 0,
            provide: flags & PROVIDE != 0,
            sizes,
        }));
    }
    // Else one thing to do, and only data has bytes after the flags.
    let action = flags & ACTIONS;
    if matches!(action, REQUEST | PEEK | NOTIFY) && rest != 0 {
        return protocol(format!("a clipboard message with {rest} bytes after its flags ({flags:#010x}), where none belong"));
    }
    match action {
        REQUEST => Ok(Message::Request(formats)),
        PEEK => Ok(Message::Peek),
        NOTIFY => Ok(Message::Notify(formats)),
        PROVIDE => {
            if rest > MAX_BYTES + 1024 {
                wire.text(rest, 0, WHAT)?;
                return Ok(Message::TooLong(rest));
            }
            // A zlib stream of its own: for each format, its length and its bytes.
            let compressed = wire.text(rest, rest, WHAT)?;
            let mut stream = Inflater::default();
            let mut data = Wire::new(stream.reading(&compressed));
            let mut clip = Clip::default();
            for bit in (0..16).filter(|bit| flags & 1 << bit != 0) {
                let size = data.u32(WHAT).map_err(compressed_wrong)? as usize;
                if size > MAX_BYTES {
                    return Ok(Message::TooLong(size));
                }
                let bytes = data.text(size, if bit < 4 { size } else { 0 }, WHAT).map_err(compressed_wrong)?;
                match bit {
                    0 => clip.text = Some(text_in(&bytes)),
                    1 => clip.rtf = Some(bytes),
                    2 => clip.html = Some(bytes),
                    3 => clip.dib = Some(bytes),
                    _ => {}
                }
            }
            data.into_inner().finish().map_err(compressed_wrong)?;
            Ok(Message::Provide(clip))
        }
        _ => protocol(format!("a clipboard message with flags {flags:#010x}: not one thing to do, or one there isn't")),
    }
}

/// The inflater's words are about rectangles: here it is the clipboard's data.
fn compressed_wrong(e: Error) -> Error {
    match e {
        Error::Protocol(text) => Error::Protocol(format!("clipboard data that doesn't hold what its lengths say ({})", text.replace("its rectangle", "it"))),
        other => other,
    }
}

/// A cut-text message of `kind` (6 from a client, 3 from a server) in the extended
/// form: the length negative, then the flags and what follows them.
pub(crate) fn message(kind: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let length = -i32::try_from(4 + body.len()).expect("less than 2 GiB of clipboard");
    let mut m = vec![kind, 0, 0, 0];
    m.extend_from_slice(&length.to_be_bytes());
    m.extend_from_slice(&flags.to_be_bytes());
    m.extend_from_slice(body);
    m
}

fn actions(caps: &Caps) -> u32 {
    [(caps.request, REQUEST), (caps.peek, PEEK), (caps.notify, NOTIFY), (caps.provide, PROVIDE)].into_iter().filter(|(on, _)| *on).fold(0, |bits, (_, bit)| bits | bit)
}

/// What a side takes.
pub(crate) fn caps(kind: u8, caps: &Caps) -> Vec<u8> {
    let sizes: Vec<u8> = caps.formats.iter().flat_map(|f| caps.sizes[f as usize].to_be_bytes()).collect();
    message(kind, CAPS | actions(caps) | caps.formats.0, &sizes)
}

pub(crate) fn request(kind: u8, formats: Formats) -> Vec<u8> {
    message(kind, REQUEST | formats.0, &[])
}

pub(crate) fn peek(kind: u8) -> Vec<u8> {
    message(kind, PEEK, &[])
}

pub(crate) fn notify(kind: u8, formats: Formats) -> Vec<u8> {
    message(kind, NOTIFY | formats.0, &[])
}

/// A clipboard's data: each format's length and bytes, through a zlib stream of the
/// message's own.
pub(crate) fn provide(kind: u8, clip: &Clip) -> Vec<u8> {
    let text = clip.text.as_deref().map(text_out);
    let mut data = Vec::new();
    for bytes in [text.as_deref(), clip.rtf.as_deref(), clip.html.as_deref(), clip.dib.as_deref()].into_iter().flatten() {
        data.extend_from_slice(&u32::try_from(bytes.len()).expect("less than 4 GiB of clipboard").to_be_bytes());
        data.extend_from_slice(bytes);
    }
    let mut z = flate2::Compress::new(flate2::Compression::default(), true);
    let mut compressed = Vec::with_capacity(data.len() + data.len() / 100 + 64);
    z.compress_vec(&data, &mut compressed, flate2::FlushCompress::Sync).expect("zlib");
    message(kind, PROVIDE | clip.formats().0, &compressed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A message as its reader sees it: past the type, the padding and the length.
    fn parsed(m: &[u8]) -> Result<Message> {
        let length = i32::from_be_bytes(m[4..8].try_into().unwrap());
        assert!(length < 0 && m.len() == 8 + length.unsigned_abs() as usize, "the length is the bytes after it, negative");
        let mut wire = Wire::new(&m[8..]);
        let message = read(&mut wire, length.unsigned_abs() as usize)?;
        assert_eq!(wire.first_u8().unwrap(), None, "bytes left over");
        Ok(message)
    }

    #[test]
    fn each_message_is_its_flags_and_what_they_say_follows() {
        // What we take: all four formats, all four actions, and a size of 0 for each.
        let ours = caps(6, &OURS);
        assert_eq!(ours[..8], [6, 0, 0, 0, 0xff, 0xff, 0xff, 0xec]);
        assert_eq!(ours[8..12], [0x1f, 0, 0, 0x0f]);
        assert_eq!(ours[12..], [0; 16]);
        assert_eq!(parsed(&ours).unwrap(), Message::Caps(OURS));
        // A server that takes text and RTF, up to 20 MiB of text unasked.
        let theirs = Caps { formats: Formats::of(&[Format::Text, Format::Rtf]), request: true, peek: false, notify: true, provide: true, sizes: [20 << 20, 0, 0, 0] };
        let m = caps(3, &theirs);
        assert_eq!(m, [3, 0, 0, 0, 0xff, 0xff, 0xff, 0xf4, 0x1b, 0, 0, 3, 1, 0x40, 0, 0, 0, 0, 0, 0]);
        assert_eq!(parsed(&m).unwrap(), Message::Caps(theirs));
        // The three with nothing after the flags.
        let html = Formats::of(&[Format::Html]);
        assert_eq!(request(6, html), [6, 0, 0, 0, 0xff, 0xff, 0xff, 0xfc, 0x02, 0, 0, 4]);
        assert_eq!(notify(6, Formats::ALL), [6, 0, 0, 0, 0xff, 0xff, 0xff, 0xfc, 0x08, 0, 0, 0x0f]);
        assert_eq!(peek(3), [3, 0, 0, 0, 0xff, 0xff, 0xff, 0xfc, 0x04, 0, 0, 0]);
        assert_eq!(parsed(&request(3, html)).unwrap(), Message::Request(html));
        assert_eq!(parsed(&notify(3, Formats::NONE)).unwrap(), Message::Notify(Formats::NONE));
        assert_eq!(parsed(&peek(3)).unwrap(), Message::Peek);
    }

    #[test]
    fn a_size_for_a_format_we_dont_know_is_read_past() {
        // Text, and formats 5 and 15, which no text describes: three sizes.
        let m = message(3, CAPS | NOTIFY | 0x8021, &[0, 0, 0, 7, 0, 0, 0, 8, 0, 0, 0, 9]);
        let Message::Caps(caps) = parsed(&m).unwrap() else { panic!() };
        assert_eq!((caps.formats, caps.sizes, caps.notify, caps.request), (Formats::of(&[Format::Text]), [7, 0, 0, 0], true, false));
    }

    #[test]
    fn data_goes_through_zlib_with_its_lengths_and_text_in_the_wires_form() {
        let clip = Clip { text: Some("one\ntwo\r\nthrée".into()), html: Some(b"<b>x</b>".to_vec()), ..Clip::default() };
        let m = provide(6, &clip);
        assert_eq!(m[8..12], [0x10, 0, 0, 0x05]);
        // What is inside: the text with CR LF and its NUL, then the HTML as it is.
        let mut inflated = Vec::with_capacity(256);
        flate2::Decompress::new(true).decompress_vec(&m[12..], &mut inflated, flate2::FlushDecompress::Sync).unwrap();
        let text = "one\r\ntwo\r\nthrée\0".as_bytes();
        assert_eq!(inflated, [&(text.len() as u32).to_be_bytes()[..], text, &[0, 0, 0, 8], b"<b>x</b>"].concat());
        // And back: lines end in LF again, the NUL is gone.
        let back = Clip { text: Some("one\ntwo\nthrée".into()), ..clip };
        assert_eq!(parsed(&m).unwrap(), Message::Provide(back));
        assert_eq!(text_in(b"no end"), "no end");
        assert_eq!(text_in(b"cut\0here"), "cut");
        assert_eq!(text_out("a\0b\n"), b"ab\r\n\0");
    }

    #[test]
    fn what_the_text_doesnt_allow_is_refused() {
        let said = |m: Vec<u8>| parsed(&m).unwrap_err().to_string();
        let because = |text: &str| format!("the server didn't follow the RFB protocol: {text}");
        // Two things to do at once, none, and one there isn't.
        for flags in [REQUEST | NOTIFY | 1, 1, 1 << 29] {
            assert_eq!(said(message(3, flags, &[])), because(&format!("a clipboard message with flags {flags:#010x}: not one thing to do, or one there isn't")));
        }
        assert_eq!(said(message(3, NOTIFY | 1, &[1, 2])), because("a clipboard message with 2 bytes after its flags (0x08000001), where none belong"));
        assert_eq!(said(message(3, CAPS | 3, &[0; 4])), because("what the server's clipboard takes, with 4 bytes for the sizes of 2 formats"));
        // Data: not zlib's, shorter than its length says, longer than it says.
        assert!(said(message(3, PROVIDE | 1, &[1, 2, 3, 4, 5, 6, 7, 8])).contains("clipboard data that doesn't hold what its lengths say"));
        let deflated = |data: &[u8]| {
            let mut out = Vec::with_capacity(data.len() + 64);
            flate2::Compress::new(flate2::Compression::default(), true).compress_vec(data, &mut out, flate2::FlushCompress::Sync).unwrap();
            out
        };
        assert!(said(message(3, PROVIDE | 1, &deflated(&[0, 0, 0, 9, b'a', 0]))).contains("ends before it does"));
        assert!(said(message(3, PROVIDE | 1, &deflated(&[0, 0, 0, 2, b'a', 0, b'b']))).contains("more compressed data than it holds"));
        // Too short for its flags.
        let mut wire = Wire::new(&[0u8, 0][..]);
        assert!(read(&mut wire, 2).is_err());
    }

    #[test]
    fn data_past_what_we_take_is_dropped_whole() {
        // A format of 17 MiB, by its length alone: nothing of it is inflated.
        let mut z = flate2::Compress::new(flate2::Compression::default(), true);
        let mut small = Vec::with_capacity(64);
        z.compress_vec(&(17u32 << 20).to_be_bytes(), &mut small, flate2::FlushCompress::Sync).unwrap();
        assert_eq!(parsed(&message(3, PROVIDE | 1, &small)).unwrap(), Message::TooLong(17 << 20));
    }
}
