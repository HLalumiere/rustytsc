//! The client against the strict server ([`crate::testserver`]): whole sessions, every
//! version's handshake, the refusals, and each fault of the misbehaving mode.
use crate::security::vencrypt::{X509_NONE, X509_PLAIN, X509_VNC};
use crate::testserver::{Canvas, Draw, Fault, Identity, Message, Picture, Refuse, Report, RsaKey, Server, Step};
use crate::clipboard::{self, Caps, Clip, Format, Formats};
use crate::{Ask, Cause, Certificate, Connection, Cursor, Error, Event, Layout, Leds, Options, Outcome, PixelFormat, Screen, ServerKey, Version, ENCODINGS};
use remote::Credentials;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;

const OPEN: Options = Options { shared: true, allow_none: true, require: crate::Require::Any, host: String::new(), roots: Vec::new(), jpeg: None, planes: false, guided: false, video: None, audio: None, compress: None, follow: None, repair: None, patience: crate::session::Patience::USUAL, keepalive: None, reconnect: None, encoding: None, cursor: true, view_only: false, clipboard: true };

/// A sign-in nobody should be asked about.
pub(crate) struct Nobody;

impl Ask for Nobody {
    fn credentials(&mut self, security: u8, _name: bool) -> Option<Credentials> {
        panic!("asked for a password for security type {security}")
    }
    fn certificate(&mut self, certificate: &Certificate) -> bool {
        panic!("asked about {certificate:?}")
    }
    fn server_key(&mut self, key: &ServerKey) -> bool {
        panic!("asked about {key:?}")
    }
}

/// An RSA key for the test server: one for all the tests, since making it takes a while.
fn rsa() -> RsaKey {
    static KEY: std::sync::OnceLock<RsaKey> = std::sync::OnceLock::new();
    KEY.get_or_init(|| RsaKey::new(1024)).clone()
}

/// The user's answers, and what was asked.
#[derive(Default)]
struct User {
    name: Option<&'static str>,
    password: Option<&'static str>,
    /// Certificates that don't verify, and keys, are accepted.
    trusting: bool,
    asked: Vec<(u8, bool)>,
    shown: Vec<Certificate>,
    keys: Vec<ServerKey>,
    /// The types said to leave the session unencrypted.
    plain: Vec<u8>,
    /// An unencrypted session isn't wanted, nor one with a server nobody checked.
    wary: bool,
    /// The types said to encrypt the session with a server that shows nothing of itself.
    unchecked: Vec<u8>,
}

impl Ask for User {
    fn credentials(&mut self, security: u8, name: bool) -> Option<Credentials> {
        self.asked.push((security, name));
        self.password.map(|p| Credentials { username: self.name.map(Into::into), domain: None, password: Some(p.into()) })
    }
    fn certificate(&mut self, certificate: &Certificate) -> bool {
        self.shown.push(certificate.clone());
        self.trusting
    }
    fn server_key(&mut self, key: &ServerKey) -> bool {
        self.keys.push(key.clone());
        self.trusting
    }
    fn unencrypted(&mut self, security: u8) -> bool {
        self.plain.push(security);
        !self.wary
    }
    fn unchecked(&mut self, security: u8) -> bool {
        self.unchecked.push(security);
        !self.wary
    }
}

/// Run `client` against `server`; the client's end is closed when it returns.
fn against<T>(server: Server, client: impl FnOnce(UnixStream) -> T) -> (T, Report) {
    let (stream, served) = server.spawn();
    let out = client(stream);
    (out, served.join().expect("the test server's thread"))
}

/// The next frame, drawn.
fn frame(c: &mut Connection<UnixStream>, canvas: &mut Canvas) -> Option<u32> {
    match c.read().expect("a frame") {
        Event::Frame(f) => {
            canvas.apply(&f).expect("steps inside the desktop");
            f.frame_id
        }
        other => panic!("a frame was due, not {other:?}"),
    }
}

#[test]
fn a_frame_says_when_it_draws_the_whole_desktop() {
    let server = Server {
        script: vec![
            Step::Update(vec![Draw::Raw { x: 0, y: 0, width: 64, height: 48, seed: 1 }]),
            // All but a row.
            Step::Update(vec![Draw::Raw { x: 0, y: 0, width: 64, height: 47, seed: 2 }]),
            // In two halves.
            Step::Update(vec![Draw::Raw { x: 0, y: 0, width: 32, height: 48, seed: 3 }, Draw::Raw { x: 32, y: 0, width: 32, height: 48, seed: 4 }]),
        ],
        ..Server::default()
    };
    let (whole, _) = against(server, |stream| {
        let mut c = Connection::open(stream, &OPEN, &mut Nobody).unwrap();
        // The desktop's surface alone draws nothing.
        assert!(!c.desktop().whole);
        // All of it, as the first request asks; then the script's three.
        let mut whole = Vec::new();
        for i in 0..4 {
            c.request_update(i > 0).unwrap();
            match c.read().unwrap() {
                Event::Frame(f) => whole.push(f.whole),
                other => panic!("{other:?}"),
            }
        }
        whole
    });
    assert_eq!(whole, [true, true, false, true]);
}

#[test]
fn a_whole_session() {
    let server = Server {
        script: vec![
            Step::Update(vec![
                Draw::Raw { x: 3, y: 2, width: 20, height: 10, seed: 7 },
                Draw::Copy { x: 30, y: 20, width: 20, height: 10, from: (3, 2) },
                Draw::Raw { x: 63, y: 47, width: 1, height: 1, seed: 8 },
            ]),
            Step::Bell,
            Step::CutText(vec![b'h', 0xE9, b'l', b'l', b'o']),
            Step::ColourMap(3),
            // A copy onto itself, a few pixels over: the source is read before any of it is written.
            Step::Update(vec![Draw::Copy { x: 5, y: 4, width: 40, height: 30, from: (0, 0) }]),
            // An update with nothing in it is one too.
            Step::Update(vec![]),
        ],
        ..Server::default()
    };
    let (canvas, report) = against(server, |stream| {
        let mut c = Connection::open(stream, &OPEN, &mut Nobody).unwrap();
        assert_eq!((c.version(), c.security(), c.name(), c.size()), (Version::V3_8, 1, "test desktop", (64, 48)));
        assert_eq!(c.server_format().bits_per_pixel, 16);
        let mut canvas = Canvas::default();
        canvas.apply(&c.desktop()).unwrap();
        assert_eq!((canvas.width, canvas.height), (64, 48));

        // All of it, then what changes, each asked for once the last is drawn.
        c.request_update(false).unwrap();
        assert_eq!(frame(&mut c, &mut canvas), Some(1));
        c.request_update(true).unwrap();
        assert_eq!(frame(&mut c, &mut canvas), Some(2));
        assert!(matches!(c.read().unwrap(), Event::Bell));
        match c.read().unwrap() {
            Event::CutText(text) => assert_eq!(text, "héllo"),
            other => panic!("{other:?}"),
        }
        c.request_update(true).unwrap();
        // The colour map in between means nothing to us, and isn't an event.
        assert_eq!(frame(&mut c, &mut canvas), Some(3));
        c.request_update(true).unwrap();
        assert_eq!(frame(&mut c, &mut canvas), Some(4));

        c.key(0xff0d, true).unwrap();
        c.key(0xff0d, false).unwrap();
        // The pointer stays inside the desktop.
        c.pointer(1, 9999, -5).unwrap();
        c.pointer(0, 10, 47).unwrap();
        assert!(c.cut_text("café").unwrap());
        assert!(!c.cut_text("5 €").unwrap());
        canvas
    });
    let report = report.strict();
    assert!(report.played);
    assert_eq!(report.version, Some(*b"RFB 003.008\n"));
    assert_eq!((report.chosen, report.shared), (Some(1), Some(true)));
    assert_eq!(report.format(), Some(PixelFormat::BGRX));
    // The encodings, then the pseudo-encodings: the pointer's two, and the rest.
    assert_eq!(report.encodings(), Some(&[ENCODINGS, &[-314, -239][..], crate::PSEUDO].concat()[..]));
    assert_eq!(crate::PSEUDO, [-224, -223, -308, -258, -261, -1063131698, -312, -313, -257, -316]);
    let whole = |incremental| Message::UpdateRequest { incremental, x: 0, y: 0, width: 64, height: 48 };
    assert_eq!(
        report.messages,
        [
            Message::SetPixelFormat(PixelFormat::BGRX),
            Message::SetEncodings([ENCODINGS, &[-314, -239][..], crate::PSEUDO].concat()),
            whole(false),
            whole(true),
            whole(true),
            whole(true),
            Message::Key { keysym: 0xff0d, down: true },
            Message::Key { keysym: 0xff0d, down: false },
            Message::Pointer { buttons: 1, x: 63, y: 0 },
            Message::Pointer { buttons: 0, x: 10, y: 47 },
            Message::CutText(vec![b'c', b'a', b'f', 0xE9]),
            Message::CutText(b"5 ?".to_vec()),
        ]
    );
    // What we drew is what the server holds, to the byte.
    assert!(canvas.bgra == report.framebuffer, "the picture differs from the server's");
}

#[test]
fn every_encoding_draws_the_servers_picture() {
    use Picture::*;
    // Rectangles that are one tile, part of one, several, a pixel, and nothing at all.
    let places = [(0, 0, 64, 48), (3, 5, 16, 16), (10, 1, 17, 33), (40, 20, 7, 3), (63, 47, 1, 1), (5, 5, 0, 0), (0, 40, 64, 1)];
    for encoding in [0, 2, 5, 7, 16, -260] {
        for picture in [Noise as fn(u32) -> Picture, Flat, Blocks] {
            let script = places
                .iter()
                .enumerate()
                .map(|(i, &(x, y, width, height))| {
                    // Two rectangles to an update: a decoder must leave the stream where the next begins.
                    let other = Draw::Encoded { x: 60, y: 44, width: 4, height: 4, picture: picture(100 + i as u32), encoding };
                    Step::Update(vec![Draw::Encoded { x, y, width, height, picture: picture(i as u32 + 1), encoding }, other])
                })
                .collect::<Vec<_>>();
            let steps = script.len();
            let (canvas, report) = against(Server { script, ..Server::default() }, |stream| {
                let mut c = Connection::open(stream, &OPEN, &mut Nobody).unwrap();
                let mut canvas = Canvas::default();
                canvas.apply(&c.desktop()).unwrap();
                c.request_update(false).unwrap();
                frame(&mut c, &mut canvas);
                for _ in 0..steps {
                    c.request_update(true).unwrap();
                    frame(&mut c, &mut canvas);
                }
                canvas
            });
            let report = report.strict();
            assert!(report.played);
            assert!(canvas.bgra == report.framebuffer, "encoding {encoding}, {:?}", picture(0));
        }
    }
}

#[test]
fn tiles_across_a_desktop_larger_than_one() {
    use Picture::*;
    // 200×150: ZRLE's tiles of 64 and Hextile's of 16, whole and cut, in rectangles
    // that begin and end anywhere.
    for encoding in [5, 7, 16, -260] {
        let script = [Blocks(1), Noise(2), Blocks(3), Flat(4), Blocks(5)]
            .into_iter()
            .zip([(0, 0, 200, 150), (63, 63, 66, 66), (1, 2, 130, 5), (100, 20, 100, 130), (7, 70, 129, 65)])
            .map(|(picture, (x, y, width, height))| Step::Update(vec![Draw::Encoded { x, y, width, height, picture, encoding }]))
            .collect::<Vec<_>>();
        let (canvas, report) = against(Server { width: 200, height: 150, script, ..Server::default() }, |stream| {
            let mut c = Connection::open(stream, &OPEN, &mut Nobody).unwrap();
            let mut canvas = Canvas::default();
            canvas.apply(&c.desktop()).unwrap();
            for _ in 0..5 {
                c.request_update(true).unwrap();
                frame(&mut c, &mut canvas);
            }
            // What the updates didn't cover is still the surface's white: the rest now.
            c.request_update(false).unwrap();
            frame(&mut c, &mut canvas);
            canvas
        });
        let report = report.strict();
        assert!(report.played);
        assert!(canvas.bgra == report.framebuffer, "encoding {encoding}");
    }
}

#[test]
fn h264_is_asked_for_only_where_there_is_a_decoder() {
    use crate::video::fake::FAKE;
    let asked = |opts: Options| {
        let (_, report) = against(Server::default(), |stream| drop(Connection::open(stream, &opts, &mut Nobody).unwrap()));
        report.encodings().expect("SetEncodings")[..8].to_vec()
    };
    // After Tight, with a decoder; first (after CopyRect) where it is asked for first.
    assert_eq!(asked(Options { video: Some(FAKE), ..OPEN }), [1, 7, 50, -260, 16, 5, 2, 0]);
    assert_eq!(asked(Options { video: Some(FAKE), encoding: Some(50), ..OPEN }), [1, 50, 7, -260, 16, 5, 2, 0]);
    assert_eq!(asked(Options { video: Some(FAKE), encoding: Some(16), ..OPEN }), [1, 16, 7, 50, -260, 5, 2, 0]);
    // Without one, not at all, whatever is asked for first.
    assert!(!asked(OPEN).contains(&50) && !asked(Options { encoding: Some(50), ..OPEN }).contains(&50));
    // And a rectangle of it is then one we never asked for.
    let body = crate::decode::h264::tests::body(0, b"K\x64\x80\x80");
    let script = vec![Step::Sent([&[0, 0, 0, 1, 0, 0, 0, 0, 0, 8, 0, 8, 0, 0, 0, 50][..], &body].concat())];
    let (end, _) = against(Server { script, ..Server::default() }, |stream| {
        let mut c = Connection::open(stream, &OPEN, &mut Nobody).unwrap();
        loop {
            match c.read() {
                Ok(Event::Closed) => panic!("read to the end"),
                Ok(_) => {}
                Err(e) => return e,
            }
        }
    });
    assert!(matches!(&end, Error::Protocol(text) if text.contains("encoding 50, which we never asked for")), "{end}");
}

/// What a connection with sound wanted reads of `script`, to the stream's end or the
/// first thing wrong: the sound's events, and how it ended.
fn heard(script: Vec<Step>, opts: &Options) -> (Vec<crate::Audio>, Option<Error>, Report) {
    let ((events, end), report) = against(Server { script, ..Server::default() }, |stream| {
        let mut c = Connection::open(stream, opts, &mut Nobody).unwrap();
        c.request_update(false).unwrap();
        let mut events = Vec::new();
        loop {
            match c.read() {
                Ok(Event::Audio(audio)) => events.push(audio),
                Ok(Event::Frame(frame)) if frame.frame_id.is_some() => drop(c.request_update(true)),
                Ok(Event::Closed) => return (events, None),
                Ok(_) => {}
                Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::ConnectionReset => return (events, None),
                Err(e) => return (events, Some(e)),
            }
        }
    });
    (events, end, report)
}

#[test]
fn sound_is_asked_for_once_where_it_is_wanted_and_comes_as_samples() {
    use crate::audio::Format;
    use crate::testserver::Sound;
    use crate::Audio;
    let stereo = Options { audio: Some(Format::STEREO), ..OPEN };
    let asked = |opts: &Options| {
        let (_, report) = against(Server::default(), |stream| drop(Connection::open(stream, opts, &mut Nobody).unwrap()));
        report.encodings().expect("SetEncodings").contains(&-259)
    };
    // Only where it is wanted, in a format that is one.
    assert!(asked(&stereo) && !asked(&OPEN));
    assert!(!asked(&Options { audio: Some(Format { rate: 96_000, channels: 2 }), ..OPEN }));
    assert!(!asked(&Options { audio: Some(Format { rate: 44_100, channels: 6 }), ..OPEN }));
    // The server says it has sound, twice (as QEMU does, after every SetEncodings):
    // the format and the asking go out once. Samples before a stream's start and
    // after its end are samples too.
    let script = vec![
        Step::Update(vec![Draw::Audio]),
        Step::Sound(Sound::Data(vec![7, -7, 8, -8])),
        Step::Sound(Sound::Begin),
        Step::Sound(Sound::Data(vec![1, -2, i16::MAX, i16::MIN, 0, 0])),
        Step::Sound(Sound::Data(vec![])),
        Step::Sound(Sound::End),
        Step::Update(vec![Draw::Audio]),
        Step::Sound(Sound::Data(vec![3, 4])),
        Step::Close,
    ];
    // A server that says it by itself, as QEMU: to a client that takes sound, and to
    // no other.
    let qemu = |opts: &Options| {
        let script = vec![Step::Update(vec![]), Step::Close];
        let ((events, _), report) = against(Server { script, sound: true, ..Server::default() }, |stream| {
            let mut c = Connection::open(stream, opts, &mut Nobody).unwrap();
            c.request_update(false).unwrap();
            let mut events = Vec::new();
            loop {
                match c.read() {
                    Ok(Event::Audio(audio)) => events.push(audio),
                    Ok(Event::Frame(frame)) if frame.frame_id.is_some() => drop(c.request_update(true)),
                    Ok(Event::Closed) | Err(_) => return (events, ()),
                    Ok(_) => {}
                }
            }
        });
        (events, report.strict().messages.iter().filter(|m| matches!(m, Message::Audio { enable: true })).count())
    };
    assert_eq!(qemu(&stereo), (vec![Audio::Asked(Format::STEREO)], 1));
    assert_eq!(qemu(&OPEN), (vec![], 0));
    let mono = Format { rate: 22_050, channels: 1 };
    for (format, opts) in [(Format::STEREO, stereo.clone()), (mono, Options { audio: Some(mono), ..OPEN })] {
        let (events, end, report) = heard(script.clone(), &opts);
        assert!(end.is_none(), "{end:?}");
        let report = report.strict();
        assert_eq!(
            events,
            [
                Audio::Asked(format),
                Audio::Data(vec![7, -7, 8, -8]),
                Audio::Begin,
                Audio::Data(vec![1, -2, i16::MAX, i16::MIN, 0, 0]),
                Audio::Data(vec![]),
                Audio::End,
                Audio::Data(vec![3, 4]),
            ]
        );
        let ours: Vec<&Message> = report.messages.iter().filter(|m| matches!(m, Message::Audio { .. } | Message::AudioFormat { .. })).collect();
        assert_eq!(ours, [&Message::AudioFormat { format: 3, channels: format.channels, rate: format.rate }, &Message::Audio { enable: true }]);
    }
}

#[test]
fn the_test_servers_clock_keeps_a_sounds_blocks_in_time() {
    use crate::testserver::Sound;
    use std::time::{Duration, Instant};
    // Three blocks 40 ms apart, by the clock: the last comes 80 ms after the first,
    // whatever the sending took (and never before: counted here from a moment before the
    // first was sent, so that a wait of this thread's own can't make it look sooner).
    let at = |ms| Step::At(Duration::from_millis(ms));
    let block = || Step::Sound(Sound::Data(vec![0; 4]));
    let script = vec![Step::Update(vec![Draw::Audio]), at(1000), block(), at(1040), block(), at(1080), block(), Step::Close];
    let ((start, times), _) = against(Server { script, ..Server::default() }, |stream| {
        let mut c = Connection::open(stream, &Options { audio: Some(crate::audio::Format::STEREO), ..OPEN }, &mut Nobody).unwrap();
        c.request_update(false).unwrap();
        let (mut start, mut times) = (None, Vec::new());
        loop {
            match c.read() {
                Ok(Event::Audio(crate::Audio::Data(_))) => times.push(Instant::now()),
                Ok(Event::Frame(frame)) if frame.frame_id.is_some() => {
                    // (The first picture is here: the script begins with the next request.)
                    start.get_or_insert_with(Instant::now);
                    drop(c.request_update(true));
                }
                Ok(Event::Closed) | Err(_) => return (start.unwrap(), times),
                Ok(_) => {}
            }
        }
    });
    assert_eq!(times.len(), 3);
    let whole = times[2] - start;
    assert!(whole >= Duration::from_millis(80) && whole < Duration::from_millis(1000), "{whole:?}");
}

#[test]
fn a_server_is_held_to_what_the_text_says_of_its_sound() {
    use crate::audio::{Format, MAX_DATA};
    use crate::testserver::Sound;
    let (stereo, none) = (Options { audio: Some(Format::STEREO), ..OPEN }, OPEN);
    // The server says it has sound, as QEMU does: a rectangle of the desktop's size. (By
    // the script's own step, so that it reads our answer to it: a server that hung up on
    // that would leave us a broken pipe in place of what is looked for.)
    let after = |message: &[u8]| vec![Step::Update(vec![Draw::Audio]), Step::Sent(message.to_vec())];
    let has_sound = vec![0, 0, 0, 1, 0, 0, 0, 0, 0, 64, 0, 48, 0xff, 0xff, 0xfe, 0xfd];
    let too_long = (MAX_DATA as u32 + 4).to_be_bytes();
    let cases: Vec<(Vec<Step>, &Options, &str)> = vec![
        // Sound from a server that never said it has any, or was never asked for it.
        (vec![Step::Sent(vec![255, 1, 0, 1])], &stereo, "a message of type 255, which is none of RFB's own"),
        (vec![Step::Sent(vec![255, 1, 0, 1])], &none, "a message of type 255, which is none of RFB's own"),
        (vec![Step::Sent(has_sound)], &none, "a rectangle in encoding -259, which we never asked for"),
        // And then only what the text has.
        (after(&[255, 0, 0, 1]), &stereo, "a QEMU message of kind 0, where 1 (audio) is the one a server sends"),
        (after(&[255, 1, 0, 3]), &stereo, "a QEMU audio message with operation 3"),
        (after(&[255, 1, 0, 2, 0, 0, 0, 6, 1, 2, 3, 4, 5, 6]), &stereo, "6 bytes of sound, which aren't whole samples of 4 bytes for all the channels"),
        (after(&[255, 1, 0, 2, 0, 0, 0, 1, 9]), &stereo, "1 bytes of sound, which aren't whole samples of 4 bytes"),
        (after(&[&[255, 1, 0, 2][..], &too_long].concat()), &stereo, "1048580 bytes of sound in one message, where 1048576 are the most rustytsc takes"),
        // The stream ends inside a message. (The server hangs up with everything of
        // ours read: once it was asked for the sound, and for the update whose four
        // bytes are the samples' next.)
        (
            vec![Step::Update(vec![Draw::Audio]), Step::Sound(Sound::Begin), Step::Sent(vec![255, 1, 0, 2, 0, 0, 0, 8, 1, 2]), Step::Update(vec![]), Step::Close],
            &stereo,
            "a message of QEMU's audio",
        ),
    ];
    for (script, opts, said) in cases {
        let (_, end, _) = heard(script, opts);
        let end = end.map(|e| e.to_string()).unwrap_or_else(|| panic!("nothing was wrong, where this was due: {said}"));
        assert!(end.contains(said), "{end}\n  not: {said}");
    }
    // Six bytes are whole samples of one channel.
    let mono = Options { audio: Some(Format { rate: 8000, channels: 1 }), ..OPEN };
    let script = [after(&[255, 1, 0, 2, 0, 0, 0, 6, 1, 0, 2, 0, 0xff, 0xff]), vec![Step::Update(vec![]), Step::Close]].concat();
    let (events, end, _) = heard(script, &mono);
    assert!(end.is_none(), "{end:?}");
    assert_eq!(events[1..], [crate::Audio::Data(vec![1, 2, -1])]);
}

#[test]
fn h264_rectangles_are_decoded_in_their_contexts_and_drawn() {
    use crate::decode::h264::tests::body;
    use crate::video::fake::FAKE;
    type Place = (u16, u16, u16, u16);
    let (a, b): (Place, Place) = ((4, 2, 20, 10), (30, 8, 17, 15));
    // The stand-in's pictures are one grey each: `shows` is that grey.
    let sent = |(x, y, width, height): Place, flags: u32, data: &[u8], shows: u8| Draw::Sent {
        x,
        y,
        width,
        height,
        encoding: 50,
        body: body(flags, data),
        shows: vec![[shows; 3]; usize::from(width) * usize::from(height)],
    };
    let script = vec![
        Step::Update(vec![sent(a, 0, b"K\x64\x80\x80", 100), sent(b, 0, b"K\x20\x80\x80", 32)]),
        // Each context goes on from its own picture; two frames in one rectangle.
        Step::Update(vec![sent(a, 0, b"D\x0a\0\0", 110), sent(b, 0, b"D\x01\0\0D\x01\0\0", 34)]),
        // The first one's context is reset, and what comes isn't a key frame: nothing
        // is drawn there. The other one's is.
        Step::Update(vec![sent(a, 1, b"D\x0a\0\0", 110), sent(b, 0, b"D\x01\0\0", 35)]),
        Step::Update(vec![sent(a, 0, b"K\x05\x80\x80", 5), sent(b, 2, b"", 35)]),
        Step::Update(vec![sent(b, 0, b"D\x01\0\0", 35)]),
    ];
    // As planes, or as pixels made here, with the brightness as a guide for the colours
    // or without: one grey all over is the same each way.
    for (planes, guided) in [(false, false), (false, true), (true, false)] {
        let ((canvas, said), report) = against(Server { width: 64, height: 32, script: script.clone(), ..Server::default() }, |stream| {
            let mut c = Connection::open(stream, &Options { video: Some(FAKE), planes, guided, ..OPEN }, &mut Nobody).unwrap();
            let mut canvas = Canvas::default();
            canvas.apply(&c.desktop()).unwrap();
            c.request_update(false).unwrap();
            frame(&mut c, &mut canvas);
            let mut said = Vec::new();
            // The pictures drawn in an update: each one's place and kind.
            let mut update = |c: &mut Connection<UnixStream>, canvas: &mut Canvas| loop {
                match c.read().unwrap() {
                    Event::Frame(f) => {
                        canvas.apply(&f).unwrap();
                        return f
                            .ops
                            .iter()
                            .map(|op| match op {
                                remote::GfxOp::UploadPlanes { rect, planes, .. } => (rect.x, rect.width, Some((planes.across, planes.colours))),
                                remote::GfxOp::Upload { rect, .. } => (rect.x, rect.width, None),
                                other => panic!("{other:?}"),
                            })
                            .collect::<Vec<_>>();
                    }
                    Event::Undecoded { why, given_up } => said.push((why, given_up)),
                    other => panic!("{other:?}"),
                }
            };
            let kind = planes.then_some((2, remote::Colours::Video { hd: false, full: true }));
            for drawn in [&[(4, 20), (30, 17)][..], &[(4, 20), (30, 17)], &[(30, 17)]] {
                c.request_update(true).unwrap();
                assert_eq!(update(&mut c, &mut canvas), drawn.iter().map(|(x, width)| (*x, *width, kind)).collect::<Vec<_>>());
            }
            // What couldn't be decoded makes the next request one for all of the
            // picture, which the server answers before it goes on.
            assert!(c.stale());
            c.request_update(true).unwrap();
            frame(&mut c, &mut canvas);
            c.request_update(true).unwrap();
            assert_eq!(update(&mut c, &mut canvas), [(4, 20, kind)]);
            // All contexts were reset: the other one's next frame has none before it.
            c.request_update(true).unwrap();
            assert_eq!(update(&mut c, &mut canvas), []);
            (canvas, said)
        });
        let report = report.strict();
        assert!(report.played);
        assert!(canvas.bgra == report.framebuffer, "planes {planes}, guided {guided}");
        // (Said of the first alone: the second came within the pause after it.)
        assert!(matches!(&said[..], [(_, false)]), "{said:?}");
        let whole = report.messages.iter().filter(|m| matches!(m, Message::UpdateRequest { incremental: false, .. })).count();
        assert_eq!(whole, 2, "the first picture, and the one after what wasn't decoded");
    }
}

/// Review 2026-12-26 #40.
#[test]
fn h264_that_never_comes_right_isnt_asked_for_any_more() {
    use crate::decode::h264::tests::body;
    use crate::video::fake::FAKE;
    // One update of one rectangle that can't be decoded, sent twice: the second is on its
    // way when the server hears that H.264 isn't wanted.
    let bad = [&[0, 0, 0, 1, 0, 0, 0, 0, 0, 8, 0, 8, 0, 0, 0, 50][..], &body(0, b"X\0\0\0")].concat();
    let script = vec![Step::Sent([&bad[..], &bad].concat()), Step::UntilEncodings(2)];
    let (said, report) = against(Server { script, ..Server::default() }, |stream| {
        let mut c = Connection::open(stream, &Options { video: Some(FAKE), encoding: Some(50), ..OPEN }, &mut Nobody).unwrap();
        c.video_tried();
        let mut canvas = Canvas::default();
        canvas.apply(&c.desktop()).unwrap();
        let (mut said, mut frames) = (Vec::new(), 0);
        while frames < 2 {
            match c.read().unwrap() {
                Event::Undecoded { given_up, .. } => said.push(given_up),
                Event::Frame(_) => frames += 1,
                other => panic!("{other:?}"),
            }
        }
        // All of the picture, in what is asked for now.
        assert!(c.stale() && c.video_due().is_none());
        c.request_update(true).unwrap();
        frame(&mut c, &mut canvas);
        said
    });
    let report = report.strict();
    assert_eq!(said, [true]);
    let lists: Vec<&[i32]> = report.messages.iter().filter_map(|m| if let Message::SetEncodings(e) = m { Some(&e[..]) } else { None }).collect();
    let [before, after] = lists[..] else { panic!("{lists:?}") };
    assert_eq!((&before[..3], &after[..2]), (&[1, 50, 7][..], &[1, 7][..]));
    assert!(after.iter().eq(before.iter().filter(|e| **e != 50)), "nothing else changed: {after:?}");
    assert!(report.messages.iter().any(|m| matches!(m, Message::UpdateRequest { incremental: false, .. })));
}

#[test]
fn a_jpeg_picture_is_asked_for_and_drawn() {
    use crate::decode::picture::tests::{gradient, JPEG_420, JPEG_444, SIZE};
    let (width, height) = (SIZE.0 as u16, SIZE.1 as u16);
    let shows: Vec<[u8; 3]> = (0..SIZE.0 * SIZE.1).map(|i| gradient(i % SIZE.0, i / SIZE.0)).collect();
    let body = |picture: &[u8]| [&[0x90][..], &crate::testserver::compact(picture.len()), picture].concat();
    // One in a Tight rectangle, one in a TightPNG one.
    let script = vec![
        Step::Update(vec![Draw::Sent { x: 3, y: 2, width, height, encoding: 7, body: body(JPEG_444), shows: shows.clone() }]),
        Step::Update(vec![Draw::Sent { x: 70, y: 20, width, height, encoding: -260, body: body(JPEG_420), shows }]),
    ];
    // As pixels, and as planes for a GPU (the canvas makes pixels of them as one does).
    for planes in [false, true] {
    let (canvas, report) = against(Server { width: 128, height: 64, script: script.clone(), ..Server::default() }, |stream| {
        let mut c = Connection::open(stream, &Options { jpeg: Some(7), planes, ..OPEN }, &mut Nobody).unwrap();
        let mut canvas = Canvas::default();
        canvas.apply(&c.desktop()).unwrap();
        c.request_update(false).unwrap();
        frame(&mut c, &mut canvas);
        for (across, down) in [(1, 1), (2, 2)] {
            c.request_update(true).unwrap();
            let Event::Frame(f) = c.read().unwrap() else { panic!("a frame") };
            let kinds: Vec<_> = f.ops.iter().map(|op| match op {
                remote::GfxOp::UploadPlanes { planes, .. } => Some((planes.across, planes.down)),
                remote::GfxOp::Upload { .. } => None,
                other => panic!("{other:?}"),
            }).collect();
            assert_eq!(kinds, [planes.then_some((across, down))]);
            canvas.apply(&f).unwrap();
        }
        canvas
    });
    let report = report.strict();
    assert!(report.played);
    // The quality is the last thing asked for: level 7 of 0 to 9.
    assert_eq!(report.encodings().and_then(|e| e.last()), Some(&-25));
    // JPEG loses a little: near the server's picture where the pictures are, and the
    // server's own everywhere else.
    assert_eq!(canvas.bgra.len(), report.framebuffer.len());
    for (i, (ours, theirs)) in canvas.bgra.iter().zip(&report.framebuffer).enumerate() {
        let (x, y) = (i / 4 % 128, i / 4 / 128);
        let pictured = (3..3 + SIZE.0).contains(&x) && (2..2 + SIZE.1).contains(&y) || (70..70 + SIZE.0).contains(&x) && (20..20 + SIZE.1).contains(&y);
        assert!(ours.abs_diff(*theirs) <= if pictured { 16 } else { 0 }, "{x},{y}: {ours}, the server's {theirs}");
    }
    }
}

#[test]
fn the_levels_are_asked_for_again_with_everything_else_as_it_was() {
    use crate::decode::picture::tests::{gradient, JPEG_444, SIZE};
    use crate::follow::Levels;
    let (width, height) = (SIZE.0 as u16, SIZE.1 as u16);
    let shows: Vec<[u8; 3]> = (0..SIZE.0 * SIZE.1).map(|i| gradient(i % SIZE.0, i / SIZE.0)).collect();
    let body = [&[0x90][..], &crate::testserver::compact(JPEG_444.len()), JPEG_444].concat();
    // A JPEG picture once it is asked for; then the client is back at exact.
    let script = vec![Step::UntilEncodings(2), Step::Update(vec![Draw::Sent { x: 3, y: 2, width, height, encoding: 7, body, shows }]), Step::UntilEncodings(3)];
    let (canvas, report) = against(Server { width: 128, height: 64, script, ..Server::default() }, |stream| {
        let (mut c, mut canvas) = opened(stream);
        c.request_update(false).unwrap();
        frame(&mut c, &mut canvas);
        assert_eq!((c.asked_levels(), c.last_area()), (Levels::default(), 128 * 64));
        c.levels(Levels { jpeg: Some(6), compress: Some(4), hextile: false }).unwrap();
        assert_eq!(c.asked_levels(), Levels { jpeg: Some(6), compress: Some(4), hextile: false });
        c.request_update(true).unwrap();
        frame(&mut c, &mut canvas);
        assert_eq!(c.last_area(), (SIZE.0 * SIZE.1) as u64);
        // Exact again, and all of the picture with it, whatever the request says.
        c.levels(Levels::default()).unwrap();
        c.all_again();
        c.request_update(true).unwrap();
        frame(&mut c, &mut canvas);
        canvas
    });
    let report = report.strict();
    assert!(report.played);
    let lists: Vec<&Vec<i32>> = report.messages.iter().filter_map(|m| if let Message::SetEncodings(list) = m { Some(list) } else { None }).collect();
    // The quality and the compression level, last; then neither.
    assert_eq!(lists.len(), 3);
    assert_eq!(lists[1], &[&lists[0][..], &[-26, -252]].concat());
    assert_eq!(lists[2], lists[0]);
    assert_eq!(requests(&report), [(false, 128, 64), (true, 128, 64), (false, 128, 64)]);
    // What came as JPEG is replaced: the server's picture to the bit.
    assert!(canvas.bgra == report.framebuffer, "the picture differs from the server's");
}

#[test]
fn a_rectangle_of_one_colour_is_a_fill_for_the_gpu() {
    let draw = Draw::Encoded { x: 8, y: 8, width: 40, height: 30, picture: Picture::Flat(3), encoding: 2 };
    let (ops, report) = against(Server { script: vec![Step::Update(vec![draw])], ..Server::default() }, |stream| {
        let mut c = Connection::open(stream, &OPEN, &mut Nobody).unwrap();
        c.request_update(true).unwrap();
        let Event::Frame(f) = c.read().unwrap() else { panic!("a frame was due") };
        f.ops
    });
    report.strict();
    let [remote::GfxOp::Fill { id: 0, rects, bgra }] = &ops[..] else { panic!("{ops:?}") };
    assert_eq!((&rects[..], bgra[3]), (&[remote::Rect { x: 8, y: 8, width: 40, height: 30 }][..], 255));
}

#[test]
fn every_version_shakes_hands() {
    for (theirs, ours, version) in [
        (b"RFB 003.003\n", b"RFB 003.003\n", Version::V3_3),
        (b"RFB 003.005\n", b"RFB 003.003\n", Version::V3_3),
        (b"RFB 003.007\n", b"RFB 003.007\n", Version::V3_7),
        (b"RFB 003.008\n", b"RFB 003.008\n", Version::V3_8),
        (b"RFB 003.889\n", b"RFB 003.008\n", Version::V3_8),
        (b"RFB 004.001\n", b"RFB 003.008\n", Version::V3_8),
    ] {
        for shared in [true, false] {
            let (canvas, report) = against(Server { version: *theirs, ..Server::default() }, |stream| {
                let mut c = Connection::open(stream, &Options { shared, ..OPEN }, &mut Nobody).unwrap();
                assert_eq!(c.version(), version);
                let mut canvas = Canvas::default();
                canvas.apply(&c.desktop()).unwrap();
                c.request_update(false).unwrap();
                assert_eq!(frame(&mut c, &mut canvas), Some(1));
                canvas
            });
            let report = report.strict();
            assert_eq!(report.version, Some(*ours), "{}", String::from_utf8_lossy(theirs));
            assert_eq!(report.shared, Some(shared));
            assert!(canvas.bgra == report.framebuffer, "{}", String::from_utf8_lossy(theirs));
        }
    }
}

#[test]
fn a_refusal_comes_with_the_servers_reason() {
    for (version, refuse) in [
        (b"RFB 003.003\n", Refuse::AtTypes("Too many connections".into())),
        (b"RFB 003.007\n", Refuse::AtTypes("Too many connections".into())),
        (b"RFB 003.008\n", Refuse::AtTypes("Too many connections".into())),
        (b"RFB 003.008\n", Refuse::AtResult("Too many connections".into())),
    ] {
        let server = Server { version: *version, refuse: Some(refuse.clone()), ..Server::default() };
        let (result, report) = against(server, |stream| Connection::open(stream, &OPEN, &mut Nobody).map(|_| ()));
        report.strict();
        match result {
            Err(Error::Refused(reason)) => assert_eq!(reason, "Too many connections", "{refuse:?}"),
            other => panic!("{refuse:?}: {other:?}"),
        }
    }
    // No reason at all is said as that.
    let server = Server { refuse: Some(Refuse::AtTypes(String::new())), ..Server::default() };
    let (result, _) = against(server, |stream| Connection::open(stream, &OPEN, &mut Nobody).map(|_| ()));
    assert_eq!(result.unwrap_err().to_string(), "the server refused the connection: it gave no reason");
}

#[test]
fn no_sign_in_is_used_only_when_the_settings_allow_it() {
    let closed = Options::default();
    for (version, security, opts) in [
        (b"RFB 003.008\n", vec![1], closed.clone()),
        (b"RFB 003.007\n", vec![1], closed.clone()),
        (b"RFB 003.003\n", vec![1], closed),
        // Types we don't do yet, and one nobody documents.
        (b"RFB 003.008\n", vec![16, 20, 129], OPEN),
        (b"RFB 003.003\n", vec![16], OPEN),
        (b"RFB 003.008\n", vec![129], OPEN),
    ] {
        let server = Server { version: *version, security: security.clone(), ..Server::default() };
        let (result, report) = against(server, |stream| Connection::open(stream, &opts, &mut Nobody).map(|_| ()));
        // The client chose nothing and sent nothing more: it hung up.
        let report = report.strict();
        assert_eq!(report.shared, None, "{security:?}");
        match result {
            Err(Error::NoSecurity { offered, .. }) => {
                let listed = if version == b"RFB 003.003\n" { &security[..1] } else { &security[..] };
                assert_eq!(offered, listed.iter().map(|&t| u32::from(t)).collect::<Vec<_>>());
            }
            other => panic!("{security:?}: {other:?}"),
        }
    }
}

#[test]
fn settings_that_ask_for_encryption_end_a_connection_that_has_none_before_anything_is_sent() {
    use crate::Require;
    // Only types that leave the session as it is: nothing is chosen, nobody is asked.
    for (security, vencrypt, require) in [
        (vec![2u8, 1], vec![], Require::Encrypted),
        (vec![2, 6, 30], vec![], Require::Checked),
        // VeNCrypt is taken for what it may hold, and left when it holds nothing that will do.
        (vec![19, 2], vec![2u32, 1], Require::Encrypted),
        (vec![19, 2], vec![258, 259, 2], Require::Checked),
    ] {
        let server = Server { security: security.clone(), vencrypt: vencrypt.clone(), password: Some(b"secret".to_vec()), ..Server::default() };
        let (result, report) = against(server, |stream| Connection::open(stream, &Options { require, ..OPEN }, &mut Nobody).map(|_| ()));
        assert_eq!(report.strict().shared, None, "{security:?} {vencrypt:?}");
        let Err(Error::NoSecurity { why, .. }) = result else { panic!("{security:?} {vencrypt:?}: {result:?}") };
        assert!(why.contains("as this connection's settings ask"), "{why}");
    }
}

#[test]
fn the_encoding_asked_for_first_and_the_compression_level_are_in_set_encodings() {
    use crate::encoding::{COMPRESS_LEVEL_0, COPY_RECT, HEXTILE, RAW, RRE, TIGHT, TIGHT_PNG, ZRLE};
    let asked = |opts: Options| {
        let (_, report) = against(Server::default(), |stream| Connection::open(stream, &opts, &mut Nobody).map(|_| ()).unwrap());
        report.strict().encodings().unwrap().to_vec()
    };
    // Our own order, and no level: the server's.
    let plain = asked(OPEN);
    assert_eq!(plain[..7], [COPY_RECT, TIGHT, TIGHT_PNG, ZRLE, HEXTILE, RRE, RAW]);
    assert!(!plain.iter().any(|e| (COMPRESS_LEVEL_0..COMPRESS_LEVEL_0 + 10).contains(e)));
    // One before the others, CopyRect where it was; a level, held to 0..=9.
    let chosen = asked(Options { encoding: Some(ZRLE), compress: Some(6), ..OPEN });
    assert_eq!(chosen[..7], [COPY_RECT, ZRLE, TIGHT, TIGHT_PNG, HEXTILE, RRE, RAW]);
    assert_eq!(chosen.iter().filter(|e| (COMPRESS_LEVEL_0..COMPRESS_LEVEL_0 + 10).contains(*e)).collect::<Vec<_>>(), [&(COMPRESS_LEVEL_0 + 6)]);
    assert!(asked(Options { compress: Some(200), ..OPEN }).contains(&(COMPRESS_LEVEL_0 + 9)));
    // What isn't an encoding of ours changes nothing.
    assert_eq!(asked(Options { encoding: Some(99), ..OPEN }), plain);
    assert_eq!(asked(Options { encoding: Some(COPY_RECT), ..OPEN }), plain);
}

#[test]
fn vnc_authentication_signs_in_with_the_right_password() {
    for version in [b"RFB 003.003\n", b"RFB 003.007\n", b"RFB 003.008\n"] {
        // Offered beside None, it is the one taken: the stronger of the two.
        let server = || Server { version: *version, security: vec![2, 1], password: Some(b"sesame12".to_vec()), ..Server::default() };

        // The right password; one longer than DES's eight bytes counts to the eighth.
        for typed in ["sesame12", "sesame12345"] {
            let mut user = User { password: Some(typed), ..User::default() };
            let (canvas, report) = against(server(), |stream| {
                let mut c = Connection::open(stream, &OPEN, &mut user).unwrap();
                assert_eq!(c.security(), 2);
                let mut canvas = Canvas::default();
                canvas.apply(&c.desktop()).unwrap();
                c.request_update(false).unwrap();
                frame(&mut c, &mut canvas);
                canvas
            });
            let report = report.strict();
            assert_eq!((report.chosen, report.signed_in), (Some(2), Some(true)));
            assert_eq!(user.asked, [(2, false)]);
            assert!(canvas.bgra == report.framebuffer);
        }

        // A wrong one: the server's reason, which 3.8 alone carries.
        let mut user = User { password: Some("sesame13"), ..User::default() };
        let (result, report) = against(server(), |stream| Connection::open(stream, &OPEN, &mut user).map(|_| ()));
        assert_eq!(report.strict().signed_in, Some(false));
        let said = if version == b"RFB 003.008\n" { "Authentication failed" } else { "it gave no reason" };
        match result {
            Err(Error::SignIn(reason)) => assert_eq!(reason, said),
            other => panic!("{other:?}"),
        }

        // No password given: nothing is sent, and the connection is ours to end.
        let mut user = User::default();
        let (result, report) = against(server(), |stream| Connection::open(stream, &OPEN, &mut user).map(|_| ()));
        assert_eq!(report.strict().signed_in, None);
        assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    }
}

/// A server with VeNCrypt's three X509 types, a certificate for "rfb.test" and the
/// authority that signed it.
fn with_tls(types: &[u32]) -> (Server, Identity) {
    let (identity, authority) = Identity::with_authority("rfb.test");
    let server = Server {
        security: vec![19, 2, 1],
        vencrypt: types.to_vec(),
        identity: Some(identity),
        password: Some(b"sesame12".to_vec()),
        user: Some((b"ada".to_vec(), b"a longer password".to_vec())),
        ..Server::default()
    };
    (server, authority)
}

/// A frame through the connection, compared with the server's picture.
fn one_frame(server: Server, opts: &Options, user: &mut User) -> (crate::Result<(u8, Option<u32>, bool)>, Report) {
    let (result, report) = against(server, |stream| {
        let mut c = Connection::open(stream, opts, user)?;
        let mut canvas = Canvas::default();
        canvas.apply(&c.desktop()).unwrap();
        c.request_update(false)?;
        frame(&mut c, &mut canvas);
        Ok((c.security(), c.security_subtype(), c.encrypted(), canvas))
    });
    let result = result.map(|(security, subtype, encrypted, canvas): (_, _, _, Canvas)| {
        assert!(canvas.bgra == report.framebuffer, "the picture differs from the server's");
        (security, subtype, encrypted)
    });
    (result, report)
}

#[test]
fn a_session_that_wont_be_encrypted_is_said_before_the_password_is_asked() {
    let locked = |security: &[u8], vencrypt: &[u32]| Server {
        security: security.to_vec(),
        vencrypt: vencrypt.to_vec(),
        password: Some(b"sesame12".to_vec()),
        ..Server::default()
    };
    let user = || User { password: Some("sesame12"), ..User::default() };
    // None, VNC authentication, and VeNCrypt with VNC authentication outside TLS (as
    // TigerVNC offers it where it has no certificate).
    for (security, vencrypt, said, asked) in [(&[1][..], &[][..], 1, vec![]), (&[2, 1], &[], 2, vec![(2, false)]), (&[19, 2], &[2, 1], 19, vec![(19, false)])] {
        let mut u = user();
        let (result, _) = one_frame(locked(security, vencrypt), &OPEN, &mut u);
        assert!(!result.unwrap().2, "not encrypted");
        assert_eq!((u.plain, u.asked), (vec![said], asked), "{security:?} {vencrypt:?}");
        // Refused: the user's own end, and no password was asked for or sent.
        let mut u = User { wary: true, ..user() };
        let (result, report) = one_frame(locked(security, vencrypt), &OPEN, &mut u);
        assert!(matches!(result, Err(Error::Cancelled)), "{security:?}");
        assert!(u.asked.is_empty() && report.signed_in.is_none(), "{security:?}: {:?}", report.signed_in);
    }
    // Inside TLS, and with RA2, nothing is said.
    let (server, authority) = with_tls(&[X509_VNC]);
    let opts = Options { host: "rfb.test".into(), roots: vec![authority.certificate], ..Options::default() };
    let mut u = user();
    assert!(one_frame(server, &opts, &mut u).0.unwrap().2);
    assert!(u.plain.is_empty());
    let mut u = User { trusting: true, ..user() };
    let server = Server { security: vec![5], rsa: Some(rsa()), password: Some(b"sesame12".to_vec()), ..Server::default() };
    assert!(one_frame(server, &OPEN, &mut u).0.unwrap().2);
    assert!(u.plain.is_empty());
    // RA2ne encrypts the sign-in alone.
    let mut u = User { trusting: true, ..user() };
    let server = Server { security: vec![6], rsa: Some(rsa()), password: Some(b"sesame12".to_vec()), ..Server::default() };
    assert!(!one_frame(server, &OPEN, &mut u).0.unwrap().2);
    assert_eq!(u.plain, [6]);
}

#[test]
fn vencrypt_runs_the_session_inside_tls() {
    let user = || User { name: Some("ada"), password: Some("a longer password"), ..User::default() };
    // Each X509 type, with a certificate our roots vouch for: nobody is asked about it.
    for (types, chosen, asked) in [
        (&[2, X509_NONE, X509_VNC, X509_PLAIN][..], X509_PLAIN, vec![(19, true)]),
        (&[X509_NONE, 258, X509_VNC], X509_VNC, vec![(19, false)]),
        (&[1, 257, X509_NONE], X509_NONE, vec![]),
    ] {
        let (server, authority) = with_tls(types);
        let opts = Options { host: "rfb.test".into(), roots: vec![authority.certificate], ..Options::default() };
        let mut user = if chosen == X509_VNC { User { password: Some("sesame12"), ..User::default() } } else { user() };
        let (result, report) = one_frame(server, &opts, &mut user);
        assert_eq!(result.unwrap(), (19, Some(chosen), true));
        let report = report.strict();
        assert_eq!((report.chosen, report.subtype, report.signed_in), (Some(19), Some(chosen), Some(true)));
        assert_eq!(user.asked, asked);
        assert!(user.shown.is_empty(), "{:?}", user.shown);
    }

    // A wrong password inside TLS is the server's "no", like outside.
    let (server, authority) = with_tls(&[X509_PLAIN]);
    let opts = Options { host: "rfb.test".into(), roots: vec![authority.certificate], ..Options::default() };
    let mut wrong = User { name: Some("ada"), password: Some("not it"), ..User::default() };
    let (result, report) = one_frame(server, &opts, &mut wrong);
    assert_eq!(report.strict().signed_in, Some(false));
    assert_eq!(result.unwrap_err().to_string(), "the server didn't accept the sign-in: Authentication failed");
}

#[test]
fn a_certificate_that_doesnt_verify_is_the_users_to_judge() {
    // Self-signed; signed by an authority we don't know; and good, but for another name.
    let (signed, authority) = Identity::with_authority("rfb.test");
    let lone = Identity::self_signed("rfb.test");
    for (identity, host, roots, problem, mismatch) in [
        // The problem is in OpenSSL's words ("self-signed certificate", "unable to get
        // local issuer certificate", "hostname mismatch"), which differ a little from one
        // version of it to the next: a word of each.
        (lone, "rfb.test", vec![], "self", false),
        (signed.clone(), "rfb.test", vec![], "issuer", false),
        (signed.clone(), "other.test", vec![authority.certificate.clone()], "mismatch", true),
    ] {
        let server = || Server {
            security: vec![19],
            vencrypt: vec![X509_PLAIN],
            identity: Some(identity.clone()),
            user: Some((b"ada".to_vec(), b"a longer password".to_vec())),
            ..Server::default()
        };
        let opts = Options { host: host.into(), roots, ..Options::default() };

        // Accepted: the session goes on, encrypted.
        let mut user = User { name: Some("ada"), password: Some("a longer password"), trusting: true, ..User::default() };
        let (result, report) = one_frame(server(), &opts, &mut user);
        assert_eq!(result.unwrap(), (19, Some(X509_PLAIN), true), "{problem}");
        report.strict();
        let [shown] = &user.shown[..] else { panic!("{problem}: asked {} times", user.shown.len()) };
        assert_eq!((shown.host.as_str(), shown.common_name.as_str(), shown.subject.as_str()), (host, "rfb.test", "CN=rfb.test"));
        assert!(shown.problem.to_lowercase().contains(problem), "{}", shown.problem);
        assert_eq!(shown.mismatch, mismatch, "{problem}");
        assert_eq!(shown.der, identity.certificate);
        let digest = openssl::sha::sha256(&identity.certificate).iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":");
        assert_eq!(shown.fingerprint, digest);

        // Refused: no name and no password were asked for, let alone sent.
        let mut user = User { name: Some("ada"), password: Some("a longer password"), ..User::default() };
        let (result, report) = one_frame(server(), &opts, &mut user);
        assert!(matches!(result, Err(Error::Untrusted)), "{problem}: {result:?}");
        assert_eq!((user.shown.len(), user.asked.len()), (1, 0));
        assert_eq!(report.strict().signed_in, None);
    }
}

#[test]
fn vencrypt_without_a_certificate_runs_the_session_inside_tls_all_the_same() {
    let server = |types: &[u32]| Server {
        security: vec![19, 2],
        vencrypt: types.to_vec(),
        password: Some(b"sesame12".to_vec()),
        user: Some((b"ada".to_vec(), b"a longer password".to_vec())),
        ..Server::default()
    };
    let user = || User { name: Some("ada"), password: Some("a longer password"), ..User::default() };
    // As TigerVNC offers it by itself (TLSVnc beside VNC authentication); a name and a
    // password; and nothing at all, where the settings allow that.
    for (types, opts, chosen, asked) in [
        (&[258, 2][..], Options::default(), 258, vec![(19, false)]),
        (&[259, 2], Options::default(), 259, vec![(19, true)]),
        (&[257, 2, 1], OPEN, 257, vec![]),
    ] {
        let mut u = if chosen == 258 { User { password: Some("sesame12"), ..User::default() } } else { user() };
        let (result, report) = one_frame(server(types), &opts, &mut u);
        assert_eq!(result.unwrap(), (19, Some(chosen), true), "{types:?}");
        let report = report.strict();
        assert_eq!((report.subtype, report.signed_in), (Some(chosen), Some(true)));
        // Said once, before the password was asked for: encrypted, and nobody checked.
        assert_eq!((&u.unchecked[..], &u.plain[..], &u.asked[..]), (&[19][..], &[][..], &asked[..]), "{types:?}");
        assert!(u.shown.is_empty());

        // Not wanted: the user's own end, before the type is taken or a password asked for.
        let mut u = User { wary: true, ..user() };
        let (result, report) = one_frame(server(types), &opts, &mut u);
        assert!(matches!(result, Err(Error::Cancelled)), "{types:?}: {result:?}");
        assert!(u.asked.is_empty() && report.strict().subtype.is_none());
    }
    // No sign-in at all isn't taken unless the settings allow it: the next type is.
    let mut u = User { password: Some("sesame12"), ..User::default() };
    let (result, _) = one_frame(server(&[257, 2]), &Options::default(), &mut u);
    assert_eq!(result.unwrap(), (19, Some(2), false));
    assert_eq!((&u.unchecked[..], &u.plain[..]), (&[][..], &[19][..]));
    // A wrong password inside it is the server's "no".
    let mut wrong = User { password: Some("not it"), ..User::default() };
    let (result, report) = one_frame(server(&[258]), &Options::default(), &mut wrong);
    assert!(matches!(result, Err(Error::SignIn(_))), "{result:?}");
    assert_eq!(report.strict().signed_in, Some(false));
}

#[test]
fn tls_without_a_certificate_that_goes_wrong_ends_before_any_password() {
    let server = |fault| Server { security: vec![19], vencrypt: vec![258], password: Some(b"sesame12".to_vec()), fault: Some(fault), ..Server::default() };
    // A key exchange weaker than we take, a server that can't start TLS, and one that
    // says it starts and sends something else.
    // (OpenSSL 4's server won't send the first to a client that names better groups, as ours
    // does: it ends TLS itself.)
    let small = if openssl::version::number() >= 0x4000_0000 { "handshake failure" } else { "1024 bits" };
    for (fault, why) in [(Fault::TlsSmallKey, small), (Fault::TlsRefused, "couldn't start it"), (Fault::TlsGarbage, "")] {
        let mut u = User { password: Some("sesame12"), ..User::default() };
        let (result, report) = one_frame(server(fault), &Options::default(), &mut u);
        match result {
            Err(Error::Tls(said)) => assert!(said.contains(why), "{fault:?}: {said}"),
            other => panic!("{fault:?}: {other:?}"),
        }
        assert!(u.asked.is_empty() && report.signed_in.is_none(), "{fault:?}");
    }
    // A server that has a certificate after all isn't one of these: the exchange we
    // offer has none in it, and nothing else is offered.
    let (mut with_certificate, _) = with_tls(&[258]);
    with_certificate.security = vec![19];
    with_certificate.fault = Some(Fault::TlsCertificate);
    let (result, report) = one_frame(with_certificate, &Options::default(), &mut User { password: Some("sesame12"), ..User::default() });
    assert!(matches!(result, Err(Error::Tls(_))), "{result:?}");
    assert!(report.signed_in.is_none());

    // Nothing we take: nothing is chosen, and the reason names each type.
    let server = Server { security: vec![19], vencrypt: vec![263, 256], ..Server::default() };
    let (result, report) = one_frame(server, &OPEN, &mut User::default());
    assert_eq!(report.strict().subtype, None);
    assert_eq!(
        result.unwrap_err().to_string(),
        "no way to sign in that both sides accept: the server offers, in VeNCrypt, TLSSASL (263), which rustytsc doesn't \
         do; Plain (256), which would send the password as it is"
    );
}

#[test]
fn the_rsa_aes_types_sign_in_under_a_key_the_user_accepted() {
    let key = rsa();
    let colons = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":");
    let opts = Options { host: "rfb.test".into(), ..Options::default() };
    let server = |security: u8, named: bool| Server {
        security: vec![security, 30, 2],
        rsa: Some(key.clone()),
        ra2_named: named,
        password: Some(b"a password of some length".to_vec()),
        user: Some((b"ada".to_vec(), b"a longer password".to_vec())),
        ..Server::default()
    };
    // Type 5 encrypts the session, type 6 the sign-in alone; each with a name or without.
    for (security, named) in [(5, true), (5, false), (6, true), (6, false)] {
        let password = if named { "a longer password" } else { "a password of some length" };
        let mut user = User { name: Some("ada"), password: Some(password), trusting: true, ..User::default() };
        let (result, report) = one_frame(server(security, named), &opts, &mut user);
        assert_eq!(result.unwrap(), (security, None, security == 5), "{security} {named}");
        assert_eq!(report.strict().signed_in, Some(true));
        assert_eq!(user.asked, [(security, named)]);
        // The key shown is the server's, by both fingerprints.
        let [shown] = &user.keys[..] else { panic!("asked about the key {} times", user.keys.len()) };
        assert_eq!((shown.host.as_str(), shown.bits), ("rfb.test", 1024));
        assert_eq!(shown.sha256, colons(&openssl::sha::sha256(&key.message())));
        assert_eq!(shown.sha1, colons(&openssl::sha::sha1(&key.message())));

        // A wrong password: the server's "no", which type 5 sends encrypted.
        let mut user = User { name: Some("ada"), password: Some("not it"), trusting: true, ..User::default() };
        let (result, report) = one_frame(server(security, named), &opts, &mut user);
        assert_eq!(report.strict().signed_in, Some(false));
        assert_eq!(result.unwrap_err().to_string(), "the server didn't accept the sign-in: Authentication failed");
    }

    // A key the user doesn't accept: our key isn't sent, and no password is asked for.
    let mut user = User { password: Some("a password of some length"), ..User::default() };
    let (result, report) = one_frame(server(5, false), &opts, &mut user);
    assert!(matches!(result, Err(Error::KeyUntrusted)), "{result:?}");
    assert_eq!((user.keys.len(), user.asked.len(), report.strict().signed_in), (1, 0, None));

    // A password the message has no room for isn't cut short: it isn't sent.
    let long: &'static str = Box::leak("x".repeat(256).into_boxed_str());
    let mut user = User { password: Some(long), trusting: true, ..User::default() };
    let (result, report) = one_frame(server(5, false), &opts, &mut user);
    assert_eq!(result.unwrap_err().to_string(), "the name or the password is too long: this server's sign-in carries 255 bytes of each");
    assert_eq!(report.strict().signed_in, None);

    // Nobody answers: cancelled.
    let mut user = User { trusting: true, ..User::default() };
    let (result, report) = one_frame(server(6, true), &opts, &mut user);
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    report.strict();
}

#[test]
fn diffie_hellman_authentication_signs_in_with_a_name_and_a_password() {
    let server = || Server {
        security: vec![2, 30],
        diffie_hellman: true,
        password: Some(b"sesame12".to_vec()),
        user: Some((b"ada".to_vec(), b"a longer password".to_vec())),
        ..Server::default()
    };
    // Taken before VNC authentication; the session after it isn't encrypted.
    let mut user = User { name: Some("ada"), password: Some("a longer password"), ..User::default() };
    let (result, report) = one_frame(server(), &Options::default(), &mut user);
    assert_eq!(result.unwrap(), (30, None, false));
    assert_eq!(report.strict().signed_in, Some(true));
    assert_eq!(user.asked, [(30, true)]);

    let mut user = User { name: Some("ada"), password: Some("a longer passwor"), ..User::default() };
    let (result, report) = one_frame(server(), &Options::default(), &mut user);
    assert_eq!(report.strict().signed_in, Some(false));
    assert!(matches!(result, Err(Error::SignIn(_))), "{result:?}");

    // 63 bytes fit a field, 64 don't.
    let fits: &'static str = Box::leak("n".repeat(63).into_boxed_str());
    let mut user = User { name: Some(fits), password: Some("a longer password"), ..User::default() };
    let (result, report) = one_frame(server(), &Options::default(), &mut user);
    assert_eq!(report.strict().signed_in, Some(false));
    assert!(matches!(result, Err(Error::SignIn(_))), "{result:?}");
    let long: &'static str = Box::leak("n".repeat(64).into_boxed_str());
    let mut user = User { name: Some(long), password: Some("a longer password"), ..User::default() };
    let (result, report) = one_frame(server(), &Options::default(), &mut user);
    assert_eq!(result.unwrap_err().to_string(), "the name or the password is too long: this server's sign-in carries 63 bytes of each");
    assert_eq!(report.strict().signed_in, None);

    let (result, report) = one_frame(server(), &Options::default(), &mut User::default());
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    report.strict();
}

#[test]
fn what_isnt_tls_where_tls_starts_is_refused() {
    let server = Server {
        security: vec![19],
        vencrypt: vec![X509_NONE],
        identity: Some(Identity::self_signed("rfb.test")),
        fault: Some(Fault::TlsGarbage),
        ..Server::default()
    };
    let (result, _) = one_frame(server, &OPEN, &mut User::default());
    assert!(matches!(result, Err(Error::Tls(_))), "{result:?}");
}

/// What the client makes of a misbehaving server: the error of a whole session.
fn session(server: Server) -> Error {
    let (result, _) = against(server, |stream| {
        let mut c = Connection::open(stream, &OPEN, &mut User { name: Some("ada"), password: Some("secret"), trusting: true, ..User::default() })?;
        c.request_update(false)?;
        loop {
            if let Event::Closed = c.read()? {
                panic!("the fault passed for a clean end");
            }
        }
    });
    let result: crate::Result<()> = result;
    result.unwrap_err()
}

#[test]
fn a_misbehaving_server_is_refused_cleanly() {
    use Fault::*;
    // Each fault, and the words the user gets for it.
    let faults = [
        (NotRfb, "the server didn't follow the RFB protocol: it isn't an RFB server (it began with \"SSH-2.0-Open\")"),
        (OldVersion, "the server didn't follow the RFB protocol: its RFB version, 3.2, is older than 3.3"),
        (TruncatedVersion, "the server closed the connection (its protocol version)"),
        (TruncatedReason, "the server closed the connection (the reason it refused)"),
        (HugeReason, "the server didn't follow the RFB protocol: 4294967295 bytes for the reason it refused"),
        (BadResult, "the server didn't follow the RFB protocol: a SecurityResult of 7"),
        (TruncatedChallenge, "the server closed the connection (its challenge)"),
        (VeNCryptOld, "the server didn't follow the RFB protocol: VeNCrypt 0.1, older than the 0.2 we do"),
        (VeNCryptRefused, "the server didn't follow the RFB protocol: it offered VeNCrypt 0.2 or later and then refused 0.2"),
        (VeNCryptNoTypes, "the server didn't follow the RFB protocol: a VeNCrypt list with no types in it"),
        (TlsRefused, "the encrypted connection couldn't be set up (the server couldn't start it)"),
        (Ra2SmallKey, "the server didn't follow the RFB protocol: an RSA key of 512 bits (1024 to 8192 are taken)"),
        (Ra2WrongKey, "the server didn't follow the RFB protocol: an encrypted message that doesn't pass its check"),
        (Ra2BadProof, "the server didn't follow the RFB protocol: a proof of its key that isn't one"),
        (
            Ra2BadKind,
            "the server didn't follow the RFB protocol: a sign-in of kind 3, where 1 is a name and a password and 2 a password",
        ),
        (DhSmallPrime, "the server didn't follow the RFB protocol: a Diffie-Hellman prime of 256 bits (1024 to 8192 are taken)"),
        (DhTrap, "the server didn't follow the RFB protocol: Diffie-Hellman numbers that give the secret away"),
        (HugeName, "the server didn't follow the RFB protocol: 2147483647 bytes for the desktop's name"),
        (BadPixelFormat, "the server didn't follow the RFB protocol: its pixel format has 24 bits per pixel (8, 16 or 32 are allowed)"),
        (HugeDesktop, "the server's desktop is 65535×65535 pixels, more than rustytsc draws (16384 a side, 67108864 in all)"),
        (EmptyDesktop, "the server didn't follow the RFB protocol: a desktop of 0×48 pixels"),
        (RectOutside, "the server didn't follow the RFB protocol: a rectangle 5×1 at 60,0, outside its 64×48 desktop"),
        (UnaskedEncoding, "the server didn't follow the RFB protocol: a rectangle in encoding 15, which we never asked for"),
        (
            UnknownMessage,
            "the server didn't follow the RFB protocol: a message of type 250, which is none of RFB's own and of no extension it confirmed",
        ),
        (TruncatedRaw, "the server closed the connection (a rectangle's pixels)"),
        (CopyFromOutside, "the server didn't follow the RFB protocol: a copy of 8×8 from 57,0, outside its 64×48 desktop"),
        (TruncatedUpdate, "the server closed the connection (a rectangle)"),
        (HugeCutText, "the server closed the connection (the clipboard's text)"),
        (TruncatedColourMap, "the server closed the connection (a colour map)"),
        (TightBadKind, "the server didn't follow the RFB protocol: a Tight rectangle of kind 11, which there isn't"),
        (TightUnaskedJpeg, "the server didn't follow the RFB protocol: a Tight rectangle as JPEG, which we never asked for"),
        (TightPaletteIndex, "the server didn't follow the RFB protocol: a Tight rectangle with colour 9 of a palette of 3"),
        (TightPngBasic, "the server didn't follow the RFB protocol: a TightPNG rectangle through Tight's filters and zlib, which TightPNG hasn't"),
        (TightPngGarbage, "the server didn't follow the RFB protocol: a PNG picture that can't be read (Invalid PNG signature.)"),
        (ZrleHuge, "the server didn't follow the RFB protocol: 4294967295 compressed bytes for a ZRLE rectangle of 4×4"),
        (ZrleGarbage, "the server didn't follow the RFB protocol: compressed data that zlib can't read"),
        (ZrleBomb, "the server didn't follow the RFB protocol: more compressed data than its rectangle holds"),
        (UnaskedPseudo, "the server didn't follow the RFB protocol: a rectangle in encoding -307, which we never asked for"),
        (FenceHuge, "the server didn't follow the RFB protocol: a fence with 65 bytes, where 64 are the most"),
        (PseudoWithoutRectangle, "the server didn't follow the RFB protocol: a rectangle of pseudo-encoding -1063131698, which has no rectangle"),
        (PointerKind, "the server didn't follow the RFB protocol: a pointer motion change to kind 2, where 0 (motion) and 1 (place) are the two there are"),
        (CursorHuge, "the server didn't follow the RFB protocol: a pointer shape of 2000×2000 pixels, where 1024 a side is the most we take"),
        (CursorTruncated, "the server closed the connection (the pointer's shape)"),
        (
            CursorAlphaEncoded,
            "the server didn't follow the RFB protocol: a pointer shape with alpha in encoding 16: rustytsc reads it as Raw alone, the one encoding sure to keep the alpha",
        ),
        (ResizeHuge, "the server's desktop is 65535×65535 pixels, more than rustytsc draws (16384 a side, 67108864 in all)"),
        (ResizeEmpty, "the server didn't follow the RFB protocol: a desktop of 0×10 pixels"),
        (ScreenOutside, "the server didn't follow the RFB protocol: a screen of 65×48 at 0,0, outside its 64×48 desktop"),
        (ScreensTwice, "the server didn't follow the RFB protocol: two screens numbered 3"),
        (ScreensTruncated, "the server closed the connection (the desktop's screens)"),
        (
            ClipboardBeforeCaps,
            "the server didn't follow the RFB protocol: a message of the Extended Clipboard before the server said what its clipboard takes",
        ),
        (ClipboardShort, "the server didn't follow the RFB protocol: a message of the Extended Clipboard too short for its flags (1 of 4 bytes)"),
        (
            ClipboardTwoActions,
            "the server didn't follow the RFB protocol: a clipboard message with flags 0x0a000001: not one thing to do, or one there isn't",
        ),
        (
            ClipboardGarbage,
            "the server didn't follow the RFB protocol: clipboard data that doesn't hold what its lengths say (compressed data that zlib can't read)",
        ),
    ];
    for (fault, said) in faults {
        let began = std::time::Instant::now();
        let mut server = Server { fault: Some(fault), ..Server::default() };
        if fault == TruncatedChallenge {
            (server.security, server.password) = (vec![2], Some(b"secret".to_vec()));
        }
        if matches!(fault, Ra2SmallKey | Ra2WrongKey | Ra2BadProof | Ra2BadKind) {
            (server.security, server.rsa) = (vec![5], Some(rsa()));
        }
        if matches!(fault, DhSmallPrime | DhTrap) {
            (server.security, server.diffie_hellman) = (vec![30], true);
        }
        if matches!(fault, VeNCryptOld | VeNCryptRefused | VeNCryptNoTypes | TlsRefused) {
            (server.security, server.vencrypt, server.identity) = (vec![19], vec![X509_NONE], Some(Identity::self_signed("rfb.test")));
        }
        let error = session(server);
        assert_eq!(error.to_string(), said, "{fault:?}");
        // No wait for bytes that will never come.
        assert!(began.elapsed().as_secs() < 5, "{fault:?} took {:?}", began.elapsed());
    }
}

#[test]
fn a_server_that_hangs_up_between_messages_ends_the_session() {
    // The update is there so the server has read all we sent before it hangs up.
    let server = Server { script: vec![Step::Update(vec![]), Step::Bell, Step::Close], ..Server::default() };
    let (events, report) = against(server, |stream| {
        let mut c = Connection::open(stream, &OPEN, &mut Nobody).unwrap();
        c.request_update(true).unwrap();
        (c.read().unwrap(), c.read().unwrap(), c.read().unwrap())
    });
    report.strict();
    assert!(matches!(events, (Event::Frame(_), Event::Bell, Event::Closed)), "{events:?}");
}

#[test]
fn a_clipboard_text_too_long_is_read_and_dropped() {
    let long = vec![b'a'; crate::MAX_CUT_TEXT + 1];
    let server = Server { script: vec![Step::CutText(long), Step::CutText(b"next".to_vec())], ..Server::default() };
    let (events, report) = against(server, |stream| {
        let mut c = Connection::open(stream, &OPEN, &mut Nobody).unwrap();
        (c.read().unwrap(), c.read().unwrap())
    });
    report.strict();
    match events {
        (Event::CutTextTooLong(n), Event::CutText(next)) => assert_eq!((n, next.as_str()), (crate::MAX_CUT_TEXT + 1, "next")),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_large_update_comes_in_parts_and_only_the_last_is_acknowledged() {
    let (canvas, report) = against(Server::default(), |stream| {
        let mut c = Connection::open(stream, &OPEN, &mut Nobody).unwrap();
        // The whole desktop is two rectangles of 64×24: 6144 bytes each.
        c.set_batch_limit(6000);
        let mut canvas = Canvas::default();
        canvas.apply(&c.desktop()).unwrap();
        c.request_update(false).unwrap();
        assert_eq!(frame(&mut c, &mut canvas), None);
        assert_eq!(frame(&mut c, &mut canvas), Some(1));
        canvas
    });
    assert!(canvas.bgra == report.strict().framebuffer);
}

/// A few bytes may ask for the whole desktop to be drawn again and again: the update comes
/// in parts then too, and none of it is refused.
#[test]
fn an_update_that_draws_far_more_than_it_holds_comes_in_parts() {
    let copies = (0..10).map(|i| Draw::Copy { x: i, y: 1, width: 40, height: 40, from: (0, 0) }).collect();
    let (canvas, report) = against(Server { script: vec![Step::Update(copies)], ..Server::default() }, |stream| {
        let (mut c, mut canvas) = opened(stream);
        c.request_update(false).unwrap();
        assert_eq!(frame(&mut c, &mut canvas), Some(1));
        // A copy within the desktop is drawn twice, and none counts as less than 4096
        // pixels: three to a part.
        c.set_cover_limit(3 * 2 * 4096);
        c.request_update(true).unwrap();
        let parts: Vec<_> = (0..4).map(|_| frame(&mut c, &mut canvas)).collect();
        assert_eq!(parts, [None, None, None, Some(2)]);
        canvas
    });
    assert!(canvas.bgra == report.strict().framebuffer);
}

#[test]
fn tall_raw_rectangles_go_to_the_gpu_in_strips() {
    // 1100×1000 pixels are 4.4 MB, in two rectangles of 2.2 MB: none is past a strip.
    // 1100×2000 are two of 4.4 MB: each in two strips.
    for (height, strips) in [(1000, 2), (2000, 4)] {
        let (ops, report) = against(Server { width: 1100, height, ..Server::default() }, |stream| {
            let mut c = Connection::open(stream, &OPEN, &mut Nobody).unwrap();
            let mut canvas = Canvas::default();
            canvas.apply(&c.desktop()).unwrap();
            c.request_update(false).unwrap();
            let Event::Frame(f) = c.read().unwrap() else { panic!("a frame was due") };
            canvas.apply(&f).unwrap();
            (f.ops.len(), canvas)
        });
        assert_eq!(ops.0, strips, "{height}");
        assert!(ops.1.bgra == report.strict().framebuffer, "{height}");
    }
}

#[test]
fn a_tall_picture_of_tiles_goes_to_the_gpu_in_strips() {
    // 1100×1000 in one rectangle: strips of 896 rows, 64 at a time, and the 104 left.
    for encoding in [16, 5] {
        let whole = Draw::Encoded { x: 0, y: 0, width: 1100, height: 1000, picture: Picture::Blocks(3), encoding };
        let server = Server { width: 1100, height: 1000, script: vec![Step::Update(vec![whole])], ..Server::default() };
        let (canvas, report) = against(server, |stream| {
            let mut c = Connection::open(stream, &OPEN, &mut Nobody).unwrap();
            let mut canvas = Canvas::default();
            canvas.apply(&c.desktop()).unwrap();
            c.request_update(false).unwrap();
            frame(&mut c, &mut canvas);
            c.request_update(true).unwrap();
            let Event::Frame(f) = c.read().unwrap() else { panic!("a frame was due") };
            let rows: Vec<i32> = f.ops.iter().map(|op| if let remote::GfxOp::Upload { rect, .. } = op { rect.height } else { panic!("{op:?}") }).collect();
            assert_eq!(rows, [896, 104]);
            canvas.apply(&f).unwrap();
            canvas
        });
        let report = report.strict();
        assert!(report.played);
        assert!(canvas.bgra == report.framebuffer, "encoding {encoding}");
    }
}

// The extensions: what the pseudo-encodings bring, and what goes out only once the
// server has confirmed it.

/// The events up to the next frame, which is drawn.
fn until_frame(c: &mut Connection<UnixStream>, canvas: &mut Canvas) -> Vec<Event> {
    let mut events = Vec::new();
    loop {
        match c.read().expect("an event") {
            Event::Frame(f) => {
                canvas.apply(&f).expect("steps inside the desktop");
                assert!(f.frame_id.is_some(), "an update's last part");
                return events;
            }
            other => events.push(other),
        }
    }
}

/// The one layout before the next frame.
fn layout(c: &mut Connection<UnixStream>, canvas: &mut Canvas) -> Layout {
    match &until_frame(c, canvas)[..] {
        [Event::Layout(l)] => l.clone(),
        other => panic!("a layout was due, not {other:?}"),
    }
}

/// A connection with the desktop's first picture drawn.
fn opened(stream: UnixStream) -> (Connection<UnixStream>, Canvas) {
    let c = Connection::open(stream, &OPEN, &mut Nobody).unwrap();
    let mut canvas = Canvas::default();
    canvas.apply(&c.desktop()).unwrap();
    (c, canvas)
}

fn requests(report: &Report) -> Vec<(bool, u16, u16)> {
    let request = |m: &Message| if let Message::UpdateRequest { incremental, width, height, .. } = m { Some((*incremental, *width, *height)) } else { None };
    report.messages.iter().filter_map(request).collect()
}

#[test]
fn more_buttons_and_motion_go_only_to_a_server_that_takes_them() {
    let server = Server {
        script: vec![
            Step::Update(vec![Draw::MoreButtons, Draw::PointerMode { relative: true }]),
            // Said again, it is no news; then the mouse is one that takes a place again.
            Step::Update(vec![Draw::PointerMode { relative: true }]),
            Step::Update(vec![Draw::PointerMode { relative: false }]),
            Step::Update(vec![]),
        ],
        ..Server::default()
    };
    let (events, report) = against(server, |stream| {
        let (mut c, mut canvas) = opened(stream);
        // Before any update: "back" isn't sent, its bit being the marker to a server
        // that has a second mask and hasn't had the time to say so; "forward" has no
        // place; and motion is for a mouse that takes it.
        c.pointer(0x81, 3, 4).unwrap();
        c.pointer_at(0, true, 3, 4).unwrap();
        assert!(matches!(c.pointer_by(0, false, 1, 1), Err(Error::NotConfirmed(_))));
        c.request_update(false).unwrap();
        assert_eq!(frame(&mut c, &mut canvas), Some(1));
        // An update came with no word of a second mask: the top bit is "back", as the
        // RFC has it. (This server says so later than it should, and is believed then.)
        c.pointer(0x80, 3, 4).unwrap();
        c.request_update(true).unwrap();
        let mut events = until_frame(&mut c, &mut canvas);
        assert!(c.confirmed().extended_buttons && c.relative());
        // The mouse takes motion now, and no place: 0x7fff is none.
        assert!(matches!(c.pointer(0, 3, 4), Err(Error::Ours(_))));
        c.pointer_by(0, false, 5, -7).unwrap();
        // "Back" with the left button, "forward" with it (and more motion than the
        // message can say), then neither: the short message again.
        c.pointer_by(0x81, false, 0, 0).unwrap();
        c.pointer_by(1, true, 40_000, -40_000).unwrap();
        c.pointer_by(1, false, 0, 0).unwrap();
        c.request_update(true).unwrap();
        events.extend(until_frame(&mut c, &mut canvas));
        assert!(c.relative());
        c.request_update(true).unwrap();
        events.extend(until_frame(&mut c, &mut canvas));
        // A place again, kept inside the desktop, with both buttons of the second mask.
        assert!(!c.relative());
        c.pointer_at(0x80, true, 9999, 2).unwrap();
        c.request_update(true).unwrap();
        events.extend(until_frame(&mut c, &mut canvas));
        events
    });
    let report = report.strict();
    assert!(report.played);
    assert!(matches!(&events[..], [Event::PointerMode { relative: true }, Event::PointerMode { relative: false }]), "{events:?}");
    let pointer = |buttons, x, y| Message::Pointer { buttons, x, y };
    let more = |buttons, more, x, y| Message::PointerMore { buttons, more, x, y };
    let sent: Vec<Message> = report.messages.iter().filter(|m| matches!(m, Message::Pointer { .. } | Message::PointerMore { .. })).cloned().collect();
    assert_eq!(
        sent,
        [
            pointer(1, 3, 4),
            pointer(0, 3, 4),
            pointer(0x80, 3, 4),
            pointer(0, 0x7fff + 5, 0x7fff - 7),
            more(1, 1, 0x7fff, 0x7fff),
            more(1, 2, 0xfffe, 0),
            pointer(1, 0x7fff, 0x7fff),
            more(0, 3, 63, 2),
        ]
    );
}

#[test]
fn pseudo_rectangles_bring_the_pointer_the_lights_and_the_end_of_an_update() {
    // A shape of 3×2 with two pixels that are no part of it; one of 2×2 with alpha.
    let bgra = vec![1, 2, 3, 255, 4, 5, 6, 0, 7, 8, 9, 255, 10, 11, 12, 255, 13, 14, 15, 0, 16, 17, 18, 255];
    let rgba = vec![255, 0, 0, 255, 0, 64, 0, 128, 0, 0, 0, 0, 10, 20, 30, 255];
    let server = Server {
        script: vec![
            // An update that says 65535 rectangles and ends at its LastRect.
            Step::Update(vec![
                Draw::Cursor { hot: (2, 1), width: 3, height: 2, bgra: bgra.clone() },
                Draw::Raw { x: 1, y: 1, width: 9, height: 5, seed: 3 },
                Draw::Leds(0b101),
                Draw::CursorAlpha { hot: (0, 1), width: 2, height: 2, rgba },
                Draw::KeyCodes,
                Draw::Raw { x: 20, y: 30, width: 7, height: 3, seed: 4 },
                Draw::Last,
            ]),
            // No shape: the pointer is hidden.
            Step::Update(vec![Draw::Cursor { hot: (0, 0), width: 0, height: 0, bgra: vec![] }]),
        ],
        ..Server::default()
    };
    let ((canvas, events), report) = against(server, |stream| {
        let (mut c, mut canvas) = opened(stream);
        c.request_update(false).unwrap();
        assert_eq!(frame(&mut c, &mut canvas), Some(1));
        // Keys go by scancode only once the server has said it takes them.
        assert!(matches!(c.key_code(0x61, 0x1e, false, true), Err(Error::NotConfirmed(_))));
        c.request_update(true).unwrap();
        let mut events = until_frame(&mut c, &mut canvas);
        assert!(c.confirmed().key_codes && !c.confirmed().desktop_size && c.confirmed().clipboard.is_none());
        // "a", and the right arrow of the extended set; a key without a scancode isn't one.
        c.key_code(0x61, 0x1e, false, true).unwrap();
        c.key_code(0xff53, 0x4d, true, false).unwrap();
        assert!(matches!(c.key_code(0x61, 0, false, true), Err(Error::Ours(_))));
        assert!(matches!(c.key_code(0x61, 0x80, false, true), Err(Error::Ours(_))));
        c.request_update(true).unwrap();
        events.extend(until_frame(&mut c, &mut canvas));
        (canvas, events)
    });
    let report = report.strict();
    assert!(report.played);
    match &events[..] {
        [Event::Cursor(classic), Event::Leds(leds), Event::Cursor(alpha), Event::Cursor(hidden)] => {
            assert_eq!(*classic, Cursor { width: 3, height: 2, hot_x: 2, hot_y: 1, bgra });
            assert_eq!(*leds, Leds { scroll: true, num: false, caps: true });
            // Straight alpha, blue first: the half-covered green is whole again.
            assert_eq!(*alpha, Cursor { width: 2, height: 2, hot_x: 0, hot_y: 1, bgra: vec![0, 0, 255, 255, 0, 128, 0, 128, 0, 0, 0, 0, 30, 20, 10, 255] });
            assert_eq!(*hidden, Cursor { width: 0, height: 0, hot_x: 0, hot_y: 0, bgra: vec![] });
        }
        other => panic!("{other:?}"),
    }
    let keys: Vec<_> = report.messages.iter().filter(|m| matches!(m, Message::KeyCode { .. })).cloned().collect();
    assert_eq!(keys, [Message::KeyCode { keysym: 0x61, keycode: 0x1e, down: true }, Message::KeyCode { keysym: 0xff53, keycode: 0xcd, down: false }]);
    assert!(canvas.bgra == report.framebuffer, "the picture differs from the server's");
}

#[test]
fn the_pointer_is_left_to_the_server_when_the_settings_say_so() {
    let (_, report) = against(Server::default(), |stream| {
        Connection::open(stream, &Options { cursor: false, ..OPEN }, &mut Nobody).unwrap();
    });
    assert_eq!(report.strict().encodings(), Some(&[ENCODINGS, crate::PSEUDO].concat()[..]));
}

#[test]
fn a_desktop_that_changes_size_gets_a_new_surface_and_its_whole_picture() {
    let server = Server {
        script: vec![Step::Update(vec![
            Draw::Raw { x: 0, y: 0, width: 4, height: 4, seed: 5 },
            Draw::Size { width: 80, height: 30, seed: 9 },
            // Inside the new desktop, and outside the old.
            Draw::Raw { x: 70, y: 20, width: 10, height: 10, seed: 6 },
        ])],
        ..Server::default()
    };
    let (canvas, report) = against(server, |stream| {
        let (mut c, mut canvas) = opened(stream);
        c.request_update(false).unwrap();
        frame(&mut c, &mut canvas);
        c.request_update(true).unwrap();
        assert_eq!(frame(&mut c, &mut canvas), Some(2));
        assert_eq!((c.size(), canvas.width, canvas.height), ((80, 30), 80, 30));
        // The new surface is empty: this request is for all of it, whatever it says.
        c.request_update(true).unwrap();
        frame(&mut c, &mut canvas);
        c.request_update(true).unwrap();
        c.pointer(0, 79, 29).unwrap();
        canvas
    });
    let report = report.strict();
    assert_eq!(requests(&report), [(false, 64, 48), (true, 64, 48), (false, 80, 30), (true, 80, 30)]);
    assert!(canvas.bgra == report.framebuffer, "the picture differs from the server's");
}

#[test]
fn screens_are_reported_and_changed_once_the_server_has_shown_them() {
    let one = Screen { id: 1, x: 0, y: 0, width: 64, height: 48, flags: 0 };
    let two = [Screen { id: 1, x: 0, y: 0, width: 50, height: 40, flags: 0 }, Screen { id: 9, x: 50, y: 0, width: 50, height: 40, flags: 0 }];
    let server = Server { screens: Some(vec![one]), ..Server::default() };
    let (canvas, report) = against(server, |stream| {
        let (mut c, mut canvas) = opened(stream);
        assert!(matches!(c.set_desktop_size(100, 40, &two), Err(Error::NotConfirmed(_))));
        c.request_update(false).unwrap();
        assert_eq!(layout(&mut c, &mut canvas), Layout { cause: Cause::Server, outcome: Outcome::Done, width: 64, height: 48, screens: vec![one] });
        assert!(c.confirmed().desktop_size);
        assert_eq!(c.screens(), [one]);
        // What RFB hasn't isn't sent: no desktop, a screen outside it, a number twice.
        assert!(matches!(c.set_desktop_size(0, 40, &[]), Err(Error::Ours(_))));
        assert!(matches!(c.set_desktop_size(100, 40, &[Screen { x: 60, ..two[1] }]), Err(Error::Ours(_))));
        assert!(matches!(c.set_desktop_size(100, 40, &[two[0], two[0]]), Err(Error::Ours(_))));
        c.set_desktop_size(100, 40, &two).unwrap();
        assert_eq!(layout(&mut c, &mut canvas), Layout { cause: Cause::Us, outcome: Outcome::Done, width: 100, height: 40, screens: two.to_vec() });
        assert_eq!((c.size(), c.screens(), canvas.width, canvas.height), ((100, 40), &two[..], 100, 40));
        // The new surface is empty: all of the picture, and with it the screens again.
        c.request_update(true).unwrap();
        assert_eq!(layout(&mut c, &mut canvas).cause, Cause::Server);
        // That one changed nothing: what follows is incremental again.
        c.request_update(true).unwrap();
        canvas
    });
    let report = report.strict();
    assert_eq!(requests(&report), [(false, 64, 48), (false, 100, 40), (true, 100, 40)]);
    assert!(report.messages.contains(&Message::SetDesktopSize { width: 100, height: 40, screens: two.to_vec() }));
    assert!(canvas.bgra == report.framebuffer, "the picture differs from the server's");
}

#[test]
fn a_change_of_size_the_server_turns_down_changes_nothing() {
    use Outcome::*;
    let one = Screen { id: 1, x: 0, y: 0, width: 64, height: 48, flags: 0 };
    for (status, outcome) in [(1, Prohibited), (2, OutOfResources), (3, InvalidLayout), (4, Forwarded), (77, Failed(77))] {
        let server = Server { screens: Some(vec![one]), resize_status: status, ..Server::default() };
        let (canvas, report) = against(server, |stream| {
            let (mut c, mut canvas) = opened(stream);
            c.request_update(false).unwrap();
            layout(&mut c, &mut canvas);
            c.set_desktop_size(100, 40, &[]).unwrap();
            assert_eq!(layout(&mut c, &mut canvas), Layout { cause: Cause::Us, outcome, width: 100, height: 40, screens: vec![] });
            assert_eq!((c.size(), c.screens()), ((64, 48), &[one][..]));
            c.request_update(true).unwrap();
            canvas
        });
        let report = report.strict();
        assert_eq!(requests(&report), [(false, 64, 48), (true, 64, 48)], "{status}");
        assert!(canvas.bgra == report.framebuffer, "{status}");
    }
}

#[test]
fn another_clients_change_of_size_arrives_like_the_servers() {
    let small = Screen { id: 4, x: 0, y: 0, width: 30, height: 20, flags: 0x10 };
    let server = Server {
        script: vec![
            Step::Update(vec![Draw::Layout { cause: 2, status: 0, width: 30, height: 20, screens: vec![], seed: 4 }]),
            // A cause no text describes is the server's; a status means something only for our own request.
            Step::Update(vec![Draw::Layout { cause: 7, status: 9, width: 30, height: 20, screens: vec![small], seed: 4 }]),
        ],
        ..Server::default()
    };
    let (canvas, report) = against(server, |stream| {
        let (mut c, mut canvas) = opened(stream);
        c.request_update(false).unwrap();
        frame(&mut c, &mut canvas);
        c.request_update(true).unwrap();
        assert_eq!(layout(&mut c, &mut canvas), Layout { cause: Cause::Other, outcome: Outcome::Done, width: 30, height: 20, screens: vec![] });
        assert_eq!(c.size(), (30, 20));
        // The whole picture comes with the screens, as from any server that has them.
        c.request_update(true).unwrap();
        assert_eq!(layout(&mut c, &mut canvas).screens, []);
        c.request_update(true).unwrap();
        assert_eq!(layout(&mut c, &mut canvas), Layout { cause: Cause::Server, outcome: Outcome::Done, width: 30, height: 20, screens: vec![small] });
        assert_eq!(c.screens(), [small]);
        canvas
    });
    let report = report.strict();
    assert_eq!(requests(&report), [(false, 64, 48), (true, 64, 48), (false, 30, 20), (true, 30, 20)]);
    assert!(canvas.bgra == report.framebuffer, "the picture differs from the server's");
}

#[test]
fn the_extended_clipboard_tells_asks_and_gives_both_ways() {
    let text = Formats::of(&[Format::Text]);
    let takes = Caps { formats: Formats::of(&[Format::Text, Format::Html]), request: true, peek: true, notify: true, provide: true, sizes: [0; 4] };
    let theirs = Clip { text: Some("from the server\nits second line".into()), html: Some(b"<i>x</i>".to_vec()), ..Clip::default() };
    let server = Server {
        clipboard: Some(takes),
        script: vec![
            // (The update is there so the server has read our SetEncodings, and said what it takes.)
            Step::Update(vec![]),
            Step::Sent(clipboard::notify(3, takes.formats)),
            Step::Sent(clipboard::provide(3, &theirs)),
            Step::Sent(clipboard::request(3, text)),
            Step::Sent(clipboard::peek(3)),
            Step::Bell,
        ],
        ..Server::default()
    };
    let ((), report) = against(server, |stream| {
        let mut c = Connection::open(stream, &OPEN, &mut Nobody).unwrap();
        // Nothing of it before the server has said what it takes.
        assert!(matches!(c.clipboard_offer(text), Err(Error::NotConfirmed(_))));
        c.request_update(true).unwrap();
        assert!(matches!(c.read().unwrap(), Event::Frame(_)));
        assert_eq!(c.confirmed().clipboard, Some(takes));
        assert!(matches!(c.read().unwrap(), Event::ClipboardFormats(f) if f == takes.formats));
        // Asked for in every format: the request names those the server has.
        c.clipboard_request(Formats::ALL).unwrap();
        assert!(matches!(c.read().unwrap(), Event::Clipboard(clip) if clip == theirs));
        assert!(matches!(c.read().unwrap(), Event::ClipboardRequest(f) if f == text));
        let ours = Clip { text: Some("ours\n€".into()), rtf: Some(b"{\\rtf1}".to_vec()), ..Clip::default() };
        c.clipboard_offer(ours.formats()).unwrap();
        c.clipboard_provide(&ours).unwrap();
        // The server's peek is answered on the way to the bell.
        assert!(matches!(c.read().unwrap(), Event::Bell));
        c.clipboard_peek().unwrap();
    });
    let report = report.strict();
    assert!(report.played);
    let sent: Vec<(u32, &[u8])> = report.messages.iter().filter_map(|m| if let Message::Clipboard { flags, content } = m { Some((*flags, &content[..])) } else { None }).collect();
    let data = [&[0, 0, 0, 10][..], "ours\r\n€\0".as_bytes()].concat();
    assert_eq!(
        sent,
        [
            // What we take: the four formats, the four actions, nothing unasked.
            (0x1f00_000f, &[0; 16][..]),
            // The request, for text and HTML.
            (0x0200_0005, &[][..]),
            // What ours holds that the server takes: text, not the RTF.
            (0x0800_0001, &[][..]),
            (0x1000_0001, &data[..]),
            // The answer to the peek, and our own.
            (0x0800_0001, &[][..]),
            (0x0400_0000, &[][..]),
        ]
    );
}

/// `data` as a zlib stream, flushed.
fn deflated(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 64);
    flate2::Compress::new(flate2::Compression::default(), true).compress_vec(data, &mut out, flate2::FlushCompress::Sync).unwrap();
    out
}

#[test]
fn fences_are_answered_and_ours_and_continuous_updates_wait_for_the_servers_word() {
    use crate::fence::{BLOCK_AFTER, BLOCK_BEFORE, REQUEST, SYNC_NEXT};
    use crate::testserver::FIRST_FENCE;
    let server = Server {
        fence: true,
        continuous: true,
        script: vec![
            // One that asks for everything, with a flag nobody knows; one that is no request.
            Step::Fence { flags: REQUEST | BLOCK_BEFORE | BLOCK_AFTER | SYNC_NEXT | 0x4000, payload: vec![9; 64] },
            Step::Fence { flags: BLOCK_AFTER, payload: b"unasked".to_vec() },
            Step::Bell,
            // With updates on, these wait for no request.
            Step::Update(vec![Draw::Raw { x: 0, y: 0, width: 4, height: 4, seed: 3 }]),
            Step::Update(vec![Draw::Raw { x: 4, y: 4, width: 4, height: 4, seed: 4 }]),
        ],
        ..Server::default()
    };
    let (events, report) = against(server, |stream| {
        let mut c = Connection::open(stream, &OPEN, &mut Nobody).unwrap();
        let mut canvas = Canvas::default();
        canvas.apply(&c.desktop()).unwrap();
        // Nothing of either extension before the server has shown it has it.
        assert!(matches!(c.fence(BLOCK_BEFORE, b"early"), Err(crate::Error::NotConfirmed(_))));
        assert!(matches!(c.continuous_updates(true), Err(crate::Error::NotConfirmed(_))));
        assert!(!c.confirmed().fence && !c.confirmed().continuous);
        c.request_update(false).unwrap();
        // The server's first fence (answered as it is read) and its word on continuous
        // updates are no events. Its fence that is no request is handed out; the one
        // that is, answered.
        assert!(matches!(c.read().unwrap(), Event::Fence { flags: BLOCK_AFTER, payload } if payload == b"unasked"));
        assert!(c.confirmed().fence && c.confirmed().continuous);
        assert!(matches!(c.read().unwrap(), Event::Bell));
        assert_eq!(frame(&mut c, &mut canvas), Some(1));
        // Ours: sent as a request, with the flags that have a meaning, answered with its bytes.
        assert!(matches!(c.fence(0, &[0; 65]), Err(crate::Error::Ours(_))));
        c.fence(BLOCK_BEFORE | 0x100, b"ours").unwrap();
        c.continuous_updates(true).unwrap();
        let mut seen = Vec::new();
        while seen.len() < 3 {
            match c.read().unwrap() {
                Event::Fence { flags, payload } => seen.push(format!("fence {flags:#x} {}", String::from_utf8_lossy(&payload))),
                Event::Frame(f) => {
                    canvas.apply(&f).unwrap();
                    seen.push(format!("frame {:?}", f.frame_id));
                }
                other => panic!("{other:?}"),
            }
        }
        c.continuous_updates(false).unwrap();
        // The server's word that they ended is read and is no event: the bell is next.
        (seen, canvas)
    });
    let (seen, canvas) = events;
    let report = report.strict();
    assert_eq!(seen, ["fence 0x1 ours", "frame Some(2)", "frame Some(3)"]);
    assert!(canvas.bgra == report.framebuffer, "the picture differs from the server's");
    let pacing: Vec<&Message> = report.messages.iter().filter(|m| matches!(m, Message::Fence { .. } | Message::ContinuousUpdates { .. } | Message::UpdateRequest { .. })).collect();
    assert_eq!(
        pacing,
        [
            // (The first fence came with SetEncodings' answer: it is answered when it is read, with the request.)
            &Message::UpdateRequest { incremental: false, x: 0, y: 0, width: 64, height: 48 },
            &Message::Fence { flags: FIRST_FENCE.0 & crate::fence::KNOWN, payload: FIRST_FENCE.1.to_vec() },
            &Message::Fence { flags: BLOCK_BEFORE | BLOCK_AFTER | SYNC_NEXT, payload: vec![9; 64] },
            &Message::Fence { flags: REQUEST | BLOCK_BEFORE, payload: b"ours".to_vec() },
            &Message::ContinuousUpdates { enable: true, x: 0, y: 0, width: 64, height: 48 },
            &Message::ContinuousUpdates { enable: false, x: 0, y: 0, width: 64, height: 48 },
        ]
    );
}

// The strict server itself: each rule it holds a client to, broken once by hand.

/// A hand-made client: a correct handshake (3.8, None), then `bytes`, then the end.
fn by_hand(server: Server, version: &[u8; 12], choice: u8, bytes: &[u8]) -> Report {
    let (report, _) = {
        let (mut stream, served) = server.spawn();
        let mut twelve = [0; 12];
        stream.read_exact(&mut twelve).unwrap();
        stream.write_all(version).unwrap();
        // Count and types, our choice, the result, ClientInit, ServerInit: what the
        // server answers is read by nobody; it stops at the first rule broken, and may
        // be gone before the rest is written (a broken pipe then, which is no fault of
        // either side: the report says what the server saw).
        let _ = stream.write_all(&[choice, 1]);
        let _ = stream.write_all(bytes);
        let _ = stream.shutdown(std::net::Shutdown::Write);
        let mut rest = Vec::new();
        let _ = stream.read_to_end(&mut rest);
        (served.join().unwrap(), rest)
    };
    report
}

#[test]
fn the_strict_server_stops_at_each_rule_broken() {
    let ok = b"RFB 003.008\n";
    // SetEncodings with one (pseudo-)encoding, and the two requests.
    let asks = |e: i32| [&[2u8, 0, 0, 1][..], &e.to_be_bytes()].concat();
    let (all, changes) = (vec![3u8, 0, 0, 0, 0, 0, 0, 64, 0, 48], vec![3u8, 1, 0, 0, 0, 0, 0, 64, 0, 48]);
    let screen = Screen { id: 1, x: 0, y: 0, width: 64, height: 48, flags: 0 };
    let with_screens = || Server { screens: Some(vec![screen]), ..Server::default() };
    let resized = |width, height, screens: &[Screen]| [asks(-308), all.clone(), crate::client::set_desktop_size(width, height, screens)].concat();
    // Fences and continuous updates.
    use crate::fence::{BLOCK_BEFORE, REQUEST};
    use crate::testserver::FIRST_FENCE;
    let with_pacing = || Server { fence: true, continuous: true, ..Server::default() };
    let on = crate::client::continuous_updates(true, 0, 0, 64, 48);
    let continuous = |message: &[u8]| [&asks(-313)[..], message].concat();
    let fenced = |message: &[u8]| [&asks(-312)[..], message].concat();
    // The answer to the server's first fence.
    let first = crate::client::fence(BLOCK_BEFORE, FIRST_FENCE.1);
    let with_keys = || Server { script: vec![Step::Update(vec![Draw::KeyCodes])], ..Server::default() };
    let keyed = |message: [u8; 12]| [&asks(-258)[..], &changes, &message].concat();
    // Sound, as QEMU has it.
    let with_sound = || Server { script: vec![Step::Update(vec![Draw::Audio])], ..Server::default() };
    let sounded = |messages: &[&[u8]]| [&asks(-259)[..], &changes, &messages.concat()].concat();
    let (sound_on, sound_as) = (crate::client::qemu_audio(true), crate::client::qemu_audio_format);
    // A second mask of mouse buttons.
    let with_buttons = || Server { script: vec![Step::Update(vec![Draw::MoreButtons])], ..Server::default() };
    let buttoned = |message: &[u8]| [&asks(-316)[..], &changes, message].concat();
    // A clipboard that takes text, told and given, and no more.
    let text = Formats::of(&[Format::Text]);
    let with_clipboard = || Server { clipboard: Some(Caps { formats: text, request: false, peek: false, notify: true, provide: true, sizes: [0; 4] }), ..Server::default() };
    let clipped = |message: Vec<u8>| [asks(crate::encoding::EXTENDED_CLIPBOARD), message].concat();
    let cases = vec![
        // The extensions: nothing of one before the server has shown it has it.
        (Server::default(), ok, 1, vec![251, 0, 0, 64, 0, 48, 0, 0], "sent SetDesktopSize to a server that hasn't said it has ExtendedDesktopSize"),
        (with_screens(), ok, 1, [asks(-308), vec![251, 0, 0, 64, 0, 48, 0, 0]].concat(), "sent SetDesktopSize to a server that hasn't said it has ExtendedDesktopSize"),
        (Server::default(), ok, 1, crate::client::qemu_key(0x61, 0x1e, true).to_vec(), "sent QEMU's extended key event to a server that hasn't said it takes it"),
        (Server::default(), ok, 1, clipboard::notify(6, text), "sent a message of the Extended Clipboard to a server that hasn't said it has one"),
        // And then only what its text allows.
        (with_screens(), ok, 1, resized(64, 48, &[Screen { width: 65, ..screen }]), "asked for a screen that isn't inside its 64×48 desktop"),
        (with_screens(), ok, 1, resized(64, 48, &[screen, screen]), "asked for two screens numbered 1"),
        (with_screens(), ok, 1, resized(0, 48, &[]), "asked for a desktop of 0×48 pixels"),
        (with_keys(), ok, 1, keyed(crate::client::qemu_key(0x61, 0, true)), "sent QEMU's key event with scancode 0x0, which is none"),
        (with_keys(), ok, 1, keyed([255, 2, 0, 1, 0, 0, 0, 0x61, 0, 0, 0, 0x1e]), "sent a QEMU message of kind 2, where 0 is the key event and 1 the audio"),
        (with_keys(), ok, 1, keyed([255, 1, 0, 1, 0, 0, 0, 0x61, 0, 0, 0, 0x1e]), "sent a QEMU audio message to a server that hasn't said it has sound"),
        (Server::default(), ok, 1, sound_on.to_vec(), "sent a QEMU audio message to a server that hasn't said it has sound"),
        (with_sound(), ok, 1, sounded(&[&sound_on]), "asked for the sound before naming its samples' format"),
        (with_sound(), ok, 1, sounded(&[&sound_as(6, 2, 48_000)]), "named sample format 6, where 0 to 5 are the ones there are"),
        (with_sound(), ok, 1, sounded(&[&sound_as(3, 3, 48_000)]), "named 3 channels of sound, where 1 and 2 are the two there are"),
        (with_sound(), ok, 1, sounded(&[&sound_as(3, 2, 0)]), "named a sound of 0 samples a second"),
        (with_sound(), ok, 1, sounded(&[&sound_as(3, 2, 48_000), &sound_on, &sound_on]), "asked for the sound a second time, with the sound on"),
        (with_sound(), ok, 1, sounded(&[&sound_as(3, 2, 48_000), &sound_on, &sound_as(3, 1, 8000)]), "named the samples' format with the sound on"),
        (with_sound(), ok, 1, sounded(&[&[255, 1, 0, 3]]), "sent a QEMU audio message with operation 3, where 0, 1 and 2 are the three there are"),
        (with_keys(), ok, 1, keyed([255, 0, 0, 2, 0, 0, 0, 0x61, 0, 0, 0, 0x1e]), "sent QEMU's key event with a down flag of 2"),
        (with_clipboard(), ok, 1, clipped(clipboard::notify(6, Formats::of(&[Format::Html]))), "named clipboard formats (0x4) the server didn't say it takes (0x1)"),
        (with_clipboard(), ok, 1, clipped(clipboard::peek(6)), "sent the clipboard a peek, which the server didn't say it takes"),
        (with_clipboard(), ok, 1, clipped(clipboard::message(6, 0x0a00_0001, &[])), "sent a clipboard message that isn't one thing to do (0x0a000001)"),
        (with_clipboard(), ok, 1, clipped(clipboard::message(6, 0x0800_0001, &[1])), "sent the clipboard a notice with 1 bytes after its flags"),
        (with_clipboard(), ok, 1, clipped(clipboard::message(6, 0x0100_0003, &[0; 4])), "said what its clipboard takes with 4 bytes for the sizes of 2 formats"),
        (with_clipboard(), ok, 1, clipped(clipboard::message(6, 0x1000_0001, &[1, 2, 3, 4])), "sent clipboard data that isn't zlib's"),
        (with_clipboard(), ok, 1, clipped(clipboard::message(6, 0x1000_0001, &deflated(&[0, 0, 0, 2, b'h', b'i']))), "sent clipboard text that isn't UTF-8 with CR LF line ends and one NUL, at its end"),
        (with_clipboard(), ok, 1, clipped(clipboard::message(6, 0x1000_0001, &deflated(&[0, 0, 0, 3, b'a', b'\n', 0]))), "sent clipboard text that isn't UTF-8 with CR LF line ends and one NUL, at its end"),
        (with_clipboard(), ok, 1, clipped(clipboard::message(6, 0x1000_0001, &deflated(&[0, 0, 0, 9, b'h', 0]))), "sent clipboard data with a format of 9 bytes, and 2 bytes for it"),
        (with_clipboard(), ok, 1, clipped(clipboard::message(6, 0x1000_0001, &deflated(&[0, 0, 0, 2, b'h', 0, 7]))), "sent clipboard data with 1 bytes after its last format"),
        (Server::default(), b"RFB 003.009\n", 1, vec![], "answered with the version \"RFB 003.009\\n\", which isn't 3.3, 3.7 or 3.8"),
        (Server { version: *b"RFB 003.007\n", ..Server::default() }, ok, 1, vec![], "answered with version 3.8, above the server's 3.7"),
        (Server::default(), ok, 2, vec![], "chose security type 2, which wasn't offered"),
        (Server::default(), ok, 1, vec![9, 1, 0, 0, 0, 0, 0, 64, 0, 48], "sent a message of type 9, which is none of RFB's own and of no extension the server confirmed"),
        // Fences and continuous updates: not before the server has them, and as their texts say.
        (Server::default(), ok, 1, on.to_vec(), "sent EnableContinuousUpdates to a server that hasn't said it has continuous updates"),
        (with_pacing(), ok, 1, on.to_vec(), "sent EnableContinuousUpdates to a server that hasn't said it has continuous updates"),
        (with_pacing(), ok, 1, continuous(&[150, 2, 0, 0, 0, 0, 0, 64, 0, 48]), "sent EnableContinuousUpdates with an enable flag of 2"),
        (with_pacing(), ok, 1, continuous(&[150, 1, 0, 0, 0, 0, 0, 65, 0, 48]), "asked for continuous updates of 65×48 at 0,0, which isn't inside the 64×48 desktop"),
        (with_pacing(), ok, 1, continuous(&[&on[..], &changes].concat()), "asked for an incremental update while updates come unasked"),
        (Server::default(), ok, 1, crate::client::fence(REQUEST, b"x"), "sent a fence to a server that hasn't sent one"),
        (with_pacing(), ok, 1, fenced(&[248, 0, 1, 0, 0, 0, 0, 0, 0]), "sent a fence with padding that isn't zero"),
        (with_pacing(), ok, 1, fenced(&[248, 0, 0, 0, 0, 0, 0, 0, 65]), "sent a fence with 65 bytes, where 64 are the most"),
        (with_pacing(), ok, 1, fenced(&crate::client::fence(REQUEST | 0x20, b"x")), "sent a fence with flags 0x80000020, some of which no text gives a meaning"),
        (with_pacing(), ok, 1, fenced(&crate::client::fence(BLOCK_BEFORE, b"other")), "answered the fence 0x80000021 [102, 105, 114, 115, 116] with 0x1 [111, 116, 104, 101, 114]"),
        (with_pacing(), ok, 1, fenced(&crate::client::fence(0, FIRST_FENCE.1)), "answered the fence 0x80000021 [102, 105, 114, 115, 116] with 0x0"),
        (with_pacing(), ok, 1, fenced(&[first.clone(), first.clone()].concat()), "answered a fence the server never sent"),
        (Server::default(), ok, 1, vec![2, 9, 0, 0], "sent SetEncodings with padding that isn't zero"),
        (Server::default(), ok, 1, vec![2, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 1], "asked for encoding 1 twice"),
        (Server::default(), ok, 1, vec![2, 0, 0, 1, 0, 0, 0, 99], "asked for encoding 99, which no text we follow describes"),
        (Server::default(), ok, 1, vec![2, 0, 0, 2, 0xff, 0xff, 0xff, 0xe0, 0xff, 0xff, 0xff, 0xe9], "asked for two JPEG qualities"),
        (Server::default(), ok, 1, vec![2, 0, 0, 2, 0xff, 0xff, 0xff, 0x00, 0xff, 0xff, 0xff, 0x09], "asked for two compression levels"),
        (Server::default(), ok, 1, vec![3, 1, 0, 0, 0, 0, 0, 65, 0, 48], "asked for an update of 65×48 at 0,0, which isn't inside the 64×48 desktop"),
        (Server::default(), ok, 1, vec![3, 2, 0, 0, 0, 0, 0, 64, 0, 48], "sent FramebufferUpdateRequest with an incremental flag of 2"),
        (Server::default(), ok, 1, vec![5, 0, 0, 64, 0, 0], "put the pointer at 64,0, outside the 64×48 desktop"),
        // The top bit of the buttons, from a client that has said it knows a second mask.
        (
            Server::default(),
            ok,
            1,
            [&asks(-316)[..], &[5, 0x80, 0, 1, 0, 1]].concat(),
            "set PointerEvent's top bit before any update came: a server with a second mask of buttons would have read it as the marker",
        ),
        (with_buttons(), ok, 1, buttoned(&[5, 0x80, 0, 1, 0, 1, 4]), "set reserved bits in PointerEvent's second mask (0x04)"),
        (with_buttons(), ok, 1, buttoned(&[5, 0x80, 0, 1, 0, 1, 0]), "sent PointerEvent's second mask with no button in it, where the short message says the same (our rule)"),
        (Server::default(), ok, 1, vec![4, 1, 0, 1, 0, 0, 0, 0x61], "sent KeyEvent with padding that isn't zero"),
        (Server::default(), ok, 1, vec![4, 1, 0, 0, 0, 0, 0, 0], "sent KeyEvent with no keysym"),
        (Server::default(), ok, 1, vec![6, 0, 0, 0, 0, 0, 0, 9, b'h'], "hung up in the middle of ClientCutText"),
        (
            Server::default(),
            ok,
            1,
            [&[0u8, 0, 0, 0, 24][..], &PixelFormat::BGRX.bytes()[1..]].concat(),
            "set a pixel format the protocol doesn't have: [24, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]",
        ),
        (
            Server::default(),
            ok,
            1,
            [&[0u8, 0, 0, 0][..], &PixelFormat { true_colour: false, ..PixelFormat::BGRX }.bytes()].concat(),
            "set a pixel format with a colour map, which no client of ours asks for",
        ),
        (
            Server::default(),
            ok,
            1,
            [&[0u8, 0, 0, 0][..], &PixelFormat { green_shift: 12, ..PixelFormat::BGRX }.bytes()].concat(),
            "set a pixel format whose colours don't fit its pixel",
        ),
    ];
    for (server, version, choice, bytes, said) in cases {
        let report = by_hand(server, version, choice, &bytes);
        let violation = report.violation.unwrap_or_else(|| panic!("nothing stopped the server; it should have said: {said}"));
        assert!(violation.starts_with(said), "{violation}\n  not: {said}");
    }
    // And a client that breaks none, by the same hand, passes.
    by_hand(Server::default(), ok, 1, &[3, 0, 0, 0, 0, 0, 0, 64, 0, 48, 5, 0, 0, 63, 0, 47]).strict();
    by_hand(with_screens(), ok, 1, &resized(90, 60, &[Screen { width: 90, height: 60, ..screen }])).strict();
    by_hand(with_keys(), ok, 1, &keyed(crate::client::qemu_key(0, 0xcd, false))).strict();
    // The format, the sound on, off, another format, and on again.
    let off = crate::client::qemu_audio(false);
    let sound = by_hand(with_sound(), ok, 1, &sounded(&[&sound_as(3, 2, 44_100), &sound_on, &off, &sound_as(0, 1, 8000), &sound_on])).strict();
    assert_eq!(sound.messages[2..], [Message::AudioFormat { format: 3, channels: 2, rate: 44_100 }, Message::Audio { enable: true }, Message::Audio { enable: false }, Message::AudioFormat { format: 0, channels: 1, rate: 8000 }, Message::Audio { enable: true }]);
    // The first fence answered, one of ours, updates on, all of the picture, and off.
    let off = crate::client::continuous_updates(false, 0, 0, 64, 48);
    let paced = by_hand(with_pacing(), ok, 1, &[&fenced(&first)[..], &crate::client::fence(REQUEST | 7, b"ours"), &continuous(&on), &all, &off, &changes].concat()).strict();
    assert_eq!(paced.messages[2], Message::Fence { flags: REQUEST | 7, payload: b"ours".to_vec() });
    assert_eq!(paced.messages[4], Message::ContinuousUpdates { enable: true, x: 0, y: 0, width: 64, height: 48 });
    let told = by_hand(with_clipboard(), ok, 1, &clipped(clipboard::provide(6, &Clip { text: Some("a\nb".into()), ..Clip::default() }))).strict();
    assert_eq!(told.messages.last(), Some(&Message::Clipboard { flags: 0x1000_0001, content: vec![0, 0, 0, 5, b'a', b'\r', b'\n', b'b', 0] }));
}
