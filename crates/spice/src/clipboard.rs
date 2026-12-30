//! The clipboard as the machine's agent has it, and as the session does: the agent names
//! types of its own (UTF-8 text, PNG, BMP), the session Windows' formats.

use remote::{text_from_windows, text_to_windows, ClipFormat, CF_DIB, CF_UNICODETEXT};
use spice_sys::clipboard::{BMP, PNG, UTF8_TEXT};

/// The number we give the format Windows knows by its name alone.
pub const PNG_ID: u32 = 0xC003;
pub const PNG_NAME: &str = "PNG";

/// What a BMP file has before the bitmap that Windows' clipboard holds.
const BMP_FILE_HEADER: usize = 14;

/// The session's format for one of the agent's types. (Of its others, TIFF and JPEG come
/// beside PNG, and files need a folder of the machine's.)
pub fn format_of(kind: u32) -> Option<ClipFormat> {
    match kind {
        UTF8_TEXT => Some(ClipFormat { id: CF_UNICODETEXT, name: None }),
        PNG => Some(ClipFormat { id: PNG_ID, name: Some(PNG_NAME.into()) }),
        BMP => Some(ClipFormat { id: CF_DIB, name: None }),
        _ => None,
    }
}

/// The agent's type for one of the session's formats. (A picture always comes as PNG
/// among others, and that needs no conversion.)
pub fn type_of(format: &ClipFormat) -> Option<u32> {
    match (format.id, format.name.as_deref()) {
        (_, Some(PNG_NAME)) => Some(PNG),
        (CF_UNICODETEXT, None) => Some(UTF8_TEXT),
        _ => None,
    }
}

/// Files are on the clipboard: their list, which the agent has no type for.
pub fn is_files(format: &ClipFormat) -> bool {
    format.name.as_deref() == Some(remote::FILE_LIST_FORMAT)
}

/// The agent's data of type `kind`, as the session's format has it.
pub fn from_agent(kind: u32, data: &[u8]) -> Option<Vec<u8>> {
    match kind {
        UTF8_TEXT => Some(text_to_windows(&String::from_utf8_lossy(data))),
        PNG => Some(data.to_vec()),
        BMP if data.starts_with(b"BM") => data.get(BMP_FILE_HEADER..).map(<[u8]>::to_vec),
        _ => None,
    }
}

/// The session's data, as the agent's type `kind` has it; `crlf`: its text's lines end
/// so. (Without a NUL at its end: the agent gets its length.)
pub fn to_agent(kind: u32, data: Vec<u8>, crlf: bool) -> Vec<u8> {
    match kind {
        UTF8_TEXT => {
            let text = text_from_windows(&data);
            if crlf { text.replace('\n', "\r\n") } else { text }.into_bytes()
        }
        _ => data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_goes_both_ways_with_each_sides_line_ends() {
        let windows = from_agent(UTF8_TEXT, "a\nb\r\n€".as_bytes()).unwrap();
        assert_eq!(windows, "a\r\nb\r\n€\0".encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>());
        assert_eq!(to_agent(UTF8_TEXT, windows.clone(), false), "a\nb\n€".as_bytes());
        assert_eq!(to_agent(UTF8_TEXT, windows, true), "a\r\nb\r\n€".as_bytes());
        // What isn't UTF-8 is replaced, not refused.
        assert_eq!(from_agent(UTF8_TEXT, b"\xff").unwrap(), [0xfd, 0xff, 0, 0]);
    }

    #[test]
    fn pictures_are_png_or_a_bitmap_without_its_files_header() {
        assert_eq!(from_agent(PNG, b"\x89PNG").unwrap(), b"\x89PNG");
        assert_eq!(from_agent(BMP, b"BM0123456789abcDIB").unwrap(), b"cDIB");
        assert_eq!((from_agent(BMP, b"BM"), from_agent(BMP, b"no bitmap, this one")), (None, None));
        assert_eq!(to_agent(PNG, b"\x89PNG".to_vec(), true), b"\x89PNG");
    }

    #[test]
    fn what_both_sides_know_has_a_name_on_each() {
        for kind in [UTF8_TEXT, PNG] {
            assert_eq!(type_of(&format_of(kind).unwrap()), Some(kind));
        }
        assert_eq!(format_of(BMP).unwrap().id, CF_DIB);
        // Neither a type we don't know nor a format the agent has no type for.
        assert_eq!((format_of(4), format_of(6), format_of(0)), (None, None, None));
        let html = ClipFormat { id: 0xC001, name: Some("HTML Format".into()) };
        assert_eq!((type_of(&html), type_of(&ClipFormat { id: CF_DIB, name: None })), (None, None));
    }
}
