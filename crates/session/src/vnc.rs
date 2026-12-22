//! VNC's glue: where the session meets our `rfb` crate.
//!
//! [`prepare`] reads where the connection goes and how, from the file and the
//! switches. [`Glue`] is the crate's handler: it runs on the connection's thread,
//! answers the sign-in's questions and tells the Wayland thread what happened in the
//! session's own terms ([`crate::events`]), as RDP's bridge does for FreeRDP.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use rdpfile::catalog::Protocol;
use rdpfile::{Address, RdpFile};
use remote::{Capabilities, ClipboardEvent, Credentials, EndReason, GfxFrame, PointerUpdate};
use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::cli;
use crate::events::{ClipEvent, Event, Shared};
use crate::module::Module;
use crate::prompt;

/// How long one of the server's addresses may take to answer.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// A VNC connection ready to start.
pub struct Start {
    /// Where it goes; `None` when no computer was given.
    address: Option<Address>,
    options: rfb::Options,
}

/// VNC's connection from `file` and the switches (`/v:` replaces the file's address).
pub fn prepare(opts: &cli::Options, file: Option<&RdpFile>) -> Result<Start, String> {
    let named = crate::with_switches(opts, &file.cloned().unwrap_or_default());
    let address = Protocol::Vnc.target(&named);
    let on = |key: &str, default: bool| named.get_int(key).map_or(default, |v| v != 0);
    // A file from elsewhere doesn't get to say that no sign-in will do.
    let own = opts.file.is_none() || opts.trust_file;
    let options = rfb::Options {
        host: address.as_ref().map(|a| a.host.clone()).unwrap_or_default(),
        shared: on("vnc shared", true),
        allow_none: own && on("vnc allow none", false),
        ..rfb::Options::default()
    };
    Ok(Start { address, options })
}

impl Module for Start {
    fn host(&self) -> String {
        self.address.as_ref().map(|a| a.host.clone()).unwrap_or_default()
    }

    fn port(&self) -> u16 {
        self.address.as_ref().map_or(Protocol::Vnc.default_port(), |a| a.port)
    }

    /// RFB has no layout before the session runs: the server's desktop is what it is,
    /// and ours is asked for once the server says it takes one.
    fn set_layout(&mut self, _: &layout::Layout) -> Result<(), String> {
        Ok(())
    }

    fn start(self: Box<Self>, shared: Arc<Shared>, tx: Sender<Event>) -> Result<Box<dyn remote::Backend>, String> {
        let Some(address) = self.address else { return Err("no remote computer given (full address or /v:)".into()) };
        // The crate gives the picture as steps for the GPU.
        if !shared.gpu_pipeline.load(Ordering::Acquire) {
            return Err("a VNC desktop is drawn by the GPU renderer for now, and there is none (or --renderer=shm)".into());
        }
        let glue = Glue { shared, tx, shapes: Default::default() };
        let session = rfb::Session::connect(&address.host, address.port, CONNECT_TIMEOUT, self.options, glue).map_err(|e| format!("session: {e}"))?;
        Ok(Box::new(session))
    }
}

/// A `--debug=vnc` line.
macro_rules! trace {
    ($($arg:tt)*) => {
        if crate::flags::debug("vnc") {
            eprintln!("{:9.3} vnc: {}", crate::flags::elapsed(), format!($($arg)*));
        }
    };
}

/// The crate's handler behind a VNC session.
struct Glue {
    shared: Arc<Shared>,
    tx: Sender<Event>,
    /// The server's pointer shapes, by the crate's ids.
    shapes: crate::cursor::Shapes,
}

impl rfb::Ask for Glue {
    /// The runner's credentials so far; the prompt and the keyring are step 4's.
    fn credentials(&mut self, security: u8, name: bool) -> Option<Credentials> {
        trace!("the server asks for {} (security type {security})", if name { "a name and a password" } else { "a password" });
        let given = prompt::from_runner();
        if given.is_none() {
            eprintln!("vnc: the server asks for a password, and none was given");
        }
        given
    }

    fn certificate(&mut self, _: &rfb::Certificate) -> bool {
        eprintln!("vnc: the server's certificate doesn't verify; not connecting");
        false
    }

    fn server_key(&mut self, _: &rfb::ServerKey) -> bool {
        eprintln!("vnc: nothing vouches for the server's key; not connecting");
        false
    }
}

impl rfb::Handler for Glue {
    fn reached(&mut self, address: std::net::SocketAddr) {
        trace!("reached {address}");
    }

    /// Tell the Wayland thread to create the window.
    fn connected(&mut self, width: u32, height: u32, name: &str) {
        trace!("signed in: a desktop of {width}x{height}, named \"{}\"", prompt::clean(name, false));
        crate::launcher::status(promptproto::Status::Connected);
        let _ = self.tx.send(Event::Connected(width, height));
    }

    fn capabilities(&mut self, caps: Capabilities) {
        trace!("the connection can: {}", can(caps));
        let _ = self.tx.send(Event::Capabilities(caps));
    }

    fn frame(&mut self, frame: GfxFrame) {
        self.shared.queue_frame(&self.tx, frame);
    }

    fn desktop_resized(&mut self, width: u32, height: u32) {
        // The frame that follows carries the new size to the Wayland thread.
        trace!("the desktop is now {width}x{height}");
    }

    fn screens(&mut self, layout: &rfb::Layout) {
        trace!("the server's screens: {layout:?}");
    }

    fn pointer(&mut self, update: PointerUpdate<'_>) {
        if let Some(shape) = self.shapes.update(update) {
            let _ = self.tx.send(Event::Cursor(shape));
        }
    }

    fn clipboard(&mut self, ev: ClipboardEvent<'_>) {
        match &ev {
            ClipboardEvent::Ready => trace!("the clipboard is ready"),
            ClipboardEvent::RemoteFormats(formats) => trace!("the server's clipboard holds {} format(s): {:?}", formats.len(), formats.iter().map(|f| f.id).collect::<Vec<_>>()),
            ClipboardEvent::RemoteData { format, data, .. } => trace!("the server's clipboard in format {format}: {}", data.map_or("refused".into(), |d| format!("{} bytes", d.len()))),
            ClipboardEvent::DataRequest { format } => trace!("the server pastes: our clipboard is asked for in format {format}"),
        }
        let _ = self.tx.send(Event::Clip(ClipEvent::of(ev)));
    }

    fn bell(&mut self) {
        trace!("bell");
    }

    fn disconnected(&mut self, reason: EndReason) {
        trace!("ended: {}", prompt::clean(&format!("{reason:?}"), false));
        let _ = self.tx.send(Event::Ended(reason));
    }
}

/// What `caps` holds, in words, for the trace.
fn can(caps: Capabilities) -> String {
    let named = [(caps.resize, "take a new size"), (caps.monitors, "take several monitors"), (caps.rich_clipboard, "copy more than text")];
    let on: Vec<&str> = named.iter().filter(|(on, _)| *on).map(|(_, name)| *name).collect();
    if on.is_empty() {
        "the picture, the keyboard and the mouse".into()
    } else {
        on.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_says_how_a_vnc_connection_is_made() {
        let made = |args: &[&str], text: &str| {
            let o = cli::parse(args.iter().map(|a| a.to_string())).unwrap();
            prepare(&o, Some(&RdpFile::parse_str(text))).unwrap().options
        };
        // Shared with the server's other viewers, and no connection without a sign-in.
        let d = made(&["f.rdp"], "full address:s:vnc://a.example:5901\n");
        assert_eq!((d.host.as_str(), d.shared, d.allow_none), ("a.example", true, false));
        // The certificate is checked against the name the connection goes to.
        assert_eq!(made(&["f.rdp", "/v:vnc://b.example"], "full address:s:vnc://a.example\n").host, "b.example");
        assert!(!made(&["f.rdp"], "full address:s:vnc://h\nvnc shared:i:0\n").shared);
        // "No sign-in will do" is for a file of one's own to say.
        let none = "full address:s:vnc://h\nvnc allow none:i:1\n";
        assert!(!made(&["f.rdp"], none).allow_none);
        assert!(made(&["f.rdp", "--trust-file"], none).allow_none);
        assert!(made(&["/v:vnc://h"], none).allow_none, "no file: what --set typed");
    }

    #[test]
    fn capabilities_in_words() {
        assert_eq!(can(Capabilities::NONE), "the picture, the keyboard and the mouse");
        assert_eq!(can(Capabilities { resize: true, rich_clipboard: true, ..Capabilities::NONE }), "take a new size, copy more than text");
    }
}
