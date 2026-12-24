//! How long the decoders take: `cargo run --release -p rfb --features testserver
//! --example decoders`, a few seconds in all. Each line is a session read from memory
//! again and again, with nothing drawn: the recorded streams (`tests/streams`), then a
//! desktop of 1024×512, sent raw and then once more in eight rectangles of an encoding,
//! as noise, as blocks of a few colours and as one colour. (RRE is in the recorded
//! streams alone: the test server takes too long to make it.) And one of 2048×1024 as
//! one rectangle, which goes to the GPU in strips. For each: the milliseconds it took
//! once, the best of its runs.
use rfb::replay::{frames, recorded, Tee};
use rfb::testserver::{Draw, Picture, Server, Step};
use rfb::{encoding, Connection, Event, Options};
use std::time::{Duration, Instant};


struct Nobody;
impl rfb::Ask for Nobody {
    fn credentials(&mut self, _: u8, _: bool) -> Option<remote::Credentials> {
        None
    }
    fn certificate(&mut self, _: &rfb::Certificate) -> bool {
        false
    }
    fn server_key(&mut self, _: &rfb::ServerKey) -> bool {
        false
    }
}

/// What the test server sends for one picture of a desktop of 4×2 parts, or of one,
/// `width` and `height` each.
fn made(encoding: i32, picture: Picture, eight: bool, (width, height): (u16, u16), opts: &Options) -> Vec<u8> {
    let (across, down) = if eight { (4, 2) } else { (1, 1) };
    let part = |i: u16| Draw::Encoded { x: i % across * width, y: i / across * height, width, height, picture, encoding };
    let server = Server { width: across * width, height: down * height, script: vec![Step::Update((0..across * down).map(part).collect()), Step::Close], ..Server::default() };
    let (stream, served) = server.spawn();
    let mut c = Connection::open(Tee::new(stream, Vec::new()), opts, &mut Nobody).expect("the test server's session");
    c.request_update(false).unwrap();
    loop {
        match c.read() {
            // (The server closes at the next request, and may be gone with it unread.)
            Ok(Event::Frame(frame)) if frame.frame_id.is_some() => drop(c.request_update(true)),
            Ok(Event::Closed) => break,
            Err(rfb::Error::Io(e)) if e.kind() == std::io::ErrorKind::ConnectionReset => break,
            other => drop(other.expect("the test server's session")),
        }
    }
    let kept = c.stream().unwrap().copy().clone();
    served.join().unwrap().strict();
    kept
}

fn time(name: &str, data: &[u8], opts: &Options) {
    let (mut best, begun) = (Duration::MAX, Instant::now());
    while begun.elapsed() < Duration::from_millis(250) {
        let start = Instant::now();
        frames(data, opts, |frame| {
            std::hint::black_box(frame);
            Ok(())
        })
        .1
        .unwrap_or_else(|e| panic!("{name}: {e}"));
        best = best.min(start.elapsed());
    }
    println!("{name:24} {:9.3} ms  {:8} bytes", best.as_secs_f64() * 1000.0, data.len());
}

fn main() {
    for r in recorded() {
        time(&r.name, &r.data, &r.opts);
        if r.opts.jpeg.is_some() {
            time(&format!("{} as planes", r.name), &r.data, &Options { planes: true, ..r.opts.clone() });
        }
    }
    let opts = Options { allow_none: true, ..Options::default() };
    let encodings = [("tight", encoding::TIGHT), ("zrle", encoding::ZRLE), ("hextile", encoding::HEXTILE)];
    for (name, encoding) in encodings {
        for (kind, picture) in [("noise", Picture::Noise(1)), ("blocks", Picture::Blocks(1)), ("flat", Picture::Flat(1))] {
            time(&format!("{name} {kind}"), &made(encoding, picture, true, (256, 256), &opts), &opts);
        }
    }
    for (name, encoding) in &encodings[1..] {
        time(&format!("{name} large"), &made(*encoding, Picture::Blocks(1), false, (2048, 1024), &opts), &opts);
    }
}
