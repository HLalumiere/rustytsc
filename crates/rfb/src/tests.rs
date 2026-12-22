//! The client against the strict server ([`crate::testserver`]): whole sessions, every
//! version's handshake, the refusals, and each fault of the misbehaving mode.
use crate::testserver::{Canvas, Draw, Fault, Message, Refuse, Report, Server, Step};
use crate::{Connection, Error, Event, Options, PixelFormat, Version, ENCODINGS};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;

const OPEN: Options = Options { shared: true, allow_none: true };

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
        let mut c = Connection::open(stream, &OPEN).unwrap();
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
    assert_eq!(report.encodings(), Some(ENCODINGS));
    let whole = |incremental| Message::UpdateRequest { incremental, x: 0, y: 0, width: 64, height: 48 };
    assert_eq!(
        report.messages,
        [
            Message::SetPixelFormat(PixelFormat::BGRX),
            Message::SetEncodings(ENCODINGS.to_vec()),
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
                let mut c = Connection::open(stream, &Options { shared, allow_none: true }).unwrap();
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
        let (result, report) = against(server, |stream| Connection::open(stream, &OPEN).map(|_| ()));
        report.strict();
        match result {
            Err(Error::Refused(reason)) => assert_eq!(reason, "Too many connections", "{refuse:?}"),
            other => panic!("{refuse:?}: {other:?}"),
        }
    }
    // No reason at all is said as that.
    let server = Server { refuse: Some(Refuse::AtTypes(String::new())), ..Server::default() };
    let (result, _) = against(server, |stream| Connection::open(stream, &OPEN).map(|_| ()));
    assert_eq!(result.unwrap_err().to_string(), "the server refused the connection: it gave no reason");
}

#[test]
fn no_sign_in_is_used_only_when_the_settings_allow_it() {
    let closed = Options { shared: true, allow_none: false };
    for (version, security, opts) in [
        (b"RFB 003.008\n", vec![1], closed),
        (b"RFB 003.007\n", vec![1], closed),
        (b"RFB 003.003\n", vec![1], closed),
        // Types this step doesn't do yet, and one nobody documents.
        (b"RFB 003.008\n", vec![2, 19, 30, 5, 6], OPEN),
        (b"RFB 003.003\n", vec![2], OPEN),
        (b"RFB 003.008\n", vec![129], OPEN),
    ] {
        let server = Server { version: *version, security: security.clone(), ..Server::default() };
        let (result, report) = against(server, |stream| Connection::open(stream, &opts).map(|_| ()));
        // The client chose nothing and sent nothing more: it hung up.
        let report = report.strict();
        assert_eq!(report.shared, None, "{security:?}");
        match result {
            Err(Error::NoSecurity { offered, .. }) if *version == *b"RFB 003.003\n" => assert_eq!(offered, security[..1]),
            Err(Error::NoSecurity { offered, .. }) => assert_eq!(offered, security),
            other => panic!("{security:?}: {other:?}"),
        }
    }
}

/// What the client makes of a misbehaving server: the error of a whole session.
fn session(server: Server) -> Error {
    let (result, _) = against(server, |stream| {
        let mut c = Connection::open(stream, &OPEN)?;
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
    for (fault, said) in [
        (NotRfb, "the server didn't follow the RFB protocol: it isn't an RFB server (it began with \"SSH-2.0-Open\")"),
        (OldVersion, "the server didn't follow the RFB protocol: its RFB version, 3.2, is older than 3.3"),
        (TruncatedVersion, "the server closed the connection (its protocol version)"),
        (TruncatedReason, "the server closed the connection (the reason it refused)"),
        (HugeReason, "the server didn't follow the RFB protocol: 4294967295 bytes for the reason it refused"),
        (BadResult, "the server didn't follow the RFB protocol: a SecurityResult of 7"),
        (HugeName, "the server didn't follow the RFB protocol: 2147483647 bytes for the desktop's name"),
        (BadPixelFormat, "the server didn't follow the RFB protocol: its pixel format has 24 bits per pixel (8, 16 or 32 are allowed)"),
        (HugeDesktop, "the server's desktop is 65535×65535 pixels, more than rustytsc draws (16384 a side, 67108864 in all)"),
        (EmptyDesktop, "the server didn't follow the RFB protocol: a desktop of 0×48 pixels"),
        (RectOutside, "the server didn't follow the RFB protocol: a rectangle 5×1 at 60,0, outside its 64×48 desktop"),
        (UnaskedEncoding, "the server didn't follow the RFB protocol: a rectangle in encoding 5, which we never asked for"),
        (
            UnknownMessage,
            "the server didn't follow the RFB protocol: a message of type 250, which is none of RFB's own and of no extension it confirmed",
        ),
        (TruncatedRaw, "the server closed the connection (a rectangle's pixels)"),
        (CopyFromOutside, "the server didn't follow the RFB protocol: a copy of 8×8 from 57,0, outside its 64×48 desktop"),
        (TruncatedUpdate, "the server closed the connection (a rectangle)"),
        (HugeCutText, "the server closed the connection (the clipboard's text)"),
        (TruncatedColourMap, "the server closed the connection (a colour map)"),
    ] {
        let began = std::time::Instant::now();
        let error = session(Server { fault: Some(fault), ..Server::default() });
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
        let mut c = Connection::open(stream, &OPEN).unwrap();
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
        let mut c = Connection::open(stream, &OPEN).unwrap();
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
        let mut c = Connection::open(stream, &OPEN).unwrap();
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

#[test]
fn tall_raw_rectangles_go_to_the_gpu_in_strips() {
    // 1100×1000 pixels are 4.4 MB, in two rectangles of 2.2 MB: none is past a strip.
    // 1100×2000 are two of 4.4 MB: each in two strips.
    for (height, strips) in [(1000, 2), (2000, 4)] {
        let (ops, report) = against(Server { width: 1100, height, ..Server::default() }, |stream| {
            let mut c = Connection::open(stream, &OPEN).unwrap();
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

// The strict server itself: each rule it holds a client to, broken once by hand.

/// A hand-made client: a correct handshake (3.8, None), then `bytes`, then the end.
fn by_hand(server: Server, version: &[u8; 12], choice: u8, bytes: &[u8]) -> Report {
    let (report, _) = {
        let (mut stream, served) = server.spawn();
        let mut twelve = [0; 12];
        stream.read_exact(&mut twelve).unwrap();
        stream.write_all(version).unwrap();
        // Count and types, our choice, the result, ClientInit, ServerInit: what the
        // server answers is read by nobody; it stops at the first rule broken.
        stream.write_all(&[choice, 1]).unwrap();
        stream.write_all(bytes).unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        let mut rest = Vec::new();
        let _ = stream.read_to_end(&mut rest);
        (served.join().unwrap(), rest)
    };
    report
}

#[test]
fn the_strict_server_stops_at_each_rule_broken() {
    let ok = b"RFB 003.008\n";
    let cases = vec![
        (Server::default(), b"RFB 003.009\n", 1, vec![], "answered with the version \"RFB 003.009\\n\", which isn't 3.3, 3.7 or 3.8"),
        (Server { version: *b"RFB 003.007\n", ..Server::default() }, ok, 1, vec![], "answered with version 3.8, above the server's 3.7"),
        (Server::default(), ok, 2, vec![], "chose security type 2, which wasn't offered"),
        (Server::default(), ok, 1, vec![150, 1, 0, 0, 0, 0, 0, 64, 0, 48], "sent a message of type 150, which is none of RFB's own and of no extension the server confirmed"),
        (Server::default(), ok, 1, vec![2, 9, 0, 0], "sent SetEncodings with padding that isn't zero"),
        (Server::default(), ok, 1, vec![2, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 1], "asked for encoding 1 twice"),
        (Server::default(), ok, 1, vec![2, 0, 0, 1, 0, 0, 0, 99], "asked for encoding 99, which no text we follow describes"),
        (Server::default(), ok, 1, vec![3, 1, 0, 0, 0, 0, 0, 65, 0, 48], "asked for an update of 65×48 at 0,0, which isn't inside the 64×48 desktop"),
        (Server::default(), ok, 1, vec![3, 2, 0, 0, 0, 0, 0, 64, 0, 48], "sent FramebufferUpdateRequest with an incremental flag of 2"),
        (Server::default(), ok, 1, vec![5, 0, 0, 64, 0, 0], "put the pointer at 64,0, outside the 64×48 desktop"),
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
}
