//! The client against the strict server ([`crate::testserver`]): whole sessions, every
//! version's handshake, the refusals, and each fault of the misbehaving mode.
use crate::security::vencrypt::{X509_NONE, X509_PLAIN, X509_VNC};
use crate::testserver::{Canvas, Draw, Fault, Identity, Message, Picture, Refuse, Report, RsaKey, Server, Step};
use crate::{Ask, Certificate, Connection, ServerKey, Error, Event, Options, PixelFormat, Version, ENCODINGS};
use remote::Credentials;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;

const OPEN: Options = Options { shared: true, allow_none: true, host: String::new(), roots: Vec::new(), jpeg: None };

/// A sign-in nobody should be asked about.
struct Nobody;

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
    let (canvas, report) = against(Server { width: 128, height: 64, script, ..Server::default() }, |stream| {
        let mut c = Connection::open(stream, &Options { jpeg: Some(7), ..OPEN }, &mut Nobody).unwrap();
        let mut canvas = Canvas::default();
        canvas.apply(&c.desktop()).unwrap();
        c.request_update(false).unwrap();
        frame(&mut c, &mut canvas);
        for _ in 0..2 {
            c.request_update(true).unwrap();
            frame(&mut c, &mut canvas);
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
fn vencrypt_without_a_certificate_falls_back_to_the_plain_types_or_says_why_not() {
    // TLSVnc has no certificate; VNC authentication is offered within too, and is taken.
    let server = Server { security: vec![19], vencrypt: vec![258, 2], password: Some(b"sesame12".to_vec()), ..Server::default() };
    let mut user = User { password: Some("sesame12"), ..User::default() };
    let (result, report) = one_frame(server, &OPEN, &mut user);
    assert_eq!(result.unwrap(), (19, Some(2), false));
    assert_eq!(report.strict().signed_in, Some(true));

    // Nothing we take: nothing is chosen, and the reason names each type.
    let server = Server { security: vec![19], vencrypt: vec![259, 256], ..Server::default() };
    let (result, report) = one_frame(server, &OPEN, &mut User::default());
    assert_eq!(report.strict().subtype, None);
    assert_eq!(
        result.unwrap_err().to_string(),
        "no way to sign in that both sides accept: the server offers, in VeNCrypt, TLSPlain (259), whose TLS shows no \
         certificate; Plain (256), which would send the password as it is"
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
