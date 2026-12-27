//! A session through the crate's backend, as the application will run one: the
//! connection on its own thread behind `remote::Backend`, frames acknowledged as they
//! come, and a list of things to do. For checking against real servers
//! (`scripts/rfb-servers.sh`); `probe` is the same for the connection alone. It fails
//! where the session ended by itself, or a frame came that can't be drawn ("frame: ...").
//!
//! cargo run -p rfb --features testserver --example backend -- HOST:PORT [options] [ACTION...]
//!   --password TEXT   --user NAME   --allow-none   --trust   --root FILE   --no-cursor
//!   --quiet MS        the silence that ends the run (default 1500)
//!   --fetch           ask for the server's clipboard, as text, whenever it holds some
//!   --follow MS       the picture's quality follows the link, judged MS at a time
//!   --jpeg Q          ask Tight for JPEG of quality Q, 0 to 9, and keep to it
//!   --repair MS       what came as JPEG is asked for again, exact, once none has come
//!                     for MS
//!   --ppm FILE        write the picture as it is at the end
//!   --keepalive Q,A   a server quiet for Q ms is asked for a sign of life, and given up
//!                     A ms later
//!   --reconnect N     a session whose connection broke is brought back, in up to N
//!                     attempts three seconds apart
//!
//! Actions, done in order after the first picture, a moment apart:
//!   key:SCANCODE,KEYSYM   press and release (hex; 0x14d is the right arrow's scancode)
//!   type:TEXT             each character, as the session sends what has no key
//!   click:X,Y             the left button, pressed and released there
//!   wheel:DELTA           the wheel, in 120ths of a step (negative is down)
//!   resize:WxH            a desktop of that size
//!   locks:BITS            our locks (1 scroll, 2 num, 4 caps), for the server to match
//!   offer:TEXT            our clipboard holds this text
//!   hide:MS               the picture isn't shown for that long
//!   hold:MS               no frame is acknowledged for that long
//!   wait:MS
use remote::{Backend, Capabilities, ClipFormat, ClipboardEvent, Credentials, EndReason, GfxFrame, InputEvent, MouseButton, PointerUpdate, CF_UNICODETEXT};
use rfb::testserver::Canvas;
use rfb::{Ask, Certificate, Handler, Layout, Options, ServerKey, Session, SessionHandle};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

enum Told {
    /// A whole update's frame.
    Frame(u32),
    Formats(Vec<ClipFormat>),
    Asked,
    /// A frame that can't be drawn: the crate's own fault.
    Broken,
    Ended,
}

struct Printer {
    user: Option<String>,
    password: Option<String>,
    trust: bool,
    canvas: Arc<Mutex<Canvas>>,
    tx: mpsc::Sender<Told>,
}

impl Ask for Printer {
    fn credentials(&mut self, security: u8, name: bool) -> Option<Credentials> {
        println!("asked: {} for {}", if name { "a name and a password" } else { "a password" }, rfb::security::name(security));
        Some(Credentials { username: self.user.clone(), domain: None, password: Some(self.password.clone()?) })
    }
    fn certificate(&mut self, _certificate: &Certificate) -> bool {
        // (What the certificate says is the probe's to print.)
        println!("asked: whether to go on with a certificate that didn't verify");
        self.trust
    }
    fn server_key(&mut self, k: &ServerKey) -> bool {
        println!("asked: whether the RSA key is the server's ({} bits)", k.bits);
        self.trust
    }
}

impl Handler for Printer {
    fn connected(&mut self, width: u32, height: u32, name: &str) {
        println!("connected: {width}×{height}, {name:?}");
    }
    fn capabilities(&mut self, caps: Capabilities) {
        println!("can: resize {}, monitors {}, rich clipboard {}", caps.resize, caps.monitors, caps.rich_clipboard);
    }
    fn frame(&mut self, frame: GfxFrame) {
        if let Err(e) = self.canvas.lock().unwrap().apply(&frame) {
            println!("frame: {e}");
            let _ = self.tx.send(Told::Broken);
        }
        if let Some(id) = frame.frame_id {
            let _ = self.tx.send(Told::Frame(id));
        }
    }
    fn desktop_resized(&mut self, width: u32, height: u32) {
        println!("resized: {width}×{height}");
    }
    fn screens(&mut self, l: &Layout) {
        println!("screens: {:?}, {:?}, {}×{}, {} of them", l.cause, l.outcome, l.width, l.height, l.screens.len());
    }
    fn pointer(&mut self, update: PointerUpdate<'_>) {
        match update {
            PointerUpdate::New { id, image } => println!("pointer: shape {id}, {}×{}, pointing at {},{}", image.width, image.height, image.hotspot_x, image.hotspot_y),
            PointerUpdate::Hidden => println!("pointer: hidden"),
            PointerUpdate::Set { .. } | PointerUpdate::Free { .. } => {}
            other => println!("pointer: {other:?}"),
        }
    }
    fn clipboard(&mut self, ev: ClipboardEvent<'_>) {
        match ev {
            ClipboardEvent::Ready => {}
            ClipboardEvent::RemoteFormats(formats) => {
                println!("clipboard holds: {:?}", formats.iter().map(|f| f.id).collect::<Vec<_>>());
                let _ = self.tx.send(Told::Formats(formats.to_vec()));
            }
            ClipboardEvent::RemoteData { format, data, .. } => {
                let text = data.map(|d| String::from_utf16_lossy(&d.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes([b[0], b[1]])).collect::<Vec<_>>()));
                println!("clipboard data: format {format}: {text:?}");
            }
            ClipboardEvent::DataRequest { format } => {
                println!("clipboard asked for: format {format}");
                let _ = self.tx.send(Told::Asked);
            }
        }
    }
    fn keyboard_indicators(&mut self, flags: u16) {
        println!("lights: {flags:#05b}");
    }
    fn bell(&mut self) {
        println!("bell");
    }
    fn undecoded(&mut self, why: &str, given_up: bool) {
        println!("H.264 not decoded: {why}{}", if given_up { " (not asked for any more)" } else { "" });
    }
    fn text_too_long(&mut self, bytes: usize) {
        println!("clipboard: our text of {bytes} bytes wasn't sent: too long");
    }
    fn their_text_too_long(&mut self, bytes: usize) {
        println!("clipboard: the server's text of {bytes} bytes was dropped: too long");
    }
    fn pointer_mode(&mut self, relative: bool) {
        println!("mouse: the server now takes {}", if relative { "how far the pointer moved" } else { "where the pointer is" });
    }
    fn paced(&mut self, continuous: bool) {
        println!("paced: updates come {}", if continuous { "as the server has them" } else { "one for each request" });
    }
    fn quality(&mut self, step: &rfb::follow::Step) {
        println!("quality: {step}");
    }
    fn repair(&mut self, told: rfb::repair::Told) {
        println!("repair: {told}");
    }
    fn reconnecting(&mut self, attempt: u32, most: u32, why: &str) {
        println!("reconnecting: attempt {attempt} of {most}, since {why}");
    }
    fn reconnected(&mut self, width: u32, height: u32, name: &str) {
        println!("reconnected: {width}×{height}, {name:?}");
    }
    fn disconnected(&mut self, reason: EndReason) {
        match reason {
            EndReason::Local => println!("ended: by us"),
            EndReason::Server { .. } => println!("ended: the server hung up"),
            EndReason::Error(e) => println!("ended: {e}"),
        }
        let _ = self.tx.send(Told::Ended);
    }
}

fn main() {
    match run() {
        Ok(true) => {}
        Ok(false) => std::process::exit(1),
        Err(e) => {
            println!("failed: {e}");
            std::process::exit(2);
        }
    }
}

fn hex(text: &str) -> Result<u32, std::num::ParseIntError> {
    u32::from_str_radix(text.trim_start_matches("0x"), 16)
}

/// The session as the main thread sees it: frames acknowledged unless held back, the
/// clipboard's questions answered.
struct Run {
    handle: SessionHandle,
    told: mpsc::Receiver<Told>,
    frames: u32,
    /// The last frame that came, where it hasn't been acknowledged.
    held: Option<u32>,
    hold: bool,
    fetch: bool,
    ours: Option<String>,
    broken: bool,
    ended: bool,
}

impl Run {
    /// Take what the session says for `time`, or, with `quiet`, until it has said
    /// nothing for that long. The frames that came.
    fn listen(&mut self, time: Duration, quiet: bool) -> u32 {
        self.listen_until(time, quiet, u32::MAX)
    }
    /// The same, and no longer than until `enough` frames came.
    fn listen_until(&mut self, time: Duration, quiet: bool, enough: u32) -> u32 {
        let (before, mut until) = (self.frames, Instant::now() + time);
        while !self.ended && self.frames - before < enough {
            match self.told.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(Told::Frame(id)) => {
                    self.frames += 1;
                    self.held = Some(id);
                    if !self.hold {
                        self.acknowledge();
                    }
                }
                Ok(Told::Formats(formats)) => {
                    if self.fetch && formats.iter().any(|f| f.id == CF_UNICODETEXT) {
                        self.handle.clipboard_request(CF_UNICODETEXT);
                    }
                }
                Ok(Told::Asked) => {
                    let text = self.ours.as_deref().map(|t| t.replace('\n', "\r\n").encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect());
                    self.handle.clipboard_respond(text);
                }
                Ok(Told::Broken) => self.broken = true,
                Ok(Told::Ended) | Err(RecvTimeoutError::Disconnected) => self.ended = true,
                Err(RecvTimeoutError::Timeout) => break,
            }
            if quiet {
                until = Instant::now() + time;
            }
        }
        self.frames - before
    }
    fn acknowledge(&mut self) {
        if let Some(id) = self.held.take() {
            self.handle.ack_frame(id);
        }
    }
}

fn run() -> Result<bool, Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let address = args.next().ok_or("usage: backend HOST:PORT [options] [ACTION...]")?;
    let mut opts = Options::default();
    let (mut user, mut password, mut trust, mut quiet, mut fetch, mut actions) = (None, std::env::var("RFB_PASSWORD").ok(), false, 1500u64, false, Vec::new());
    let mut ppm = None;
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--password" => password = Some(value()?),
            "--user" => user = Some(value()?),
            "--allow-none" => opts.allow_none = true,
            "--trust" => trust = true,
            "--root" => opts.roots.push(openssl::x509::X509::from_pem(&std::fs::read(value()?)?)?.to_der()?),
            "--no-cursor" => opts.cursor = false,
            "--quiet" => quiet = value()?.parse()?,
            "--fetch" => fetch = true,
            "--follow" => opts.follow = Some(Duration::from_millis(value()?.parse()?)),
            "--jpeg" => opts.jpeg = Some(value()?.parse()?),
            "--repair" => opts.repair = Some(Duration::from_millis(value()?.parse()?)),
            "--ppm" => ppm = Some(value()?),
            "--keepalive" => {
                let times = value()?;
                let (quiet, answer) = times.split_once(',').ok_or("--keepalive takes QUIET,ANSWER in milliseconds")?;
                opts.keepalive = Some(rfb::Keepalive { quiet: Duration::from_millis(quiet.parse()?), answer: Duration::from_millis(answer.parse()?) });
            }
            "--reconnect" => opts.reconnect = Some(rfb::Reconnect { attempts: value()?.parse()?, ..rfb::Reconnect::default() }),
            action if !action.starts_with("--") => actions.push(action.to_owned()),
            other => return Err(format!("unknown option {other}").into()),
        }
    }
    opts.host = address.rsplit_once(':').map_or(address.as_str(), |(host, _)| host).to_owned();

    let port = address.rsplit_once(':').and_then(|(_, port)| port.parse().ok()).ok_or(format!("{address}: no port"))?;
    let canvas = Arc::new(Mutex::new(Canvas::default()));
    let (tx, told) = mpsc::channel();
    let handle = Session::connect(&opts.host.clone(), port, Duration::from_secs(10), opts, Printer { user, password, trust, canvas: canvas.clone(), tx })?;
    let mut run = Run { handle, told, frames: 0, held: None, hold: false, fetch, ours: None, broken: false, ended: false };

    // The first picture, however long the sign-in takes; then the list.
    run.listen_until(Duration::from_secs(15), false, 1);
    let pause = Duration::from_millis(250);
    for action in &actions {
        if run.ended {
            break;
        }
        let (what, value) = action.split_once(':').ok_or(format!("{action}: not an action"))?;
        let pair = |by: char| value.split_once(by).ok_or(format!("{action}: two values, with a '{by}' between"));
        let send = |ev| run.handle.send(ev);
        match what {
            "key" => {
                let (scancode, keysym) = pair(',')?;
                let (scancode, keysym) = (hex(scancode)?, hex(keysym)?);
                send(InputEvent::Key { scancode, down: true, repeat: false, keysym });
                // (Released with no name, as a layout that changed meanwhile would.)
                send(InputEvent::Key { scancode, down: false, repeat: false, keysym: 0 });
                println!("pressed {scancode:#x} ({keysym:#x})");
            }
            "type" => {
                for code in value.encode_utf16() {
                    send(InputEvent::Unicode { code, down: true });
                    send(InputEvent::Unicode { code, down: false });
                }
                println!("typed {value:?}");
            }
            "click" => {
                let (x, y) = pair(',')?;
                let (x, y) = (x.parse()?, y.parse()?);
                send(InputEvent::MouseMove { x, y });
                send(InputEvent::MouseButton { button: MouseButton::Left, down: true, x, y });
                send(InputEvent::MouseButton { button: MouseButton::Left, down: false, x, y });
                println!("clicked at {x},{y}");
            }
            "wheel" => {
                send(InputEvent::Wheel { delta: value.parse()?, horizontal: false });
                println!("turned the wheel by {value}");
            }
            "locks" => {
                send(InputEvent::SyncLocks { toggle_states: value.parse()? });
                println!("our locks: {value}");
            }
            "resize" => {
                let (width, height) = pair('x')?;
                run.handle.resize_desktop(width.parse()?, height.parse()?);
                println!("asked for a desktop of {width}×{height}");
            }
            "offer" => {
                run.ours = Some(value.to_owned());
                run.handle.clipboard_offer(vec![ClipFormat { id: CF_UNICODETEXT, name: None }]);
                println!("offered our clipboard");
            }
            "hide" | "hold" => {
                let time = Duration::from_millis(value.parse()?);
                // What is on its way comes first: the count is of what follows.
                run.listen(pause, false);
                if what == "hide" {
                    run.handle.show_output(false);
                    run.listen(pause, false);
                } else {
                    run.hold = true;
                }
                let came = run.listen(time, false);
                println!("{} for {value} ms: {came} frames came", if what == "hide" { "hidden" } else { "nothing acknowledged" });
                run.hold = false;
                run.acknowledge();
                run.handle.show_output(true);
                let came = run.listen(time, false);
                println!("and in the {value} ms after: {came} frames");
            }
            "wait" => {
                run.listen(Duration::from_millis(value.parse()?), false);
            }
            _ => return Err(format!("{action}: not an action").into()),
        }
        run.listen(pause, false);
    }
    run.listen(Duration::from_millis(quiet), true);

    let alive = !run.ended;
    let caps = run.handle.capabilities();
    let stats = run.handle.stats();
    run.handle.disconnect();
    run.listen(Duration::from_secs(5), false);
    Box::new(run.handle).join();
    println!("could at the end: resize {}, monitors {}, rich clipboard {}", caps.resize, caps.monitors, caps.rich_clipboard);
    println!("counted: {} bytes in, {} rectangles in {} bytes, last as {}, over {}", stats.bytes_in, stats.gfx_commands, stats.gfx_bytes, stats.codec, stats.transport);
    if stats.rtt_ms > 0 {
        println!("there and back: {} ms", stats.rtt_ms);
    }
    if stats.bandwidth_kbps > 0 {
        println!("link: {} kbit/s, by how the updates arrived", stats.bandwidth_kbps);
    }
    let canvas = canvas.lock().unwrap();
    println!("desktop at the end: {}×{}", canvas.width, canvas.height);
    let digest = openssl::sha::sha256(&canvas.bgra);
    println!("picture: {} updates, SHA-256 {}", run.frames, digest.iter().map(|b| format!("{b:02x}")).collect::<String>());
    if let Some(path) = ppm {
        let rgb: Vec<u8> = canvas.bgra.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0]]).collect();
        std::fs::write(&path, [format!("P6\n{} {}\n255\n", canvas.width, canvas.height).as_bytes(), &rgb].concat())?;
    }
    Ok(alive && !run.broken)
}
