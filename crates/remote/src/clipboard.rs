//! Clipboard traffic from the remote side. Formats are Windows clipboard formats for
//! every protocol: a module whose protocol names them otherwise maps them onto these.

/// Standard Windows clipboard format ids used by text.
pub const CF_TEXT: u32 = 1;
pub const CF_OEMTEXT: u32 = 7;
pub const CF_UNICODETEXT: u32 = 13;
/// Windows' bitmap: a header and its pixels.
pub const CF_DIB: u32 = 8;
/// The same with a version 5 header: either is a bitmap, whichever a program offers.
pub const CF_DIBV5: u32 = 17;

/// A clipboard format: a standard Windows id (`CF_UNICODETEXT` = 13, ...) or a
/// registered one, which the sender numbers itself and identifies by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipFormat {
    pub id: u32,
    pub name: Option<String>,
}

/// Clipboard traffic from the server (RDP: on cliprdr's channel thread). Data slices are
/// only valid during the call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardEvent<'a> {
    /// The channel is up: offer the local formats now (RDP:
    /// `SessionHandle::clipboard_offer`).
    Ready,
    /// Something was copied on the remote side; these formats are available.
    RemoteFormats(&'a [ClipFormat]),
    /// The answer to a request for the remote clipboard's data (RDP:
    /// `SessionHandle::clipboard_request`); `None` if the server failed it. `list` names
    /// the server's format list it belongs to: RDP's file list is passed to
    /// `ClipFiles::uris_from_server` with it.
    RemoteData { format: u32, data: Option<&'a [u8]>, list: u64 },
    /// The remote side pastes our clipboard: answer with the data (RDP:
    /// `SessionHandle::clipboard_respond`).
    DataRequest { format: u32 },
}

/// Windows' Unicode text (UTF-16, lines ending in CR LF, a NUL at its end) as ours.
pub fn text_from_windows(data: &[u8]) -> String {
    let units: Vec<u16> = data.as_chunks().0.iter().map(|b| u16::from_le_bytes(*b)).take_while(|u| *u != 0).collect();
    String::from_utf16_lossy(&units).replace("\r\n", "\n")
}

/// Ours as Windows' Unicode text: its line ends made CR LF, a NUL at its end, and none in it.
pub fn text_to_windows(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 2 + 2);
    let mut before = '\0';
    for c in text.chars().filter(|c| *c != '\0') {
        if c == '\n' && before != '\r' {
            out.extend_from_slice(&[b'\r', 0]);
        }
        let mut units = [0u16; 2];
        c.encode_utf16(&mut units).iter().for_each(|u| out.extend_from_slice(&u.to_le_bytes()));
        before = c;
    }
    out.extend_from_slice(&[0, 0]);
    out
}
