//! VNC's glue: where the session meets our `rfb` crate.
//!
//! [`prepare`] reads where the connection goes and how, from the file and the
//! switches. [`Glue`] is the crate's handler: it runs on the connection's thread,
//! answers the sign-in's questions ([`SignIn`]: the prompts, the keyring, the servers
//! the user said to remember) and tells the Wayland thread what happened in the
//! session's own terms ([`crate::events`]), as RDP's bridge does for FreeRDP.

use std::sync::Arc;
use std::time::Duration;

use rdpfile::catalog::Protocol;
use rdpfile::{Address, RdpFile};
use remote::{Capabilities, ClipboardEvent, Credentials, EndReason, GfxFrame, PointerUpdate};
use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::cli;
use crate::events::{ClipEvent, Event, Shared};
use crate::module::{can, clipboard_in_words, Module};
use crate::pins::{self, Open};
use crate::prompt;
use crate::signin::{Lead, SignIn};
use crate::tunnel::{self, Jump};

mod heads;
mod proxmox;
mod video;

/// How long one of the server's addresses may take to answer.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// A `--debug=vnc` line.
macro_rules! trace {
    ($($arg:tt)*) => {
        if crate::flags::debug("vnc") {
            eprintln!("{:9.3} vnc: {}", crate::flags::elapsed(), format!($($arg)*));
        }
    };
}

/// `--check`'s lines on a VNC connection's own settings ([`crate::module::notes`]).
pub fn notes(opts: &cli::Options, file: &RdpFile) -> Vec<String> {
    let on = |key: &str, default: bool| file.get_int(key).map_or(default, |v| v != 0);
    let mut notes = Vec::new();
    if on("vnc view only", false) {
        notes.push("View only: nothing typed, clicked or copied here is sent.".to_string());
    }
    if !on("vnc shared", true) {
        notes.push("Not shared: the server ends its other viewers' connections, or refuses this one.".to_string());
    }
    match require(file) {
        rfb::Require::Any => {}
        rfb::Require::Encrypted => notes.push("Encrypted only: a server that leaves the session unencrypted isn't connected to.".to_string()),
        rfb::Require::Checked => notes.push("Checked only: a server is connected to only when the session is encrypted and it shows who it is (a certificate, or its key).".to_string()),
    }
    if on("vnc allow none", false) {
        // As `prepare` reads it.
        notes.push(if opts.file.is_none() || opts.trust_file {
            "WARNING: connects to a server that asks for no sign-in (\"vnc allow none\"): nobody is checked, nothing is encrypted".to_string()
        } else {
            "Ignored: \"vnc allow none\" (a server that asks for no sign-in) is for a file of your own to say (--trust-file).".to_string()
        });
    }
    let machine = proxmox::machine(file);
    if let Some(machine) = &machine {
        notes.push(format!("Proxmox: the computer is a Proxmox VE server, and the session the console of its machine {}.", prompt::clean(machine, false)));
    }
    if machine.is_none() && file.get_str("vnc heads").is_some_and(|h| !h.trim().is_empty()) {
        let first = Protocol::Vnc.target(file).map_or(Protocol::Vnc.default_port(), |a| a.port);
        notes.push(match further_screens(file, first) {
            _ if opts.file.is_some() && !opts.trust_file => "Ignored: \"vnc heads\" (the computer's other screens) is for a file of your own to say (--trust-file).".to_string(),
            Ok(ports) => {
                let all: Vec<String> = std::iter::once(first).chain(ports).map(|p| p.to_string()).collect();
                let pointer = if on("vnc heads tablets", false) { "through the screen it is over (a tablet for each screen)" } else { "through the first, as a place in the whole desktop (one tablet for all)" };
                format!("Screens: {} of one computer as one desktop, left to right: ports {}. The pointer is sent {pointer}.", all.len(), all.join(", "))
            }
            Err(why) => format!("Error: {why}"),
        });
    }
    notes
}

/// `vnc heads`: the ports of the computer's other screens, in their order from the
/// left, after the first (`first`, the address's own): numbers with commas or spaces
/// between them. Each screen has a port of its own, and there are no more than
/// [`heads::MOST`].
fn further_screens(file: &RdpFile, first: u16) -> Result<Vec<u16>, String> {
    let mut ports = Vec::new();
    let words = file.get_str("vnc heads").unwrap_or_default();
    for word in words.split(|c: char| matches!(c, ',' | ';') || c.is_whitespace()).filter(|w| !w.is_empty()) {
        let Some(port) = word.parse::<u16>().ok().filter(|p| *p != 0) else {
            return Err(format!("\"vnc heads\" names the ports of the computer's other screens, and \"{}\" is no port", prompt::clean(word, false)));
        };
        if port == first || ports.contains(&port) {
            return Err(format!("\"vnc heads\" has port {port} twice with the first screen's: each screen has a port of its own"));
        }
        ports.push(port);
    }
    if ports.len() >= heads::MOST {
        return Err(format!("\"vnc heads\" names {} screens with the first: {} is the most", ports.len() + 1, heads::MOST));
    }
    Ok(ports)
}

/// `vnc security`: what the sign-in must give (0 whatever the server has, 1 an
/// encrypted session, 2 one with a server that shows who it is). A number that is none
/// of these asks for the most: a file never gets less than it says by a typing mistake.
fn require(file: &RdpFile) -> rfb::Require {
    match file.get_int("vnc security") {
        None | Some(0) => rfb::Require::Any,
        Some(1) => rfb::Require::Encrypted,
        Some(_) => rfb::Require::Checked,
    }
}

/// `vnc encoding`: the encoding asked for before the others, by its name.
fn encoding(file: &RdpFile) -> Option<i32> {
    match file.get_str("vnc encoding")?.trim().to_ascii_lowercase().as_str() {
        "tight" => Some(rfb::encoding::TIGHT),
        "zrle" => Some(rfb::encoding::ZRLE),
        "hextile" => Some(rfb::encoding::HEXTILE),
        "raw" => Some(rfb::encoding::RAW),
        "h264" => Some(rfb::encoding::OPEN_H264),
        _ => None,
    }
}

/// A VNC connection ready to start.
pub struct Start {
    /// Where it goes; `None` when no computer was given.
    address: Option<Address>,
    options: rfb::Options,
    /// The SSH tunnel it goes through, for all its ports.
    tunnel: Option<Arc<tunnel::Ssh>>,
    sign_in: SignIn,
    /// The most sound held back to ride out the network's jitter, in milliseconds
    /// (`--audio-latency`), where the server's sound is wanted.
    audio_ms: u32,
    /// The ports of the computer's other screens, each a connection of its own, shown
    /// with the first as one desktop ([`heads`]). None: one connection, as it is.
    screens: Vec<u16>,
    /// The address is a Proxmox server's, and this the way to one of its machines: its
    /// number or its name, and the sign-in there.
    console: Option<(String, SignIn)>,
    /// The machine has a pointer device for each screen (`vnc heads tablets`: [`heads`]).
    own_tablets: bool,
}

/// VNC's connection from `file` and the switches (`/v:` replaces the file's address).
pub fn prepare(opts: &cli::Options, file: Option<&RdpFile>) -> Result<Start, String> {
    let named = crate::with_switches(opts, &file.cloned().unwrap_or_default());
    let address = Protocol::Vnc.target(&named);
    let on = |key: &str, default: bool| named.get_int(key).map_or(default, |v| v != 0);
    // A file from elsewhere doesn't get to say that no sign-in will do.
    let own = opts.file.is_none() || opts.trust_file;
    let view_only = on("vnc view only", false);
    let jump = Jump::of(&named)?;
    let machine = proxmox::machine(&named);
    let protected = jump.is_some() && address.as_ref().is_some_and(|a| tunnel::ends_there(&a.host));
    let options = rfb::Options {
        host: address.as_ref().map(|a| a.host.clone()).unwrap_or_default(),
        shared: on("vnc shared", true),
        allow_none: own && on("vnc allow none", false),
        // (An SSH tunnel to the server's own computer is both.)
        // (Nor does a console of Proxmox's lack either: what it goes through is HTTPS, from a
        // server whose certificate was checked or accepted.)
        require: if protected || machine.is_some() { rfb::Require::Any } else { require(&named) },
        // JPEG where the file asks for it, by its quality (0, the least, to 9); with 10
        // (how the dialog writes "exact") every picture is the server's to the bit.
        jpeg: named.get_int("vnc quality").filter(|q| (0..=9).contains(q)).map(|q| q as u8),
        // Without the key, or with any other number (11 is how the dialog writes
        // "automatic"), the quality follows the link.
        follow: (!matches!(named.get_int("vnc quality"), Some(0..=10))).then_some(rfb::follow::WINDOW),
        // What came as JPEG is asked for again, exact, once the picture stands still,
        // unless the file says to leave it.
        repair: on("vnc repair", true).then_some(rfb::repair::QUIET),
        // The same for how hard the server packs what it sends: 0 to 9, else its own.
        compress: named.get_int("vnc compression").filter(|l| (0..=9).contains(l)).map(|l| l as u8),
        encoding: encoding(&named),
        // H.264 from a server that has it (Open H.264), decoded as RDP's is.
        video: media::available().inspect_err(|why| eprintln!("H.264: off ({why})")).is_ok().then_some(video::VIDEO),
        // Its halved colours guided by the brightness, where the file asks: here when
        // there is no GPU to do it (the renderer has the same word from `main`).
        guided: on(crate::GUIDED_KEY, false),
        // The remote computer's sound, from a server that sends it (QEMU's display),
        // unless the file leaves it there or wants none: RDP's key, and its default.
        audio: (named.get_int("audiomode").unwrap_or(0) == 0).then_some(rfb::audio::Format::STEREO),
        // A link that died without a word is noticed, always; the session is then
        // brought back unless the file says not to, as often as it says (RDP's keys,
        // and their defaults).
        keepalive: Some(rfb::Keepalive::default()),
        reconnect: on("autoreconnection enabled", true).then(|| rfb::Reconnect {
            attempts: named.get_int("autoreconnect max retries").filter(|n| *n > 0).map_or(20, |n| n.min(1000) as u32),
            ..rfb::Reconnect::default()
        }),
        // The pointer in its remote shape, drawn here. Looking only, the pointer to see
        // is the remote one, where it is: the server draws it into the picture.
        cursor: !view_only && on("vnc local cursor", true),
        view_only,
        // As for every protocol: a file from elsewhere shares it only if allowed to.
        clipboard: rdpfile::trust::Redirection::Clipboard.requested_by(&named),
        ..rfb::Options::default()
    };
    let mut sign_in = SignIn {
        host: options.host.clone(),
        port: address.as_ref().map_or(Protocol::Vnc.default_port(), |a| a.port),
        through: jump.clone(),
        protected,
        public: opts.public,
        always_prompt: opts.prompt || on("prompt for credentials", false),
        pinned: !opts.cert_fingerprints.is_empty(),
        only: opts.cert_fingerprints.iter().filter_map(|f| pins::hex(f)).collect(),
        user: opts.user.clone().or_else(|| named.get_str("username").map(str::trim).filter(|u| !u.is_empty()).map(str::to_string)),
        ..SignIn::new(Protocol::Vnc)
    };
    // (As for no sign-in: a file from elsewhere doesn't say where else to connect.)
    // (A Proxmox machine has one console, and no ports of its own.)
    let screens = if own && machine.is_none() { further_screens(&named, sign_in.port)? } else { Vec::new() };
    let tunnel = match (jump, &address) {
        (Some(jump), Some(a)) => Some(Arc::new(tunnel::Ssh::new(jump, &a.host, std::iter::once(a.port).chain(screens.iter().copied()).collect())?)),
        _ => None,
    };
    // The account is the Proxmox server's; the console behind it has its own password.
    let console = machine.map(|machine| {
        let inner = SignIn { host: sign_in.host.clone(), port: sign_in.port, protected: true, public: sign_in.public, ..SignIn::new(Protocol::Vnc) };
        (machine, std::mem::replace(&mut sign_in, inner))
    });
    Ok(Start { address, tunnel, options, sign_in, audio_ms: opts.audio_latency.unwrap_or(audio::DEFAULT_TARGET_MS), screens, console, own_tablets: on("vnc heads tablets", false) })
}

impl Module for Start {
    fn host(&self) -> String {
        let host = self.address.as_ref().map(|a| a.host.clone()).unwrap_or_default();
        match &self.console {
            Some((machine, _)) if !host.is_empty() => format!("{machine} on {host}"),
            _ => host,
        }
    }

    fn port(&self) -> u16 {
        self.address.as_ref().map_or(Protocol::Vnc.default_port(), |a| a.port)
    }

    fn view_only(&self) -> bool {
        self.options.view_only
    }

    /// RFB has no layout before the session runs: the server's desktop is what it is,
    /// and ours is asked for once the server says it takes one.
    fn set_layout(&mut self, _: &layout::Layout) -> Result<(), String> {
        Ok(())
    }

    fn start(self: Box<Self>, shared: Arc<Shared>, tx: Sender<Event>) -> Result<Box<dyn remote::Backend>, String> {
        let Some(address) = self.address else { return Err("no remote computer given (full address or /v:)".into()) };
        // (The crate gives the picture as steps for the GPU; without one, the session
        // runs the same steps on its copy of the desktop: `desktop.rs`.)
        let o = &self.options;
        if o.view_only {
            eprintln!("vnc: view only: nothing typed, clicked or copied here is sent");
        }
        trace!(
            "the sign-in {}; the picture {}{}{}; the pointer {}; the clipboard {}; sound {}; a connection that breaks {}",
            match o.require {
                rfb::Require::Any => "whatever the server offers",
                rfb::Require::Encrypted => "encrypted only",
                rfb::Require::Checked => "encrypted, with a server that shows who it is",
            },
            match (o.jpeg, o.follow) {
                (Some(q), _) => format!("as JPEG where the server likes, quality {q} of 9"),
                (None, Some(_)) => "to the bit while it arrives in time, as JPEG on a slow connection".to_string(),
                (None, None) => "to the bit".to_string(),
            },
            o.compress.map_or(String::new(), |l| format!(", compression {l} of 9")),
            o.encoding.map_or(String::new(), |e| format!(", encoding {e} first")),
            if o.cursor { "in its remote shape, drawn here" } else { "drawn by the server, into the picture" },
            match (o.clipboard, o.view_only) {
                (false, _) => "not shared",
                (true, true) => "the server's, here",
                (true, false) => "shared",
            },
            if o.audio.is_some() { "played here, from a server that sends it" } else { "not asked for" },
            o.reconnect.map_or("ends the session".to_string(), |r| format!("is made again, in up to {} attempts", r.attempts))
        );
        // With a GPU, a JPEG picture comes as its planes, for the GPU to make pixels of.
        let options = rfb::Options { planes: shared.gpu_pipeline.load(std::sync::atomic::Ordering::Acquire), ..self.options };
        let sound = options.audio.map(|_| Sound { output: crate::sound::Output::new(self.audio_ms, shared.audio.clone()), format: None, playing: false });
        if let Some((machine, account)) = self.console {
            let mut way = proxmox::Proxmox::new(account, self.tunnel.clone(), machine);
            let glue = Glue { shared, tx, shapes: Default::default(), sign_in: self.sign_in, sound, head: None, tunnel: self.tunnel, console: Some(way.open()) };
            let session = rfb::Session::connect_by(move || way.connect(), options, glue).map_err(|e| format!("session: {e}"))?;
            return Ok(Box::new(session));
        }
        if self.screens.is_empty() {
            let glue = Glue { shared, tx, shapes: Default::default(), sign_in: self.sign_in, sound, head: None, tunnel: self.tunnel.clone(), console: None };
            let session = connect(self.tunnel, &address.host, address.port, options, glue).map_err(|e| format!("session: {e}"))?;
            return Ok(Box::new(session));
        }
        // A connection for each screen, signed in one after the other, as one desktop.
        let ports: Vec<String> = std::iter::once(address.port).chain(self.screens.iter().copied()).map(|p| p.to_string()).collect();
        eprintln!(
            "vnc: {} screens of one computer, each a connection of its own: ports {}; the pointer is sent {}",
            ports.len(),
            ports.join(", "),
            if self.own_tablets { "through the screen it is over (a tablet for each screen)" } else { "through the first, as a place in the whole desktop (one tablet for all)" }
        );
        let joint = heads::Joint::new(shared.clone(), tx.clone(), ports.len(), self.own_tablets);
        let all = heads::Heads::new(joint.clone());
        let lead = Lead { held: self.sign_in.held.clone(), port: address.port };
        for (i, port) in self.screens.iter().copied().enumerate() {
            // The session's sound and clipboard are the first screen's connection's.
            let options = rfb::Options { audio: None, clipboard: false, ..options.clone() };
            let first = &self.sign_in;
            let sign_in = SignIn {
                host: first.host.clone(),
                port,
                through: first.through.clone(),
                protected: first.protected,
                public: first.public,
                always_prompt: first.always_prompt,
                pinned: first.pinned,
                only: first.only.clone(),
                user: first.user.clone(),
                going_on: first.going_on.clone(),
                lead: Some(lead.clone()),
                ..SignIn::new(Protocol::Vnc)
            };
            let glue = Glue { shared: shared.clone(), tx: tx.clone(), shapes: Default::default(), sign_in, sound: None, head: Some(joint.head(i + 1)), tunnel: self.tunnel.clone(), console: None };
            let host = address.host.clone();
            let tunnel = self.tunnel.clone();
            joint.then(Box::new(move || connect(tunnel, &host, port, options, glue)));
        }
        let glue = Glue { shared, tx, shapes: Default::default(), sign_in: self.sign_in, sound, head: Some(joint.head(0)), tunnel: self.tunnel.clone(), console: None };
        let tunnel = self.tunnel;
        joint.first(Box::new(move || connect(tunnel, &address.host, address.port, options, glue))).map_err(|e| format!("session: {e}"))?;
        Ok(Box::new(all))
    }
}

/// Connect to the server, through `tunnel` where there is one.
fn connect(tunnel: Option<Arc<tunnel::Ssh>>, host: &str, port: u16, options: rfb::Options, glue: Glue) -> std::io::Result<rfb::SessionHandle> {
    match tunnel {
        None => rfb::Session::connect(host, port, CONNECT_TIMEOUT, options, glue),
        Some(tunnel) => rfb::Session::connect_by(move || through(tunnel.as_ref(), port), options, glue),
    }
}

/// Why there is no tunnel, in the crate's terms.
fn no_tunnel(e: remote::NoTunnel) -> rfb::Error {
    match e {
        remote::NoTunnel::Cancelled => rfb::Error::Cancelled,
        remote::NoTunnel::Refused(why) => rfb::Error::NoWay { why, passing: false },
        remote::NoTunnel::Failed(why) => rfb::Error::NoWay { why, passing: true },
    }
}

/// A stream to `port` at the end of `tunnel`, which takes it before it knows whether the
/// server does: so wait for the server, which speaks first in RFB.
fn through(tunnel: &dyn remote::Tunnel, port: u16) -> rfb::Result<std::net::TcpStream> {
    use std::os::fd::{AsRawFd, OwnedFd};
    let socket = tunnel.socket(port).map_err(no_tunnel)?;
    let stream = std::os::unix::net::UnixStream::connect(socket)?;
    let mut fd = libc::pollfd { fd: stream.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: a valid pollfd for the length of the call.
    unsafe { libc::poll(&mut fd, 1, CONNECT_TIMEOUT.as_millis() as i32) };
    // (Its end already, and not the server's greeting?)
    let mut byte = 0u8;
    // SAFETY: an open socket and one byte to look at, which stays there.
    let closed = unsafe { libc::recv(fd.fd, (&raw mut byte).cast(), 1, libc::MSG_PEEK | libc::MSG_DONTWAIT) } == 0;
    match tunnel.trouble(closed) {
        Some(why) => Err(rfb::Error::NoWay { why, passing: true }),
        // (Only read, written and polled, as any socket is.)
        None => Ok(OwnedFd::from(stream).into()),
    }
}

/// The crate's handler behind a VNC session.
struct Glue {
    shared: Arc<Shared>,
    tx: Sender<Event>,
    /// The server's pointer shapes, by the crate's ids.
    shapes: crate::cursor::Shapes,
    sign_in: SignIn,
    /// Where the server's sound goes, if it is wanted.
    sound: Option<Sound>,
    /// This connection is one screen of a computer that has several: the picture and
    /// what happens to the connection go to the desktop they are joined in ([`heads`]).
    head: Option<heads::Head>,
    /// The tunnel it goes through.
    tunnel: Option<Arc<tunnel::Ssh>>,
    /// It is a console of Proxmox's: `sign_in` is then asked nothing.
    console: Option<proxmox::Open>,
}

impl Glue {
    /// Which of the computer's screens a line is about, where it has several.
    fn screen(&self) -> String {
        self.head.as_ref().map_or(String::new(), |h| format!("screen {}: ", h.number()))
    }
}

/// The server's sound (QEMU's audio), played as RDP's is: through the jitter buffer,
/// the drift correction and the output of `crates/audio`.
struct Sound {
    output: crate::sound::Output,
    /// The format the server was asked for.
    format: Option<rfb::audio::Format>,
    /// A stream is being played: the output is open for it.
    playing: bool,
}

impl Sound {
    fn take(&mut self, audio: rfb::Audio) {
        use remote::AudioOutput;
        match audio {
            rfb::Audio::Asked(format) => {
                self.format = Some(format);
                eprintln!("vnc: the server has sound: asked for it, at {} Hz in {}", format.rate, if format.channels == 2 { "stereo" } else { "mono" });
            }
            rfb::Audio::Begin => {
                trace!("sound: a stream begins");
                self.begin();
            }
            // (Samples with no start before them: of a stream that was playing
            // already when we asked.)
            rfb::Audio::Data(samples) => {
                if !samples.is_empty() && (self.playing || self.begin()) {
                    self.output.play(&samples);
                }
            }
            rfb::Audio::End => {
                trace!("sound: the stream has ended");
                self.end();
            }
        }
    }

    /// Open the output for a stream, in the format asked for. (It keeps a player that
    /// plays the same format already.)
    fn begin(&mut self) -> bool {
        use remote::AudioOutput;
        let Some(format) = self.format else { return false };
        self.playing = self.output.open(format.rate, format.channels.into());
        self.playing
    }

    /// The stream has ended, or its connection has: what is queued plays out.
    fn end(&mut self) {
        use remote::AudioOutput;
        if std::mem::take(&mut self.playing) {
            self.output.close();
        }
    }
}

impl rfb::Ask for Glue {
    fn credentials(&mut self, security: u8, name: bool) -> Option<Credentials> {
        trace!("{}the server asks for {} (security type {security})", self.screen(), if name { "a name and a password" } else { "a password" });
        if let Some(console) = &self.console {
            trace!("Proxmox gave it");
            return console.credentials();
        }
        let _one = self.head.as_ref().map(heads::Head::asking);
        let given = self.sign_in.credentials(name);
        if given.is_none() {
            trace!("no password was given");
        }
        given
    }

    fn certificate(&mut self, certificate: &rfb::Certificate) -> bool {
        let clean = |s: &str| prompt::clean(s, false);
        trace!("the server's certificate doesn't verify ({}): sha256 {}", clean(&certificate.problem), clean(&certificate.fingerprint));
        let _one = self.head.as_ref().map(heads::Head::asking);
        self.sign_in.certificate(certificate)
    }

    fn server_key(&mut self, key: &rfb::ServerKey) -> bool {
        trace!("the server shows an RSA key of {} bits: sha256 {}", key.bits, prompt::clean(&key.sha256, false));
        let _one = self.head.as_ref().map(heads::Head::asking);
        self.sign_in.server_key(key)
    }

    /// Said in the log, in the password's question and by the window.
    fn unencrypted(&mut self, security: u8) -> bool {
        trace!("security type {security} leaves the session unencrypted");
        if self.sign_in.protected {
            trace!("{} protects it", if self.console.is_some() { "Proxmox's HTTPS" } else { "the SSH tunnel" });
            return self.sign_in.unprotected(Open::Plain);
        }
        let open = if security == rfb::security::RA2NE { Open::Keyed } else { Open::Plain };
        if self.sign_in.says(open) {
            eprintln!("vnc: this session is not encrypted: what is shown and typed can be read, and changed, on the way");
            let _ = self.tx.send(Event::Unencrypted);
        }
        let _one = self.head.as_ref().map(heads::Head::asking);
        self.sign_in.unprotected(open)
    }

    /// Said in the log and in the password's question: the session is kept from those
    /// who listen, and nothing says the server is the one that was meant.
    fn unchecked(&mut self, security: u8) -> bool {
        trace!("security type {security} encrypts the session without a certificate");
        if !self.sign_in.protected && self.sign_in.says(Open::Unchecked) {
            eprintln!("vnc: this session is encrypted, with a server that doesn't show who it is: whoever takes its place on the way can read, and change, what is shown and typed");
        }
        let _one = self.head.as_ref().map(heads::Head::asking);
        self.sign_in.unprotected(Open::Unchecked)
    }

    fn again(&mut self, why: &str) -> bool {
        // (A console's password is good for one connection: nobody has another.)
        let again = self.console.is_none() && self.sign_in.again();
        eprintln!("vnc: {}the server didn't accept the sign-in ({}){}", self.screen(), prompt::clean(why, false), if again { "; asking again" } else { "" });
        again
    }
}

impl rfb::Handler for Glue {
    fn reached(&mut self, address: Option<std::net::SocketAddr>) {
        let way = if self.console.is_some() { "the console" } else { "the tunnel's end" };
        trace!("reached {}", address.map_or(way.to_string(), |a| a.to_string()));
        self.sign_in.reached();
    }

    fn way_broke(&mut self) -> bool {
        self.console.as_ref().is_some_and(proxmox::Open::broke) || self.tunnel.as_ref().is_some_and(|t| remote::Tunnel::broke(t.as_ref()))
    }

    /// Tell the Wayland thread to create the window.
    fn connected(&mut self, width: u32, height: u32, name: &str) {
        trace!("{}signed in: a desktop of {width}x{height}, named \"{}\"", self.screen(), prompt::clean(name, false));
        self.sign_in.signed_in();
        if let Some(head) = &self.head {
            return head.connected(width, height);
        }
        crate::launcher::status(promptproto::Status::Connected);
        let _ = self.tx.send(Event::Connected(width, height));
    }

    fn capabilities(&mut self, caps: Capabilities) {
        trace!("{}the connection can: {}", self.screen(), can(caps));
        match &self.head {
            Some(head) => head.capabilities(caps),
            None => drop(self.tx.send(Event::Capabilities(caps))),
        }
    }

    fn frame(&mut self, frame: GfxFrame) {
        match &self.head {
            Some(head) => head.frame(frame),
            None => self.shared.queue_frame(&self.tx, frame),
        }
    }

    fn desktop_resized(&mut self, width: u32, height: u32) {
        // The frame that follows carries the new size to the Wayland thread.
        trace!("{}the desktop is now {width}x{height}", self.screen());
    }

    fn screens(&mut self, layout: &rfb::Layout) {
        trace!("{}{}", self.screen(), screens_in_words(layout));
        // One screen of several: the desktop's screens are those, not this one's own.
        if self.head.is_some() {
            return;
        }
        let answer = match (layout.cause, layout.outcome) {
            (rfb::Cause::Us, rfb::Outcome::Done) => Some(true),
            // Passed on: the layout that follows, if one does, is the answer.
            (rfb::Cause::Us, rfb::Outcome::Forwarded) => return,
            (rfb::Cause::Us, _) => Some(false),
            _ => None,
        };
        // What comes with a refusal isn't the desktop's.
        if answer != Some(false) {
            let screens = layout.screens.iter().map(|s| remote::Rect { x: s.x.into(), y: s.y.into(), width: s.width.into(), height: s.height.into() }).collect();
            let _ = self.tx.send(Event::Screens(screens));
        }
        if let Some(taken) = answer {
            let _ = self.tx.send(Event::LayoutAnswer(taken));
        }
    }

    fn pointer(&mut self, update: PointerUpdate<'_>) {
        if let Some(shape) = self.shapes.update(update) {
            match &self.head {
                Some(head) => head.cursor(shape),
                None => drop(self.tx.send(Event::Cursor(shape))),
            }
        }
    }

    fn clipboard(&mut self, ev: ClipboardEvent<'_>) {
        trace!("{}", clipboard_in_words(&ev));
        let _ = self.tx.send(Event::Clip(ClipEvent::of(ev)));
    }

    fn bell(&mut self) {
        trace!("bell");
    }

    fn audio(&mut self, audio: rfb::Audio) {
        if let Some(sound) = &mut self.sound {
            sound.take(audio);
        }
    }

    /// Said where anyone reads the session's lines: the picture may be wrong for a
    /// moment, and this is why.
    fn undecoded(&mut self, why: &str, given_up: bool) {
        let next = if given_up { "it didn't come right, so H.264 isn't asked for any more" } else { "all of the picture is asked for again" };
        eprintln!("A picture sent as H.264 couldn't be decoded ({}): {next}.", prompt::clean(why, false));
    }

    /// The same: a paste on the server gives an older text, and this is why.
    fn text_too_long(&mut self, bytes: usize) {
        eprintln!("The copied text ({} KB) wasn't given to the remote computer: this server takes up to {} KB.", bytes.div_ceil(1024), rfb::MAX_OUR_CUT_TEXT / 1024);
    }

    /// And the other way: a paste here gives nothing.
    fn their_text_too_long(&mut self, bytes: usize) {
        eprintln!("The text copied on the remote computer ({} KB) can't be pasted here: up to {} KB is taken.", bytes.div_ceil(1024), rfb::MAX_CUT_TEXT / 1024);
    }

    /// Said where anyone reads the session's lines, not only with `--debug`: with a
    /// mouse that takes motion the remote pointer drifts from ours until ours is locked.
    fn pointer_mode(&mut self, relative: bool) {
        eprintln!("{}", mouse_in_words(relative));
    }

    /// Tell the Wayland thread, which shows it over the desktop, and the log, in the
    /// lines an RDP session has for the same.
    fn reconnecting(&mut self, attempt: u32, most: u32, why: &str) {
        self.sign_in.anew();
        // (The new connection's sound is asked for anew, once its server says it has any.)
        if let Some(sound) = &mut self.sound {
            sound.end();
        }
        // One write for both lines: nothing comes between them.
        eprint!("vnc: {}{}\nreconnecting: attempt {attempt} of {most}\n", self.screen(), prompt::clean(why, false));
        if let Some(head) = &self.head {
            return head.reconnecting(attempt, most);
        }
        crate::launcher::status(promptproto::Status::Reconnecting { attempt, max: most });
        let _ = self.tx.send(Event::Reconnecting(attempt, most));
    }

    /// The frame that follows makes the desktop's surface anew, at the size it has now.
    fn reconnected(&mut self, width: u32, height: u32, name: &str) {
        trace!("{}signed in again: a desktop of {width}x{height}, named \"{}\"", self.screen(), prompt::clean(name, false));
        self.sign_in.signed_in();
        // (With several screens, the session is back once every one of them is.)
        if let Some(head) = &self.head {
            return head.reconnected();
        }
        eprintln!("reconnected");
        crate::launcher::status(promptproto::Status::Connected);
        let _ = self.tx.send(Event::Reconnected);
    }

    fn quality(&mut self, step: &rfb::follow::Step) {
        trace!("picture quality {step}");
    }

    fn repair(&mut self, told: rfb::repair::Told) {
        trace!("a still picture: {told}");
    }

    fn paced(&mut self, continuous: bool) {
        trace!("{}", if continuous { "updates come as the server has them (ContinuousUpdates)" } else { "updates come one for each request" });
    }

    fn disconnected(&mut self, reason: EndReason) {
        trace!("{}ended: {}", self.screen(), prompt::clean(&format!("{reason:?}"), false));
        if let Some(sound) = &mut self.sound {
            sound.end();
        }
        // Before the window hears of it: the process may end on that word.
        self.sign_in.ended();
        if let Some(console) = &self.console {
            console.ended();
        }
        let reason = self.sign_in.end(reason);
        match &self.head {
            // (And every other screen's connection with this one.)
            Some(head) => head.ended(reason),
            None => drop(self.tx.send(Event::Ended(reason))),
        }
    }
}

/// The server's word on what its mouse takes, for the log.
fn mouse_in_words(relative: bool) -> &'static str {
    if relative {
        "vnc: the remote computer's mouse takes how far the pointer moved, not where it is: Ctrl+Alt+M locks the pointer to it"
    } else {
        "vnc: the remote computer's mouse takes the pointer's place again"
    }
}

/// The server's word on its desktop's size and screens, for the trace.
fn screens_in_words(layout: &rfb::Layout) -> String {
    let screens = layout.screens.iter().map(|s| format!("{}x{} at {},{}", s.width, s.height, s.x, s.y)).collect::<Vec<_>>().join("; ");
    let desktop = format!("{}x{}, {} screen(s): {screens}", layout.width, layout.height, layout.screens.len());
    match (layout.cause, layout.outcome) {
        (rfb::Cause::Us, rfb::Outcome::Done) => format!("the server took the size we asked for: {desktop}"),
        (rfb::Cause::Us, outcome) => {
            let why = match outcome {
                rfb::Outcome::Prohibited => "its settings don't allow it".to_string(),
                rfb::Outcome::OutOfResources => "it is out of resources".to_string(),
                rfb::Outcome::InvalidLayout => "it can't have those screens".to_string(),
                rfb::Outcome::Forwarded => "passed on, its answer follows".to_string(),
                rfb::Outcome::Failed(status) => format!("status {status}"),
                rfb::Outcome::Done => unreachable!("matched above"),
            };
            format!("the server didn't take the size we asked for: {why}")
        }
        (rfb::Cause::Other, _) => format!("another client changed the desktop: {desktop}"),
        (rfb::Cause::Server, _) => format!("the server's desktop: {desktop}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn made(args: &[&str], text: &str) -> Start {
        let o = cli::parse(args.iter().map(|a| a.to_string())).unwrap();
        prepare(&o, Some(&RdpFile::parse_str(text))).unwrap()
    }

    #[test]
    fn the_file_says_how_a_vnc_connection_is_made() {
        let options = |args: &[&str], text: &str| made(args, text).options;
        // Shared with the server's other viewers, and no connection without a sign-in.
        let d = options(&["f.rdp"], "full address:s:vnc://a.example:5901\n");
        assert_eq!((d.host.as_str(), d.shared, d.allow_none), ("a.example", true, false));
        // The certificate is checked against the name the connection goes to.
        assert_eq!(options(&["f.rdp", "/v:vnc://b.example"], "full address:s:vnc://a.example\n").host, "b.example");
        assert!(!options(&["f.rdp"], "full address:s:vnc://h\nvnc shared:i:0\n").shared);
        // The picture as the connection allows, the pointer drawn here, the clipboard
        // shared, the keyboard and the mouse ours to use.
        assert_eq!((d.jpeg, d.follow, d.cursor, d.clipboard, d.view_only), (None, Some(rfb::follow::WINDOW), true, true, false));
        // A still picture is made exact again, unless the file says to leave it.
        assert_eq!((d.repair, options(&["f.rdp"], "full address:s:vnc://h\nvnc repair:i:0\n").repair), (Some(rfb::repair::QUIET), None));
        let more = options(&["f.rdp"], "full address:s:vnc://h\nvnc quality:i:6\nvnc local cursor:i:0\nredirectclipboard:i:0\n");
        assert_eq!((more.jpeg, more.follow, more.cursor, more.clipboard), (Some(6), None, false, false));
        // Quality 10 is "exact"; 11, or a number that is none of them, follows the link.
        let quality = |text: &str| (options(&["f.rdp"], &format!("full address:s:vnc://h\n{text}")).jpeg, options(&["f.rdp"], &format!("full address:s:vnc://h\n{text}")).follow.is_some());
        assert_eq!((quality("vnc quality:i:10\n"), quality("vnc quality:i:11\n"), quality("vnc quality:i:-3\n"), quality("vnc quality:i:9\n")), ((None, false), (None, true), (None, true), (Some(9), false)));
        assert_eq!(options(&["f.rdp"], "full address:s:vnc://h\nvnc quality:i:0\nvnc compression:i:9\n").jpeg, Some(0));
        let packed = |text: &str| options(&["f.rdp"], &format!("full address:s:vnc://h\n{text}"));
        assert_eq!((packed("").compress, packed("vnc compression:i:0\n").compress, packed("vnc compression:i:9\n").compress, packed("vnc compression:i:10\n").compress), (None, Some(0), Some(9), None));
        // The encoding asked for first, by name; a name that is none of ours asks nothing.
        assert_eq!((packed("").encoding, packed("vnc encoding:s:\n").encoding, packed("vnc encoding:s:lzw\n").encoding), (None, None, None));
        assert_eq!((packed("vnc encoding:s:ZRLE\n").encoding, packed("vnc encoding:s: tight \n").encoding, packed("vnc encoding:s:hextile\n").encoding, packed("vnc encoding:s:raw\n").encoding), (Some(16), Some(7), Some(5), Some(0)));
        // H.264 is asked for of every server, and first where the file says so.
        assert_eq!((packed("vnc encoding:s:H264\n").encoding, packed("").video.is_some()), (Some(50), true));
        // What the sign-in must give; a number that isn't one of the three asks the most.
        use rfb::Require::{Any, Checked, Encrypted};
        assert_eq!((packed("").require, packed("vnc security:i:0\n").require, packed("vnc security:i:1\n").require, packed("vnc security:i:2\n").require, packed("vnc security:i:7\n").require), (Any, Any, Encrypted, Checked, Checked));
        // A dead connection is looked for, and the session brought back as an RDP
        // session is: unless the file says not to, as often as it says.
        assert_eq!((d.keepalive, d.reconnect), (Some(rfb::Keepalive::default()), Some(rfb::Reconnect::default())));
        assert_eq!(rfb::Reconnect::default().attempts, 20);
        let back = |text: &str| packed(text).reconnect.map(|r| r.attempts);
        assert_eq!((back("autoreconnection enabled:i:0\n"), packed("autoreconnection enabled:i:0\n").keepalive.is_some()), (None, true));
        assert_eq!((back("autoreconnect max retries:i:5\n"), back("autoreconnect max retries:i:0\n"), back("autoreconnect max retries:i:-2\n"), back("autoreconnect max retries:i:5000\n")), (Some(5), Some(20), Some(20), Some(1000)));
        // The server's sound is asked for unless the file leaves it there or wants
        // none, and held back as long as the switch says.
        let sound = |text: &str| packed(text).audio;
        assert_eq!((sound(""), sound("audiomode:i:0\n"), sound("audiomode:i:1\n"), sound("audiomode:i:2\n")), (Some(rfb::audio::Format::STEREO), Some(rfb::audio::Format::STEREO), None, None));
        assert_eq!((made(&["/v:vnc://h"], "").audio_ms, made(&["/v:vnc://h", "--audio-latency=250"], "").audio_ms), (audio::DEFAULT_TARGET_MS, 250));
        // Looking only: the server draws its own pointer.
        let look = made(&["f.rdp"], "full address:s:vnc://h\nvnc view only:i:1\n");
        assert!(look.view_only() && look.options.view_only && !look.options.cursor && look.options.clipboard);
        // Looking only, the pointer is the server's whatever the file says: ours moves nothing there.
        assert!(!options(&["f.rdp"], "full address:s:vnc://h\nvnc view only:i:1\nvnc local cursor:i:1\n").cursor);
        assert!(!made(&["f.rdp"], "full address:s:vnc://h\n").view_only());
        // "No sign-in will do" is for a file of one's own to say.
        let none = "full address:s:vnc://h\nvnc allow none:i:1\n";
        assert!(!options(&["f.rdp"], none).allow_none);
        assert!(options(&["f.rdp", "--trust-file"], none).allow_none);
        assert!(options(&["/v:vnc://h"], none).allow_none, "no file: what --set typed");
    }

    #[test]
    fn check_says_what_a_vnc_files_own_settings_do() {
        let said = |args: &[&str], text: &str| {
            let o = cli::parse(args.iter().map(|a| a.to_string())).unwrap();
            notes(&o, &RdpFile::parse_str(text)).iter().map(|n| n.split(':').next().unwrap().to_string()).collect::<Vec<_>>()
        };
        assert!(said(&["f.rdp"], "full address:s:vnc://h\nvnc shared:i:1\nvnc view only:i:0\nvnc allow none:i:0\n").is_empty());
        let all = "full address:s:vnc://h\nvnc shared:i:0\nvnc view only:i:1\nvnc allow none:i:1\n";
        assert_eq!(said(&["f.rdp"], all), ["View only", "Not shared", "Ignored"]);
        assert_eq!(said(&["f.rdp", "--trust-file"], all), ["View only", "Not shared", "WARNING"]);
        assert_eq!(said(&["/v:vnc://h"], "vnc allow none:i:1\n"), ["WARNING"]);
        assert_eq!(said(&["f.rdp"], "full address:s:vnc://h\nvnc security:i:1\n"), ["Encrypted only"]);
        assert_eq!(said(&["f.rdp"], "full address:s:vnc://h\nvnc security:i:2\nvnc view only:i:1\n"), ["View only", "Checked only"]);
    }

    #[test]
    fn the_sign_in_is_set_up_from_the_file_and_the_switches() {
        let s = made(&["f.rdp"], "full address:s:vnc://A.example:5901\nusername:s: ada \n").sign_in;
        assert_eq!((s.host.as_str(), s.port, s.place().as_str()), ("A.example", 5901, "A.example:5901"));
        assert_eq!(s.user.as_deref(), Some("ada"));
        assert!(!s.public && !s.always_prompt && !s.pinned);
        // VNC's own port isn't said, and an IPv6 address is in brackets when one is.
        assert_eq!(made(&["f.rdp"], "full address:s:vnc://h\n").sign_in.place(), "h");
        assert_eq!(made(&["f.rdp"], "full address:s:vnc://[fd00::5]:5902\n").sign_in.place(), "[fd00::5]:5902");
        let fingerprint = format!("sha256:{}", ["ab"; 32].join(":"));
        let s = made(&["f.rdp", "/public", "/prompt", "--user=bob", &format!("--cert-fingerprint={fingerprint}")], "full address:s:vnc://h\nusername:s:ada\n").sign_in;
        assert!(s.public && s.always_prompt && s.pinned);
        assert_eq!((s.user.as_deref(), s.only), (Some("bob"), vec!["ab".repeat(32)]));
        assert!(made(&["f.rdp"], "full address:s:vnc://h\nprompt for credentials:i:1\n").sign_in.always_prompt);
    }

    #[test]
    fn a_proxmox_machines_account_is_the_servers() {
        let s = made(&["f.rdp", "--trust-file", "/prompt"], "full address:s:vnc://pve.example\nusername:s:ada@pve\nvnc proxmox machine:s: 100 \nvnc heads:s:5971\nvnc security:i:2\n");
        assert_eq!((s.host().as_str(), s.port(), s.screens.len()), ("100 on pve.example", 8006, 0));
        // What is asked and remembered is under the Proxmox server's name, for all its machines.
        let (machine, account) = s.console.as_ref().unwrap();
        assert_eq!((machine.as_str(), account.place().as_str(), account.user.as_deref()), ("100", "pve.example:8006", Some("ada@pve")));
        assert!(account.always_prompt && !account.protected);
        // The console behind it is asked nothing, and its want of encryption is no want.
        assert!(s.sign_in.protected && !s.sign_in.always_prompt && s.options.require == rfb::Require::Any);
        // Another VNC server is as it was, and the key is VNC's alone.
        let plain = made(&["f.rdp"], "full address:s:vnc://h\nvnc proxmox machine:s: \n");
        assert!(plain.console.is_none() && plain.port() == 5900 && plain.host() == "h");
        let o = cli::parse(["f.rdp"].iter().map(|a| a.to_string())).unwrap();
        assert_eq!(notes(&o, &RdpFile::parse_str("full address:s:vnc://h\nvnc proxmox machine:s:web\nvnc heads:s:x\n")), ["Proxmox: the computer is a Proxmox VE server, and the session the console of its machine web."]);
    }

    #[test]
    fn the_file_names_the_computers_other_screens() {
        let own = |text: &str| {
            let o = cli::parse(["f.rdp", "--trust-file"].iter().map(|a| a.to_string())).unwrap();
            prepare(&o, Some(&RdpFile::parse_str(&format!("full address:s:vnc://h:5970\n{text}")))).map(|s| (s.screens, s.own_tablets))
        };
        // One connection, unless the file names more ports.
        assert_eq!(own(""), Ok((vec![], false)));
        assert_eq!(own("vnc heads:s:\n"), Ok((vec![], false)));
        assert_eq!(own("vnc heads:s:5971\n"), Ok((vec![5971], false)));
        assert_eq!(own("vnc heads:s: 5971, 5972;5973  5974\nvnc heads tablets:i:1\n"), Ok((vec![5971, 5972, 5973, 5974], true)));
        // What isn't a list of ports, each screen's own, is said and not guessed at.
        for bad in ["h2:5971", "0", "70000", "-1", "5970", "5971,5971", "1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16"] {
            assert!(own(&format!("vnc heads:s:{bad}\n")).is_err_and(|e| e.contains("\"vnc heads\"")), "{bad}");
        }
        assert_eq!(own("vnc heads:s:1 2 3 4 5 6 7 8 9 10 11 12 13 14 15\n").map(|s| s.0.len()), Ok(15));
        // A file from elsewhere doesn't say where else to connect.
        let theirs = made(&["f.rdp"], "full address:s:vnc://h:5970\nvnc heads:s:5971\n");
        assert!(theirs.screens.is_empty());
        // --check says what the session would do.
        let said = |args: &[&str], text: &str| {
            let o = cli::parse(args.iter().map(|a| a.to_string())).unwrap();
            notes(&o, &RdpFile::parse_str(&format!("full address:s:vnc://h:5970\n{text}")))
        };
        let trusted = ["f.rdp", "--trust-file"];
        assert_eq!(said(&trusted, ""), Vec::<String>::new());
        assert_eq!(said(&trusted, "vnc heads:s:5971\n"), ["Screens: 2 of one computer as one desktop, left to right: ports 5970, 5971. The pointer is sent through the first, as a place in the whole desktop (one tablet for all)."]);
        assert_eq!(said(&trusted, "vnc heads:s:5971 5972\nvnc heads tablets:i:1\n"), ["Screens: 3 of one computer as one desktop, left to right: ports 5970, 5971, 5972. The pointer is sent through the screen it is over (a tablet for each screen)."]);
        assert_eq!(said(&trusted, "vnc heads:s:x\n"), ["Error: \"vnc heads\" names the ports of the computer's other screens, and \"x\" is no port"]);
        assert_eq!(said(&["f.rdp"], "vnc heads:s:5971\n"), ["Ignored: \"vnc heads\" (the computer's other screens) is for a file of your own to say (--trust-file)."]);
    }

    #[test]
    fn the_servers_screens_in_words() {
        let screen = |x, width| rfb::Screen { id: 1, x, y: 0, width, height: 600, flags: 0 };
        let mut layout = rfb::Layout { cause: rfb::Cause::Server, outcome: rfb::Outcome::Done, width: 1600, height: 600, screens: vec![screen(0, 800), screen(800, 800)] };
        assert_eq!(screens_in_words(&layout), "the server's desktop: 1600x600, 2 screen(s): 800x600 at 0,0; 800x600 at 800,0");
        layout.cause = rfb::Cause::Us;
        assert!(screens_in_words(&layout).starts_with("the server took the size we asked for: 1600x600, 2 screen(s)"));
        layout.outcome = rfb::Outcome::Prohibited;
        assert_eq!(screens_in_words(&layout), "the server didn't take the size we asked for: its settings don't allow it");
        layout.outcome = rfb::Outcome::Failed(9);
        assert_eq!(screens_in_words(&layout), "the server didn't take the size we asked for: status 9");
    }

    #[test]
    fn the_mouses_kind_in_words() {
        assert!(mouse_in_words(true).contains("Ctrl+Alt+M locks the pointer"));
        assert!(mouse_in_words(false).ends_with("the pointer's place again"));
    }
}
