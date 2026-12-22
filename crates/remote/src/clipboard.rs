//! Clipboard traffic from the remote side. Formats are Windows clipboard formats for
//! every protocol: a module whose protocol names them otherwise maps them onto these.

/// Standard Windows clipboard format ids used by text.
pub const CF_TEXT: u32 = 1;
pub const CF_OEMTEXT: u32 = 7;
pub const CF_UNICODETEXT: u32 = 13;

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
