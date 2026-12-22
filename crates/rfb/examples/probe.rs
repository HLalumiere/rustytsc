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
//!   --frames N          stop after N whole updates (default: until two quiet seconds)
//!   --ppm FILE          write the picture
//! ```
//! It prints the handshake's outcome, each update's steps and the SHA-256 of the
//! picture: one screen read through two encodings must give one hash.
use remote::{Credentials, GfxOp};
use rfb::testserver::Canvas;
use rfb::{Ask, Certificate, Connection, Event, Options, ServerKey};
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
            "--root" => opts.roots.push(openssl::x509::X509::from_pem(&std::fs::read(value()?)?)?.to_der()?),
            "--quiet" => quiet = value()?.parse()?,
            "--click" => {
                let at = value()?;
                let (x, y) = at.split_once(',').ok_or("--click takes X,Y")?;
                click = Some((x.parse::<i32>()?, y.parse::<i32>()?));
            }
            "--key" => key = Some(u32::from_str_radix(value()?.trim_start_matches("0x"), 16)?),
            other => return Err(format!("unknown option {other}").into()),
        }
    }

    let stream = std::net::TcpStream::connect(&address)?;
    stream.set_nodelay(true)?;
    // The sign-in may take a server its time (a failed one is delayed on purpose).
    stream.set_read_timeout(Some(Duration::from_secs(15)))?;
    let mut c = Connection::open(stream, &opts, &mut answers)?;
    c.stream().ok_or("no stream")?.set_read_timeout(Some(Duration::from_millis(quiet)))?;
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
    let mut whole = 0;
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
                    c.request_update(true)?;
                }
            }
            Ok(Event::Bell) => println!("bell"),
            Ok(Event::CutText(text)) => println!("clipboard: {text:?}"),
            Ok(Event::CutTextTooLong(n)) => println!("clipboard: {n} bytes, dropped"),
            Ok(Event::Closed) => {
                println!("the server hung up");
                break;
            }
            // Silence: the screen is still.
            Err(rfb::Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => break,
            Err(e) => return Err(e.into()),
        }
    }
    let digest = openssl::sha::sha256(&canvas.bgra);
    println!("picture: {whole} updates, SHA-256 {}", digest.iter().map(|b| format!("{b:02x}")).collect::<String>());
    if let Some(path) = ppm {
        let mut out = format!("P6\n{width} {height}\n255\n").into_bytes();
        canvas.bgra.chunks_exact(4).for_each(|p| out.extend_from_slice(&[p[2], p[1], p[0]]));
        std::fs::write(path, out)?;
    }
    Ok(())
}
