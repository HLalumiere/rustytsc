//! SPICE's glue: where the session meets the `spice` crate.
//!
//! [`prepare`] reads where the connection goes. [`Glue`] is the crate's handler: it runs
//! on the connection's thread, answers the sign-in's questions ([`SignIn`], whose rules
//! are VNC's too), and tells the Wayland thread what happened in the session's own terms
//! ([`crate::events`]), as VNC's does.
//!
//! What it has so far is the picture, the pointer, the keyboard and the mouse of a
//! virtual machine's first display, and through the machine's agent a desktop that takes
//! its window's size, and the clipboard (docs/PROTOCOLS-PLAN.md, S1 and S2's first parts).

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use rdpfile::catalog::Protocol;
use rdpfile::{Address, RdpFile};
use remote::{Capabilities, ClipboardEvent, EndReason, GfxFrame, PointerUpdate};
use smithay_client_toolkit::reexports::calloop::channel::Sender;
use zeroize::Zeroizing;

use crate::cli;
use crate::events::{ClipEvent, Event, Shared};
use crate::module::{can, clipboard_in_words, Module};
use crate::pins::{self, Open};
use crate::prompt;
use crate::signin::SignIn;

/// How long the server may take to answer, and then to show a picture.
const PATIENCE: Duration = Duration::from_secs(10);

/// A `--debug=spice` line.
macro_rules! trace {
    ($($arg:tt)*) => {
        if crate::flags::debug("spice") {
            eprintln!("{:9.3} spice: {}", crate::flags::elapsed(), format!($($arg)*));
        }
    };
}

/// `--check`'s lines on a SPICE connection's own settings ([`crate::module::notes`]).
pub fn notes(file: &RdpFile) -> Vec<String> {
    if encrypted_only(file) {
        return vec!["Encrypted only: a port without TLS isn't connected to.".to_string()];
    }
    Vec::new()
}

/// `spice security`: 0 connects to a port with TLS or without it, 1 only to one with it.
/// (A number that is neither asks for the most, as VNC's does.)
fn encrypted_only(file: &RdpFile) -> bool {
    file.get_int("spice security").is_some_and(|v| v != 0)
}

/// A SPICE connection ready to start.
pub struct Start {
    /// Where it goes; `None` when no computer was given.
    address: Option<Address>,
    encrypted_only: bool,
    /// The clipboard is shared, once the machine has an agent for it.
    clipboard: bool,
    sign_in: SignIn,
}

/// SPICE's connection from `file` and the switches (`/v:` replaces the file's address).
pub fn prepare(opts: &cli::Options, file: Option<&RdpFile>) -> Start {
    let named = crate::with_switches(opts, &file.cloned().unwrap_or_default());
    let address = Protocol::Spice.target(&named);
    let new = SignIn::new(Protocol::Spice);
    let sign_in = SignIn {
        host: address.as_ref().map(|a| a.host.clone()).unwrap_or_default(),
        port: address.as_ref().map_or(new.port, |a| a.port),
        public: opts.public,
        always_prompt: opts.prompt || named.get_int("prompt for credentials").is_some_and(|v| v != 0),
        pinned: !opts.cert_fingerprints.is_empty(),
        only: opts.cert_fingerprints.iter().filter_map(|f| pins::hex(f)).collect(),
        ..new
    };
    // As for every protocol: a file from elsewhere shares it only if allowed to.
    let clipboard = rdpfile::trust::Redirection::Clipboard.requested_by(&named);
    Start { address, encrypted_only: encrypted_only(&named), clipboard, sign_in }
}

impl Module for Start {
    fn host(&self) -> String {
        self.address.as_ref().map(|a| a.host.clone()).unwrap_or_default()
    }

    fn port(&self) -> u16 {
        self.address.as_ref().map_or(Protocol::Spice.default_port(), |a| a.port)
    }

    /// The machine's display is what it is until its agent is asked for another.
    fn set_layout(&mut self, _: &layout::Layout) -> Result<(), String> {
        Ok(())
    }

    fn start(self: Box<Self>, shared: Arc<Shared>, tx: Sender<Event>) -> Result<Box<dyn remote::Backend>, String> {
        let Some(address) = self.address else { return Err("no remote computer given (full address or /v:)".into()) };
        trace!("spice-client-glib {}", ::spice::available()?);
        let glue = Glue { shared, tx, shapes: Default::default(), sign_in: self.sign_in };
        let options = ::spice::Options { host: address.host, port: address.port, encrypted_only: self.encrypted_only, clipboard: self.clipboard, patience: PATIENCE };
        Ok(Box::new(::spice::Session::connect(options, glue).map_err(|e| format!("session: {e}"))?))
    }
}

/// The crate's handler behind a SPICE session.
struct Glue {
    shared: Arc<Shared>,
    tx: Sender<Event>,
    /// The server's pointer shape.
    shapes: crate::cursor::Shapes,
    sign_in: SignIn,
}

impl Glue {
    fn tell(&self, event: Event) {
        let _ = self.tx.send(event);
    }
}

impl ::spice::Handler for Glue {
    /// What isn't encrypted is said in the log, in the password's question and by the window.
    fn reached(&mut self, encrypted: bool) -> bool {
        self.sign_in.reached();
        if encrypted {
            trace!("the port has TLS: every channel goes inside it");
            return true;
        }
        if self.sign_in.says(Open::Plain) {
            eprintln!("spice: this session is not encrypted: what is shown and typed can be read, and changed, on the way");
            self.tell(Event::Unencrypted);
        }
        self.sign_in.unprotected(Open::Plain)
    }

    fn certificate(&mut self, certificate: &::spice::Certificate) -> bool {
        let clean = |s: &str| prompt::clean(s, false);
        trace!("the server's certificate doesn't verify ({}): sha256 {}", clean(&certificate.problem), clean(&certificate.fingerprint));
        self.sign_in.certificate(certificate)
    }

    fn password(&mut self, retry: bool) -> Option<Zeroizing<String>> {
        if retry {
            let again = self.sign_in.again();
            eprintln!("spice: the server didn't accept the password{}", if again { "; asking again" } else { "" });
            if !again {
                self.sign_in.why = Some(format!("{} didn't accept the password", prompt::clean(&self.sign_in.place(), false)));
                return None;
            }
        } else {
            trace!("the server asks for a password");
        }
        self.sign_in.credentials(false).and_then(|c| c.password.clone()).map(Zeroizing::new)
    }

    /// Tell the Wayland thread to create the window.
    fn connected(&mut self, width: u32, height: u32) {
        trace!("a desktop of {width}x{height}");
        self.sign_in.signed_in();
        crate::launcher::status(promptproto::Status::Connected);
        self.tell(Event::Connected(width, height));
    }

    fn desktop_resized(&mut self, width: u32, height: u32) {
        // The frame that follows carries the new size to the Wayland thread.
        trace!("the desktop is now {width}x{height}");
    }

    fn frame(&mut self, frame: GfxFrame) {
        self.shared.queue_frame(&self.tx, frame);
    }

    fn pointer(&mut self, update: PointerUpdate<'_>) {
        if let Some(shape) = self.shapes.update(update) {
            self.tell(Event::Cursor(shape));
        }
    }

    /// Said where anyone reads the session's lines, as VNC's is.
    fn pointer_mode(&mut self, relative: bool) {
        eprintln!(
            "{}",
            if relative {
                "spice: the remote computer's mouse takes how far the pointer moved, not where it is: Ctrl+Alt+M locks the pointer to it"
            } else {
                "spice: the remote computer's mouse takes the pointer's place again"
            }
        );
    }

    fn capabilities(&mut self, caps: Capabilities) {
        trace!("the connection can: {}", can(caps));
        self.tell(Event::Capabilities(caps));
    }

    fn clipboard(&mut self, ev: ClipboardEvent<'_>) {
        trace!("{}", clipboard_in_words(&ev));
        self.tell(Event::Clip(ClipEvent::of(ev)));
    }

    fn note(&mut self, what: &str) {
        eprintln!("spice: {}", prompt::clean(what, false));
    }

    fn disconnected(&mut self, reason: EndReason) {
        trace!("ended: {} ({} frames)", prompt::clean(&format!("{reason:?}"), false), self.shared.frames.load(Ordering::Relaxed));
        // Before the window hears of it: the process may end on that word.
        self.sign_in.ended();
        let reason = self.sign_in.end(reason);
        self.tell(Event::Ended(reason));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_comes_from_the_file_or_the_switch() {
        let start = |args: &[&str], text: &str| {
            let o = cli::parse(args.iter().map(|a| a.to_string())).unwrap();
            let s = prepare(&o, Some(&RdpFile::parse_str(text)));
            (s.host(), s.port())
        };
        assert_eq!(start(&["f.rustytsc"], "full address:s:spice://vm.example:5930\n"), ("vm.example".into(), 5930));
        assert_eq!(start(&["f.rustytsc", "/v:spice://b.example"], "full address:s:spice://vm.example:5930\n"), ("b.example".into(), 5900));
        assert_eq!(start(&["f.rustytsc"], "rustytsc protocol:s:spice\n"), (String::new(), 5900));
    }
    #[test]
    fn the_sign_in_is_set_up_from_the_file_and_the_switches() {
        let start = |args: &[&str], text: &str| {
            let o = cli::parse(args.iter().map(|a| a.to_string())).unwrap();
            prepare(&o, Some(&RdpFile::parse_str(text)))
        };
        let s = start(&["f.rustytsc"], "full address:s:spice://vm.example:5931\n");
        assert_eq!((s.sign_in.place().as_str(), s.sign_in.protocol), ("vm.example:5931", Protocol::Spice));
        assert!(s.clipboard && !start(&["f.rustytsc"], "full address:s:spice://h\nredirectclipboard:i:0\n").clipboard);
        assert!(!s.encrypted_only && !s.sign_in.public && !s.sign_in.always_prompt && !s.sign_in.pinned);
        let fingerprint = format!("--cert-fingerprint=sha256:{}", ["ab"; 32].join(":"));
        let s = start(&["f.rustytsc", "/public", "/prompt", &fingerprint], "full address:s:spice://vm.example\n").sign_in;
        assert!(s.public && s.always_prompt && s.pinned);
        assert_eq!((s.port, s.only), (5900, vec!["ab".repeat(32)]));
        // Any number but 0 requires TLS.
        for (value, only) in [("0", false), ("1", true), ("2", true), ("7", true)] {
            let text = format!("full address:s:spice://vm.example\nspice security:i:{value}\n");
            assert_eq!((start(&["f.rustytsc"], &text).encrypted_only, notes(&RdpFile::parse_str(&text)).len()), (only, only as usize));
        }
    }
}
