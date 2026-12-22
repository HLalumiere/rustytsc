//! VNC's glue: where the session meets our `rfb` crate.
//!
//! So far it reads where the connection goes. The connection itself (the crate's
//! handler, its questions and the keyring) comes with V3's next steps
//! (docs/PROTOCOLS-PLAN.md).

use std::sync::Arc;

use rdpfile::catalog::Protocol;
use rdpfile::{Address, RdpFile};
use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::cli;
use crate::events::{Event, Shared};
use crate::module::Module;

/// A VNC connection ready to start.
pub struct Start {
    /// Where it goes; `None` when no computer was given.
    address: Option<Address>,
}

/// VNC's connection from `file` and the switches (`/v:` replaces the file's address).
pub fn prepare(opts: &cli::Options, file: Option<&RdpFile>) -> Result<Start, String> {
    let named = crate::with_switches(opts, &file.cloned().unwrap_or_default());
    Ok(Start { address: Protocol::Vnc.target(&named) })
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

    fn start(self: Box<Self>, _: Arc<Shared>, _: Sender<Event>) -> Result<Box<dyn remote::Backend>, String> {
        let to = self.address.as_ref().map(|a| Protocol::Vnc.address(a)).unwrap_or_default();
        Err(format!("VNC connections aren't built yet ({})", crate::prompt::clean(&to, false)))
    }
}
