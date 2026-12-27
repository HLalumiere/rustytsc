//! Connect to a real VNC server, draw what it sends in memory and say what happened:
//! the tool behind the checks against TigerVNC, x11vnc and the others.
//!
//! ```text
//! cargo run -p rfb --features testserver --example probe -- HOST:PORT [options]
//!   --password TEXT     (or RFB_PASSWORD)    --user NAME
//!   --allow-none        take security type None
//!   --trust             accept a certificate or a key that nothing vouches for
//!   --root FILE         an authority's certificate (PEM) to check the server's against
//!   --quiet MS          the silence that ends the run (default 2000)
//!   --click X,Y         press and release the left button there, after the first update
//!   --key KEYSYM        press and release that key (hex, as 0xff0d), after the first update
//!   --encodings 7,16    ask for these of ours alone, in this order
//!   --jpeg Q            ask Tight for JPEG of quality Q, 0 to 9
//!   --compress L        ask for compression level L, 0 to 9
//!   --frames N          stop after N whole updates (default: until two quiet seconds)
//!   --ppm FILE          write the picture
//!   --no-cursor         leave the pointer to the server to draw
//!   --resize WxH        ask for a desktop of that size, one screen, after the first update
//!   --scancode K,CODE   press and release a key by its scancode (hex; 0xe04d for an
//!                       extended one) with keysym K, after the first update
//!   --offer TEXT        say our clipboard holds this text, and give it when asked
//!   --fetch             ask for the server's clipboard whenever it says it holds something
//!   --fence             send a fence after the first update, and say when its answer came
//!   --continuous        after the first update, have the updates as they come, with no
//!                       request for each
//!   --record FILE       keep what the server sends, for `tests/streams` (not inside TLS
//!                       or RSA-AES: their keys are new each time); the line "stream:"
//!                       at the end is the file's line in `tests/streams/streams.txt`
//! ```
//! It prints the handshake's outcome, each update's steps, what the extensions bring
//! (the pointer's shape, the screens, the keyboard's lights, the clipboard), what the
//! server confirmed, and the SHA-256 of the picture: one screen read through two
//! encodings must give one hash.
use remote::{Credentials, GfxOp};
use rfb::replay::Tee;
use rfb::testserver::Canvas;
use rfb::clipboard::{Clip, Format, Formats};
use rfb::{Ask, Certificate, Connection, Event, Options, Screen, ServerKey};
use std::io::ErrorKind;
use std::time::Duration;

struct Answers {
    user: Option<String>,
    password: Option<String>,
    trust: bool,
}

impl Ask for Answers {
    fn credentials(&mut self, security: u8, name: bool) -> Option<Credentials> {
        println!("asked: {} for {}", if name { "a name and a password" } else { "a password" }, rfb::security::name(security));
        Some(Credentials { username: self.user.clone(), domain: None, password: Some(self.password.clone()?) })
    }
    fn certificate(&mut self, c: &Certificate) -> bool {
        println!("certificate: {} (issuer {}), {}; {}", c.subject, c.issuer, c.fingerprint, c.problem);
        self.trust
    }
    fn server_key(&mut self, k: &ServerKey) -> bool {
        println!("server key: {} bits, SHA-1 {}", k.bits, k.sha1);
        self.trust
    }
}

fn main() {
    if let Err(e) = run() {
        println!("ended: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let address = args.next().ok_or("usage: probe HOST:PORT [options]")?;
    let mut answers = Answers { user: None, password: std::env::var("RFB_PASSWORD").ok(), trust: false };
    let mut opts = Options { host: address.rsplit_once(':').map_or(address.as_str(), |(host, _)| host).to_owned(), ..Options::default() };
    let (mut encodings, mut frames, mut ppm) = (None, usize::MAX, None);
    let (mut quiet, mut click, mut key) = (2000, None, None);
    let (mut resize, mut scancode, mut offer, mut fetch, mut record) = (None, None, None, false, None::<String>);
    let (mut fence, mut continuous, mut fenced, mut unasked) = (false, false, None, None::<usize>);
    let hex = |text: &str| u32::from_str_radix(text.trim_start_matches("0x"), 16);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--password" => answers.password = Some(value()?),
            "--user" => answers.user = Some(value()?),
            "--allow-none" => opts.allow_none = true,
            "--trust" => answers.trust = true,
            "--encodings" => encodings = Some(value()?.split(',').map(str::parse).collect::<Result<Vec<i32>, _>>()?),
            "--frames" => frames = value()?.parse()?,
            "--ppm" => ppm = Some(value()?),
            "--jpeg" => opts.jpeg = Some(value()?.parse()?),
            "--compress" => opts.compress = Some(value()?.parse()?),
            "--root" => opts.roots.push(openssl::x509::X509::from_pem(&std::fs::read(value()?)?)?.to_der()?),
            "--quiet" => quiet = value()?.parse()?,
            "--click" => {
                let at = value()?;
                let (x, y) = at.split_once(',').ok_or("--click takes X,Y")?;
                click = Some((x.parse::<i32>()?, y.parse::<i32>()?));
            }
            "--key" => key = Some(hex(&value()?)?),
            "--no-cursor" => opts.cursor = false,
            "--resize" => {
                let size = value()?;
                let (w, h) = size.split_once('x').ok_or("--resize takes WxH")?;
                resize = Some((w.parse::<u16>()?, h.parse::<u16>()?));
            }
            "--scancode" => {
                let pair = value()?;
                let (keysym, code) = pair.split_once(',').ok_or("--scancode takes KEYSYM,CODE")?;
                scancode = Some((hex(keysym)?, hex(code)?));
            }
            "--offer" => offer = Some(value()?),
            "--fetch" => fetch = true,
            "--fence" => fence = true,
            "--continuous" => continuous = true,
            "--record" => record = Some(value()?),
            other => return Err(format!("unknown option {other}").into()),
        }
    }

    let stream = std::net::TcpStream::connect(&address)?;
    stream.set_nodelay(true)?;
    // The sign-in may take a server its time (a failed one is delayed on purpose).
    stream.set_read_timeout(Some(Duration::from_secs(15)))?;
    let copy: Box<dyn std::io::Write> = match &record {
        Some(path) => Box::new(std::fs::File::create(path)?),
        None => Box::new(std::io::sink()),
    };
    let mut c = Connection::open(Tee::new(stream, copy), &opts, &mut answers)?;
    c.stream().ok_or("no stream")?.get_ref().set_read_timeout(Some(Duration::from_millis(quiet)))?;
    let (width, height) = c.size();
    let subtype = c.security_subtype().map(|t| format!(", {}", rfb::security::vencrypt::name(t))).unwrap_or_default();
    println!("signed in: RFB {:?}, {}{subtype}, {}", c.version(), rfb::security::name(c.security()), if c.encrypted() { "encrypted" } else { "not encrypted" });
    println!("desktop: {width}×{height}, {:?}, server format {:?}", c.name(), c.server_format());
    if let Some(encodings) = &encodings {
        c.prefer(encodings)?;
    }

    let mut canvas = Canvas::default();
    canvas.apply(&c.desktop())?;
    c.request_update(false)?;
    let (mut whole, mut offered) = (0, false);
    while whole < frames {
        match c.read() {
            Ok(Event::Frame(f)) => {
                let count = |pick: fn(&GfxOp) -> bool| f.ops.iter().filter(|op| pick(op)).count();
                let (uploads, fills, copies) =
                    (count(|o| matches!(o, GfxOp::Upload { .. })), count(|o| matches!(o, GfxOp::Fill { .. })), count(|o| matches!(o, GfxOp::Copy { .. })));
                println!("update: {uploads} uploads, {fills} fills, {copies} copies, {} bytes{}", f.bytes(), if f.frame_id.is_none() { " (a part)" } else { "" });
                canvas.apply(&f)?;
                if f.frame_id.is_some() {
                    whole += 1;
                    unasked = unasked.map(|n| n + 1);
                    if let Some((x, y)) = click.take() {
                        c.pointer(0, x, y)?;
                        c.pointer(1, x, y)?;
                        c.pointer(0, x, y)?;
                        println!("clicked at {x},{y}");
                    }
                    if let Some(keysym) = key.take() {
                        c.key(keysym, true)?;
                        c.key(keysym, false)?;
                        println!("pressed key {keysym:#x}");
                    }
                    // The extensions' messages: each is refused here, and nothing
                    // sent, where the server hasn't confirmed its extension.
                    if let Some((keysym, code)) = scancode.take() {
                        let (low, extended) = ((code & 0x7f) as u8, code >> 8 == 0xe0);
                        match c.key_code(keysym, low, extended, true).and_then(|()| c.key_code(keysym, low, extended, false)) {
                            Ok(()) => println!("pressed scancode {code:#x}"),
                            Err(e) => println!("scancode: {e}"),
                        }
                    }
                    if let Some((w, h)) = resize.take() {
                        let id = c.screens().first().map_or(0, |s| s.id);
                        match c.set_desktop_size(w, h, &[Screen { id, x: 0, y: 0, width: w, height: h, flags: 0 }]) {
                            Ok(()) => println!("asked for a desktop of {w}×{h}"),
                            Err(e) => println!("resize: {e}"),
                        }
                    }
                    if offer.is_some() && !offered {
                        offered = true;
                        match c.clipboard_offer(Formats::of(&[Format::Text])) {
                            Ok(()) => println!("offered our clipboard"),
                            Err(e) => println!("offer: {e}"),
                        }
                    }
                    if std::mem::take(&mut fence) {
                        match c.fence(rfb::fence::BLOCK_BEFORE, b"probe") {
                            Ok(()) => fenced = Some(std::time::Instant::now()),
                            Err(e) => println!("fence: {e}"),
                        }
                    }
                    if std::mem::take(&mut continuous) {
                        match c.continuous_updates(true) {
                            Ok(()) => {
                                unasked = Some(0);
                                println!("updates as they come: on");
                            }
                            Err(e) => println!("continuous updates: {e}"),
                        }
                    }
                    // (A server that sends them as they come ignores a request for them.)
                    if unasked.is_none() {
                        c.request_update(true)?;
                    }
                }
            }
            Ok(Event::Fence { flags, payload }) => {
                let time = fenced.take().map(|at| format!(" in {} ms", at.elapsed().as_millis())).unwrap_or_default();
                println!("fence: answered{time} with flags {flags:#x} and {:?}", String::from_utf8_lossy(&payload));
            }
            Ok(Event::Bell) => println!("bell"),
            Ok(Event::CutText(text)) => println!("clipboard: {text:?}"),
            Ok(Event::CutTextTooLong(n) | Event::ClipboardTooLong(n)) => println!("clipboard: {n} bytes, dropped"),
            Ok(Event::Cursor(shape)) => {
                let count = |pick: fn(u8) -> bool| shape.bgra.as_chunks::<4>().0.iter().filter(|p| pick(p[3])).count();
                println!(
                    "pointer: {}×{}, pointing at {},{}; {} pixels opaque, {} in part, {} clear",
                    shape.width,
                    shape.height,
                    shape.hot_x,
                    shape.hot_y,
                    count(|a| a == 255),
                    count(|a| a > 0 && a < 255),
                    count(|a| a == 0)
                );
            }
            Ok(Event::Layout(l)) => {
                let screens: Vec<String> = l.screens.iter().map(|s| format!("{} at {},{} {}×{}", s.id, s.x, s.y, s.width, s.height)).collect();
                println!("screens: {:?}, {:?}, {}×{}: [{}]", l.cause, l.outcome, l.width, l.height, screens.join("; "));
            }
            Ok(Event::Leds(l)) => println!("lights: scroll {}, num {}, caps {}", l.scroll, l.num, l.caps),
            Ok(Event::PointerMode { relative }) => println!("mouse: the server now takes {}", if relative { "how far the pointer moved" } else { "where the pointer is" }),
            Ok(Event::ClipboardFormats(formats)) => {
                println!("clipboard holds: {:?}", formats.iter().collect::<Vec<_>>());
                if fetch && !formats.is_empty() {
                    c.clipboard_request(formats)?;
                }
            }
            Ok(Event::ClipboardRequest(formats)) => {
                println!("clipboard asked for: {:?}", formats.iter().collect::<Vec<_>>());
                if let Some(text) = &offer {
                    c.clipboard_provide(&Clip { text: Some(text.clone()), ..Clip::default() })?;
                    println!("gave our clipboard");
                }
            }
            Ok(Event::Clipboard(clip)) => {
                let size = |data: &Option<Vec<u8>>| data.as_ref().map_or(0, Vec::len);
                println!("clipboard data: text {:?}, {} bytes of RTF, {} of HTML, {} of bitmap", clip.text, size(&clip.rtf), size(&clip.html), size(&clip.dib));
            }
            Ok(Event::Undecoded { why, .. }) => println!("H.264 not decoded: {why}"),
            Ok(Event::Audio(audio)) => println!("sound: {audio:?}"),
            Ok(Event::Closed) => {
                println!("the server hung up");
                break;
            }
            // Silence: the screen is still.
            Err(rfb::Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => break,
            Err(e) => return Err(e.into()),
        }
    }
    let confirmed = c.confirmed();
    let clipboard = confirmed.clipboard.map_or("no".to_owned(), |caps| {
        let actions = [(caps.request, "request"), (caps.peek, "peek"), (caps.notify, "notify"), (caps.provide, "provide")];
        let actions = actions.iter().filter(|a| a.0).map(|a| a.1).collect::<Vec<_>>().join(", ");
        format!("{:?} by {actions}; unasked, up to {} bytes of text", caps.formats.iter().collect::<Vec<_>>(), caps.sizes[0])
    });
    println!(
        "confirmed: desktop size {}, scancodes {}, fences {}, continuous updates {}, clipboard {clipboard}",
        confirmed.desktop_size, confirmed.key_codes, confirmed.fence, confirmed.continuous
    );
    println!("mouse: a second mask of buttons {}, motion in place of the pointer's place {}", confirmed.extended_buttons, c.relative());
    if let Some(unasked) = unasked {
        println!("unasked: {unasked} updates came with no request for them");
    }
    let (width, height) = (canvas.width, canvas.height);
    println!("desktop at the end: {width}×{height}");
    let digest = openssl::sha::sha256(&canvas.bgra);
    let digest = digest.iter().map(|b| format!("{b:02x}")).collect::<String>();
    println!("picture: {whole} updates, SHA-256 {digest}");
    if let Some(path) = &record {
        let name = std::path::Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(path);
        let mut options = Vec::new();
        if opts.cursor {
            options.push("cursor".to_owned());
        }
        options.extend(opts.jpeg.map(|q| format!("jpeg={q}")));
        let options = if options.is_empty() { "-".to_owned() } else { options.join(",") };
        if c.in_update() || c.encrypted() {
            println!("not a stream to replay: it {}", if c.encrypted() { "is encrypted" } else { "ends inside an update" });
        } else {
            println!("stream: {name} {options} {width}x{height} {whole} {digest}");
        }
    }
    if let Some(path) = ppm {
        let mut out = format!("P6\n{width} {height}\n255\n").into_bytes();
        canvas.bgra.as_chunks::<4>().0.iter().for_each(|p| out.extend_from_slice(&[p[2], p[1], p[0]]));
        std::fs::write(path, out)?;
    }
    Ok(())
}
