//! A running connection, as the session sees it whatever its protocol.

use crate::{Capabilities, ClipFormat, FileCopy, InputEvent, Stats};

/// One running connection of a protocol module: what the session asks of it. The module
/// runs the connection on its own threads; every call here only queues work for them,
/// so none blocks, and each (but [`disconnect`](Self::disconnect)) returns false once
/// the session has ended.
///
/// What comes back (the picture, the pointer, the clipboard, the end) arrives through
/// the module's glue in the session, not through this trait.
///
/// A call the connection's server can't serve (a resize on a fixed desktop) is dropped
/// by the module: the session doesn't ask first.
pub trait Backend: Send {
    /// What this connection can do, as far as the module knows at the start. A module
    /// whose server decides (a desktop that can't be resized) says so again through its
    /// glue once it knows.
    fn capabilities(&self) -> Capabilities;

    /// Queue an input event.
    fn send(&self, ev: InputEvent) -> bool;

    /// The local clipboard changed: offer these formats to the server (empty clears it).
    fn clipboard_offer(&self, formats: Vec<ClipFormat>) -> bool;

    /// Ask for the remote clipboard in `format`. The answer comes as
    /// [`ClipboardEvent::RemoteData`](crate::ClipboardEvent::RemoteData). One request at
    /// a time.
    fn clipboard_request(&self, format: u32) -> bool;

    /// Answer the server's [`ClipboardEvent::DataRequest`](crate::ClipboardEvent::DataRequest)
    /// (`None` reports failure).
    fn clipboard_respond(&self, data: Option<Vec<u8>>) -> bool;

    /// The user pressed the keys that paste. For a protocol whose server can't ask for files:
    /// the module does it in its place (a [`DataRequest`](crate::ClipboardEvent::DataRequest)
    /// for the list, if the clipboard here holds one).
    fn paste(&self) -> bool {
        false
    }

    /// Ask the server to resize the desktop to `width`×`height` pixels. A newer request
    /// replaces one not sent yet. The desktop then changes size like any server-side
    /// resize.
    fn resize_desktop(&self, width: u32, height: u32) -> bool;

    /// The scale the remote desktop is to draw at from now on, in percent: `desktop`, and
    /// `device` (100, 140 or 180), where the protocol has one.
    fn set_desktop_scale(&self, _desktop: u32, _device: u32) -> bool {
        false
    }

    /// Send a new monitor layout (monitors were added, removed or changed); the server
    /// then resizes the desktop.
    fn send_layout(&self, layout: &layout::Layout) -> bool;

    /// Acknowledge frame `frame_id` (a [`GfxFrame`](crate::GfxFrame)'s): call once the
    /// frame is on screen. The module paces the server by it, so it sends no further
    /// ahead than what we show.
    fn ack_frame(&self, frame_id: u32) -> bool;

    /// Tell the server whether the picture is on screen: off, the module stops display
    /// updates where the protocol can, until it is on again; the desktop is then redrawn.
    fn show_output(&self, shown: bool) -> bool;

    /// The connection's file copy through the clipboard, for converting file lists on
    /// any thread. `None`: this connection copies no files.
    fn file_copy(&self) -> Option<Box<dyn FileCopy>> {
        None
    }

    /// Current connection statistics. Cheap; meant to be read about once a second.
    fn stats(&self) -> Stats;

    /// How long input waited for the module's thread since the last call (as
    /// [`Timing::take`](crate::Timing::take) words it), for the debug statistics; "-"
    /// where the module doesn't measure it.
    fn input_wait(&self) -> String {
        "-".into()
    }

    /// Ask the session to end (also interrupts a connect in progress). Doesn't wait.
    fn disconnect(&self);

    /// Wait for the connection's threads to end. The module has reported the end by then.
    fn join(self: Box<Self>);

    /// The module's own handle, for what only its protocol has (RDP: RemoteApp's
    /// commands): the module's glue in the session downcasts it.
    fn as_any(&self) -> &dyn std::any::Any;
}
