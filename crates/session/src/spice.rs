//! SPICE's glue: where the session meets the `spice` crate.
//!
//! [`prepare`] reads where the connection goes. [`Glue`] is the crate's handler: it runs
//! on the connection's thread, answers the sign-in's questions ([`SignIn`], whose rules
//! are VNC's too), and tells the Wayland thread what happened in the session's own terms
//! ([`crate::events`]), as VNC's does.
//!
//! What it has so far is the picture, the pointer, the keyboard and the mouse of a
//! virtual machine's displays, its sound and the microphone, and through the machine's
//! agent displays that take their window's size or our monitors', and the clipboard
//! (docs/PROTOCOLS-PLAN.md, S1 and S2).

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use rdpfile::catalog::Protocol;
use rdpfile::trust::Redirection;
use rdpfile::{Address, RdpFile};
use ::spice::{Format, Microphone, Sound};
use remote::{AudioOutput, Capabilities, ClipboardEvent, EndReason, GfxFrame, PointerUpdate};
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
    way: ::spice::Way,
    /// The clipboard is shared, once the machine has an agent for it.
    clipboard: bool,
    /// The machine's sound plays here.
    sound: bool,
    /// It hears the microphone while a program there records.
    microphone: bool,
    /// The most sound held back to ride out the network's jitter, in milliseconds
    /// (`--audio-latency`).
    audio_ms: u32,
    /// How the session is brought back when its connection breaks, unless the file says not to.
    reconnect: Option<::spice::Reconnect>,
    /// The session is for several monitors.
    several: bool,
    sign_in: SignIn,
}

/// SPICE's connection from `file` and the switches (`/v:` replaces the file's address).
pub fn prepare(opts: &cli::Options, file: Option<&RdpFile>) -> Result<Start, String> {
    let named = crate::with_switches(opts, &file.cloned().unwrap_or_default());
    let address = Protocol::Spice.target(&named);
    let way = way(&named)?;
    let new = SignIn::new(Protocol::Spice);
    let sign_in = SignIn {
        host: address.as_ref().map(|a| a.host.clone()).unwrap_or_default(),
        port: address.as_ref().map_or(new.port, |a| a.port),
        public: opts.public,
        vouched_by_file: opts.file_from_elsewhere() && !way.authorities.is_empty(),
        always_prompt: opts.prompt || named.get_int("prompt for credentials").is_some_and(|v| v != 0),
        pinned: !opts.cert_fingerprints.is_empty(),
        only: opts.cert_fingerprints.iter().filter_map(|f| pins::hex(f)).collect(),
        ..new
    };
    // As for every protocol: a file from elsewhere shares them only if allowed to.
    let clipboard = Redirection::Clipboard.requested_by(&named);
    let microphone = Redirection::Microphone.requested_by(&named);
    let sound = named.get_int("audiomode").unwrap_or(0) == 0;
    let audio_ms = opts.audio_latency.unwrap_or(audio::DEFAULT_TARGET_MS);
    // RDP's keys, and their defaults, as VNC's.
    let usual = ::spice::Reconnect::default();
    let attempts = named.get_int("autoreconnect max retries").filter(|n| *n > 0).map_or(usual.attempts, |n| n.min(1000) as u32);
    let reconnect = (named.get_int("autoreconnection enabled") != Some(0)).then_some(::spice::Reconnect { attempts, ..usual });
    Ok(Start { address, encrypted_only: encrypted_only(&named), way, clipboard, sound, microphone, audio_ms, reconnect, several: false, sign_in })
}

/// The way `file` gives to its server: `spice proxy`, `spice ca` (certificates in PEM,
/// their line breaks written `\n` as `.vv` files have them) and `spice host subject`.
fn way(file: &RdpFile) -> Result<::spice::Way, String> {
    let get = |key: &str| file.get_str(key).map(str::trim).filter(|v| !v.is_empty());
    let shown = |v: &str| prompt::clean(v, false);
    let proxy = get("spice proxy").map(|p| proxy(p).ok_or_else(|| format!("its proxy can't be used ({}): only http://name:port can", shown(p)))).transpose()?;
    let authorities = match get("spice ca") {
        Some(pem) => ::tls::from_pem(&pem.replace("\\n", "\n")).ok().filter(|all| !all.is_empty()).ok_or("the certificate authority it names can't be read")?,
        None => Vec::new(),
    };
    Ok(::spice::Way { proxy, authorities, subject: get("spice host subject").map(str::to_string) })
}

/// Where an HTTP proxy is: `http://name:port`, port 3128 if it names none.
fn proxy(p: &str) -> Option<(String, u16)> {
    let p = p.strip_prefix("http://").or_else(|| (!p.contains("://")).then_some(p))?;
    let p = p.strip_suffix('/').unwrap_or(p);
    let named = !p.contains(['/', '?', '#', '@']) && !p.chars().any(|c| c.is_whitespace() || c.is_control());
    Address::parse(p, 3128).filter(|_| named).map(|a| (a.host, a.port))
}

impl Module for Start {
    fn host(&self) -> String {
        self.address.as_ref().map(|a| a.ticket().unwrap_or_else(|| a.host.clone())).unwrap_or_default()
    }

    fn port(&self) -> u16 {
        self.address.as_ref().map_or(Protocol::Spice.default_port(), |a| a.port)
    }

    /// The machine's displays are what they are until its agent is asked for others, once
    /// the session runs ([`Capabilities::monitors`]).
    fn set_layout(&mut self, _: &layout::Layout) -> Result<(), String> {
        self.several = true;
        Ok(())
    }

    fn start(self: Box<Self>, shared: Arc<Shared>, tx: Sender<Event>) -> Result<Box<dyn remote::Backend>, String> {
        let Some(address) = self.address else { return Err("no remote computer given (full address or /v:)".into()) };
        trace!("spice-client-glib {}", ::spice::available()?);
        let place = match address.ticket() {
            Some(machine) => machine,
            None if address.host.contains(':') => format!("[{}]:{}", address.host, address.port),
            None => format!("{}:{}", address.host, address.port),
        };
        let sound = crate::sound::Output::new(self.audio_ms, shared.audio.clone());
        let glue = Glue { sound, recorder: None, ticket: address.ticket().is_some(), begun: false, shared, tx, shapes: Default::default(), sign_in: self.sign_in };
        let options = ::spice::Options { host: address.host, port: address.port, place, way: self.way, encrypted_only: self.encrypted_only, clipboard: self.clipboard, sound: self.sound, microphone: self.microphone, patience: PATIENCE, reconnect: self.reconnect, several: self.several };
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
    /// Where the machine's sound goes, as every protocol's.
    sound: crate::sound::Output,
    /// The microphone, while the machine records.
    recorder: Option<audio::Recorder>,
    /// The server is known by a ticket of Proxmox's, which is soon stale.
    ticket: bool,
    /// The picture is there: not before the first, nor while the connection is made again.
    begun: bool,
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
            // (A ticket's password is as short-lived as the ticket: nobody has another.)
            let again = self.sign_in.again() && !self.ticket;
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
        self.begun = true;
        crate::launcher::status(promptproto::Status::Connected);
        self.tell(Event::Connected(width, height));
    }

    /// Told as VNC's: the window, the launcher, and the log in one write, so that nothing
    /// comes between the lines.
    fn reconnecting(&mut self, attempt: u32, most: u32, why: &str) {
        self.sign_in.anew();
        self.begun = false;
        eprint!("spice: {}\nreconnecting: attempt {attempt} of {most}\n", prompt::clean(why, false));
        crate::launcher::status(promptproto::Status::Reconnecting { attempt, max: most });
        self.tell(Event::Reconnecting(attempt, most));
    }

    /// The frame that follows makes the desktop's surface anew, at the size it has now.
    fn reconnected(&mut self, width: u32, height: u32) {
        trace!("back: a desktop of {width}x{height}");
        self.sign_in.signed_in();
        self.begun = true;
        eprintln!("reconnected");
        crate::launcher::status(promptproto::Status::Connected);
        self.tell(Event::Reconnected);
    }

    fn desktop_resized(&mut self, width: u32, height: u32) {
        // The frame that follows carries the new size to the Wayland thread.
        trace!("the desktop is now {width}x{height}");
    }

    fn screens(&mut self, screens: Vec<remote::Rect>) {
        let parts: Vec<String> = screens.iter().map(|r| format!("{}x{} at {},{}", r.width, r.height, r.x, r.y)).collect();
        trace!("the machine's displays: {}", parts.join("; "));
        self.tell(Event::Screens(screens));
    }

    fn layout_answer(&mut self, taken: bool) {
        trace!("the displays {}", if taken { "are as asked" } else { "aren't as asked" });
        self.tell(Event::LayoutAnswer(taken));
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

    fn sound(&mut self, sound: Sound<'_>) -> u32 {
        match sound {
            Sound::Begin(format) => {
                trace!("sound: the machine plays, at {} Hz, {} channel(s)", format.rate, format.channels);
                self.sound.open(format.rate, format.channels);
            }
            Sound::Data(samples) => return self.sound.play(samples),
            Sound::End => {
                trace!("sound: the machine has stopped playing");
                self.sound.close();
            }
            Sound::Volume(left, right) => {
                trace!("sound: the machine's volume, of 65535: {left} left, {right} right");
                self.sound.set_volume(left, right);
            }
        }
        0
    }

    fn record(&mut self, to: Option<(Format, Microphone)>) {
        self.recorder = None;
        let Some((format, to)) = to else { return trace!("sound: the machine has stopped recording") };
        trace!("sound: the machine records, at {} Hz, {} channel(s)", format.rate, format.channels);
        match audio::Recorder::start(format.rate, format.channels, move |samples| to.send(samples.to_vec())) {
            Ok(recorder) => self.recorder = Some(recorder),
            Err(e) => eprintln!("spice: the microphone can't be recorded: {e}"),
        }
    }

    fn note(&mut self, what: &str) {
        eprintln!("spice: {}", prompt::clean(what, false));
    }

    fn disconnected(&mut self, reason: EndReason) {
        trace!("ended: {} ({} frames)", prompt::clean(&format!("{reason:?}"), false), self.shared.frames.load(Ordering::Relaxed));
        self.recorder = None;
        // Before the window hears of it: the process may end on that word.
        self.sign_in.ended();
        let reason = match self.sign_in.end(reason) {
            EndReason::Error(why) if self.ticket && !self.begun => EndReason::Error(format!("{why}. A file from Proxmox works for about half a minute: get a new one and open it right away")),
            reason => reason,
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
            let s = prepare(&o, Some(&RdpFile::parse_str(text))).unwrap();
            (s.host(), s.port())
        };
        assert_eq!(start(&["f.rustytsc"], "full address:s:spice://vm.example:5930\n"), ("vm.example".into(), 5930));
        assert_eq!(start(&["f.rustytsc", "/v:spice://b.example"], "full address:s:spice://vm.example:5930\n"), ("b.example".into(), 5900));
        assert_eq!(start(&["f.rustytsc"], "rustytsc protocol:s:spice\n"), (String::new(), 5900));
    }
    #[test]
    fn the_way_comes_from_the_file() {
        let start = |args: &[&str], text: &str| {
            let o = cli::parse(args.iter().map(|a| a.to_string())).unwrap();
            prepare(&o, Some(&RdpFile::parse_str(&format!("full address:s:spice://h\n{text}"))))
        };
        let plain = start(&["f.rustytsc"], "").unwrap();
        assert!(plain.way.proxy.is_none() && plain.way.authorities.is_empty() && plain.way.subject.is_none() && !plain.sign_in.vouched_by_file);
        for (given, is) in [("http://p.example", Some(("p.example", 3128))), ("p.example:80/", Some(("p.example", 80))), ("http://[fd00::5]:81", Some(("fd00::5", 81))), ("https://p", None), ("http://me:x@p:1", None), ("http://p/x", None)] {
            let got = start(&["f.rustytsc"], &format!("spice proxy:s:{given}\n")).map(|s| s.way.proxy).ok().flatten();
            assert_eq!(got, is.map(|(h, p)| (h.to_string(), p)), "{given}");
        }
        assert!(start(&["f.rustytsc"], "spice ca:s:nonsense\n").is_err());
        // Someone else's file with an authority of its own gets no saved password; the
        // user's own does.
        let ca = String::from_utf8(tls::testing::Identity::self_signed("ca.test").pem()).unwrap().replace('\n', "\\n");
        let text = format!("spice ca:s:{ca}\nspice host subject:s:CN=a.test\n");
        let elsewhere = start(&["f.rustytsc"], &text).unwrap();
        assert_eq!((elsewhere.way.authorities.len(), elsewhere.way.subject.as_deref(), elsewhere.sign_in.vouched_by_file), (1, Some("CN=a.test"), true));
        assert!(!start(&["--trust-file", "f.rustytsc"], &text).unwrap().sign_in.vouched_by_file);
        assert!(start(&["--trust-file", "--from-elsewhere", "f.rustytsc"], &text).unwrap().sign_in.vouched_by_file);
    }

    #[test]
    fn the_sign_in_is_set_up_from_the_file_and_the_switches() {
        let start = |args: &[&str], text: &str| {
            let o = cli::parse(args.iter().map(|a| a.to_string())).unwrap();
            prepare(&o, Some(&RdpFile::parse_str(text))).unwrap()
        };
        let s = start(&["f.rustytsc"], "full address:s:spice://vm.example:5931\n");
        assert_eq!((s.sign_in.place().as_str(), s.sign_in.protocol), ("vm.example:5931", Protocol::Spice));
        assert!(s.clipboard && !start(&["f.rustytsc"], "full address:s:spice://h\nredirectclipboard:i:0\n").clipboard);
        // The machine's sound plays unless the file leaves it there or wants none; the
        // microphone is for a file that asks for it, once it is allowed to.
        for (text, sound, microphone) in [("", true, false), ("audiomode:i:1\n", false, false), ("audiomode:i:2\naudiocapturemode:i:1\n", false, true)] {
            let s = start(&["f.rustytsc"], &format!("full address:s:spice://h\n{text}"));
            assert_eq!((s.sound, s.microphone, s.audio_ms), (sound, microphone, audio::DEFAULT_TARGET_MS), "{text}");
        }
        assert_eq!(start(&["f.rustytsc", "--audio-latency=250"], "full address:s:spice://h\n").audio_ms, 250);
        assert!(!s.encrypted_only && !s.sign_in.public && !s.sign_in.always_prompt && !s.sign_in.pinned);
        let fingerprint = format!("--cert-fingerprint=sha256:{}", ["ab"; 32].join(":"));
        let s = start(&["f.rustytsc", "/public", "/prompt", &fingerprint], "full address:s:spice://vm.example\n").sign_in;
        assert!(s.public && s.always_prompt && s.pinned);
        assert_eq!((s.port, s.only), (5900, vec!["ab".repeat(32)]));
        // Brought back as every protocol's session: unless the file says not to, as often as it says.
        let back = |text: &str| start(&["f.rustytsc"], &format!("full address:s:spice://h\n{text}")).reconnect.map(|r| r.attempts);
        for (text, attempts) in [("", Some(20)), ("autoreconnection enabled:i:0\n", None), ("autoreconnect max retries:i:5\n", Some(5)), ("autoreconnect max retries:i:0\n", Some(20)), ("autoreconnect max retries:i:5000\n", Some(1000))] {
            assert_eq!(back(text), attempts, "{text}");
        }
        // Any number but 0 requires TLS.
        for (value, only) in [("0", false), ("1", true), ("2", true), ("7", true)] {
            let text = format!("full address:s:spice://vm.example\nspice security:i:{value}\n");
            assert_eq!((start(&["f.rustytsc"], &text).encrypted_only, notes(&RdpFile::parse_str(&text)).len()), (only, only as usize));
        }
    }
}
