//! The recorded streams (`tests/streams`, written by `scripts/rfb-record.sh`) give the
//! pictures they gave when they were recorded; and bytes gone wrong, by the thousand,
//! end a session in an error and in nothing else. (The fuzzer proper, which looks for
//! such bytes instead of rolling dice, is `fuzz/`: see `scripts/rfb-fuzz.sh`.)
use crate::clipboard::{self, Caps, Clip, Format, Formats};
use crate::replay::{fuzz, replay, Tee};
use crate::testserver::{Draw, Picture, Server, Step};
use crate::{encoding, Connection, Event, Options, Screen};
use std::path::PathBuf;

struct Recorded {
    name: String,
    opts: Options,
    size: (usize, usize),
    updates: u32,
    sha256: String,
    data: Vec<u8>,
}

fn directory() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/streams")
}

/// The streams `streams.txt` lists: "FILE OPTIONS WIDTHxHEIGHT UPDATES SHA-256".
fn recorded() -> Vec<Recorded> {
    let list = std::fs::read_to_string(directory().join("streams.txt")).expect("tests/streams/streams.txt");
    let mut all = Vec::new();
    for line in list.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [name, options, size, updates, sha256] = fields[..] else { panic!("not a stream's line: {line}") };
        let mut opts = Options { allow_none: true, cursor: false, ..Options::default() };
        for option in options.split(',') {
            match option.split_once('=') {
                None if option == "cursor" => opts.cursor = true,
                None if option == "-" => {}
                Some(("jpeg", quality)) => opts.jpeg = Some(quality.parse().expect("a quality")),
                _ => panic!("{name}: an option this test doesn't know: {option}"),
            }
        }
        let (width, height) = size.split_once('x').expect("WIDTHxHEIGHT");
        all.push(Recorded {
            name: name.to_owned(),
            opts,
            size: (width.parse().unwrap(), height.parse().unwrap()),
            updates: updates.parse().unwrap(),
            sha256: sha256.to_owned(),
            data: std::fs::read(directory().join(name)).unwrap_or_else(|e| panic!("{name}: {e}")),
        });
    }
    all
}

#[test]
fn recorded_streams_give_their_pictures() {
    let all = recorded();
    for server in ["xvnc-", "x11vnc-"] {
        assert!(all.iter().filter(|r| r.name.starts_with(server)).count() >= 4, "too few streams of {server}");
    }
    // No file without its line.
    let mut files: Vec<String> = std::fs::read_dir(directory()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|n| n.ends_with(".bin")).collect();
    let mut listed: Vec<String> = all.iter().map(|r| r.name.clone()).collect();
    files.sort();
    listed.sort();
    assert_eq!(files, listed);
    for r in &all {
        let played = replay(&r.data, &r.opts);
        assert!(played.end.is_ok(), "{}: {:?} after {} updates", r.name, played.end, played.updates);
        assert_eq!(((played.canvas.width, played.canvas.height), played.updates), (r.size, r.updates), "{}", r.name);
        assert_eq!(played.sha256(), r.sha256, "{}: another picture than when it was recorded", r.name);
        // More than pictures came: the screens at the least, from both servers.
        assert!(played.others > 0, "{}: nothing beside the picture", r.name);
    }
}

#[test]
fn a_recording_read_with_other_options_is_refused_where_they_matter() {
    // The pointer's shape, to a client that left the pointer to the server: a
    // pseudo-encoding nobody asked for.
    let all = recorded();
    let r = all.iter().find(|r| r.name == "xvnc-zrle.bin").expect("xvnc-zrle.bin");
    let played = replay(&r.data, &Options { cursor: false, ..r.opts.clone() });
    let said = played.end.expect_err("a shape nobody asked for").to_string();
    assert!(said.contains("which we never asked for"), "{said}");
}

#[test]
fn a_recording_cut_short_ends_in_words() {
    let all = recorded();
    for r in all.iter().filter(|r| r.data.len() < 60_000) {
        let whole = replay(&r.data, &r.opts).updates;
        for cut in (0..r.data.len()).step_by(r.data.len() / 23 + 1) {
            let played = replay(&r.data[..cut], &r.opts);
            assert!(played.updates <= whole, "{} cut at {cut}", r.name);
            // Cut between two messages it ends like any session; elsewhere, in words.
            if let Err(e) = &played.end {
                assert!(!e.to_string().is_empty());
            }
        }
    }
}

/// What the strict server sends in a session with one of everything, kept as it is
/// read: the seed for the dice below.
fn one_of_everything() -> Vec<u8> {
    let takes = Caps { formats: Formats::of(&[Format::Text, Format::Html]), request: true, peek: true, notify: true, provide: true, sizes: [64, 0, 0, 0] };
    let picture = |encoding, picture, x| Draw::Encoded { x, y: 4, width: 20, height: 18, picture, encoding };
    let shape = vec![1, 2, 3, 255, 4, 5, 6, 0, 7, 8, 9, 255, 10, 11, 12, 255];
    let screen = Screen { id: 1, x: 0, y: 0, width: 64, height: 48, flags: 0 };
    let server = Server {
        clipboard: Some(takes),
        screens: Some(vec![screen]),
        script: vec![
            Step::Update(vec![Draw::Raw { x: 1, y: 1, width: 9, height: 7, seed: 5 }, Draw::Copy { x: 30, y: 20, width: 9, height: 7, from: (1, 1) }, Draw::KeyCodes, Draw::Leds(0b101)]),
            Step::Update(vec![picture(encoding::RRE, Picture::Blocks(1), 0), picture(encoding::HEXTILE, Picture::Noise(2), 22), picture(encoding::HEXTILE, Picture::Blocks(3), 44)]),
            Step::Update(vec![picture(encoding::ZRLE, Picture::Blocks(4), 0), picture(encoding::ZRLE, Picture::Noise(5), 22), picture(encoding::ZRLE, Picture::Flat(6), 44), Draw::Last]),
            Step::Update(vec![picture(encoding::TIGHT, Picture::Blocks(7), 0), picture(encoding::TIGHT, Picture::Noise(8), 22), picture(encoding::TIGHT, Picture::Flat(9), 44)]),
            Step::Update(vec![picture(encoding::TIGHT_PNG, Picture::Noise(10), 0), picture(encoding::TIGHT_PNG, Picture::Blocks(11), 22)]),
            Step::Bell,
            Step::CutText(b"text".to_vec()),
            Step::ColourMap(3),
            Step::Sent(clipboard::notify(3, takes.formats)),
            Step::Sent(clipboard::provide(3, &Clip { text: Some("more text".into()), html: Some(b"<p>".to_vec()), ..Clip::default() })),
            Step::Sent(clipboard::request(3, takes.formats)),
            Step::Update(vec![Draw::Cursor { hot: (1, 0), width: 2, height: 2, bgra: shape.clone() }, Draw::CursorAlpha { hot: (0, 1), width: 2, height: 2, rgba: shape }]),
            Step::Update(vec![Draw::Layout { cause: 0, status: 0, width: 80, height: 40, screens: vec![Screen { width: 80, height: 40, ..screen }], seed: 12 }]),
            Step::Update(vec![Draw::Size { width: 48, height: 48, seed: 13 }]),
            Step::Close,
        ],
        ..Server::default()
    };
    let (stream, served) = server.spawn();
    let opts = Options { allow_none: true, ..Options::default() };
    let mut c = Connection::open(Tee::new(stream, Vec::new()), &opts, &mut crate::tests::Nobody).unwrap();
    c.request_update(false).unwrap();
    loop {
        match c.read().expect("the strict server's own session") {
            // (After its last update the server is gone, and so may the request be.)
            Event::Frame(frame) if frame.frame_id.is_some() => drop(c.request_update(true)),
            Event::ClipboardRequest(_) => c.clipboard_provide(&Clip { text: Some("ours".into()), ..Clip::default() }).unwrap(),
            Event::Closed => break,
            _ => {}
        }
    }
    let kept = c.stream().unwrap().copy().clone();
    served.join().unwrap().strict();
    kept
}

/// Dice that fall the same way every run.
struct Dice(u64);

impl Dice {
    fn roll(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.roll() % n.max(1) as u64) as usize
    }
    /// `data` with one thing wrong: a byte changed, a piece gone, said twice or made
    /// up, or the end come early.
    fn spoil(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = data.to_vec();
        let at = self.below(out.len());
        let length = (1 + self.below(24)).min(out.len() - at);
        match self.below(7) {
            0 => out[at] ^= 1 << self.below(8),
            1 => out[at] = [0, 1, 0x7f, 0x80, 0xff][self.below(5)],
            2 => out[at] = self.roll() as u8,
            3 => drop(out.drain(at..at + length)),
            4 => {
                let piece = out[at..at + length].to_vec();
                out.splice(at..at, piece);
            }
            5 => {
                let made_up: Vec<u8> = (0..length).map(|_| self.roll() as u8).collect();
                out.splice(at..at, made_up);
            }
            _ => out.truncate(at),
        }
        out
    }
}

#[test]
fn bytes_gone_wrong_end_a_session_and_nothing_else() {
    let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
    // A session with one of everything, with one thing wrong, then two.
    let seed = one_of_everything();
    fuzz::session(&seed);
    for _ in 0..3000 {
        let once = dice.spoil(&seed);
        fuzz::session(&once);
        fuzz::session(&dice.spoil(&once));
    }
    // What real servers sent, with one thing wrong.
    for r in recorded().iter().filter(|r| r.data.len() < 60_000) {
        for _ in 0..25 {
            fuzz::session(&dice.spoil(&r.data));
        }
    }
    // Each decoder and each extension, given dice alone and its own name.
    let encodings = [encoding::RAW, encoding::COPY_RECT, encoding::RRE, encoding::HEXTILE, encoding::TIGHT, encoding::ZRLE, encoding::TIGHT_PNG];
    let extensions = [encoding::CURSOR, encoding::CURSOR_ALPHA, encoding::DESKTOP_SIZE, encoding::EXTENDED_DESKTOP_SIZE, encoding::LAST_RECT, encoding::QEMU_KEY, encoding::LED_STATE];
    for e in encodings.into_iter().chain(extensions).chain([encoding::EXTENDED_CLIPBOARD, 99, -1]) {
        for _ in 0..300 {
            let length = dice.below(200);
            let made_up: Vec<u8> = (0..length).map(|_| dice.roll() as u8).collect();
            fuzz::rectangle(e, &made_up);
            // Small numbers reach further than any byte at all.
            let small: Vec<u8> = made_up.iter().map(|b| b % 5).collect();
            fuzz::rectangle(e, &small);
        }
    }
    for _ in 0..1000 {
        let length = dice.below(120);
        let made_up: Vec<u8> = (0..length).map(|_| (dice.roll() % 7) as u8).collect();
        fuzz::messages(&made_up);
        fuzz::clipboard(&made_up);
        // And inside zlib, where a decoder reads compressed data.
        fuzz::zrle_tiles(&made_up);
        fuzz::tight_pixels(&made_up);
        fuzz::clipboard_data(&made_up);
    }
}
