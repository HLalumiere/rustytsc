//! VNC's glue: where the session meets our `rfb` crate.
//!
//! [`prepare`] reads where the connection goes and how, from the file and the
//! switches. [`Glue`] is the crate's handler: it runs on the connection's thread,
//! answers the sign-in's questions ([`SignIn`]: the prompts, the keyring, the servers
//! the user said to remember) and tells the Wayland thread what happened in the
//! session's own terms ([`crate::events`]), as RDP's bridge does for FreeRDP.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use promptproto::{AuthKind, Privacy};
use rdpfile::catalog::Protocol;
use rdpfile::{Address, RdpFile};
use remote::{Capabilities, CertificateDecision, CertificateInfo, ClipboardEvent, Credentials, EndReason, GfxFrame, PointerUpdate};
use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::cli;
use crate::events::{ClipEvent, Event, Shared};
use crate::keyring::{self, Found, Kind, Target};
use crate::module::Module;
use crate::pins::{self, Open, What};
use crate::prompt;

mod heads;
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
    if file.get_str("vnc heads").is_some_and(|h| !h.trim().is_empty()) {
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
    sign_in: SignIn,
    /// The most sound held back to ride out the network's jitter, in milliseconds
    /// (`--audio-latency`), where the server's sound is wanted.
    audio_ms: u32,
    /// The ports of the computer's other screens, each a connection of its own, shown
    /// with the first as one desktop ([`heads`]). None: one connection, as it is.
    screens: Vec<u16>,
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
    let options = rfb::Options {
        host: address.as_ref().map(|a| a.host.clone()).unwrap_or_default(),
        shared: on("vnc shared", true),
        allow_none: own && on("vnc allow none", false),
        require: require(&named),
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
    let sign_in = SignIn {
        host: options.host.clone(),
        port: address.as_ref().map_or(Protocol::Vnc.default_port(), |a| a.port),
        public: opts.public,
        always_prompt: opts.prompt || on("prompt for credentials", false),
        pinned: !opts.cert_fingerprints.is_empty(),
        only: opts.cert_fingerprints.iter().filter_map(|f| pins::hex(f)).collect(),
        user: opts.user.clone().or_else(|| named.get_str("username").map(str::trim).filter(|u| !u.is_empty()).map(str::to_string)),
        ..SignIn::default()
    };
    // (As for no sign-in: a file from elsewhere doesn't say where else to connect.)
    let screens = if own { further_screens(&named, sign_in.port)? } else { Vec::new() };
    Ok(Start { address, options, sign_in, audio_ms: opts.audio_latency.unwrap_or(audio::DEFAULT_TARGET_MS), screens, own_tablets: on("vnc heads tablets", false) })
}

impl Module for Start {
    fn host(&self) -> String {
        self.address.as_ref().map(|a| a.host.clone()).unwrap_or_default()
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
        if self.screens.is_empty() {
            let glue = Glue { shared, tx, shapes: Default::default(), sign_in: self.sign_in, sound, head: None };
            let session = rfb::Session::connect(&address.host, address.port, CONNECT_TIMEOUT, options, glue).map_err(|e| format!("session: {e}"))?;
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
                public: first.public,
                always_prompt: first.always_prompt,
                pinned: first.pinned,
                only: first.only.clone(),
                user: first.user.clone(),
                going_on: first.going_on.clone(),
                lead: Some(lead.clone()),
                ..SignIn::default()
            };
            let glue = Glue { shared: shared.clone(), tx: tx.clone(), shapes: Default::default(), sign_in, sound: None, head: Some(joint.head(i + 1)) };
            let host = address.host.clone();
            joint.then(Box::new(move || rfb::Session::connect(&host, port, CONNECT_TIMEOUT, options, glue)));
        }
        let glue = Glue { shared, tx, shapes: Default::default(), sign_in: self.sign_in, sound, head: Some(joint.head(0)) };
        joint.first(Box::new(move || rfb::Session::connect(&address.host, address.port, CONNECT_TIMEOUT, options, glue))).map_err(|e| format!("session: {e}"))?;
        Ok(Box::new(all))
    }
}

/// The first screen's sign-in, for a further screen of the same computer
/// ([`heads`]): what signed the first in is tried before anyone is asked again.
#[derive(Clone)]
struct Lead {
    /// What the keyring holds for the first screen's connection.
    held: Arc<Mutex<Option<keyring::Held>>>,
    /// The first screen's port, which a saved password is under.
    port: u16,
}

/// Why the user is asked whether to go on without some protection.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Why {
    /// The server showed more of who it is before.
    LessThanBefore,
    /// A password nobody typed now is sent if they do.
    SendsPassword,
}

/// The sign-in's questions, answered: by the runner's pipe, the keyring, the servers
/// the user said to remember, and at last the user (the app's dialogs, or the
/// terminal). RFB signs in once a connection, so a password the server turns down is
/// asked for again on a new one ([`SignIn::again`]), and what was accepted on the first
/// isn't asked about on the next. No password is kept here once the server has
/// answered. One that was typed is held in the keyring for the session's length
/// ([`keyring::Held`]: in the keyring's memory, never on disk), so that a session
/// brought back after its connection broke signs in again with nobody asked, and is
/// removed from there when the session has ended. A saved one is read again. Where
/// neither can be (`/public`, no keyring), the user is asked again.
///
/// A password nobody typed for this connection (saved, held, the first screen's) goes to
/// a server that isn't checked, or over a connection that isn't encrypted, only where the
/// user goes on with that for this server: they said yes when asked, or typed one there
/// in this session, seeing what it lacks. (Having it remembered says nothing for the next
/// session, which asks before it sends it.) A server known by its certificate or key, or
/// that this session reached with more, is asked about as soon as it shows less.
#[derive(Default)]
struct SignIn {
    host: String,
    port: u16,
    /// Nothing is kept on this machine (`/public`): no keyring, no remembered server.
    public: bool,
    /// Ask even when a password is saved (`/prompt`); saving is still offered.
    always_prompt: bool,
    /// `--cert-fingerprint` was given: `only` names the certificates and keys to
    /// accept, and nobody is asked about another.
    pinned: bool,
    only: Vec<String>,
    /// The name to offer where the server wants one (`--user`, the file's).
    user: Option<String>,
    /// What the connection under way lacks, which the password's question says; `None`
    /// for one that is encrypted, with a server that showed who it is.
    open: Option<Open>,
    /// What the log said last that a connection lacks.
    said: Option<Open>,
    /// What the user goes on without in this session, by the port it was said of: a
    /// password they typed on such a connection, or a yes to the question. (Shared with
    /// the computer's further screens.)
    going_on: Arc<Mutex<Vec<(u16, Open)>>>,
    /// The user typed the password for the connection under way (or the runner gave it),
    /// having been told what it lacks.
    typed: bool,
    /// What this session's last connection that signed in lacked; the outer `None` before
    /// there was one.
    was_in: Option<Option<Open>>,
    /// Why the connection was given up, where the crate has no word for it.
    why: Option<String>,
    /// How often the server turned the sign-in down.
    refused: u32,
    /// The password came from the runner's pipe: it has no other to give.
    given: bool,
    /// The keyring's password was offered once; asked again, it was refused.
    tried_saved: bool,
    /// The note that there is no keyring was shown.
    said_unavailable: bool,
    /// What was typed and is to be remembered, once the server takes it.
    to_save: Option<(Target, keyring::Saved)>,
    /// The certificates and keys accepted so far, by their SHA-256 in hex.
    accepted: Vec<String>,
    /// The session is being brought back: its new connection signs in as a first one.
    back: bool,
    /// What the sign-in under way was given, if it wasn't the keyring's saved one: to
    /// be held in the keyring once the server takes it.
    to_hold: Option<keyring::Saved>,
    /// The password that signed the session in, held in the keyring until it ends.
    /// (Shared with the computer's further screens, which read it from there: [`Lead`].)
    held: Arc<Mutex<Option<keyring::Held>>>,
    /// This is a further screen of a computer: its first screen's sign-in.
    lead: Option<Lead>,
    /// The first screen's password was offered once.
    tried_lead: bool,
}

impl SignIn {
    /// Sign-ins the server may turn down before we stop asking (RDP's count).
    const MAX_TRIES: u32 = 3;

    /// The server as the questions name it: its port too, unless it is VNC's own.
    fn place(&self) -> String {
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        if self.port == Protocol::Vnc.default_port() {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }

    /// Whether to say in the log that the connection lacks `open`: not again when it was
    /// the last thing said of it.
    fn says(&mut self, open: Open) -> bool {
        self.said.replace(open) != Some(open)
    }

    /// What the questions say of the connection.
    fn privacy(&self) -> Privacy {
        match self.open {
            None => Privacy::Private,
            Some(Open::Unchecked) => Privacy::Unchecked,
            Some(Open::Keyed | Open::Plain) => Privacy::Plain,
        }
    }

    /// A new connection is made: nothing is known of it yet.
    fn reached(&mut self) {
        self.open = None;
        self.typed = false;
        self.why = None;
    }

    /// The connection lacks `open`: whether to go on. A session one asked for isn't
    /// refused for it, unless `--cert-fingerprint` names who the server must be; the
    /// user is asked where more was seen of this server before: its certificate or key is
    /// remembered, or this session's last connection to it lacked less.
    fn unprotected(&mut self, open: Open) -> bool {
        self.open = Some(open);
        // (A server that shows its key is judged by that, next: `judge`.)
        let shows = open == Open::Keyed;
        if self.pinned && !shows {
            return self.refuse(format!("{} shows neither a certificate nor a key, and --cert-fingerprint names the one to accept", prompt::clean(&self.place(), false)));
        }
        let known = !shows && [What::Certificate, What::Key].into_iter().any(|what| self.pin(what).and_then(|p| pins::lookup(&p)).is_some());
        let had_more = self.was_in.is_some_and(|was| !was.is_some_and(|was| was.covers(open)));
        if self.goes_on(open, known) || !(known || had_more) {
            return true;
        }
        self.ask_to_go_on(open, Why::LessThanBefore)
    }

    /// Where the list of servers keeps `what` for this one; `None` with `/public`.
    fn pin(&self, what: What) -> Option<pins::Place> {
        if self.public {
            return None;
        }
        pins::Place::new(Protocol::Vnc.name(), &self.host, self.port, what)
    }

    /// Whether the user goes on without `open`: said in this session, or remembered. Of
    /// a further screen, what was said of the computer's first one holds too, unless
    /// only its `own` counts.
    fn goes_on(&self, open: Open, own: bool) -> bool {
        let first = self.lead.as_ref().filter(|_| !own).map(|l| l.port);
        let mut ports = std::iter::once(self.port).chain(first);
        let said = self.going_on.lock().unwrap_or_else(PoisonError::into_inner);
        ports.any(|port| said.iter().any(|(p, o)| *p == port && o.covers(open)) || (!self.public && pins::accepted(Protocol::Vnc.name(), &self.host, port).is_some_and(|o| o.covers(open))))
    }

    /// The user goes on without `open`, for the rest of the session.
    fn went_on(&self, open: Open) {
        let mut said = self.going_on.lock().unwrap_or_else(PoisonError::into_inner);
        if !said.contains(&(self.port, open)) {
            said.push((self.port, open));
        }
    }

    /// Whether a password nobody typed now may be sent over the connection under way:
    /// the user is asked, unless they go on with what it lacks already.
    fn may_send(&mut self) -> bool {
        match self.open {
            Some(open) => self.goes_on(open, false) || self.ask_to_go_on(open, Why::SendsPassword),
            None => true,
        }
    }

    /// Ask the user whether to go on, and say why it's asked.
    fn ask_to_go_on(&mut self, open: Open, why: Why) -> bool {
        let question = prompt::Unprotected { host: self.host.clone(), port: self.port, privacy: self.privacy(), before: why == Why::LessThanBefore, password: why == Why::SendsPassword };
        let decision = prompt::unprotected(&question, self.pin(What::Unprotected).is_some());
        if decision == CertificateDecision::Reject {
            return self.refuse(format!("the connection to {} isn't protected, and wasn't accepted", prompt::clean(&self.place(), false)));
        }
        if decision == CertificateDecision::AcceptPermanently {
            self.always(open);
        }
        self.went_on(open);
        true
    }

    /// Keep that the user goes on without `open`, for the sessions to come.
    fn always(&self, open: Open) {
        if self.pin(What::Unprotected).is_some() {
            match pins::accept(Protocol::Vnc.name(), &self.host, self.port, open) {
                Ok(()) => eprintln!("vnc: {}'s connections are accepted as they are from now on (kept in {})", prompt::clean(&self.place(), false), prompt::clean(&pins::shown_path(), false)),
                Err(e) => eprintln!("vnc: the answer couldn't be remembered ({})", prompt::clean(&e, false)),
            }
        }
    }

    /// Give the connection up, and say why. Always `false`.
    fn refuse(&mut self, why: String) -> bool {
        eprintln!("vnc: {why}");
        self.why = Some(why);
        false
    }

    /// The session's end in our words, where the crate knows only that we said no. (Not
    /// where the question was cancelled because the session is asked to end.)
    fn end(&mut self, reason: EndReason) -> EndReason {
        match self.why.take() {
            Some(why) if reason == EndReason::Local && !crate::signals::cancelled() => EndReason::Error(why),
            _ => reason,
        }
    }

    /// The password, and the name where `name` says the server wants one: the runner's,
    /// else the one held for this session (when it is brought back), else the keyring's
    /// saved one (once a connection made or made again), else typed, with the offer to
    /// remember it.
    fn credentials(&mut self, name: bool) -> Option<Credentials> {
        let target = if self.public { None } else { Target::at(Kind::Vnc, &self.host, self.port) };
        // Asked again: what was given was turned down.
        self.to_hold = None;
        let hold = |c: &Credentials| c.password.as_ref().filter(|_| target.is_some()).map(|p| keyring::Saved { user: c.username.clone().unwrap_or_default(), password: p.clone() });
        if let Some(c) = prompt::from_runner() {
            self.given = true;
            self.typed = true;
            self.to_hold = hold(&c);
            return Some(c);
        }
        if self.public && !std::mem::replace(&mut self.said_unavailable, true) {
            eprintln!("keyring: not used (/public)");
        }
        if self.back && self.refused == 0 && target.is_some() && self.held().is_some() && !self.may_send() {
            return None;
        }
        if let (true, 0, Some(t), Some(saved)) = (self.back, self.refused, &target, self.held().as_ref().and_then(keyring::Held::read)) {
            eprintln!("keyring: signing in again to {} with the password held for this session", t.describe());
            let username = Some(saved.user.clone()).filter(|u| name && !u.is_empty());
            return Some(Credentials { username, domain: None, password: Some(saved.password.clone()) });
        }
        let user = self.user.clone().filter(|_| name);
        let mut can_save = false;
        if let Some(t) = &target {
            // Asked again: what was given was turned down.
            self.to_save = None;
            let first = !std::mem::replace(&mut self.tried_saved, true);
            match keyring::lookup(t, user.as_deref()) {
                Found::Yes(saved) if first && !self.always_prompt && self.refused == 0 => {
                    if !self.may_send() {
                        return None;
                    }
                    let whose = if name && !saved.user.is_empty() { format!(" as {}", prompt::clean(&saved.user, false)) } else { String::new() };
                    eprintln!("keyring: signing in to {}{whose} with the saved password", t.describe());
                    let username = Some(saved.user.clone()).filter(|u| name && !u.is_empty());
                    return Some(Credentials { username, domain: None, password: Some(saved.password.clone()) });
                }
                Found::Yes(_) | Found::No => can_save = true,
                Found::Unavailable(why) if !self.said_unavailable => {
                    self.said_unavailable = true;
                    eprintln!("keyring: not available, so the password can't be saved ({})", prompt::clean(&why, false));
                }
                Found::Unavailable(_) => {}
            }
        }
        // A further screen of the same computer: what signed its first screen in is
        // tried once before anyone is asked (what the keyring holds for it, else what
        // is saved for it), and held for this connection if the server takes it.
        if let (Some(lead), Some(t), false, 0) = (self.lead.clone(), &target, self.tried_lead, self.refused) {
            self.tried_lead = true;
            let held = lead.held.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(keyring::Held::read);
            let saved = || match Target::at(Kind::Vnc, &self.host, lead.port).map(|first| keyring::lookup(&first, user.as_deref())) {
                Some(Found::Yes(saved)) if !self.always_prompt => Some(saved),
                _ => None,
            };
            if let Some(found) = held.or_else(saved) {
                if !self.may_send() {
                    return None;
                }
                eprintln!("keyring: signing in to {} with the password of the computer's first screen", t.describe());
                let given = Credentials { username: Some(found.user.clone()).filter(|u| name && !u.is_empty()), domain: None, password: Some(found.password.clone()) };
                self.to_hold = hold(&given);
                return Some(given);
            }
        }
        if self.back && self.refused == 0 {
            eprintln!("vnc: asking for the password, to sign in again: the session keeps none, and none is held for it in the keyring");
        }
        let kind = if name { AuthKind::Server } else { AuthKind::Password };
        // The app may have a password in its directory, which nobody types either: whether
        // it asks before it gives that is ours to say, as for one from the keyring.
        let accepted = self.open.is_some_and(|open| self.goes_on(open, false));
        let allow_always = self.open.is_some() && !accepted && self.pin(What::Unprotected).is_some();
        let request = prompt::Request { kind, host: Some(self.place()), username: user, domain: None, retry: self.refused > 0, privacy: self.privacy(), redirected: None, accepted, allow_always, also_for: None };
        let offer = target.as_ref().filter(|_| can_save).map(Target::describe);
        let prompt::Answer { credentials: typed, remember, always } = prompt::credentials(&request, offer.as_deref())?;
        if let (true, Some(open)) = (always, self.open) {
            self.always(open);
            self.went_on(open);
        }
        self.typed = true;
        // A VNC server's names have no domains: what was typed goes as it was typed.
        let username = prompt::account(typed.domain.as_deref(), typed.username.as_deref()).filter(|_| name);
        let given = Credentials { username, domain: None, password: typed.password.clone() };
        self.to_hold = hold(&given);
        if let (true, Some(t), Some(password)) = (remember, target, &typed.password) {
            self.to_save = Some((t, keyring::Saved { user: given.username.clone().unwrap_or_default(), password: password.clone() }));
        }
        Some(given)
    }

    /// The connection broke and a new one is made: its sign-in is a first one again,
    /// with the keyring's password offered once more and the tries counted from none.
    fn anew(&mut self) {
        self.back = true;
        self.tried_saved = false;
        self.tried_lead = false;
        self.refused = 0;
        self.to_save = None;
    }

    /// What the keyring holds for this session, if anything.
    fn held(&self) -> std::sync::MutexGuard<'_, Option<keyring::Held>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The session has ended: what the keyring held for it is removed.
    fn ended(&mut self) {
        self.to_hold = None;
        if self.held().take().is_some() {
            trace!("the password held in the keyring for this session is removed");
        }
    }

    /// The server turned the sign-in down: whether to ask again, on a new connection.
    fn again(&mut self) -> bool {
        self.refused += 1;
        self.to_save = None;
        // (What was held is no longer the server's password either.)
        self.to_hold = None;
        *self.held() = None;
        !self.given && self.refused < Self::MAX_TRIES
    }

    /// Signed in: what was typed is good. It is held in the keyring for the session's
    /// length, and remembered there for the next ones if the user said so (on a thread:
    /// the keyring may ask to be unlocked).
    fn signed_in(&mut self) {
        self.back = false;
        self.was_in = Some(self.open);
        // (A server that asked for nothing, or got a password nobody typed, was agreed to
        // where it was asked about, and only there.)
        if let (true, Some(open)) = (std::mem::take(&mut self.typed), self.open) {
            self.went_on(open);
        }
        if let Some(given) = self.to_hold.take() {
            let held = Target::at(Kind::Vnc, &self.host, self.port).ok_or_else(|| "the server has no name to hold it under".to_string()).and_then(|t| keyring::hold(&t, &given.user, &given.password));
            match held {
                Ok(held) => {
                    trace!("the password is held in the keyring until the session ends");
                    *self.held() = Some(held);
                }
                Err(why) => {
                    *self.held() = None;
                    eprintln!("keyring: the password can't be held for this session ({}): it is asked for again if the connection breaks", prompt::clean(&why, false));
                }
            }
        }
        if let Some((t, s)) = self.to_save.take() {
            keyring::saving(format!("the password for {}", t.describe()), move || match keyring::save(&t, &s.user, &s.password) {
                Ok(()) => eprintln!("keyring: saved the password for {}", t.describe()),
                Err(e) => eprintln!("keyring: couldn't save the password for {}: {}", t.describe(), prompt::clean(&e, false)),
            });
        }
    }

    /// Whether to go on with a certificate or key the connection can't vouch for, by
    /// its SHA-256: accepted before in this session, named by `--cert-fingerprint`, or
    /// remembered for this server, else `ask`ed of the user (with the one remembered,
    /// when this is another, and whether "always" may be offered).
    fn judge(&mut self, what: What, sha256: &str, ask: impl FnOnce(Option<String>, bool) -> CertificateDecision) -> bool {
        let noun = if what == What::Key { "key" } else { "certificate" };
        let Some(hex) = pins::hex(sha256) else {
            eprintln!("{noun} refused: its fingerprint can't be read ({})", prompt::clean(sha256, false));
            return false;
        };
        if self.accepted.contains(&hex) {
            return true;
        }
        if self.pinned {
            let named = self.only.contains(&hex);
            if !named {
                eprintln!("{noun} refused: {}'s {noun} (sha256 {}) isn't one --cert-fingerprint names", prompt::clean(&self.place(), false), pins::colons(&hex));
            }
            return named;
        }
        let place = self.pin(what);
        let kept = place.as_ref().and_then(pins::lookup);
        if kept.as_deref() == Some(hex.as_str()) {
            trace!("the {noun} is the one remembered for this server");
            self.accepted.push(hex);
            return true;
        }
        // A server known by the other of the two has changed as well, and may be another.
        let previous = kept.map(|k| pins::colons(&k)).or_else(|| {
            let (other, noun) = if what == What::Key { (What::Certificate, "certificate") } else { (What::Key, "key") };
            Some(format!("{} (its {noun})", pins::colons(&pins::lookup(&self.pin(other)?)?)))
        });
        let decision = ask(previous, place.is_some());
        if decision == CertificateDecision::Reject {
            return false;
        }
        if let (CertificateDecision::AcceptPermanently, Some(place)) = (decision, place) {
            match pins::save(place, &hex) {
                Ok(()) => eprintln!("{noun}: remembered for {} (in {})", prompt::clean(&self.place(), false), pins::shown_path()),
                Err(e) => eprintln!("{noun}: couldn't be remembered ({})", prompt::clean(&e, false)),
            }
        }
        self.accepted.push(hex);
        true
    }

    fn certificate(&mut self, c: &rfb::Certificate) -> bool {
        let (host, port) = (self.host.clone(), self.port);
        self.judge(What::Certificate, &c.fingerprint, |previous, keep| {
            let info = CertificateInfo {
                host,
                port,
                common_name: c.common_name.clone(),
                subject: c.subject.clone(),
                issuer: c.issuer.clone(),
                fingerprint: c.fingerprint.clone(),
                fingerprint_is_pem: false,
                changed: previous.is_some(),
                old_subject: None,
                old_issuer: None,
                old_fingerprint: previous,
                mismatch: c.mismatch,
                gateway: false,
                redirect: false,
            };
            prompt::certificate(&info, keep)
        })
    }

    fn server_key(&mut self, k: &rfb::ServerKey) -> bool {
        let (host, port) = (self.host.clone(), self.port);
        self.judge(What::Key, &k.sha256, |previous, keep| {
            prompt::server_key(&prompt::KeyInfo { host, port, bits: k.bits, sha1: k.sha1.clone(), sha256: k.sha256.clone(), previous }, keep)
        })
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
        if self.sign_in.says(Open::Unchecked) {
            eprintln!("vnc: this session is encrypted, with a server that doesn't show who it is: whoever takes its place on the way can read, and change, what is shown and typed");
        }
        let _one = self.head.as_ref().map(heads::Head::asking);
        self.sign_in.unprotected(Open::Unchecked)
    }

    fn again(&mut self, why: &str) -> bool {
        let again = self.sign_in.again();
        eprintln!("vnc: {}the server didn't accept the sign-in ({}){}", self.screen(), prompt::clean(why, false), if again { "; asking again" } else { "" });
        again
    }
}

impl rfb::Handler for Glue {
    fn reached(&mut self, address: std::net::SocketAddr) {
        trace!("reached {address}");
        self.sign_in.reached();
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
    use std::sync::atomic::Ordering;
    use crate::launcher::tests::{alone, detach, fake_launcher};
    use promptproto::{CertDecision, CredAnswer, Secret, ToLauncher, ToSession};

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

    /// A sign-in that keeps nothing on this machine: the tests' keyring and list of
    /// servers are the developer's own.
    fn public() -> SignIn {
        SignIn { host: "h.example".into(), port: 5901, public: true, said_unavailable: true, ..SignIn::default() }
    }

    #[test]
    fn a_password_is_asked_for_alone_and_again_after_a_refusal() {
        let _g = alone();
        let launcher = fake_launcher(|m| match m {
            ToLauncher::Credentials { id, retry, .. } => {
                let password = Secret::new(if *retry { "second".into() } else { "first".into() });
                Some(ToSession::Credentials { id: *id, answer: Some(CredAnswer { user: "CORP\\typed".into(), password, remember: true, always: false }) })
            }
            _ => None,
        });
        let mut s = public();
        assert!(s.says(Open::Unchecked) && !s.says(Open::Unchecked), "said once");
        assert!(s.says(Open::Plain) && !s.says(Open::Plain), "said once");
        assert!(s.unprotected(Open::Plain), "a server one knows nothing of isn't refused");
        // A password alone: whatever name the dialog sends back isn't used.
        let c = s.credentials(false).unwrap();
        assert_eq!((c.username.as_deref(), c.domain.as_deref(), c.password.as_deref()), (None, None, Some("first")));
        // Turned down: asked again, as a retry, up to three times in all.
        assert!(s.again());
        let c = s.credentials(false).unwrap();
        assert_eq!(c.password.as_deref(), Some("second"));
        assert!(s.again() && !s.again());
        // Where the server wants a name: the one given is offered, and what is typed
        // goes whole (a VNC server has no domains).
        let mut named = SignIn { user: Some("ada".into()), ..public() };
        let c = named.credentials(true).unwrap();
        assert_eq!((c.username.as_deref(), c.domain.as_deref()), (Some("CORP\\typed"), None));
        // Nothing is kept with /public, whatever the dialog answers.
        assert!(s.to_save.is_none() && named.to_save.is_none());
        detach();
        let asked: Vec<_> = launcher.join().unwrap();
        let line = |kind, user: &str, retry| ToLauncher::Credentials { id: 0, kind, host: "h.example:5901".into(), user: user.into(), retry, remember: false, privacy: promptproto::Privacy::Plain, redirected: None, accepted: false, allow_always: false, also_for: None };
        let same = |got: &ToLauncher, want: ToLauncher| match (got, want) {
            (ToLauncher::Credentials { kind, host, user, retry, remember, privacy, .. }, ToLauncher::Credentials { kind: k, host: h, user: u, retry: r, remember: m, privacy: p, .. }) => {
                assert_eq!((*kind, host, user, *retry, *remember, *privacy), (k, &h, &u, r, m, p))
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(asked.len(), 3);
        same(&asked[0], line(AuthKind::Password, "", false));
        same(&asked[1], line(AuthKind::Password, "", true));
        // (The second sign-in never heard that it wouldn't be encrypted.)
        match &asked[2] {
            ToLauncher::Credentials { kind: AuthKind::Server, user, retry: false, privacy: promptproto::Privacy::Private, .. } => assert_eq!(user, "ada"),
            other => panic!("{other:?}"),
        }
    }

    /// A sign-in that may use the keyring (the tests' stand-in for it: nothing saved
    /// there, and what a session holds kept in a list).
    fn kept(host: &str) -> SignIn {
        SignIn { host: host.into(), port: 5901, said_unavailable: true, ..SignIn::default() }
    }

    #[test]
    fn a_session_brought_back_signs_in_with_what_the_keyring_holds_for_it() {
        let _g = alone();
        let launcher = fake_launcher(|m| match m {
            ToLauncher::Credentials { id, retry, .. } => {
                let password = Secret::new(if *retry { "second".into() } else { "first".into() });
                Some(ToSession::Credentials { id: *id, answer: Some(CredAnswer { user: "ada".into(), password, remember: false, always: false }) })
            }
            _ => None,
        });
        let held = || keyring::held_for("held-a.example:5901");
        let mut s = kept("held-a.example");
        // Turned down once, then signed in with the second: only that one is held, and
        // only once the server took it.
        assert_eq!(s.credentials(true).unwrap().password.as_deref(), Some("first"));
        assert!(s.again());
        assert_eq!(s.credentials(true).unwrap().password.as_deref(), Some("second"));
        assert_eq!(held(), 0);
        s.signed_in();
        assert_eq!(held(), 1);
        assert!(s.to_hold.is_none() && s.to_save.is_none());
        // The connection broke, twice: each new one signs in with what is held, the
        // name with it where the server wants one, and nobody is asked.
        for name in [true, false] {
            s.anew();
            let c = s.credentials(name).unwrap();
            assert_eq!((c.username.as_deref(), c.password.as_deref()), (name.then_some("ada"), Some("second")));
            s.signed_in();
            assert_eq!(held(), 1);
        }
        // The server has another password by then: what was held goes, the user is
        // asked, and what signs in now is held in its place.
        s.anew();
        assert_eq!(s.credentials(true).unwrap().password.as_deref(), Some("second"));
        assert!(s.again());
        assert_eq!(held(), 0);
        assert_eq!(s.credentials(true).unwrap().password.as_deref(), Some("second"));
        s.signed_in();
        assert_eq!(held(), 1);
        // The session ends: nothing of it stays in the keyring.
        s.ended();
        assert_eq!(held(), 0);
        // And one that is dropped without a word leaves nothing either.
        let mut other = kept("held-a.example");
        assert_eq!(other.credentials(true).unwrap().password.as_deref(), Some("first"));
        other.signed_in();
        assert_eq!(held(), 1);
        drop(other);
        assert_eq!(held(), 0);
        detach();
        let asked = launcher.join().unwrap();
        let retries: Vec<bool> = asked.iter().map(|m| matches!(m, ToLauncher::Credentials { retry: true, .. })).collect();
        assert_eq!(retries, [false, true, true, false]);
    }

    #[test]
    fn a_further_screen_signs_in_with_what_signed_the_first_one_in() {
        let _g = alone();
        let launcher = fake_launcher(|m| match m {
            ToLauncher::Credentials { id, retry, .. } => {
                let password = Secret::new(if *retry { "second".into() } else { "first".into() });
                Some(ToSession::Credentials { id: *id, answer: Some(CredAnswer { user: String::new(), password, remember: false, always: false }) })
            }
            _ => None,
        });
        let held = |port: u16| keyring::held_for(&format!("heads-a.example:{port}"));
        let mut first = kept("heads-a.example");
        assert_eq!(first.credentials(false).unwrap().password.as_deref(), Some("first"));
        first.signed_in();
        assert_eq!(held(5901), 1);
        let lead = Lead { held: first.held.clone(), port: 5901 };
        let further = |port| SignIn { port, lead: Some(lead.clone()), ..kept("heads-a.example") };
        // The second screen: nobody is asked. What the server took is held for this
        // connection too, so that it comes back by itself.
        let mut second = further(5902);
        assert_eq!(second.credentials(false).unwrap().password.as_deref(), Some("first"));
        assert_eq!(held(5902), 0);
        second.signed_in();
        assert_eq!((held(5901), held(5902)), (1, 1));
        second.anew();
        assert_eq!(second.credentials(false).unwrap().password.as_deref(), Some("first"));
        second.signed_in();
        // A screen with a password of its own: the first's is tried once, then the
        // user is asked, and the first screen's stays held.
        let mut third = further(5903);
        assert_eq!(third.credentials(false).unwrap().password.as_deref(), Some("first"));
        assert!(third.again());
        assert_eq!(third.credentials(false).unwrap().password.as_deref(), Some("second"));
        third.signed_in();
        assert_eq!((held(5901), held(5902), held(5903)), (1, 1, 1));
        // Each connection's end takes its own away.
        first.ended();
        assert_eq!((held(5901), held(5902), held(5903)), (0, 1, 1));
        // With nothing held for the first screen any more, a further one asks.
        let mut fourth = further(5904);
        assert_eq!(fourth.credentials(false).unwrap().password.as_deref(), Some("first"));
        drop((second, third, fourth));
        assert_eq!((held(5902), held(5903), held(5904)), (0, 0, 0));
        detach();
        let asked = launcher.join().unwrap();
        let hosts: Vec<(String, bool)> = asked.iter().filter_map(|m| if let ToLauncher::Credentials { host, retry, .. } = m { Some((host.clone(), *retry)) } else { None }).collect();
        assert_eq!(hosts, [("heads-a.example:5901".to_string(), false), ("heads-a.example:5903".to_string(), true), ("heads-a.example:5904".to_string(), false)]);
    }

    /// Answers a question for a password with "typed", and one about a connection that
    /// isn't protected with `decision`.
    fn asked_about_protection(decision: CertDecision, remember: bool) -> std::thread::JoinHandle<Vec<ToLauncher>> {
        fake_launcher(move |m| match m {
            ToLauncher::Credentials { id, .. } => Some(ToSession::Credentials { id: *id, answer: Some(CredAnswer { user: String::new(), password: Secret::new("typed".into()), remember, always: false }) }),
            ToLauncher::Unprotected { id, .. } | ToLauncher::Certificate { id, .. } | ToLauncher::Key { id, .. } => Some(ToSession::Certificate { id: *id, decision }),
            _ => None,
        })
    }

    /// What was asked, in short: a password's question and what it says is missing, or
    /// the question about that, with whether more was seen before and a password goes.
    fn asked(launcher: std::thread::JoinHandle<Vec<ToLauncher>>) -> Vec<String> {
        detach();
        let short = |m: &ToLauncher| match m {
            ToLauncher::Credentials { privacy, accepted, allow_always, .. } => format!("password {privacy:?}{}{}", if *accepted { " accepted" } else { "" }, if *allow_always { " always?" } else { "" }),
            ToLauncher::Unprotected { privacy, before, password, allow_always, .. } => format!("{privacy:?} before={before} password={password} always={allow_always}"),
            other => format!("{other:?}"),
        };
        launcher.join().unwrap().iter().map(short).collect()
    }

    #[test]
    fn a_saved_password_goes_unasked_only_where_the_user_goes_on_without_protection() {
        let _g = alone();
        let host = "saved-a.example";
        keyring::save_in_tests(&Target::at(Kind::Vnc, host, 5901).unwrap(), "", "saved");
        let password = |s: &mut SignIn| s.credentials(false).map(|c| c.password.clone().unwrap());
        // Encrypted, with a server that showed who it is: as saved, nobody asked.
        let launcher = asked_about_protection(CertDecision::Reject, false);
        assert_eq!(password(&mut kept(host)).as_deref(), Some("saved"));
        // Anything less: asked, and a no sends nothing and says why the session ends.
        for open in [Open::Plain, Open::Unchecked, Open::Keyed] {
            let mut s = kept(host);
            assert!(s.unprotected(open), "no reason yet to ask");
            assert_eq!(password(&mut s), None);
            assert!(matches!(s.end(EndReason::Local), EndReason::Error(why) if why.contains("isn't protected")));
            assert_eq!(s.end(EndReason::Local), EndReason::Local);
        }
        assert_eq!(asked(launcher), ["Plain before=false password=true always=true", "Unchecked before=false password=true always=true", "Plain before=false password=true always=true"]);
        // Yes, for this session: asked once in it, and again by the next.
        let launcher = asked_about_protection(CertDecision::Once, false);
        for _ in 0..2 {
            let mut s = kept(host);
            for _ in 0..2 {
                assert!(s.unprotected(Open::Plain));
                assert_eq!(password(&mut s).as_deref(), Some("saved"));
                s.signed_in();
                s.anew();
                s.reached();
            }
        }
        assert_eq!(asked(launcher).len(), 2);
        // Always: not asked again, but for a server that shows even less.
        let launcher = asked_about_protection(CertDecision::Always, false);
        for (open, questions) in [(Open::Unchecked, 1), (Open::Unchecked, 0), (Open::Plain, 1), (Open::Plain, 0), (Open::Unchecked, 0)] {
            let before = pins::accepted("vnc", host, 5901);
            let mut s = kept(host);
            assert!(s.unprotected(open));
            assert_eq!(password(&mut s).as_deref(), Some("saved"));
            assert_eq!(usize::from(before != pins::accepted("vnc", host, 5901)), questions, "{open:?}");
        }
        assert_eq!(asked(launcher).len(), 2);
    }

    #[test]
    fn a_password_typed_and_remembered_accepts_nothing_for_the_next_session() {
        let _g = alone();
        for known in [false, true] {
            let host = if known { "known-a.example" } else { "typed-a.example" };
            if known {
                pins::save(pins::Place::new("vnc", host, 5901, What::Certificate).unwrap(), &["0a"; 32].join(":")).unwrap();
            }
            let before = |before: bool| format!("Plain before={before} password={} always=true", !before);
            // (One saved before, and `/prompt`: asked for, with the offer to remember it.)
            let target = Target::at(Kind::Vnc, host, 5901).unwrap();
            keyring::save_in_tests(&target, "", "older");
            let launcher = asked_about_protection(CertDecision::Once, true);
            let mut s = SignIn { always_prompt: true, ..kept(host) };
            assert!(s.unprotected(Open::Plain));
            assert_eq!(s.credentials(false).unwrap().password.as_deref(), Some("typed"));
            s.signed_in();
            // Brought back over the same kind of connection: what is held goes, unasked.
            s.anew();
            s.reached();
            assert!(s.unprotected(Open::Plain));
            assert_eq!(s.credentials(false).unwrap().password.as_deref(), Some("typed"));
            assert!(keyring::finish(std::time::Duration::from_secs(20)).is_empty());
            let (offered, once) = ("password Plain always?".to_string(), "password Plain accepted".to_string());
            assert_eq!(asked(launcher), if known { vec![before(true), once] } else { vec![offered] });
            // The next session finds the password, and nothing that lets it go unasked.
            assert!(matches!(keyring::lookup(&target, None), Found::Yes(saved) if *saved.password == *"typed"));
            assert_eq!(pins::accepted("vnc", host, 5901), None);
            let launcher = asked_about_protection(CertDecision::Reject, true);
            let mut s = kept(host);
            assert!(!s.unprotected(Open::Plain) || s.credentials(false).is_none());
            assert_eq!(asked(launcher), [before(known)]);
        }
    }

    #[test]
    fn a_server_that_asked_for_nothing_wasnt_agreed_to() {
        let _g = alone();
        let host = "open-a.example";
        for port in [5901, 5902] {
            keyring::save_in_tests(&Target::at(Kind::Vnc, host, port).unwrap(), "", "saved");
        }
        let launcher = asked_about_protection(CertDecision::Reject, false);
        let mut s = kept(host);
        s.reached();
        assert!(s.unprotected(Open::Plain));
        s.signed_in();
        // Back, as weak as before: nothing to ask, until a password nobody typed is to go.
        s.anew();
        s.reached();
        assert!(s.unprotected(Open::Plain));
        assert!(s.credentials(false).is_none());
        // Nor is another port of the computer agreed to by what was said of this one.
        s.went_on(Open::Plain);
        let mut other = SignIn { port: 5902, going_on: s.going_on.clone(), ..kept(host) };
        assert!(other.unprotected(Open::Plain) && other.credentials(false).is_none());
        assert_eq!(asked(launcher), vec!["Plain before=false password=true always=true"; 2]);
    }

    #[test]
    fn a_session_brought_back_with_less_protection_asks_first() {
        let _g = alone();
        let launcher = asked_about_protection(CertDecision::Reject, false);
        let mut s = kept("back-a.example");
        assert_eq!(s.credentials(false).unwrap().password.as_deref(), Some("typed"));
        s.signed_in();
        s.anew();
        s.reached();
        assert!(!s.unprotected(Open::Unchecked));
        // The computer's further screens: the first one's password stays here too.
        let mut second = SignIn { port: 5902, lead: Some(Lead { held: s.held.clone(), port: 5901 }), going_on: s.going_on.clone(), ..kept("back-a.example") };
        assert!(second.unprotected(Open::Plain));
        assert!(second.credentials(false).is_none());
        assert_eq!(asked(launcher), ["password Private", "Unchecked before=true password=false always=true", "Plain before=false password=true always=true"]);
        // Said yes to for the first, the others go the same way. (Nobody is left to ask.)
        s.went_on(Open::Plain);
        let mut third = SignIn { port: 5903, lead: Some(Lead { held: s.held.clone(), port: 5901 }), going_on: s.going_on.clone(), ..kept("back-a.example") };
        assert!(third.unprotected(Open::Plain));
        assert_eq!(third.credentials(false).unwrap().password.as_deref(), Some("typed"));
    }

    #[test]
    fn what_a_connection_lacks_is_agreed_to_once_a_sign_in() {
        let _g = alone();
        let place = pins::Place::new("vnc", "agreed-a.example", 5901, What::Certificate).unwrap();
        pins::save(place, &["0a"; 32].join(":")).unwrap();
        let launcher = asked_about_protection(CertDecision::Once, true);
        let mut s = kept("agreed-a.example");
        // The question said it all: the password's says it too, and that it is accepted,
        // so the app doesn't ask again before it gives one from its directory.
        s.reached();
        assert!(s.unprotected(Open::Plain) && s.credentials(false).is_some());
        // Turned down: a new connection, whose question says it as ever.
        assert!(s.again());
        s.reached();
        assert!(s.unprotected(Open::Plain) && s.credentials(false).is_some());
        assert_eq!(asked(launcher), ["Plain before=true password=false always=true", "password Plain accepted", "password Plain accepted"]);
    }

    #[test]
    fn what_is_accepted_in_the_apps_question_is_kept_as_in_ours() {
        let _g = alone();
        // The app's directory has a password: it asks where it isn't told that the user
        // goes on already, and passes on "don't ask me again".
        let directory = || {
            fake_launcher(|m| match m {
                ToLauncher::Credentials { id, .. } => Some(ToSession::Credentials { id: *id, answer: Some(CredAnswer { user: String::new(), password: Secret::new("saved".into()), remember: false, always: true }) }),
                _ => None,
            })
        };
        let launcher = directory();
        let ask = |port, open: Option<Open>| {
            let mut s = SignIn { port, ..kept("app-a.example") };
            s.reached();
            assert!(open.is_none_or(|open| s.unprotected(open)));
            assert!(s.credentials(false).is_some());
        };
        // Kept for what was shown: not for less, nor for another server of the computer.
        ask(5901, Some(Open::Unchecked));
        assert_eq!(pins::accepted("vnc", "app-a.example", 5901), Some(Open::Unchecked));
        ask(5901, Some(Open::Unchecked));
        ask(5901, Some(Open::Plain));
        assert_eq!(pins::accepted("vnc", "app-a.example", 5901), Some(Open::Plain));
        ask(5901, Some(Open::Unchecked));
        ask(5902, Some(Open::Plain));
        assert_eq!(pins::accepted("rdp", "app-a.example", 5901), None);
        // A connection that lacks nothing has nothing to accept, whatever comes back.
        ask(5903, None);
        assert_eq!(pins::accepted("vnc", "app-a.example", 5903), None);
        // With /public nothing is offered, and nothing kept.
        let mut s = SignIn { public: true, port: 5904, ..kept("app-a.example") };
        s.reached();
        assert!(s.unprotected(Open::Plain) && s.credentials(false).is_some());
        assert_eq!(pins::accepted("vnc", "app-a.example", 5904), None);
        assert_eq!(
            asked(launcher),
            ["password Unchecked always?", "password Unchecked accepted", "password Plain always?", "password Unchecked accepted", "password Plain always?", "password Private", "password Plain"]
        );
    }

    #[test]
    fn a_server_known_by_its_certificate_or_key_is_asked_about_when_it_shows_another_kind_or_none() {
        let _g = alone();
        let (a, b) = (["0a"; 32].join(":"), ["1b"; 32].join(":"));
        let place = |host: &str, what| pins::Place::new("vnc", host, 5901, what).unwrap();
        let key = |sha256: &str| rfb::ServerKey { host: "h".into(), bits: 2048, sha1: "aa:bb".into(), sha256: sha256.into() };
        pins::save(place("cert-a.example", What::Certificate), &a).unwrap();
        pins::save(place("key-a.example", What::Key), &a).unwrap();
        let launcher = asked_about_protection(CertDecision::Reject, false);
        for host in ["cert-a.example", "key-a.example"] {
            assert!(!kept(host).unprotected(Open::Plain) && !kept(host).unprotected(Open::Unchecked));
        }
        // A key that follows is what the server is judged by; where a certificate was
        // known, it is shown as a change, with what was known.
        let mut s = kept("cert-a.example");
        assert!(s.unprotected(Open::Keyed) && !s.server_key(&key(&b)));
        let mut s = kept("key-a.example");
        assert!(s.unprotected(Open::Keyed) && s.server_key(&key(&a)));
        detach();
        let asked = launcher.join().unwrap();
        assert_eq!(asked.len(), 5, "{asked:?}");
        assert!(asked[..4].iter().all(|m| matches!(m, ToLauncher::Unprotected { before: true, password: false, .. })), "{asked:?}");
        match &asked[4] {
            ToLauncher::Key { previous, changed: true, .. } => assert_eq!(previous, &format!("{a} (its certificate)")),
            other => panic!("{other:?}"),
        }
        // --cert-fingerprint: a server that shows nothing isn't the one named, and nobody
        // is asked.
        let mut named = SignIn { pinned: true, only: vec!["0a".repeat(32)], ..kept("new-a.example") };
        assert!(!named.unprotected(Open::Plain));
        assert!(matches!(named.end(EndReason::Local), EndReason::Error(why) if why.contains("--cert-fingerprint")));
        assert!(!named.unprotected(Open::Unchecked) && named.unprotected(Open::Keyed) && !named.server_key(&key(&b)));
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
    fn with_nothing_kept_on_this_machine_a_session_brought_back_asks_again() {
        let _g = alone();
        let launcher = fake_launcher(|m| match m {
            ToLauncher::Credentials { id, retry, .. } => {
                let password = Secret::new(if *retry { "second".into() } else { "first".into() });
                Some(ToSession::Credentials { id: *id, answer: Some(CredAnswer { user: String::new(), password, remember: false, always: false }) })
            }
            _ => None,
        });
        // /public: no keyring, so nothing is held either.
        let mut s = public();
        assert_eq!(s.credentials(false).unwrap().password.as_deref(), Some("first"));
        assert!(s.to_hold.is_none());
        s.signed_in();
        assert!(s.held().is_none());
        // The connection broke: the new one's sign-in is a first one, asked of the
        // user as that was (not as a try after a refusal), and turned down as often.
        s.anew();
        assert!(s.back && s.refused == 0 && !s.tried_saved);
        assert_eq!(s.credentials(false).unwrap().password.as_deref(), Some("first"));
        assert!(s.again());
        assert_eq!(s.credentials(false).unwrap().password.as_deref(), Some("second"));
        assert!(s.again());
        assert!(!s.again(), "the third refusal is the last");
        s.anew();
        assert_eq!(s.credentials(false).unwrap().password.as_deref(), Some("first"));
        s.signed_in();
        assert!(!s.back && s.to_save.is_none() && s.held().is_none());
        detach();
        let asked = launcher.join().unwrap();
        let retries: Vec<bool> = asked.iter().map(|m| matches!(m, ToLauncher::Credentials { retry: true, .. })).collect();
        assert_eq!(retries, [false, false, true, false]);
    }

    #[test]
    fn the_runners_password_is_the_only_one_it_has() {
        // (No runner in a test: the flag is what its pipe sets.)
        let mut s = SignIn { given: true, ..public() };
        assert!(!s.again(), "a refusal of the runner's password is the result");
    }

    #[test]
    fn a_certificate_or_key_is_asked_about_once_and_never_when_fingerprints_are_named() {
        let _g = alone();
        let (a, b) = (["0a"; 32].join(":"), ["1b"; 32].join(":"));
        let certificate = |fingerprint: &str| rfb::Certificate {
            host: "h.example".into(),
            der: Vec::new(),
            common_name: "h.example".into(),
            subject: "CN=h.example".into(),
            issuer: "CN=h.example".into(),
            fingerprint: fingerprint.into(),
            problem: "self-signed certificate".into(),
            mismatch: false,
        };
        let key = |sha256: &str| rfb::ServerKey { host: "h.example".into(), bits: 2048, sha1: "aa:bb".into(), sha256: sha256.into() };
        // The launcher says yes to the first of each, and no after.
        let seen = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let count = seen.clone();
        let launcher = fake_launcher(move |m| {
            let nth = count.fetch_add(1, Ordering::SeqCst);
            // ("Always", which wasn't offered, would count as a no.)
            let decision = if nth < 2 { CertDecision::Once } else { CertDecision::Reject };
            match m {
                ToLauncher::Certificate { id, .. } | ToLauncher::Key { id, .. } => Some(ToSession::Certificate { id: *id, decision }),
                _ => None,
            }
        });
        let mut s = public();
        // Accepted, and not asked about again on the next connection of this session;
        // another one is asked about, and refused.
        assert!(s.certificate(&certificate(&a)) && s.certificate(&certificate(&a)));
        assert!(s.server_key(&key(&b)) && s.server_key(&key(&b)));
        assert!(!s.certificate(&certificate(&b.replace("1b", "2c"))));
        assert!(!s.server_key(&key(&a.replace("0a", "3d"))));
        // What isn't a fingerprint is refused with nobody asked.
        assert!(!s.certificate(&certificate("-----BEGIN CERTIFICATE-----")));
        // --cert-fingerprint: the ones named, and nobody is asked about another.
        let mut pinned = SignIn { pinned: true, only: vec!["0a".repeat(32)], ..public() };
        assert!(pinned.certificate(&certificate(&a)) && pinned.server_key(&key(&a.to_uppercase())));
        assert!(!pinned.certificate(&certificate(&b)) && !pinned.server_key(&key(&b)));
        // Named, but none readable: still nobody is asked.
        assert!(!SignIn { pinned: true, ..public() }.certificate(&certificate(&a)));
        detach();
        let asked = launcher.join().unwrap();
        assert_eq!(asked.len(), 4, "{asked:?}");
        // With /public nothing is remembered, so "always" isn't offered; the first
        // connection has no certificate before it to differ from.
        match &asked[0] {
            ToLauncher::Certificate { host, port, fingerprint, changed, mismatch, allow_always, gateway, .. } => {
                assert_eq!((host.as_str(), *port, fingerprint, *changed, *mismatch, *allow_always, *gateway), ("h.example", 5901, &a, false, false, false, false))
            }
            other => panic!("{other:?}"),
        }
        match &asked[1] {
            ToLauncher::Key { host, port, bits, sha1, sha256, previous, changed, allow_always, .. } => {
                assert_eq!((host.as_str(), *port, *bits, sha1.as_str(), sha256, previous.as_str(), *changed, *allow_always), ("h.example", 5901, 2048, "aa:bb", &b, "", false, false))
            }
            other => panic!("{other:?}"),
        }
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

    #[test]
    fn capabilities_in_words() {
        assert_eq!(can(Capabilities::NONE), "the picture, the keyboard and the mouse");
        assert_eq!(can(Capabilities { resize: true, rich_clipboard: true, ..Capabilities::NONE }), "take a new size, copy more than text");
    }
}
