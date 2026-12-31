//! A protocol module's part of a session's start.
//!
//! The shared start (`run` in main.rs) reads the file, asks what must be asked, opens
//! the windows and runs the loop, the same for every protocol. What is one protocol's
//! own (its library, its settings, its connection) is behind [`Module`], made by that
//! protocol's glue: RDP's is [`crate::bridge`], VNC's [`crate::vnc`], SPICE's
//! [`crate::spice`]. Those files,
//! this one and main.rs are where the session names a protocol.

use std::sync::Arc;

use rdpfile::catalog::Protocol;
use rdpfile::{RdpConfig, RdpFile};
use remote::{Capabilities, ClipboardEvent};
use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::cli;
use crate::events::{Event, Shared};

/// A connection ready to start: where it goes and how, read from the file and the
/// switches and checked, with nothing sent yet.
pub trait Module {
    /// The remote computer as the connection names it. Text from a file: untrusted
    /// until cleaned. Empty when none was given.
    fn host(&self) -> String;
    /// The port it connects to.
    fn port(&self) -> u16;
    /// The session only looks: nothing typed, clicked or copied here is sent. The
    /// window says so.
    fn view_only(&self) -> bool {
        false
    }
    /// Start with this monitor layout as the remote desktop's, where the protocol
    /// gives one at the start; another module takes it once it runs
    /// ([`remote::Backend::send_layout`]).
    fn set_layout(&mut self, layout: &layout::Layout) -> Result<(), String>;
    /// Start with this scale (in percent: the desktop's, and the device's) for a desktop on
    /// one monitor, where the protocol has one.
    fn set_scale(&mut self, _desktop: u32, _device: u32) -> Result<(), String> {
        Ok(())
    }
    /// Start the connection, on the module's own threads. What happens in it comes as
    /// [`Event`]s on `tx`, its failures among them: an error here is one of setup.
    fn start(self: Box<Self>, shared: Arc<Shared>, tx: Sender<Event>) -> Result<Box<dyn remote::Backend>, String>;
}

/// What must hold before anything else is done with `protocol`: RDP's library is the
/// one this binary was built for, SPICE's is installed.
pub fn check(protocol: Protocol) -> Result<(), String> {
    match protocol {
        Protocol::Rdp => freerdp::check_library(),
        Protocol::Vnc => Ok(()),
        Protocol::Spice => ::spice::available().map(drop),
    }
}

/// What `--capabilities` says of the libraries a protocol loads when it runs, which a
/// package may leave out: a name, whether it is there, and its version or why not.
pub fn capabilities() -> Vec<(&'static str, bool, String)> {
    let found = ::spice::available();
    vec![(Protocol::Spice.name(), found.is_ok(), found.map_or_else(|why| crate::prompt::clean(&why, false), |version| format!("spice-client-glib {version}")))]
}

/// The drives an untrusted `file` would share here, for the consent question. VNC shares
/// none.
pub fn drives(protocol: Protocol, file: &RdpFile) -> Option<freerdp::Drives> {
    match protocol {
        Protocol::Rdp | Protocol::Spice => freerdp::drives_for_untrusted(file),
        Protocol::Vnc => None,
    }
}

/// What `--check` says of `protocol`'s own settings in `file` (as it is applied, the
/// switches in it), a line each: those that change what the session does to the other
/// side, or how safe it is.
pub fn notes(protocol: Protocol, opts: &cli::Options, file: &RdpFile) -> Vec<String> {
    match protocol {
        Protocol::Rdp => Vec::new(),
        Protocol::Vnc => crate::vnc::notes(opts, file),
        Protocol::Spice => crate::spice::notes(file),
    }
}

/// What must be set up for `file`'s connection while this process has one thread. What it
/// gives is to be kept until the session is over.
pub fn enter(protocol: Protocol, file: &RdpFile) -> Result<Option<crate::kerberos::Entered>, String> {
    match protocol {
        Protocol::Rdp => crate::kerberos::enter(file),
        Protocol::Vnc | Protocol::Spice => Ok(None),
    }
}

/// `cfg` without what `protocol` hasn't: a file may carry any key, and the shared start
/// acts on what it reads here.
pub fn config(protocol: Protocol, cfg: RdpConfig) -> RdpConfig {
    match protocol {
        Protocol::Rdp => cfg,
        // No single programs in windows of their own; VNC's keys go by keysym, and SPICE has
        // no way to send a character.
        Protocol::Vnc | Protocol::Spice => RdpConfig { remote_app: None, local_text: false, ..cfg },
    }
}

/// `protocol`'s connection from `file` (as it is applied: restricted if it isn't
/// trusted, with `--set` on top) and the switches, which win. `width`×`height` is the
/// desktop size the windows will start with.
pub fn prepare(protocol: Protocol, opts: &cli::Options, file: Option<&RdpFile>, cfg: &RdpConfig, width: u32, height: u32) -> Result<Box<dyn Module>, String> {
    Ok(match protocol {
        Protocol::Rdp => Box::new(crate::bridge::prepare(opts, file, cfg, width, height)?),
        Protocol::Vnc => Box::new(crate::vnc::prepare(opts, file)?),
        Protocol::Spice => Box::new(crate::spice::prepare(opts, file)?),
    })
}

/// What `caps` holds, in words, for a module's trace.
pub fn can(caps: Capabilities) -> String {
    let named = [(caps.resize, "take a new size"), (caps.monitors, "take several monitors"), (caps.rich_clipboard, "copy more than text")];
    let on: Vec<&str> = named.iter().filter(|(on, _)| *on).map(|(_, name)| *name).collect();
    if on.is_empty() {
        "the picture, the keyboard and the mouse".into()
    } else {
        on.join(", ")
    }
}

/// What passed through the clipboard, in words, for a module's trace: never what it held.
pub fn clipboard_in_words(ev: &ClipboardEvent<'_>) -> String {
    match ev {
        ClipboardEvent::Ready => "the clipboard is ready".into(),
        ClipboardEvent::RemoteFormats(formats) => format!("the server's clipboard holds {} format(s): {:?}", formats.len(), formats.iter().map(|f| f.id).collect::<Vec<_>>()),
        ClipboardEvent::RemoteData { format, data, .. } => format!("the server's clipboard in format {format}: {}", data.map_or("refused".into(), |d| format!("{} bytes", d.len()))),
        ClipboardEvent::DataRequest { format } => format!("the server pastes: our clipboard is asked for in format {format}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_protocol_prepares_its_own_connection() {
        let cfg = RdpConfig::default();
        let prepared = |args: &[&str], text: &str| {
            let o = cli::parse(args.iter().map(|a| a.to_string())).unwrap();
            let f = RdpFile::parse_str(text);
            let p = Protocol::of_file(&crate::with_switches(&o, &f));
            prepare(p, &o, Some(&f), &cfg, 1024, 768).map(|m| (p, m.host(), m.port()))
        };
        assert_eq!(prepared(&["f.rdp"], "full address:s:a.example\n").unwrap(), (Protocol::Rdp, "a.example".into(), 3389));
        assert_eq!(prepared(&["f.rdp", "/v:b.example:3390"], "full address:s:a.example\n").unwrap(), (Protocol::Rdp, "b.example".into(), 3390));
        assert_eq!(prepared(&["f.rdp"], "full address:s:vnc://a.example\n").unwrap(), (Protocol::Vnc, "a.example".into(), 5900));
        assert_eq!(prepared(&["f.rdp"], "rustytsc protocol:s:vnc\nfull address:s:a.example:5901\n").unwrap(), (Protocol::Vnc, "a.example".into(), 5901));
        // The switch replaces the file's address, and names the protocol where the file doesn't.
        assert_eq!(prepared(&["f.rdp", "/v:vnc://b.example:5902"], "full address:s:a.example\n").unwrap(), (Protocol::Vnc, "b.example".into(), 5902));
        assert_eq!(prepared(&["f.rdp", "/v:b.example"], "rustytsc protocol:s:vnc\nfull address:s:a.example:5901\n").unwrap(), (Protocol::Vnc, "b.example".into(), 5900));
        assert_eq!(prepared(&["f.rdp", "/v:b.example"], "full address:s:vnc://a.example:5901\n").unwrap(), (Protocol::Rdp, "b.example".into(), 3389));
        assert_eq!(prepared(&["f.rdp"], "full address:s:spice://a.example:5930\n").unwrap(), (Protocol::Spice, "a.example".into(), 5930));
        // A name before it is the user's word, over the port's and the file's.
        assert_eq!(prepared(&["/v:rdp://b.example:5901"], "").unwrap(), (Protocol::Rdp, "b.example".into(), 5901));
        assert_eq!(prepared(&["f.rdp", "/v:rdp://b.example"], "rustytsc protocol:s:vnc\nfull address:s:a.example\n").unwrap(), (Protocol::Rdp, "b.example".into(), 3389));
        assert_eq!(prepared(&["f.rdp", "/v:spice://b.example"], "rustytsc protocol:s:vnc\nfull address:s:a.example\n").unwrap(), (Protocol::Spice, "b.example".into(), 5900));
        assert_eq!(prepared(&["f.rdp"], "full address:s:rdp://a.example:3390\n").unwrap(), (Protocol::Rdp, "a.example".into(), 3390));
        // No computer: an empty name, for the shared start to report.
        assert_eq!(prepared(&["f.rdp"], "rustytsc protocol:s:vnc\n").unwrap().1, "");
    }

    #[test]
    fn a_protocol_has_only_its_own_of_the_file() {
        let cfg = RdpFile::parse_str("full address:s:h\nremoteapplicationmode:i:1\nremoteapplicationprogram:s:||calc\nrustytsc local text:i:1\n").config();
        let rdp = config(Protocol::Rdp, cfg.clone());
        let vnc = config(Protocol::Vnc, cfg.clone());
        let spice = config(Protocol::Spice, cfg);
        assert!(rdp.remote_app.is_some() && rdp.local_text);
        assert!(vnc.remote_app.is_none() && !vnc.local_text);
        assert!(spice.remote_app.is_none() && !spice.local_text);
        let shares = RdpFile::parse_str("full address:s:h\ndrivestoredirect:s:*\n");
        assert!(drives(Protocol::Vnc, &shares).is_none());
        assert!(drives(Protocol::Spice, &shares).is_some(), "the question names them");
    }

    #[test]
    fn capabilities_in_words() {
        assert_eq!(can(Capabilities::NONE), "the picture, the keyboard and the mouse");
        assert_eq!(can(Capabilities { resize: true, rich_clipboard: true, ..Capabilities::NONE }), "take a new size, copy more than text");
    }
}
