//! SPICE's glue: where the session meets the `spice` crate.
//!
//! [`prepare`] reads where the connection goes. [`Glue`] is the crate's handler: it runs
//! on the connection's thread, asks for the password, and tells the Wayland thread what
//! happened in the session's own terms ([`crate::events`]), as VNC's does.
//!
//! What it has so far is the picture, the pointer, the keyboard and the mouse of a
//! virtual machine's first display, over a connection that isn't encrypted
//! (docs/PROTOCOLS-PLAN.md, S1 and S2's first part). A password is asked for each time:
//! none is saved, held or taken from the keyring until the sign-in's rules for a server
//! that isn't checked are shared with VNC's.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use promptproto::{AuthKind, Privacy};
use rdpfile::catalog::Protocol;
use rdpfile::{Address, RdpFile};
use remote::{EndReason, GfxFrame, PointerUpdate};
use smithay_client_toolkit::reexports::calloop::channel::Sender;
use zeroize::Zeroizing;

use crate::cli;
use crate::events::{Event, Shared};
use crate::module::Module;
use crate::prompt;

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
pub fn notes() -> Vec<String> {
    vec!["Not encrypted: what is shown and typed can be read, and changed, on the way (SPICE over TLS isn't supported yet).".to_string()]
}

/// A SPICE connection ready to start.
pub struct Start {
    /// Where it goes; `None` when no computer was given.
    address: Option<Address>,
}

/// SPICE's connection from `file` and the switches (`/v:` replaces the file's address).
pub fn prepare(opts: &cli::Options, file: Option<&RdpFile>) -> Start {
    let named = crate::with_switches(opts, &file.cloned().unwrap_or_default());
    Start { address: Protocol::Spice.target(&named) }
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
        let glue = Glue { shared, tx, shapes: Default::default(), place: Protocol::Spice.place(&address), refused: 0, given: false, why: None };
        let options = ::spice::Options { host: address.host, port: address.port, patience: PATIENCE };
        Ok(Box::new(::spice::Session::connect(options, glue).map_err(|e| format!("session: {e}"))?))
    }
}

/// The crate's handler behind a SPICE session.
struct Glue {
    shared: Arc<Shared>,
    tx: Sender<Event>,
    /// The server's pointer shape.
    shapes: crate::cursor::Shapes,
    /// The server as the questions name it.
    place: String,
    /// Passwords the server turned down.
    refused: u32,
    /// The password came from the runner's pipe: it has no other to give.
    given: bool,
    /// Why the connection was given up, where the crate knows only that we did.
    why: Option<String>,
}

impl Glue {
    /// Passwords the server may turn down before we stop asking (VNC's count).
    const MAX_TRIES: u32 = 3;

    fn tell(&self, event: Event) {
        let _ = self.tx.send(event);
    }
}

impl ::spice::Handler for Glue {
    /// Said in the log, in the password's question and by the window.
    fn unencrypted(&mut self) {
        eprintln!("spice: this session is not encrypted: what is shown and typed can be read, and changed, on the way");
        self.tell(Event::Unencrypted);
    }

    fn password(&mut self, retry: bool) -> Option<Zeroizing<String>> {
        if retry {
            self.refused += 1;
            let again = !self.given && self.refused < Self::MAX_TRIES;
            eprintln!("spice: the server didn't accept the password{}", if again { "; asking again" } else { "" });
            if !again {
                self.why = Some(format!("{} didn't accept the password", prompt::clean(&self.place, false)));
                return None;
            }
        } else {
            trace!("the server asks for a password");
        }
        let answered = match prompt::from_runner() {
            Some(c) => {
                self.given = true;
                Some(c)
            }
            None => {
                let request = prompt::Request {
                    kind: AuthKind::Password,
                    host: Some(self.place.clone()),
                    username: None,
                    domain: None,
                    retry,
                    privacy: Privacy::Plain,
                    redirected: None,
                    accepted: false,
                    allow_always: false,
                    also_for: None,
                };
                prompt::credentials(&request, None).map(|a| a.credentials)
            }
        };
        answered.and_then(|c| c.password.clone()).map(Zeroizing::new)
    }

    /// Tell the Wayland thread to create the window.
    fn connected(&mut self, width: u32, height: u32) {
        trace!("a desktop of {width}x{height}");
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

    fn note(&mut self, what: &str) {
        eprintln!("spice: {}", prompt::clean(what, false));
    }

    fn disconnected(&mut self, reason: EndReason) {
        trace!("ended: {} ({} frames)", prompt::clean(&format!("{reason:?}"), false), self.shared.frames.load(Ordering::Relaxed));
        let reason = match self.why.take() {
            // (Not where the question went away because the session is asked to end.)
            Some(why) if reason == EndReason::Local && !crate::signals::cancelled() => EndReason::Error(why),
            _ => reason,
        };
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
}
