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
use crate::tunnel::{self, Jump};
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

/// `spice compression`, by the names QEMU has for them; another leaves it to the server.
fn compression(file: &RdpFile) -> Option<::spice::Compression> {
    use ::spice::Compression as C;
    Some(match file.get_str("spice compression")?.trim().to_ascii_lowercase().as_str() {
        "off" => C::Off,
        "auto_glz" => C::AutoGlz,
        "auto_lz" => C::AutoLz,
        "quic" => C::Quic,
        "glz" => C::Glz,
        "lz" => C::Lz,
        "lz4" => C::Lz4,
        _ => return None,
    })
}

/// `spice video codec`: the one asked for before the others.
fn codec(file: &RdpFile) -> Option<::spice::Codec> {
    use ::spice::Codec as C;
    Some(match file.get_str("spice video codec")?.trim().to_ascii_lowercase().as_str() {
        "mjpeg" => C::Mjpeg,
        "vp8" => C::Vp8,
        "vp9" => C::Vp9,
        "h264" => C::H264,
        "h265" => C::H265,
        _ => return None,
    })
}

/// A SPICE connection ready to start.
pub struct Start {
    /// Where it goes; `None` when no computer was given.
    address: Option<Address>,
    encrypted_only: bool,
    /// Its SSH tunnel ends on the server's own computer.
    ends_there: bool,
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
    /// What the machine may open here, by its name there.
    folders: Vec<(String, std::path::PathBuf)>,
    /// The USB devices it gets.
    usb: Option<Usb>,
    compression: Option<::spice::Compression>,
    codec: Option<::spice::Codec>,
    sign_in: SignIn,
}

/// SPICE's connection from `file` and the switches (`/v:` replaces the file's address).
pub fn prepare(opts: &cli::Options, file: Option<&RdpFile>) -> Result<Start, String> {
    let named = crate::with_switches(opts, &file.cloned().unwrap_or_default());
    let address = Protocol::Spice.target(&named);
    let mut way = way(&named)?;
    let jump = Jump::of(&named)?;
    let ends_there = jump.is_some() && address.as_ref().is_some_and(|a| tunnel::ends_there(&a.host));
    if let (Some(jump), Some(a)) = (&jump, &address) {
        if way.proxy.is_some() {
            return Err("a connection goes through an SSH tunnel or a proxy, not both".into());
        }
        way.tunnel = Some(Arc::new(tunnel::Ssh::new(jump.clone(), &a.host, vec![a.port])?.for_spice(named.get_int(tunnel::HELPER).is_some_and(|v| v != 0))));
    }
    let new = SignIn::new(Protocol::Spice);
    let sign_in = SignIn {
        host: address.as_ref().map(|a| a.host.clone()).unwrap_or_default(),
        port: address.as_ref().map_or(new.port, |a| a.port),
        through: jump,
        protected: ends_there,
        public: opts.public,
        // (Each of them decides who may answer for the computer it names.)
        vouched_by_file: opts.file_from_elsewhere() && (!way.authorities.is_empty() || way.subject.is_some() || way.proxy.is_some()),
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
    Ok(Start { address, ends_there, encrypted_only: encrypted_only(&named), way, clipboard, sound, microphone, audio_ms, reconnect, several: false, folders: folders(&named), usb: usb(&named), compression: compression(&named), codec: codec(&named), sign_in })
}

/// The USB devices the machine gets: those there now, and which of those plugged in later.
struct Usb {
    chosen: Vec<freerdp::devices::UsbDevice>,
    later: Option<Vec<u8>>,
}

/// The USB devices `file` hands over, by the rules (and the words) RDP's have.
fn usb(file: &RdpFile) -> Option<Usb> {
    let mut file = file.clone();
    // (SPICE has no cameras of its own: one named here goes as the USB device it is.)
    file.remove("camerastoredirect");
    let plan = freerdp::devices::plan(&file, &freerdp::devices::present_usb());
    for note in &plan.notes {
        eprintln!("{note}");
    }
    (!plan.chosen.is_empty() || plan.later.is_some()).then_some(Usb { chosen: plan.chosen, later: plan.later })
}

impl Usb {
    /// The name of the device at this place, if the machine is to have it. It is looked at
    /// anew: another may have been plugged in at the place of one that was chosen.
    fn wants(&self, bus: u16, addr: u8, present: &[freerdp::devices::UsbDevice]) -> Option<String> {
        let device = present.iter().find(|d| (u16::from(d.bus), d.addr) == (bus, addr))?;
        let later = self.later.as_ref().is_some_and(|local| !device.classes.iter().any(|c| local.contains(c)));
        (later || self.chosen.contains(device)).then(|| freerdp::devices::describe(device))
    }
}

/// Where the desktop mounts `user`'s removable drives: `/run/media`, or `/media` on Debian's
/// systems before. (The folder may come only with the first drive.)
fn removable(user: &str, there: impl Fn(&str) -> bool) -> String {
    let (new, old) = (format!("/run/media/{user}"), format!("/media/{user}"));
    if !there(&new) && there(&old) { old } else { new }
}

/// The folders `file` shares, by the rules (and the words) RDP's drives have. A file from
/// elsewhere names the ones its question showed, or none.
fn folders(file: &RdpFile) -> Vec<(String, std::path::PathBuf)> {
    let Some(drives) = freerdp::drives_for_linux(file) else { return Vec::new() };
    eprintln!("{}", drives.note());
    let var = |name| std::env::var(name).ok().filter(|v: &String| !v.is_empty());
    let last = |p: &str| p.trim_end_matches('/').rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("Computer").to_string();
    drives.shared.iter().filter_map(|item| match item.as_str() {
        "%" => var("HOME").map(|home| (last(&home), home)),
        "DynamicDrives" => var("USER").filter(|user| !user.contains('/')).map(|user| ("Removable media".to_string(), removable(&user, |d| std::path::Path::new(d).is_dir()))),
        item => Some(match item.split_once('(').and_then(|(name, path)| Some((name, path.strip_suffix(')')?))) {
            Some((name, path)) => (name.to_string(), path.to_string()),
            None => (last(item), item.to_string()),
        }),
    }).map(|(name, path)| (name, path.into())).collect()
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
    Ok(::spice::Way { tunnel: None, proxy, authorities, subject: get("spice host subject").map(str::to_string) })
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
            None if self.way.tunnel.is_some() => self.sign_in.place(),
            None if address.host.contains(':') => format!("[{}]:{}", address.host, address.port),
            None => format!("{}:{}", address.host, address.port),
        };
        let sound = crate::sound::Output::new(self.audio_ms, shared.audio.clone());
        let usb = self.usb.is_some();
        let glue = Glue { sound, recorder: None, ticket: address.ticket().is_some(), begun: false, usb: self.usb, pasting: None, shared, tx, shapes: Default::default(), sign_in: self.sign_in };
        let options = ::spice::Options { host: address.host, port: address.port, place, way: self.way, encrypted_only: self.encrypted_only, ends_there: self.ends_there, clipboard: self.clipboard, sound: self.sound, microphone: self.microphone, patience: PATIENCE, reconnect: self.reconnect, several: self.several, folders: self.folders, usb, compression: self.compression, codec: self.codec };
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
    /// The USB devices the machine gets.
    usb: Option<Usb>,
    /// The notice of the files on their way to the machine.
    pasting: Option<std::sync::mpsc::Sender<remote::Copying>>,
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

    fn local(&mut self) {
        self.sign_in.reached();
        trace!("nothing goes unprotected over a network");
    }

    fn pasting(&mut self, how: remote::Copying) {
        use remote::Copying;
        let over = match &how {
            Copying::Started { files, bytes, .. } => {
                // (No names in the log.)
                eprintln!("clipboard: pasting {files} files into the remote computer ({bytes} bytes)");
                self.pasting = None;
                false
            }
            Copying::Progress { .. } => false,
            Copying::Done | Copying::Stopped => {
                eprintln!("clipboard: the files are there");
                true
            }
            Copying::Failed(why) => {
                eprintln!("clipboard: pasting files failed: {}", prompt::clean(why, false));
                true
            }
        };
        let _ = self.pasting.get_or_insert_with(crate::notify::Paste::sending).send(how);
        if over {
            self.pasting = None;
        }
    }

    fn usb(&mut self, bus: u16, address: u8, _later: bool) -> Option<String> {
        self.usb.as_ref()?.wants(bus, address, &freerdp::devices::present_usb())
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
    fn the_machine_gets_the_usb_devices_the_file_names_and_no_other() {
        let device = |addr: u8, pid: u16, classes: &[u8]| freerdp::devices::UsbDevice { bus: 1, addr, vid: 0x1234, pid, classes: classes.to_vec(), name: "x".into(), serial: None };
        let (chosen, other, keyboard) = (device(5, 0x5678, &[0xff]), device(6, 0x9999, &[0xff]), device(7, 0x1111, &[3]));
        let present = [chosen.clone(), other, keyboard];
        let named = Usb { chosen: vec![chosen], later: None };
        assert!(named.wants(1, 5, &present).is_some());
        assert!(named.wants(1, 6, &present).is_none() && named.wants(1, 9, &present).is_none() && named.wants(u16::MAX, 5, &present).is_none());
        // Another device where the chosen one was.
        assert!(named.wants(1, 5, &[device(5, 0x9999, &[0xff])]).is_none());
        // Those plugged in later, but for the classes that stay.
        let later = Usb { chosen: Vec::new(), later: Some(vec![3, 0xef]) };
        assert!(later.wants(1, 6, &present).is_some() && later.wants(1, 7, &present).is_none());
    }

    /// Every choice the editor offers is one the session knows.
    #[test]
    fn the_ways_of_packing_are_the_editors() {
        let words = |key: &str| match rdpfile::catalog::find(key).unwrap().widget {
            rdpfile::catalog::Widget::Words(w) => w,
            _ => panic!("{key} has no words"),
        };
        let file = |key: &str, v: &str| RdpFile::parse_str(&format!("full address:s:spice://h\n{key}:s:{v}\n"));
        for (v, _) in words("spice compression") {
            assert_eq!(compression(&file("spice compression", v)).is_none(), v.is_empty(), "{v}");
        }
        for (v, _) in words("spice video codec") {
            assert_eq!(codec(&file("spice video codec", v)).is_none(), v.is_empty(), "{v}");
        }
        assert_eq!((compression(&file("spice compression", "x")), codec(&file("spice video codec", "av1"))), (None, None));
    }

    #[test]
    fn folders_have_names_in_the_machine() {
        let dir = std::env::temp_dir().join(format!("rustytsc-names-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Photos")).unwrap();
        let at = std::fs::canonicalize(dir.join("Photos")).unwrap();
        let shared = |v: &str| folders(&RdpFile::parse_str(&format!("full address:s:spice://h\ndrivestoredirect:s:{v}\n")));
        let path = at.display();
        assert_eq!(shared(&format!("{path};mine({path});/no/such/folder;C:\\")), [("Photos".to_string(), at.clone()), ("mine".to_string(), at.clone())]);
        assert!(shared("").is_empty() && folders(&RdpFile::parse_str("full address:s:spice://h\n")).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
        // Never every user's.
        assert_eq!(removable("me", |_| false), "/run/media/me");
        assert_eq!(removable("me", |d| d == "/media/me"), "/media/me");
    }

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
        // Someone else's file that says who may answer for the computer, by an authority, a
        // subject or a proxy, gets no saved password; the user's own does.
        for says in ["spice proxy:s:http://p\n", "spice host subject:s:CN=evil.example\n"] {
            assert!(start(&["f.rustytsc"], says).unwrap().sign_in.vouched_by_file, "{says}");
            assert!(!start(&["--trust-file", "f.rustytsc"], says).unwrap().sign_in.vouched_by_file, "{says}");
        }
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
