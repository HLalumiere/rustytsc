//! The connection's thread behind [`remote::Backend`], against the strict server: what
//! the session is told, in order, and what the server saw of what the session asked.
use crate::clipboard::{self, Caps, Clip, Format, Formats};
use crate::session::{Handler, Keepalive, Patience, Reconnect, Session, SessionHandle, HTML_ID, HTML_NAME, RTF_ID};
use crate::testserver::{Canvas, Draw, Fault, Message, Report, Server, Step};
use crate::{Ask, Cause, Certificate, Layout, Options, Outcome, Screen, ServerKey};
use remote::{CF_DIBV5, Backend, Capabilities, ClipFormat, ClipboardEvent, Credentials, EndReason, GfxFrame, InputEvent, MouseButton, PointerUpdate, CF_UNICODETEXT};
use std::net::{TcpListener, TcpStream};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// What a session was told.
#[derive(Debug, PartialEq)]
enum Seen {
    /// The server was reached, at this port.
    Reached(u16),
    Asked(u8, bool),
    /// The sign-in was turned down, in these words, and is tried again.
    Again(String),
    Connected(u32, u32, String),
    Caps(Capabilities),
    /// A frame, with its id: drawn on the canvas.
    Frame(Option<u32>),
    Resized(u32, u32),
    Screens(Layout),
    Pointer(String),
    ClipReady,
    Formats(Vec<ClipFormat>),
    Data(u32, Option<Vec<u8>>, u64),
    DataRequest(u32),
    Leds(u16),
    /// The server's mouse takes motion (`true`), or a place.
    PointerMode(bool),
    Bell,
    Sound(crate::Audio),
    Paced(bool),
    TextTooLong(usize),
    TheirTextTooLong(usize),
    /// H.264 couldn't be decoded, and is given up (`true`) or not yet.
    Undecoded(bool),
    /// The levels asked for from here on, why, and whether the whole picture is too.
    Quality(crate::follow::Levels, crate::follow::Why, bool),
    /// A step of a still picture's repair.
    Repair(crate::repair::Told),
    /// The link broke, for this reason: the attempt to bring the session back, of how many.
    Reconnecting(u32, u32, String),
    Reconnected(u32, u32, String),
    Ended(EndReason),
}

struct Recorder {
    tx: mpsc::Sender<Seen>,
    canvas: Arc<Mutex<Canvas>>,
    password: Option<&'static str>,
    /// The passwords for the tries after the first: one try each.
    later: Vec<&'static str>,
}

impl Ask for Recorder {
    fn again(&mut self, why: &str) -> bool {
        if self.later.is_empty() {
            return false;
        }
        self.password = Some(self.later.remove(0));
        self.tx.send(Seen::Again(why.into())).unwrap();
        true
    }
    fn credentials(&mut self, security: u8, name: bool) -> Option<Credentials> {
        self.tx.send(Seen::Asked(security, name)).unwrap();
        self.password.map(|p| Credentials { username: None, domain: None, password: Some(p.into()) })
    }
    fn certificate(&mut self, certificate: &Certificate) -> bool {
        panic!("asked about {certificate:?}")
    }
    fn server_key(&mut self, key: &ServerKey) -> bool {
        panic!("asked about {key:?}")
    }
}

impl Handler for Recorder {
    fn reached(&mut self, address: Option<std::net::SocketAddr>) {
        self.tx.send(Seen::Reached(address.expect("TCP's").port())).unwrap();
    }
    fn connected(&mut self, width: u32, height: u32, name: &str) {
        self.tx.send(Seen::Connected(width, height, name.into())).unwrap();
    }
    fn capabilities(&mut self, caps: Capabilities) {
        self.tx.send(Seen::Caps(caps)).unwrap();
    }
    fn frame(&mut self, frame: GfxFrame) {
        self.canvas.lock().unwrap().apply(&frame).expect("steps inside the desktop");
        self.tx.send(Seen::Frame(frame.frame_id)).unwrap();
    }
    fn desktop_resized(&mut self, width: u32, height: u32) {
        self.tx.send(Seen::Resized(width, height)).unwrap();
    }
    fn screens(&mut self, layout: &Layout) {
        self.tx.send(Seen::Screens(layout.clone())).unwrap();
    }
    fn pointer(&mut self, update: PointerUpdate<'_>) {
        let said = match update {
            PointerUpdate::New { id, image } => {
                assert_eq!(image.bgra.len() as u32, image.width * image.height * 4);
                format!("new {id}: {}×{} pointing at {},{}", image.width, image.height, image.hotspot_x, image.hotspot_y)
            }
            PointerUpdate::Set { id } => format!("set {id}"),
            PointerUpdate::Free { id } => format!("free {id}"),
            PointerUpdate::Hidden => "hidden".into(),
            other => format!("{other:?}"),
        };
        self.tx.send(Seen::Pointer(said)).unwrap();
    }
    fn clipboard(&mut self, ev: ClipboardEvent<'_>) {
        let seen = match ev {
            ClipboardEvent::Ready => Seen::ClipReady,
            ClipboardEvent::RemoteFormats(formats) => Seen::Formats(formats.to_vec()),
            ClipboardEvent::RemoteData { format, data, list } => Seen::Data(format, data.map(<[u8]>::to_vec), list),
            ClipboardEvent::DataRequest { format } => Seen::DataRequest(format),
        };
        self.tx.send(seen).unwrap();
    }
    fn keyboard_indicators(&mut self, flags: u16) {
        self.tx.send(Seen::Leds(flags)).unwrap();
    }
    fn pointer_mode(&mut self, relative: bool) {
        self.tx.send(Seen::PointerMode(relative)).unwrap();
    }
    fn bell(&mut self) {
        self.tx.send(Seen::Bell).unwrap();
    }
    fn audio(&mut self, audio: crate::Audio) {
        self.tx.send(Seen::Sound(audio)).unwrap();
    }
    fn text_too_long(&mut self, bytes: usize) {
        self.tx.send(Seen::TextTooLong(bytes)).unwrap();
    }
    fn their_text_too_long(&mut self, bytes: usize) {
        self.tx.send(Seen::TheirTextTooLong(bytes)).unwrap();
    }
    fn undecoded(&mut self, _: &str, given_up: bool) {
        self.tx.send(Seen::Undecoded(given_up)).unwrap();
    }
    fn paced(&mut self, continuous: bool) {
        self.tx.send(Seen::Paced(continuous)).unwrap();
    }
    fn quality(&mut self, step: &crate::follow::Step) {
        self.tx.send(Seen::Quality(step.levels, step.why, step.refresh)).unwrap();
    }
    fn repair(&mut self, told: crate::repair::Told) {
        self.tx.send(Seen::Repair(told)).unwrap();
    }
    fn reconnecting(&mut self, attempt: u32, most: u32, why: &str) {
        self.tx.send(Seen::Reconnecting(attempt, most, why.into())).unwrap();
    }
    fn reconnected(&mut self, width: u32, height: u32, name: &str) {
        self.tx.send(Seen::Reconnected(width, height, name.into())).unwrap();
    }
    fn disconnected(&mut self, reason: EndReason) {
        self.tx.send(Seen::Ended(reason)).unwrap();
    }
}

/// A session against `server`, and what it tells.
struct Running {
    handle: SessionHandle,
    seen: mpsc::Receiver<Seen>,
    canvas: Arc<Mutex<Canvas>>,
    served: JoinHandle<Report>,
}

fn options() -> Options {
    Options { allow_none: true, ..Options::default() }
}

fn start_with(server: Server, opts: Options, password: Option<&'static str>) -> Running {
    let (stream, served) = server.spawn();
    let (tx, seen) = mpsc::channel();
    let canvas = Arc::new(Mutex::new(Canvas::default()));
    let handle = Session::start(stream, opts, Recorder { tx, canvas: canvas.clone(), password, later: vec![] }).unwrap();
    Running { handle, seen, canvas, served }
}

fn start(server: Server) -> Running {
    start_with(server, options(), None)
}

impl Running {
    #[track_caller]
    fn next(&self) -> Seen {
        self.seen.recv_timeout(Duration::from_secs(5)).expect("the session said nothing for five seconds")
    }
    /// Nothing comes for a fifth of a second.
    #[track_caller]
    fn quiet(&self) {
        if let Ok(seen) = self.seen.recv_timeout(Duration::from_millis(200)) {
            panic!("nothing was due, and this came: {seen:?}");
        }
    }
    /// What a session says first, up to its first whole picture.
    #[track_caller]
    fn begun(&self) {
        assert_eq!(self.next(), Seen::Connected(64, 48, "test desktop".into()));
        assert_eq!(self.next(), Seen::Caps(Capabilities::NONE));
        // The surface, the clipboard, the picture.
        assert_eq!(self.next(), Seen::Frame(None));
        assert_eq!(self.next(), Seen::ClipReady);
    }
    /// Acknowledge frame `id` and take the frame that follows, with what came before it.
    #[track_caller]
    fn after(&self, id: u32) -> Vec<Seen> {
        assert!(self.handle.ack_frame(id));
        let mut seen = Vec::new();
        loop {
            match self.next() {
                Seen::Frame(Some(next)) => {
                    assert_eq!(next, id + 1);
                    return seen;
                }
                other => seen.push(other),
            }
        }
    }
    /// End the session from our side: what the server saw, and the picture.
    fn end(self) -> (Report, Canvas) {
        self.handle.disconnect();
        // A picture the server had sent before it heard of the end may still come.
        let last = loop {
            match self.next() {
                Seen::Frame(_) => {}
                other => break other,
            }
        };
        assert_eq!(last, Seen::Ended(EndReason::Local));
        self.ended()
    }
    fn ended(self) -> (Report, Canvas) {
        // (Its end was said: from then on it takes nothing.)
        assert!(!self.handle.send(InputEvent::MouseMove { x: 1, y: 1 }), "a command taken after the end");
        Box::new(self.handle).join();
        let canvas = std::mem::take(&mut *self.canvas.lock().unwrap());
        (self.served.join().unwrap().strict(), canvas)
    }
}

fn requests(report: &Report) -> Vec<(bool, u16, u16)> {
    let request = |m: &Message| if let Message::UpdateRequest { incremental, width, height, .. } = m { Some((*incremental, *width, *height)) } else { None };
    report.messages.iter().filter_map(request).collect()
}

/// What the server saw after the client's first request, without the requests.
fn sent(report: &Report) -> Vec<Message> {
    report.messages.iter().skip(2).filter(|m| !matches!(m, Message::UpdateRequest { .. })).cloned().collect()
}

fn key(scancode: u32, keysym: u32, down: bool) -> InputEvent {
    InputEvent::Key { scancode, down, repeat: false, keysym }
}

#[test]
fn updates_are_asked_for_as_frames_are_acknowledged_and_shown() {
    let server = Server {
        script: vec![
            Step::Update(vec![Draw::Raw { x: 3, y: 2, width: 20, height: 10, seed: 7 }]),
            Step::Bell,
            Step::Update(vec![Draw::Copy { x: 30, y: 20, width: 20, height: 10, from: (3, 2) }]),
        ],
        ..Server::default()
    };
    let s = start(server);
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    // Frame 1 isn't acknowledged: nothing more is asked for, so nothing comes.
    s.quiet();
    assert_eq!(s.after(1), []);
    assert_eq!(s.next(), Seen::Bell);
    // Hidden, a frame acknowledged asks for nothing; shown again, it does.
    assert!(s.handle.show_output(false));
    assert!(s.handle.ack_frame(2));
    s.quiet();
    assert!(s.handle.show_output(true));
    assert_eq!(s.next(), Seen::Frame(Some(3)));
    // An acknowledgement of another frame than the last is none.
    assert!(s.handle.ack_frame(7));
    s.quiet();
    let stats = s.handle.stats();
    assert_eq!((stats.gfx_commands, stats.codec, stats.transport), (4, "CopyRect", "TCP"));
    // The first picture's 64×48 pixels and the 20×10 of the second, at the least.
    assert!(stats.gfx_bytes >= (64 * 48 + 20 * 10) * 4 && stats.bytes_in > stats.gfx_bytes, "{stats:?}");
    assert_eq!(s.handle.capabilities(), Capabilities::NONE);
    let (report, canvas) = s.end();
    assert!(report.played);
    // One request for each frame acknowledged while shown, and none after the last.
    assert_eq!(requests(&report), [(false, 64, 48), (true, 64, 48), (true, 64, 48)]);
    assert!(canvas.bgra == report.framebuffer, "the picture differs from the server's");
}

#[test]
fn all_of_the_picture_is_asked_for_again_when_told_to_redraw() {
    let update = |seed| Step::Update(vec![Draw::Raw { x: 3, y: 2, width: 20, height: 10, seed }]);
    let s = start(Server { script: vec![update(7)], ..Server::default() });
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    // Frame 1 isn't acknowledged, so nothing more is asked for. All of the picture is,
    // whatever waits to be shown; then the changes again, as frames are shown.
    s.quiet();
    assert!(s.handle.redraw());
    assert_eq!(s.next(), Seen::Frame(Some(2)));
    s.quiet();
    assert!(s.handle.ack_frame(2));
    assert_eq!(s.next(), Seen::Frame(Some(3)));
    s.quiet();
    let (report, canvas) = s.end();
    assert!(report.played);
    assert_eq!(requests(&report), [(false, 64, 48), (false, 64, 48), (true, 64, 48)]);
    assert!(canvas.bgra == report.framebuffer, "the picture differs from the server's");
}

/// Review 2026-12-26 #40: what can't be decoded has all of the picture asked for at once;
/// what can't soon after that, once a pause is over, though the server sends nothing more
/// meanwhile and has a request for changes to answer.
#[test]
fn all_of_the_picture_is_asked_for_again_with_pauses_while_h264_cant_be_decoded() {
    let bad = || Draw::Sent { x: 0, y: 0, width: 8, height: 8, encoding: 50, body: crate::decode::h264::tests::body(0, b"X\0\0\0"), shows: vec![[9; 3]; 64] };
    let script = vec![Step::Update(vec![bad()]), Step::Update(vec![bad()])];
    let s = start_with(Server { script, ..Server::default() }, Options { video: Some(crate::video::fake::FAKE), ..options() }, None);
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    assert_eq!(s.after(1), [Seen::Undecoded(false)]);
    let asked = Instant::now();
    assert_eq!(s.after(2), []);
    assert_eq!(s.after(3), []);
    assert!(s.handle.ack_frame(4));
    s.quiet();
    assert_eq!(s.next(), Seen::Undecoded(false));
    assert!(asked.elapsed() >= Duration::from_millis(2500), "asked again after {:?}", asked.elapsed());
    assert_eq!(s.next(), Seen::Frame(Some(5)));
    s.quiet();
    let (report, canvas) = s.end();
    assert!(report.played);
    let whole: Vec<bool> = requests(&report).iter().map(|(incremental, ..)| !incremental).collect();
    assert_eq!(whole, [true, false, true, false, false, true]);
    assert!(canvas.bgra == report.framebuffer, "the picture differs from the server's");
}

/// These frames come, however long they take, and then nothing more.
#[track_caller]
fn frames(s: &Running, due: &[u32]) {
    for id in due {
        assert_eq!(s.next(), Seen::Frame(Some(*id)));
    }
    s.quiet();
}

fn paced(report: &Report) -> Vec<String> {
    let said = |m: &Message| match m {
        Message::UpdateRequest { incremental, width, height, .. } => Some(format!("{} {width}×{height}", if *incremental { "changes" } else { "all" })),
        Message::ContinuousUpdates { enable, width, height, .. } => Some(format!("{} {width}×{height}", if *enable { "on" } else { "off" })),
        _ => None,
    };
    report.messages.iter().filter_map(said).collect()
}

#[test]
fn updates_come_unasked_from_a_server_that_has_them_and_are_held_to_what_is_shown() {
    let update = |seed| Step::Update(vec![Draw::Raw { x: seed as u16, y: 2, width: 20, height: 10, seed }]);
    let script = (1..=6).map(update).chain([Step::UntilOff]).chain((7..=8).map(update)).collect();
    let began = Instant::now();
    let s = start(Server { fence: true, continuous: true, script, ..Server::default() });
    s.begun();
    // The server said it has them before it sent its first picture. Then its updates
    // with no request: as many as may wait to be shown, and no more until one is.
    assert_eq!(s.next(), Seen::Paced(true));
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    frames(&s, &[2, 3]);
    assert!(s.handle.ack_frame(1));
    frames(&s, &[4]);
    // Two shown at once (the later one says so for both): two more.
    assert!(s.handle.ack_frame(3));
    frames(&s, &[5, 6]);
    assert!(s.handle.ack_frame(6));
    frames(&s, &[7]);
    // Off screen: the updates are switched off, and nothing comes.
    assert!(s.handle.show_output(false));
    assert!(s.handle.ack_frame(7));
    frames(&s, &[]);
    // On screen again: on again, and the rest comes.
    assert!(s.handle.show_output(true));
    frames(&s, &[8, 9]);
    assert!(s.handle.ack_frame(9));
    s.quiet();
    // The trip there and back was measured, by a fence of ours.
    let stats = s.handle.stats();
    assert!(stats.rtt_ms >= 1 && u128::from(stats.rtt_ms) <= began.elapsed().as_millis(), "{stats:?}");
    let (report, canvas) = s.end();
    assert!(report.played);
    assert!(canvas.bgra == report.framebuffer, "the picture differs from the server's");
    // All of the picture once, and never a request for changes.
    assert_eq!(paced(&report), ["all 64×48", "on 64×48", "off 64×48", "on 64×48"]);
    let ours: Vec<&Message> = report.messages.iter().filter(|m| matches!(m, Message::Fence { flags, .. } if flags & crate::fence::REQUEST != 0)).collect();
    assert!(matches!(ours[..], [Message::Fence { flags, payload }, ..] if *flags == crate::fence::REQUEST | crate::fence::BLOCK_BEFORE && payload == &[0, 0, 0, 1]), "{ours:?}");
}

#[test]
fn the_trip_there_and_back_is_measured_where_the_server_has_fences() {
    // Fences alone: updates are asked for as ever.
    let server = Server { fence: true, script: vec![Step::Update(vec![Draw::Raw { x: 3, y: 2, width: 20, height: 10, seed: 7 }])], ..Server::default() };
    let s = start(server);
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    // (Our fence went with that frame; on a busy machine its answer may be here now.)
    assert_eq!(s.after(1), []);
    let until = Instant::now() + Duration::from_secs(5);
    while s.handle.stats().rtt_ms == 0 {
        assert!(Instant::now() < until, "no answer to our fence in five seconds");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(s.handle.stats().rtt_ms < 1000);
    let (report, _) = s.end();
    assert_eq!(paced(&report), ["all 64×48", "changes 64×48"]);
    // One fence in a second, however many frames come in it.
    let ours: Vec<&Message> = report.messages.iter().filter(|m| matches!(m, Message::Fence { flags, .. } if flags & crate::fence::REQUEST != 0)).collect();
    assert_eq!(ours, [&Message::Fence { flags: crate::fence::REQUEST | crate::fence::BLOCK_BEFORE, payload: vec![0, 0, 0, 1] }]);
}

#[test]
fn updates_unasked_follow_the_desktops_size() {
    let server = Server {
        fence: true,
        continuous: true,
        script: vec![Step::Update(vec![Draw::Size { width: 80, height: 40, seed: 5 }]), Step::Update(vec![Draw::Raw { x: 70, y: 30, width: 10, height: 10, seed: 6 }])],
        ..Server::default()
    };
    let s = start(server);
    let mut frames = 0;
    // The first picture, the new size, all of the new picture, and the last update.
    while frames < 4 {
        match s.next() {
            Seen::Frame(Some(id)) => {
                frames += 1;
                assert!(s.handle.ack_frame(id));
            }
            Seen::Ended(why) => panic!("{why:?}"),
            _ => {}
        }
    }
    s.quiet();
    let (report, canvas) = s.end();
    assert!(report.played);
    assert!(canvas.bgra == report.framebuffer, "the picture differs from the server's");
    // For the new size: updates on for all of it, and all of the picture asked for.
    assert_eq!(paced(&report), ["all 64×48", "on 64×48", "on 80×40", "all 80×40"]);
}

#[test]
fn input_goes_by_keysym_to_a_server_that_takes_no_scancodes() {
    let s = start(Server { script: vec![Step::Update(vec![])], ..Server::default() });
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    let events = [
        // "a" by its place and its name; the release has no name and needs none.
        key(0x1e, 0x61, true),
        key(0x1e, 0, false),
        // A key with a place alone: nothing RFB could say.
        key(0x1f, 0, true),
        key(0x1f, 0, false),
        InputEvent::Pause,
        // Characters: the euro sign, and a face from outside the basic plane, in halves.
        InputEvent::Unicode { code: 0x20ac, down: true },
        InputEvent::Unicode { code: 0x20ac, down: false },
        InputEvent::Unicode { code: 0xd83d, down: true },
        InputEvent::Unicode { code: 0xde00, down: true },
        InputEvent::Unicode { code: 0xd83d, down: false },
        InputEvent::Unicode { code: 0xde00, down: false },
        // The mouse: positions are kept inside the desktop.
        InputEvent::MouseMove { x: 10, y: 20 },
        InputEvent::MouseButton { button: MouseButton::Left, down: true, x: 10, y: 20 },
        InputEvent::MouseButton { button: MouseButton::Left, down: false, x: 500, y: -3 },
        // The wheel: a step down, two halves of a step up, a step to the right.
        InputEvent::Wheel { delta: -120, horizontal: false },
        InputEvent::Wheel { delta: 60, horizontal: false },
        InputEvent::Wheel { delta: 60, horizontal: false },
        InputEvent::Wheel { delta: 120, horizontal: true },
        // "Back" is the eighth button; "forward" would be a ninth, which RFB hasn't.
        InputEvent::MouseButton { button: MouseButton::X2, down: true, x: 63, y: 0 },
        InputEvent::RelButton { button: MouseButton::X1, down: true },
        InputEvent::RelMove { dx: -5, dy: 7 },
        InputEvent::RelButton { button: MouseButton::X1, down: false },
        // Locks, with nothing known of the server's: nothing is done.
        InputEvent::SyncLocks { toggle_states: 0b110 },
    ];
    events.into_iter().for_each(|ev| assert!(s.handle.send(ev)));
    // (The next frame comes after all of it went out.)
    assert_eq!(s.after(1), []);
    let (report, _) = s.end();
    let key = |keysym, down| Message::Key { keysym, down };
    let pointer = |buttons, x, y| Message::Pointer { buttons, x, y };
    assert_eq!(
        sent(&report),
        [
            key(0x61, true),
            key(0x61, false),
            key(0xff13, true),
            key(0xff13, false),
            key(0x0100_20ac, true),
            key(0x0100_20ac, false),
            key(0x0101_f600, true),
            key(0x0101_f600, false),
            pointer(0, 10, 20),
            pointer(1, 10, 20),
            pointer(0, 63, 0),
            pointer(0x10, 63, 0),
            pointer(0, 63, 0),
            pointer(0x08, 63, 0),
            pointer(0, 63, 0),
            pointer(0x40, 63, 0),
            pointer(0, 63, 0),
            pointer(0x80, 63, 0),
            pointer(0x80, 58, 7),
            pointer(0, 58, 7),
        ]
    );
}

#[test]
fn forward_goes_in_a_second_mask_and_a_relative_mouse_is_told_how_far() {
    let server = Server {
        script: vec![Step::Update(vec![Draw::MoreButtons]), Step::Update(vec![Draw::PointerMode { relative: true }]), Step::Update(vec![Draw::PointerMode { relative: false }]), Step::Update(vec![])],
        ..Server::default()
    };
    let s = start(server);
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    // Before the server said it has a second mask: "forward" goes nowhere.
    assert!(s.handle.send(InputEvent::MouseButton { button: MouseButton::X2, down: true, x: 5, y: 5 }));
    assert!(s.handle.send(InputEvent::MouseButton { button: MouseButton::X2, down: false, x: 5, y: 5 }));
    assert_eq!(s.after(1), []);
    let events = [
        // "Forward", then "back" with it, a move with both held, and both let go.
        InputEvent::MouseButton { button: MouseButton::X2, down: true, x: 10, y: 20 },
        InputEvent::MouseButton { button: MouseButton::X1, down: true, x: 10, y: 20 },
        InputEvent::MouseMove { x: 12, y: 20 },
        InputEvent::MouseButton { button: MouseButton::X2, down: false, x: 12, y: 20 },
        InputEvent::MouseButton { button: MouseButton::X1, down: false, x: 12, y: 20 },
    ];
    events.into_iter().for_each(|ev| assert!(s.handle.send(ev)));
    // The mouse becomes one that takes motion.
    assert_eq!(s.after(2), [Seen::PointerMode(true)]);
    let events = [
        // Our pointer moves over the window: how far, each time. A click where it is.
        InputEvent::MouseMove { x: 15, y: 18 },
        InputEvent::MouseButton { button: MouseButton::Left, down: true, x: 15, y: 18 },
        InputEvent::MouseButton { button: MouseButton::Left, down: false, x: 500, y: -3 },
        // Locked: its motion as it is, the buttons and the wheel with none.
        InputEvent::RelMove { dx: -5, dy: 7 },
        InputEvent::RelButton { button: MouseButton::Right, down: true },
        InputEvent::RelButton { button: MouseButton::Right, down: false },
        InputEvent::Wheel { delta: 120, horizontal: false },
    ];
    events.into_iter().for_each(|ev| assert!(s.handle.send(ev)));
    // And one that takes a place again: where our pointer was last seen, inside the
    // desktop; locked, its motion moves that place.
    assert_eq!(s.after(3), [Seen::PointerMode(false)]);
    assert!(s.handle.send(InputEvent::RelMove { dx: -3, dy: 4 }));
    assert_eq!(s.after(4), []);
    let (report, _) = s.end();
    let pointer = |buttons, x, y| Message::Pointer { buttons, x, y };
    let more = |buttons, more, x, y| Message::PointerMore { buttons, more, x, y };
    let still = 0x7fff;
    assert_eq!(
        sent(&report),
        [
            more(0, 2, 10, 20),
            more(0, 3, 10, 20),
            more(0, 3, 12, 20),
            more(0, 1, 12, 20),
            pointer(0, 12, 20),
            pointer(0, still + 3, still - 2),
            pointer(1, still, still),
            pointer(0, still + 485, still - 21),
            pointer(0, still - 5, still + 7),
            pointer(4, still, still),
            pointer(0, still, still),
            pointer(0x08, still, still),
            pointer(0, still, still),
            pointer(0, 63, 1),
        ]
    );
}

#[test]
fn a_servers_sound_reaches_the_handler_and_the_session_says_it_has_sound() {
    use crate::audio::Format;
    use crate::testserver::Sound;
    use crate::Audio;
    let script = vec![
        Step::Update(vec![Draw::Audio]),
        Step::Sound(Sound::Begin),
        Step::Sound(Sound::Data(vec![100, -100, 200, -200])),
        Step::Sound(Sound::End),
        Step::Update(vec![]),
    ];
    let s = start_with(Server { script: script.clone(), ..Server::default() }, Options { audio: Some(Format::STEREO), ..options() }, None);
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    // The server says it has sound: it is asked for, and the session can play sound.
    assert_eq!(s.after(1), [Seen::Sound(Audio::Asked(Format::STEREO)), Seen::Caps(Capabilities { sound: true, ..Capabilities::NONE })]);
    assert_eq!(s.after(2), [Seen::Sound(Audio::Begin), Seen::Sound(Audio::Data(vec![100, -100, 200, -200])), Seen::Sound(Audio::End)]);
    let (report, _) = s.end();
    assert_eq!(sent(&report), [Message::AudioFormat { format: 3, channels: 2, rate: 48_000 }, Message::Audio { enable: true }]);
    // A session that wants no sound doesn't say it can take any: the strict server
    // then has nothing to say it has sound with.
    let s = start(Server { script: vec![Step::Update(vec![])], ..Server::default() });
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    let (report, _) = s.end();
    assert!(!report.encodings().expect("SetEncodings").contains(&-259));
}

#[test]
fn keys_go_by_scancode_once_the_server_takes_them_and_locks_follow_its_lights() {
    let server = Server { script: vec![Step::Update(vec![Draw::KeyCodes, Draw::Leds(0b010)]), Step::Update(vec![])], ..Server::default() };
    let s = start(server);
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    // Before the server said so: by keysym.
    assert!(s.handle.send(key(0x1e, 0x61, true)));
    assert_eq!(s.after(1), [Seen::Leds(0b010)]);
    let events = [
        // Released by scancode now, and still as the "a" it was pressed as.
        key(0x1e, 0, false),
        // The right arrow, of the extended set; a key with a place alone.
        key(0x14d, 0xff53, true),
        key(0x14d, 0, false),
        key(0x1f, 0, true),
        InputEvent::Pause,
        // Ours: caps lock on, num lock off. The server's: num lock on. Two keys.
        InputEvent::FocusIn { toggle_states: 0b100 },
        // Again, before the server's lights say anything new: nothing more.
        InputEvent::SyncLocks { toggle_states: 0b100 },
    ];
    events.into_iter().for_each(|ev| assert!(s.handle.send(ev)));
    assert_eq!(s.after(2), []);
    let (report, _) = s.end();
    let code = |keysym, keycode, down| Message::KeyCode { keysym, keycode, down };
    assert_eq!(
        sent(&report),
        [
            Message::Key { keysym: 0x61, down: true },
            code(0x61, 0x1e, false),
            code(0xff53, 0xcd, true),
            code(0xff53, 0xcd, false),
            code(0, 0x1f, true),
            code(0xff13, 0xc6, true),
            code(0xff13, 0xc6, false),
            code(0xff7f, 0x45, true),
            code(0xff7f, 0x45, false),
            code(0xffe5, 0x3a, true),
            code(0xffe5, 0x3a, false),
        ]
    );
}

/// Windows' Unicode text.
#[test]
fn a_lock_key_pressed_isnt_pressed_again_for_the_lock_state_that_follows() {
    let server = Server { script: vec![Step::Update(vec![Draw::Leds(0)]), Step::Update(vec![])], ..Server::default() };
    let s = start(server);
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    assert_eq!(s.after(1), [Seen::Leds(0)]);
    let events = [
        // Caps Lock, and then our lock state as that key made it: nothing to make up.
        key(0x3a, 0xffe5, true),
        key(0x3a, 0, false),
        InputEvent::SyncLocks { toggle_states: 0b100 },
        // Num Lock held until it repeats: one turn of the lock.
        key(0x45, 0xff7f, true),
        InputEvent::Key { scancode: 0x45, down: true, repeat: true, keysym: 0xff7f },
        key(0x45, 0, false),
        InputEvent::SyncLocks { toggle_states: 0b110 },
        // A layout with Escape at Caps Lock's place: no lock turned. Ours goes off some
        // other way, and the server's is turned off for it: one press.
        key(0x3a, 0xff1b, true),
        key(0x3a, 0, false),
        InputEvent::SyncLocks { toggle_states: 0b010 },
        // A held key pressed again without a name is the key it was, and so is released.
        key(0x2a, 0xffe1, true),
        key(0x2a, 0, true),
        key(0x2a, 0, false),
        // A modifier held when our window got the keyboard: named by its place. A letter
        // with no name has no message.
        key(0x1d, 0, true),
        key(0x1d, 0, false),
        key(0x1e, 0, true),
        key(0x1e, 0, false),
    ];
    events.into_iter().for_each(|ev| assert!(s.handle.send(ev)));
    assert_eq!(s.after(2), []);
    let (report, _) = s.end();
    let named = |keysym, down| Message::Key { keysym, down };
    assert_eq!(
        sent(&report),
        [
            named(0xffe5, true),
            named(0xffe5, false),
            named(0xff7f, true),
            named(0xff7f, true),
            named(0xff7f, false),
            named(0xff1b, true),
            named(0xff1b, false),
            named(0xffe5, true),
            named(0xffe5, false),
            named(0xffe1, true),
            named(0xffe1, true),
            named(0xffe1, false),
            named(0xffe3, true),
            named(0xffe3, false),
        ]
    );
}

fn windows(text: &str) -> Vec<u8> {
    text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

#[test]
fn the_clipboard_as_text_alone_goes_both_ways() {
    let server = Server { script: vec![Step::Update(vec![]), Step::CutText(vec![b'h', 0xE9, b'\n', b'x']), Step::Update(vec![])], ..Server::default() };
    let s = start(server);
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    assert_eq!(s.after(1), []);
    let text = ClipFormat { id: CF_UNICODETEXT, name: None };
    assert_eq!(s.next(), Seen::Formats(vec![text.clone()]));
    // Theirs, asked for: Windows' form of it. Another format: there is none.
    assert!(s.handle.clipboard_request(CF_UNICODETEXT));
    assert_eq!(s.next(), Seen::Data(CF_UNICODETEXT, Some(windows("hé\r\nx")), 1));
    assert!(s.handle.clipboard_request(HTML_ID));
    assert_eq!(s.next(), Seen::Data(HTML_ID, None, 1));
    // Ours: such a server is given the text when it is copied, as far as Latin-1 has it.
    assert!(s.handle.clipboard_offer(vec![ClipFormat { id: HTML_ID, name: Some(HTML_NAME.into()) }, text]));
    assert_eq!(s.next(), Seen::DataRequest(CF_UNICODETEXT));
    assert!(s.handle.clipboard_respond(Some(windows("5 €\r\nné"))));
    // No text among ours: nothing to give.
    assert!(s.handle.clipboard_offer(vec![ClipFormat { id: CF_DIBV5, name: None }]));
    assert_eq!(s.after(2), []);
    let (report, _) = s.end();
    assert_eq!(sent(&report), [Message::CutText(vec![b'5', b' ', b'?', b'\n', b'n', 0xE9])]);
}

#[test]
fn the_extended_clipboard_goes_both_ways_in_its_formats() {
    let takes = Caps { formats: Formats::of(&[Format::Text, Format::Html]), request: true, peek: true, notify: true, provide: true, sizes: [0; 4] };
    let theirs = Clip { text: Some("theirs\nline".into()), html: Some(b"<i>x</i>".to_vec()), ..Clip::default() };
    let server = Server {
        clipboard: Some(takes),
        script: vec![
            Step::Update(vec![]),
            Step::Sent(clipboard::notify(3, takes.formats)),
            // (Each update is where the server has read what we sent before asking for it.)
            Step::Update(vec![]),
            Step::Sent(clipboard::provide(3, &Clip { text: None, ..theirs.clone() })),
            Step::Sent(clipboard::request(3, takes.formats)),
            Step::Update(vec![]),
        ],
        ..Server::default()
    };
    let s = start(server);
    s.begun();
    // What the server takes comes before the first picture: more than text.
    assert_eq!(s.next(), Seen::Caps(Capabilities { rich_clipboard: true, ..Capabilities::NONE }));
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    assert_eq!(s.after(1), []);
    let (text, html) = (ClipFormat { id: CF_UNICODETEXT, name: None }, ClipFormat { id: HTML_ID, name: Some(HTML_NAME.into()) });
    assert_eq!(s.next(), Seen::Formats(vec![text.clone(), html.clone()]));
    // Theirs, in one format; ours offered: text, HTML under another program's number,
    // and RTF, which this server doesn't take.
    assert!(s.handle.clipboard_request(HTML_ID));
    let ours = vec![text, ClipFormat { id: 0xC123, name: Some(HTML_NAME.into()) }, ClipFormat { id: RTF_ID, name: Some(crate::session::RTF_NAME.into()) }];
    assert!(s.handle.clipboard_offer(ours));
    assert_eq!(s.after(2), []);
    assert_eq!(s.next(), Seen::Data(HTML_ID, Some(b"<i>x</i>".to_vec()), 1));
    // The server pastes: each format it wants is asked of the session, by our numbers.
    assert_eq!(s.next(), Seen::DataRequest(CF_UNICODETEXT));
    assert!(s.handle.clipboard_respond(Some(windows("ours €\r\nline"))));
    assert_eq!(s.next(), Seen::DataRequest(0xC123));
    assert!(s.handle.clipboard_respond(Some(b"<b>y</b>".to_vec())));
    assert_eq!(s.after(3), []);
    let (report, _) = s.end();
    let clip = |flags, content: &[u8]| Message::Clipboard { flags, content: content.to_vec() };
    let text = "ours €\r\nline\0".as_bytes();
    assert_eq!(
        sent(&report),
        [
            clip(0x1f00_000f, &[0; 16]),
            clip(0x0200_0004, &[]),
            // Text and HTML; not the RTF.
            clip(0x0800_0005, &[]),
            clip(0x1000_0005, &[&(text.len() as u32).to_be_bytes()[..], text, &[0, 0, 0, 8], b"<b>y</b>"].concat()),
        ]
    );
}

/// A server with the Extended Clipboard, whose clipboard holds text and HTML from its
/// second update on; then `script`.
fn with_clipboard(script: Vec<Step>) -> Server {
    let takes = Caps { formats: Formats::of(&[Format::Text, Format::Html]), request: true, peek: true, notify: true, provide: true, sizes: [0; 4] };
    let first = [Step::Update(vec![]), Step::Sent(clipboard::notify(3, takes.formats)), Step::Update(vec![])];
    Server { clipboard: Some(takes), script: first.into_iter().chain(script).collect(), ..Server::default() }
}

#[test]
fn a_clipboard_request_the_server_never_answers_fails_and_blocks_no_other() {
    let formats = Formats::of(&[Format::Text, Format::Html]);
    let html = |data: &[u8]| Step::Sent(clipboard::provide(3, &Clip { html: Some(data.to_vec()), ..Clip::default() }));
    let text = Step::Sent(clipboard::provide(3, &Clip { text: Some("late".into()), ..Clip::default() }));
    let script = vec![Step::Sent(clipboard::notify(3, formats)), Step::Update(vec![]), text, html(b"<p>"), Step::Update(vec![])];
    let s = start(with_clipboard(script));
    s.begun();
    assert!(matches!(s.next(), Seen::Caps(_)));
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    assert_eq!(s.after(1), []);
    assert!(matches!(s.next(), Seen::Formats(_)));
    // Asked for, and the server's clipboard changes before it answers: that request has
    // failed, said before the new list is.
    assert!(s.handle.clipboard_request(CF_UNICODETEXT));
    assert_eq!(s.after(2), []);
    assert_eq!(s.next(), Seen::Data(CF_UNICODETEXT, None, 1));
    assert!(matches!(s.next(), Seen::Formats(_)));
    // The next one goes out, and the late answer to the first isn't taken for its own.
    assert!(s.handle.clipboard_request(HTML_ID));
    assert_eq!(s.after(3), []);
    assert_eq!(s.next(), Seen::Data(HTML_ID, Some(b"<p>".to_vec()), 2));
    assert_eq!(s.after(4), []);
    // Never answered, and nothing changes: failed after its time. And asked for again.
    assert!(s.handle.clipboard_request(HTML_ID));
    assert_eq!(s.next(), Seen::Data(HTML_ID, None, 2));
    assert!(s.handle.clipboard_request(CF_UNICODETEXT));
    assert_eq!(s.next(), Seen::Data(CF_UNICODETEXT, None, 2));
    let (report, _) = s.end();
    let asked = sent(&report).iter().filter(|m| matches!(m, Message::Clipboard { flags, .. } if flags >> 24 == 2)).count();
    assert_eq!(asked, 4);
}

/// A session that asked for the text of a clipboard which then changed, and was told that
/// the request failed; the new list is there, and the script goes on with `then`.
fn asked_of_an_old_list(then: Vec<Step>) -> Running {
    let list = Step::Sent(clipboard::notify(3, Formats::of(&[Format::Text, Format::Html])));
    let s = start(with_clipboard([vec![Step::UntilClipboardRequests(1), list], then].concat()));
    s.begun();
    assert!(matches!(s.next(), Seen::Caps(_)));
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    assert_eq!(s.after(1), []);
    assert!(matches!(s.next(), Seen::Formats(_)));
    assert!(s.handle.clipboard_request(CF_UNICODETEXT));
    assert_eq!(s.after(2), []);
    assert_eq!(s.next(), Seen::Data(CF_UNICODETEXT, None, 1));
    assert!(matches!(s.next(), Seen::Formats(_)));
    s
}

fn text_of(text: &str) -> Step {
    Step::Sent(clipboard::provide(3, &Clip { text: Some(text.into()), ..Clip::default() }))
}

#[test]
fn an_old_clipboards_late_text_isnt_given_as_the_new_ones() {
    // It comes before the text is asked for again, which then waits for nothing.
    let s = asked_of_an_old_list(vec![text_of("old"), Step::Update(vec![]), Step::UntilClipboardRequests(2), text_of("new")]);
    assert_eq!(s.after(3), []);
    assert!(s.handle.clipboard_request(CF_UNICODETEXT));
    assert_eq!(s.next(), Seen::Data(CF_UNICODETEXT, Some(windows("new")), 2));
    s.end();

    // It comes after: the server is asked again only then.
    let s = asked_of_an_old_list(vec![Step::Update(vec![]), text_of("old"), Step::UntilClipboardRequests(2), text_of("new")]);
    assert!(s.handle.clipboard_request(CF_UNICODETEXT));
    assert_eq!(s.after(3), []);
    assert_eq!(s.next(), Seen::Data(CF_UNICODETEXT, Some(windows("new")), 2));
    s.end();

    // It never comes: the server is asked again after a moment all the same.
    let s = asked_of_an_old_list(vec![Step::UntilClipboardRequests(2), text_of("new")]);
    assert!(s.handle.clipboard_request(CF_UNICODETEXT));
    assert_eq!(s.next(), Seen::Data(CF_UNICODETEXT, Some(windows("new")), 2));
    s.end();
}

#[test]
fn a_server_that_answers_without_what_was_asked_for_has_failed_the_request_at_once() {
    let s = start(with_clipboard(vec![Step::UntilClipboardRequests(1), text_of("not that"), Step::Update(vec![])]));
    s.begun();
    assert!(matches!(s.next(), Seen::Caps(_)));
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    assert_eq!(s.after(1), []);
    assert!(matches!(s.next(), Seen::Formats(_)));
    assert!(s.handle.clipboard_request(HTML_ID));
    assert_eq!(s.after(2), []);
    // Said before the frame that follows the answer: not when the request's time is up.
    assert_eq!(s.after(3), [Seen::Data(HTML_ID, None, 1)]);
    s.end();
}

#[test]
fn an_answer_to_an_earlier_question_isnt_given_as_what_is_wanted_now() {
    let (both, html) = (Formats::of(&[Format::Text, Format::Html]), Formats::of(&[Format::Html]));
    let script = vec![Step::Sent(clipboard::request(3, both)), Step::Update(vec![]), Step::Sent(clipboard::request(3, html)), Step::Update(vec![]), Step::Update(vec![])];
    let s = start(with_clipboard(script));
    s.begun();
    assert!(matches!(s.next(), Seen::Caps(_)));
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    let ours = vec![ClipFormat { id: CF_UNICODETEXT, name: None }, ClipFormat { id: HTML_ID, name: Some(HTML_NAME.into()) }];
    assert!(s.handle.clipboard_offer(ours));
    assert_eq!(s.after(1), []);
    assert!(matches!(s.next(), Seen::Formats(_)));
    assert_eq!(s.after(2), []);
    // Asked for the text; before the answer the server wants the HTML alone. The text
    // that comes now is nobody's, and only then is the HTML asked for.
    assert_eq!(s.next(), Seen::DataRequest(CF_UNICODETEXT));
    assert_eq!(s.after(3), []);
    s.quiet();
    assert!(s.handle.clipboard_respond(Some(windows("text"))));
    assert_eq!(s.next(), Seen::DataRequest(HTML_ID));
    assert!(s.handle.clipboard_respond(Some(b"<b>".to_vec())));
    assert_eq!(s.after(4), []);
    let (report, _) = s.end();
    let given: Vec<Message> = sent(&report).into_iter().filter(|m| matches!(m, Message::Clipboard { flags, .. } if flags >> 24 == 0x10)).collect();
    assert_eq!(given, [Message::Clipboard { flags: 0x1000_0004, content: b"\0\0\0\x03<b>".to_vec() }]);
}

#[test]
fn a_server_that_isnt_told_of_our_clipboard_is_given_its_text() {
    // The Extended Clipboard without "notify" (libvncserver's): text up to the length
    // the server takes unasked goes as it is copied, whole; longer text the old way.
    let takes = Caps { formats: Formats::of(&[Format::Text]), request: true, peek: true, notify: false, provide: true, sizes: [24, 0, 0, 0] };
    let s = start(Server { clipboard: Some(takes), script: vec![Step::Update(vec![]), Step::Update(vec![])], ..Server::default() });
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    let text = || vec![ClipFormat { id: CF_UNICODETEXT, name: None }];
    assert!(s.handle.clipboard_offer(text()));
    assert_eq!(s.next(), Seen::DataRequest(CF_UNICODETEXT));
    assert!(s.handle.clipboard_respond(Some(windows("short €"))));
    assert!(s.handle.clipboard_offer(text()));
    assert_eq!(s.next(), Seen::DataRequest(CF_UNICODETEXT));
    assert!(s.handle.clipboard_respond(Some(windows("longer than it takes: €"))));
    // Longer than such a server takes without closing the connection: said, not sent.
    assert!(s.handle.clipboard_offer(text()));
    assert_eq!(s.next(), Seen::DataRequest(CF_UNICODETEXT));
    assert!(s.handle.clipboard_respond(Some(windows(&"x".repeat(crate::MAX_OUR_CUT_TEXT + 1)))));
    assert_eq!(s.next(), Seen::TextTooLong(crate::MAX_OUR_CUT_TEXT + 1));
    // Copied, and gone before it could be read: nothing to give.
    assert!(s.handle.clipboard_offer(text()));
    assert_eq!(s.next(), Seen::DataRequest(CF_UNICODETEXT));
    assert!(s.handle.clipboard_respond(None));
    assert_eq!(s.after(1), []);
    let (report, _) = s.end();
    let short = "short €\0".as_bytes();
    assert_eq!(
        sent(&report),
        [
            Message::Clipboard { flags: 0x1f00_000f, content: vec![0; 16] },
            Message::Clipboard { flags: 0x1000_0001, content: [&(short.len() as u32).to_be_bytes()[..], short].concat() },
            Message::CutText(b"longer than it takes: ?".to_vec()),
        ]
    );
}

#[test]
fn a_text_copied_there_that_is_too_long_leaves_nothing_to_paste() {
    let long = crate::MAX_CUT_TEXT + 1;
    let script = vec![Step::Update(vec![]), Step::CutText(b"first".to_vec()), Step::CutText(vec![b'a'; long]), Step::Update(vec![]), Step::CutText(b"next".to_vec())];
    let s = start(Server { script, ..Server::default() });
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    let text = || Seen::Formats(vec![ClipFormat { id: CF_UNICODETEXT, name: None }]);
    // The server's clipboard has another text than the first, and none that we have.
    assert_eq!(s.after(1), []);
    assert_eq!([s.next(), s.next(), s.next()], [text(), Seen::Formats(vec![]), Seen::TheirTextTooLong(long)]);
    assert!(s.handle.clipboard_request(CF_UNICODETEXT));
    assert_eq!(s.next(), Seen::Data(CF_UNICODETEXT, None, 2));
    // The next is one like any other.
    assert_eq!(s.after(2), []);
    assert_eq!(s.next(), text());
    assert!(s.handle.clipboard_request(CF_UNICODETEXT));
    assert_eq!(s.next(), Seen::Data(CF_UNICODETEXT, Some(windows("next")), 3));
    s.end();
}

fn monitor(output_id: u32, left: i32, width: i32, height: i32) -> layout::Monitor {
    layout::Monitor {
        output_id,
        left,
        top: 0,
        right: left + width,
        bottom: height,
        primary: left == 0,
        physical_width_mm: 0,
        physical_height_mm: 0,
        orientation: layout::Orientation::Landscape,
        desktop_scale_factor: 100,
        device_scale_factor: 100,
    }
}

#[test]
fn looking_only_sends_nothing_that_changes_the_servers_side() {
    let one = Screen { id: 5, x: 0, y: 0, width: 64, height: 48, flags: 0 };
    let server = Server { screens: Some(vec![one]), script: vec![Step::Update(vec![]), Step::CutText(b"theirs".to_vec()), Step::Update(vec![])], ..Server::default() };
    let s = start_with(server, Options { view_only: true, ..options() }, None);
    s.begun();
    // The server's screens come, and the session still can't take a size: it won't ask.
    assert!(matches!(s.next(), Seen::Screens(_)));
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    assert_eq!(s.handle.capabilities(), Capabilities::NONE);
    // Keys, the pointer, a size, a layout, our clipboard: taken, and none sent.
    assert!(s.handle.send(key(0x1e, 0x61, true)));
    assert!(s.handle.send(key(0x1e, 0, false)));
    assert!(s.handle.send(InputEvent::MouseMove { x: 10, y: 10 }));
    assert!(s.handle.send(InputEvent::SyncLocks { toggle_states: 0b100 }));
    assert!(s.handle.resize_desktop(100, 40));
    assert!(s.handle.clipboard_offer(vec![ClipFormat { id: CF_UNICODETEXT, name: None }]));
    assert_eq!(s.after(1), []);
    // What the server copies is still ours to paste.
    assert!(matches!(&s.after(2)[..], [Seen::Formats(formats)] if formats.len() == 1));
    let (report, _) = s.end();
    assert_eq!(sent(&report), []);
}

#[test]
fn a_clipboard_that_isnt_shared_goes_neither_way() {
    let server = Server { script: vec![Step::Update(vec![]), Step::CutText(b"theirs".to_vec()), Step::Update(vec![])], ..Server::default() };
    let s = start_with(server, Options { clipboard: false, ..options() }, None);
    assert_eq!(s.next(), Seen::Connected(64, 48, "test desktop".into()));
    assert_eq!(s.next(), Seen::Caps(Capabilities::NONE));
    // The surface and the picture: the clipboard is never said to be ready.
    assert_eq!(s.next(), Seen::Frame(None));
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    // Ours isn't offered. Keys still go.
    assert!(s.handle.clipboard_offer(vec![ClipFormat { id: CF_UNICODETEXT, name: None }]));
    assert!(s.handle.send(key(0x1e, 0x61, true)));
    assert!(s.handle.send(key(0x1e, 0, false)));
    assert_eq!(s.after(1), []);
    // The server's text comes before this frame, and nothing is said of it.
    assert_eq!(s.after(2), []);
    let (report, _) = s.end();
    assert_eq!(sent(&report), [Message::Key { keysym: 0x61, down: true }, Message::Key { keysym: 0x61, down: false }]);
}

#[test]
fn the_desktop_takes_our_size_and_our_monitors_where_the_server_has_screens() {
    let one = Screen { id: 5, x: 0, y: 0, width: 64, height: 48, flags: 0 };
    let s = start(Server { screens: Some(vec![one]), ..Server::default() });
    s.begun();
    // The screens come with the first picture: from then on the size can be asked for.
    assert_eq!(s.next(), Seen::Screens(Layout { cause: Cause::Server, outcome: Outcome::Done, width: 64, height: 48, screens: vec![one] }));
    let sizes = Capabilities { resize: true, monitors: true, ..Capabilities::NONE };
    assert_eq!(s.next(), Seen::Caps(sizes));
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    assert_eq!(s.handle.capabilities(), sizes);
    // Of several sizes asked for at once the last is sent; the size it has already, never.
    assert!(s.handle.resize_desktop(64, 48));
    s.quiet();
    let resized = Screen { width: 100, height: 40, ..one };
    assert!(s.handle.resize_desktop(100, 40));
    assert_eq!(s.next(), Seen::Screens(Layout { cause: Cause::Us, outcome: Outcome::Done, width: 100, height: 40, screens: vec![resized] }));
    assert_eq!(s.next(), Seen::Resized(100, 40));
    assert_eq!(s.next(), Seen::Frame(Some(2)));
    // The new surface is empty: what follows is the whole picture.
    assert!(matches!(&s.after(2)[..], [Seen::Screens(l)] if l.cause == Cause::Server));
    // Two monitors side by side, the left one at -80: two screens, the first keeping
    // its number and the second numbered after it.
    let monitors = layout::Layout { monitors: vec![monitor(1, -80, 80, 50), monitor(2, 0, 60, 50)], outputs: vec![], desktop_left: -80, desktop_top: 0, desktop_width: 140, desktop_height: 50 };
    assert!(s.handle.send_layout(&monitors));
    let two = vec![Screen { id: 5, x: 0, y: 0, width: 80, height: 50, flags: 0 }, Screen { id: 6, x: 80, y: 0, width: 60, height: 50, flags: 0 }];
    assert_eq!(s.next(), Seen::Screens(Layout { cause: Cause::Us, outcome: Outcome::Done, width: 140, height: 50, screens: two.clone() }));
    assert_eq!(s.next(), Seen::Resized(140, 50));
    assert_eq!(s.next(), Seen::Frame(Some(4)));
    assert!(matches!(&s.after(4)[..], [Seen::Screens(l)] if l.screens == two));
    let (report, canvas) = s.end();
    assert_eq!(
        sent(&report),
        [Message::SetDesktopSize { width: 100, height: 40, screens: vec![resized] }, Message::SetDesktopSize { width: 140, height: 50, screens: two }]
    );
    assert_eq!(requests(&report), [(false, 64, 48), (false, 100, 40), (false, 140, 50)]);
    assert!(canvas.bgra == report.framebuffer, "the picture differs from the server's");
}

/// A server of one screen that answers a new size once it was asked for `after` of them,
/// with `status`; and a session that has its first picture.
fn slow_to_resize(after: usize, status: u16) -> (Running, Screen) {
    let one = Screen { id: 5, x: 0, y: 0, width: 64, height: 48, flags: 0 };
    let s = start(Server { screens: Some(vec![one]), resize_after: after, resize_status: status, ..Server::default() });
    s.begun();
    assert!(matches!([s.next(), s.next()], [Seen::Screens(_), Seen::Caps(_)]));
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    (s, one)
}

fn asked_sizes(report: &Report) -> Vec<(u16, u16)> {
    let size = |m: &Message| if let Message::SetDesktopSize { width, height, .. } = m { Some((*width, *height)) } else { None };
    report.messages.iter().filter_map(size).collect()
}

#[test]
fn the_size_it_has_is_asked_for_while_another_is_on_its_way() {
    let (s, one) = slow_to_resize(2, 0);
    // A window made larger, and put back before the server has answered.
    assert!(s.handle.resize_desktop(100, 40));
    s.quiet();
    assert!(s.handle.resize_desktop(64, 48));
    let mut seen = Vec::new();
    while seen.iter().filter(|e| matches!(e, Seen::Resized(..))).count() < 2 {
        seen.push(s.next());
    }
    let at = |width, height| Seen::Screens(Layout { cause: Cause::Us, outcome: Outcome::Done, width, height, screens: vec![Screen { width, height, ..one }] });
    let sizes: Vec<_> = seen.into_iter().filter(|e| !matches!(e, Seen::Frame(_))).collect();
    assert_eq!(sizes, [at(100, 40), Seen::Resized(100, 40), at(64, 48), Seen::Resized(64, 48)]);
    // Both are answered: the size it has isn't asked for again.
    assert!(s.handle.resize_desktop(64, 48));
    assert!(matches!(s.next(), Seen::Frame(_)));
    s.quiet();
    assert_eq!(asked_sizes(&s.end().0), [(100, 40), (64, 48)]);
}

#[test]
fn a_layout_on_its_way_counts_as_a_size() {
    let (s, _) = slow_to_resize(3, 0);
    let monitors = layout::Layout { monitors: vec![monitor(1, 0, 80, 50)], outputs: vec![], desktop_left: 0, desktop_top: 0, desktop_width: 80, desktop_height: 50 };
    assert!(s.handle.send_layout(&monitors));
    assert!(s.handle.resize_desktop(64, 48));
    // A server that never answers gets what is asked of it, once each time.
    s.quiet();
    assert_eq!(asked_sizes(&s.end().0), [(80, 50), (64, 48)]);
}

#[test]
fn a_size_the_server_refused_isnt_on_its_way() {
    // Out of resources, and an invalid layout: the desktop has the size it had.
    for status in [2, 3] {
        let (s, _) = slow_to_resize(1, status);
        assert!(s.handle.resize_desktop(100, 40));
        assert!(matches!(s.next(), Seen::Screens(l) if l.cause == Cause::Us && l.outcome != Outcome::Done));
        assert_eq!(s.next(), Seen::Frame(Some(2)));
        assert!(s.handle.resize_desktop(64, 48));
        s.quiet();
        assert_eq!(asked_sizes(&s.end().0), [(100, 40)]);
    }
}

#[test]
fn a_size_passed_on_is_still_on_its_way() {
    let (s, _) = slow_to_resize(1, 4);
    assert!(s.handle.resize_desktop(100, 40));
    assert!(matches!(s.next(), Seen::Screens(l) if l.outcome == Outcome::Forwarded));
    assert_eq!(s.next(), Seen::Frame(Some(2)));
    assert!(s.handle.resize_desktop(64, 48));
    assert!(matches!(s.next(), Seen::Screens(l) if l.outcome == Outcome::Forwarded));
    assert_eq!(asked_sizes(&s.end().0), [(100, 40), (64, 48)]);
}

#[test]
fn a_desktop_larger_than_we_draw_isnt_asked_for() {
    let one = Screen { id: 5, x: 0, y: 0, width: 64, height: 48, flags: 0 };
    let s = start(Server { screens: Some(vec![one]), script: vec![Step::Update(vec![])], ..Server::default() });
    s.begun();
    assert!(matches!([s.next(), s.next()], [Seen::Screens(_), Seen::Caps(_)]));
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    // Each side is one we take, and the pixels are too many: as a window's size, and as
    // two monitors side by side. The server would grant it, and the session end.
    assert!(s.handle.resize_desktop(16384, 4320));
    let monitors = layout::Layout { monitors: vec![monitor(1, 0, 8192, 4320), monitor(2, 8192, 8192, 4320)], outputs: vec![], desktop_left: 0, desktop_top: 0, desktop_width: 16384, desktop_height: 4320 };
    assert!(s.handle.send_layout(&monitors));
    assert_eq!(s.after(1), []);
    assert_eq!(sent(&s.end().0), []);
}

#[test]
fn a_server_that_forbids_a_new_size_is_asked_once() {
    let one = Screen { id: 5, x: 0, y: 0, width: 64, height: 48, flags: 0 };
    let s = start(Server { screens: Some(vec![one]), resize_status: 1, ..Server::default() });
    s.begun();
    assert!(matches!(s.next(), Seen::Screens(_)));
    assert_eq!(s.next(), Seen::Caps(Capabilities { resize: true, monitors: true, ..Capabilities::NONE }));
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    // A server without the extension would have got nothing; this one says no.
    assert!(s.handle.resize_desktop(100, 40));
    assert!(matches!(s.next(), Seen::Screens(l) if l.outcome == Outcome::Prohibited));
    assert_eq!(s.next(), Seen::Caps(Capabilities::NONE));
    assert_eq!(s.next(), Seen::Frame(Some(2)));
    assert!(s.handle.resize_desktop(90, 40));
    s.quiet();
    let (report, canvas) = s.end();
    assert_eq!(sent(&report), [Message::SetDesktopSize { width: 100, height: 40, screens: vec![Screen { width: 100, height: 40, ..one }] }]);
    assert!(canvas.bgra == report.framebuffer);
}

#[test]
fn a_size_asked_of_a_server_without_screens_is_dropped() {
    let s = start(Server { script: vec![Step::Update(vec![])], ..Server::default() });
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    assert!(s.handle.resize_desktop(100, 40));
    let monitors = layout::Layout { monitors: vec![monitor(1, 0, 80, 50)], outputs: vec![], desktop_left: 0, desktop_top: 0, desktop_width: 80, desktop_height: 50 };
    assert!(s.handle.send_layout(&monitors));
    assert_eq!(s.after(1), []);
    assert_eq!(sent(&s.end().0), []);
}

#[test]
fn pointer_shapes_are_made_shown_and_freed() {
    let shape = |seed: u8| vec![seed, 2, 3, 255, 4, 5, 6, 0, 7, 8, 9, 255, 10, 11, 12, 255, 13, 14, 15, 0, 16, 17, 18, 255];
    let server = Server {
        script: vec![
            Step::Update(vec![Draw::Cursor { hot: (2, 1), width: 3, height: 2, bgra: shape(1) }]),
            Step::Update(vec![Draw::CursorAlpha { hot: (9, 9), width: 2, height: 3, rgba: shape(2) }]),
            Step::Update(vec![Draw::Cursor { hot: (0, 0), width: 0, height: 0, bgra: vec![] }]),
        ],
        ..Server::default()
    };
    let s = start(server);
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    let said = |seen: Vec<Seen>| seen.into_iter().map(|s| if let Seen::Pointer(p) = s { p } else { panic!("{s:?}") }).collect::<Vec<_>>();
    assert_eq!(said(s.after(1)), ["new 1: 3×2 pointing at 2,1", "set 1"]);
    assert_eq!(said(s.after(2)), ["new 2: 2×3 pointing at 1,2", "set 2", "free 1"]);
    assert_eq!(said(s.after(3)), ["hidden", "free 2"]);
    s.end();
}

#[test]
fn a_session_ends_with_who_ended_it_and_why() {
    // The server hangs up between two messages.
    let s = start(Server { script: vec![Step::Update(vec![]), Step::Close], ..Server::default() });
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    assert!(s.handle.ack_frame(1));
    assert_eq!(s.next(), Seen::Frame(Some(2)));
    assert_eq!(s.next(), Seen::Ended(EndReason::Server { note: None, unexpected: true }));
    // (Told the end, the callers are told no command is taken.)
    while !s.handle.is_finished() {
        std::thread::yield_now();
    }
    assert!(!s.handle.ack_frame(2) && !s.handle.send(InputEvent::Pause) && !s.handle.resize_desktop(1, 1));
    s.ended();

    // It breaks the protocol: the error, in the user's words.
    let s = start(Server { fault: Some(Fault::UnknownMessage), ..Server::default() });
    s.begun();
    let said = "the server didn't follow the RFB protocol: a message of type 250, which is none of RFB's own and of no extension it confirmed";
    assert_eq!(s.next(), Seen::Ended(EndReason::Error(said.into())));
    // The server sees us hang up at once, with the handle still held.
    let began = std::time::Instant::now();
    s.served.join().unwrap();
    assert!(began.elapsed() < Duration::from_secs(2));
    Box::new(s.handle).join();

    // The sign-in: a wrong password is the server's refusal, no password at all is the user's own end.
    let locked = || Server { security: vec![2], password: Some(b"secret".to_vec()), ..Server::default() };
    let s = start_with(locked(), options(), Some("wrong"));
    assert_eq!(s.next(), Seen::Asked(2, false));
    assert!(matches!(s.next(), Seen::Ended(EndReason::Error(said)) if said.starts_with("the server didn't accept the sign-in")));
    let s = start_with(locked(), options(), None);
    assert_eq!(s.next(), Seen::Asked(2, false));
    assert_eq!(s.next(), Seen::Ended(EndReason::Local));
    let s = start_with(locked(), options(), Some("secret"));
    assert_eq!(s.next(), Seen::Asked(2, false));
    s.begun();
    s.end();
}

#[test]
fn disconnect_ends_a_sign_in_that_waits_and_a_session_in_the_middle_of_an_update() {
    // A server that never says a word.
    let (ours, theirs) = Server::pair();
    let (tx, seen) = mpsc::channel();
    let handle = Session::start(ours, options(), Recorder { tx, canvas: Arc::default(), password: None, later: vec![] }).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let began = std::time::Instant::now();
    handle.disconnect();
    assert_eq!(seen.recv_timeout(Duration::from_secs(5)).unwrap(), Seen::Ended(EndReason::Local));
    Box::new(handle).join();
    assert!(began.elapsed() < Duration::from_secs(2));
    drop(theirs);

    // A server, by hand, that signs us in, begins an update and stops in its pixels.
    let (ours, mut theirs) = Server::pair();
    let server = std::thread::spawn(move || {
        use std::io::{Read, Write};
        let mut twelve = [0; 12];
        theirs.write_all(b"RFB 003.008\n").unwrap();
        theirs.read_exact(&mut twelve).unwrap();
        // One security type, None; our choice of it; the result; ClientInit; ServerInit.
        theirs.write_all(&[1, 1]).unwrap();
        theirs.read_exact(&mut twelve[..1]).unwrap();
        theirs.write_all(&[0, 0, 0, 0]).unwrap();
        theirs.read_exact(&mut twelve[..1]).unwrap();
        theirs.write_all(&[&[0u8, 64, 0, 48][..], &crate::PixelFormat::BGRX.bytes(), &[0, 0, 0, 1, b'x']].concat()).unwrap();
        // An update of one Raw rectangle of 10×10, and a quarter of its pixels.
        theirs.write_all(&[&[0u8, 0, 0, 1, 0, 0, 0, 0, 0, 10, 0, 10, 0, 0, 0, 0][..], &[7; 100]].concat()).unwrap();
        // Then silence, until the client hangs up.
        let mut sink = Vec::new();
        let _ = theirs.read_to_end(&mut sink);
    });
    let (tx, seen) = mpsc::channel();
    let handle = Session::start(ours, options(), Recorder { tx, canvas: Arc::default(), password: None, later: vec![] }).unwrap();
    let next = || seen.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(next(), Seen::Connected(64, 48, "x".into()));
    assert_eq!((next(), next(), next()), (Seen::Caps(Capabilities::NONE), Seen::Frame(None), Seen::ClipReady));
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err(), "the update isn't whole");
    // Dropping the handle ends the session and waits for its thread.
    drop(handle);
    assert_eq!(next(), Seen::Ended(EndReason::Local));
    server.join().unwrap();
}

#[test]
fn a_server_that_stands_still_in_the_handshake_is_given_up() {
    use std::io::{Read, Write};
    let patience = Patience { greeting: Duration::from_millis(200), sign_in: Duration::from_millis(300) };
    let ended = |says: &'static [u8], security: Vec<&'static [u8]>| {
        let (ours, mut theirs) = Server::pair();
        let (tx, seen) = mpsc::channel();
        let opts = Options { patience, host: "there".into(), ..options() };
        let handle = Session::start(ours, opts, Recorder { tx, canvas: Arc::default(), password: None, later: vec![] }).unwrap();
        theirs.write_all(says).unwrap();
        for more in security {
            // (Our version, then our choice.)
            theirs.read_exact(&mut [0; 12]).unwrap();
            theirs.write_all(more).unwrap();
        }
        let said = seen.recv_timeout(Duration::from_secs(5)).expect("the session waits for ever");
        Box::new(handle).join();
        let Seen::Ended(EndReason::Error(said)) = said else { panic!("{said:?}") };
        said
    };
    // Nothing at all: a port where something else waits for us to speak.
    assert_eq!(ended(b"", vec![]), "the server took the connection and then sent nothing for 1 seconds");
    // Its version and no more, and half a list of security types; and VeNCrypt up to
    // the TLS handshake, which nobody answers.
    let still = "the server stopped answering during the sign-in: nothing came from it for 1 seconds";
    assert_eq!(ended(b"RFB 003.008\n", vec![]), still);
    assert_eq!(ended(b"RFB 003.008\n", vec![&[3, 1]]), still);
    let vencrypt: &[u8] = &[1, 19, 0, 2, 0, 1, 0, 0, 1, 4, 1];
    assert_eq!(ended(b"RFB 003.008\n", vec![vencrypt]), still);
}

#[test]
fn the_sign_ins_limit_is_not_the_sessions() {
    // A session that looks for no dead link waits for as long as it takes, though its
    // sign-in had a limit: here a picture that comes a piece at a time, the pauses
    // longer than that limit.
    let script = vec![Step::Update(vec![]), Step::Link(Some((4096, Duration::from_millis(400)))), picture(5)];
    let opts = Options { patience: Patience { sign_in: Duration::from_millis(200), ..Patience::USUAL }, ..options() };
    let s = start_with(Server { script, ..Server::default() }, opts, None);
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    assert_eq!(s.after(1), []);
    assert_eq!(s.after(2), []);
    s.end();
}

#[test]
fn the_session_runs_inside_tls_and_says_so() {
    use crate::security::vencrypt::X509_NONE;
    use crate::testserver::Identity;
    let (identity, authority) = Identity::with_authority("rfb.test");
    let server = Server { security: vec![19], vencrypt: vec![X509_NONE], identity: Some(identity), script: vec![Step::Update(vec![Draw::Raw { x: 0, y: 0, width: 64, height: 48, seed: 3 }])], ..Server::default() };
    let opts = Options { host: "rfb.test".into(), roots: vec![authority.certificate], ..options() };
    let s = start_with(server, opts, None);
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    // Records hold more than one message: what TLS has read ahead is not waited for.
    assert_eq!(s.after(1), []);
    assert_eq!(s.handle.stats().transport, "TLS");
    let (report, canvas) = s.end();
    assert!(canvas.bgra == report.framebuffer);
}

/// `server` on a port of this machine, for one client: the port, and its report.
fn listening(server: Server) -> (u16, JoinHandle<Report>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    (port, std::thread::spawn(move || server.run(accepted(&listener))))
}

/// The next connection to `listener`, which gives up after ten seconds of silence, as
/// [`Server::pair`]'s do: a test that would hang fails instead.
fn accepted(listener: &TcpListener) -> TcpStream {
    let (stream, _) = listener.accept().unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    stream.set_write_timeout(Some(Duration::from_secs(10))).unwrap();
    stream
}

/// A session that makes its own connection, and what it tells.
fn connecting(make: impl FnOnce(Options, Recorder) -> std::io::Result<SessionHandle>) -> (SessionHandle, mpsc::Receiver<Seen>, Arc<Mutex<Canvas>>) {
    let (tx, seen) = mpsc::channel();
    let canvas = Arc::new(Mutex::new(Canvas::default()));
    let handle = make(options(), Recorder { tx, canvas: canvas.clone(), password: None, later: vec![] }).unwrap();
    (handle, seen, canvas)
}

#[test]
fn a_session_makes_its_own_connection_by_name() {
    let server = Server { script: vec![Step::Update(vec![Draw::Raw { x: 0, y: 0, width: 64, height: 48, seed: 5 }])], ..Server::default() };
    let (port, served) = listening(server);
    // Where "localhost" is ::1 first, nothing listens there, and 127.0.0.1 is next.
    let (handle, seen, canvas) = connecting(|opts, recorder| Session::connect("localhost", port, Duration::from_secs(5), opts, recorder));
    let s = Running { handle, seen, canvas, served };
    assert_eq!(s.next(), Seen::Reached(port));
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    assert_eq!(s.handle.stats().transport, "TCP");
    assert!(s.handle.stats().bytes_in > 64 * 48 * 4);
    let (report, canvas) = s.end();
    assert!(canvas.bgra == report.framebuffer);
}

#[test]
fn a_server_that_cant_be_reached_is_said_in_words() {
    let ended = |host: &str, port: u16| {
        let (handle, seen, _) = connecting(|opts, recorder| Session::connect(host, port, Duration::from_secs(5), opts, recorder));
        let reason = match seen.recv_timeout(Duration::from_secs(30)).expect("the session said nothing") {
            Seen::Ended(EndReason::Error(text)) => text,
            other => panic!("not an error: {other:?}"),
        };
        // Nothing follows, and no command is taken.
        Box::new(handle).join();
        assert!(seen.try_recv().is_err());
        reason
    };
    // A port nobody listens on, and which no other test is given meanwhile: our own end
    // of a connection has it.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let held = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let port = held.local_addr().unwrap().port();
    assert_eq!(ended("127.0.0.1", port), format!("no connection to 127.0.0.1, port {port}: nothing listens there"));
    // A name that is none: a label too long for any (no resolver is asked).
    let name = format!("{}.invalid", "a".repeat(64));
    let said = ended(&name, 5900);
    assert!(said.starts_with(&format!("the name {name} couldn't be looked up (")) && !said.contains("failed to lookup"), "{said}");
    // What isn't to be shown isn't: the name is a file's.
    let said = ended("bad\u{1b}[31m name", 5900);
    assert!(said.starts_with("the name bad[31m name couldn't be looked up ("), "{said}");
}

#[test]
fn a_connection_still_being_made_is_given_up_at_once() {
    // A way to the server that never arrives, until the test lets it go.
    let (release, held) = mpsc::channel::<()>();
    let (handle, seen, _) = connecting(|opts, recorder| {
        Session::connect_by(
            move || {
                let _ = held.recv();
                Err(crate::Error::Closed("a connection nobody waits for"))
            },
            opts,
            recorder,
        )
    });
    // Commands are taken meanwhile, and nothing is told.
    assert!(handle.send(InputEvent::MouseMove { x: 1, y: 1 }) && handle.show_output(true));
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
    assert!(!handle.is_finished());
    let asked = Instant::now();
    handle.disconnect();
    assert_eq!(seen.recv_timeout(Duration::from_secs(5)).unwrap(), Seen::Ended(EndReason::Local));
    Box::new(handle).join();
    assert!(asked.elapsed() < Duration::from_secs(2), "{:?}", asked.elapsed());
    drop(release);
}

#[test]
fn what_was_asked_while_connecting_is_done_once_connected() {
    let server = Server { script: vec![Step::Update(vec![Draw::Raw { x: 0, y: 0, width: 64, height: 48, seed: 5 }])], ..Server::default() };
    let (port, served) = listening(server);
    let (go, wait) = mpsc::channel::<()>();
    let (handle, seen, canvas) = connecting(|opts, recorder| {
        Session::connect_by(
            move || {
                let _ = wait.recv();
                Ok(std::net::TcpStream::connect(("127.0.0.1", port))?)
            },
            opts,
            recorder,
        )
    });
    assert!(handle.send(InputEvent::MouseMove { x: 10, y: 20 }));
    go.send(()).unwrap();
    let s = Running { handle, seen, canvas, served };
    assert_eq!(s.next(), Seen::Reached(port));
    s.begun();
    // The update is read after the commands are taken.
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    let (report, _) = s.end();
    assert_eq!(sent(&report), [Message::Pointer { buttons: 0, x: 10, y: 20 }]);
}

#[test]
fn a_sign_in_turned_down_is_tried_again_on_a_new_connection() {
    // One port, three connections: each is a server that wants "sesame12".
    let locked = || Server { security: vec![2], password: Some(b"sesame12".to_vec()), ..Server::default() };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = std::thread::spawn(move || (0..3).map(|_| locked().run(accepted(&listener))).collect::<Vec<Report>>());
    let (tx, seen) = mpsc::channel();
    let recorder = Recorder { tx, canvas: Arc::default(), password: Some("wrong"), later: vec!["wrong too", "sesame12"] };
    let handle = Session::connect("127.0.0.1", port, Duration::from_secs(5), options(), recorder).unwrap();
    let next = || seen.recv_timeout(Duration::from_secs(5)).expect("the session said nothing for five seconds");
    let refused = || Seen::Again("Authentication failed".into());
    // Each try is a connection of its own, with the sign-in's questions asked again.
    assert_eq!([next(), next(), next()], [Seen::Reached(port), Seen::Asked(2, false), refused()]);
    assert_eq!([next(), next(), next()], [Seen::Reached(port), Seen::Asked(2, false), refused()]);
    assert_eq!([next(), next()], [Seen::Reached(port), Seen::Asked(2, false)]);
    assert_eq!(next(), Seen::Connected(64, 48, "test desktop".into()));
    handle.disconnect();
    Box::new(handle).join();
    let reports = served.join().unwrap();
    assert_eq!(reports.iter().map(|r| r.signed_in).collect::<Vec<_>>(), [Some(false), Some(false), Some(true)]);

    // With nobody to say "again", the server's "no" ends the session, as it does on a
    // stream that was given to it.
    let (port, served) = listening(locked());
    let (tx, seen) = mpsc::channel();
    let recorder = Recorder { tx, canvas: Arc::default(), password: Some("wrong"), later: vec![] };
    let handle = Session::connect("127.0.0.1", port, Duration::from_secs(5), options(), recorder).unwrap();
    let next = || seen.recv_timeout(Duration::from_secs(5)).expect("the session said nothing for five seconds");
    assert_eq!([next(), next()], [Seen::Reached(port), Seen::Asked(2, false)]);
    assert_eq!(next(), Seen::Ended(EndReason::Error("the server didn't accept the sign-in: Authentication failed".into())));
    Box::new(handle).join();
    assert_eq!(served.join().unwrap().signed_in, Some(false));

    // A session given up at the question of a later try ends as the user's own.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = std::thread::spawn(move || (0..2).map(|_| locked().run(accepted(&listener))).collect::<Vec<Report>>());
    let (tx, seen) = mpsc::channel();
    struct GivesUp(Recorder);
    impl Ask for GivesUp {
        fn credentials(&mut self, security: u8, name: bool) -> Option<Credentials> {
            let given = self.0.credentials(security, name);
            // The second time, nothing is typed.
            self.0.password = None;
            given
        }
        fn certificate(&mut self, _: &Certificate) -> bool {
            false
        }
        fn server_key(&mut self, _: &ServerKey) -> bool {
            false
        }
        fn again(&mut self, _: &str) -> bool {
            true
        }
    }
    impl Handler for GivesUp {
        fn disconnected(&mut self, reason: EndReason) {
            self.0.disconnected(reason);
        }
    }
    let recorder = GivesUp(Recorder { tx, canvas: Arc::default(), password: Some("wrong"), later: vec![] });
    let handle = Session::connect("127.0.0.1", port, Duration::from_secs(5), options(), recorder).unwrap();
    let next = || seen.recv_timeout(Duration::from_secs(5)).expect("the session said nothing for five seconds");
    assert_eq!([next(), next()], [Seen::Asked(2, false), Seen::Asked(2, false)]);
    assert_eq!(next(), Seen::Ended(EndReason::Local));
    Box::new(handle).join();
    assert_eq!(served.join().unwrap().iter().map(|r| r.signed_in).collect::<Vec<_>>(), [Some(false), None]);
}

/// A desktop whose whole picture, and each update of [`big`], weighs enough to say
/// something of the link ([`crate::follow::EVIDENCE`]).
const WIDE: (u16, u16) = (80, 64);
fn big(seed: u32) -> Step {
    Step::Update(vec![Draw::Raw { x: 0, y: 0, width: 80, height: 60, seed }])
}
/// A link on which either takes four pauses of this long to arrive, at the least.
fn slow(pause: u64) -> Step {
    Step::Link(Some((4096, Duration::from_millis(pause))))
}
/// The quality follows the link, judged a tenth of a second at a time.
fn following() -> Options {
    Options { follow: Some(Duration::from_millis(100)), ..options() }
}
/// What a session on that desktop says first, up to its first whole picture.
#[track_caller]
fn begun_wide(s: &Running) {
    assert_eq!(s.next(), Seen::Connected(80, 64, "test desktop".into()));
    assert_eq!(s.next(), Seen::Caps(Capabilities::NONE));
    assert_eq!(s.next(), Seen::Frame(None));
    assert_eq!(s.next(), Seen::ClipReady);
    assert_eq!(s.next(), Seen::Frame(Some(1)));
}
fn encodings(report: &Report) -> Vec<&Vec<i32>> {
    report.messages.iter().filter_map(|m| if let Message::SetEncodings(list) = m { Some(list) } else { None }).collect()
}
/// The JPEG quality a SetEncodings asks for.
fn jpeg_of(list: &[i32]) -> Option<i32> {
    list.iter().find(|e| (-32..=-23).contains(*e)).map(|e| e + 32)
}

#[test]
fn the_quality_goes_down_on_a_slow_link_and_up_again_once_updates_arrive_in_time() {
    use crate::follow::{Levels, Why};
    // With a server that has fences, and with one that hasn't.
    for fence in [false, true] {
        // An update takes its time; then, with JPEG asked for, the link is quick (as if
        // the pictures had become small), an update every 150 ms.
        let mut script = vec![slow(25), big(1), Step::UntilEncodings(2), Step::Link(None)];
        script.extend((2..=40).flat_map(|seed| [Step::Pause(Duration::from_millis(150)), big(seed)]));
        let s = start_with(Server { width: WIDE.0, height: WIDE.1, fence, script, ..Server::default() }, following(), None);
        begun_wide(&s);
        // The whole picture was slow too, and decided nothing: it is no ordinary update.
        assert_eq!(s.after(1), []);
        // Slow: some JPEG quality, as far down as the time it took says.
        let Seen::Quality(levels, why, refresh) = s.next() else { panic!("the quality was due to change") };
        assert!(levels.jpeg.is_some() && why == Why::Slow && !refresh, "{levels:?} {why:?}");
        // (20 kB in 100 ms or more: under 2 Mbit/s.)
        let stats = s.handle.stats();
        assert!((1..2000).contains(&stats.bandwidth_kbps), "{stats:?}");
        // In time now, window after window: up, until it is exact again, and with each
        // step up the whole picture.
        let (mut id, mut ups) = (2, 0);
        loop {
            assert!(id < 38, "updates arrived in time three dozen times, and the quality isn't exact again");
            let seen = s.after(id);
            id += 1;
            match seen[..] {
                [] => {}
                [Seen::Quality(Levels { jpeg: None, compress: None, hextile: false }, Why::Quick | Why::Try, true)] => break,
                [Seen::Quality(Levels { jpeg: Some(_), .. }, Why::Quick | Why::Try, true)] => ups += 1,
                _ => panic!("only steps up were due, and this came: {seen:?}"),
            }
        }
        // Three windows at the least. Without fences one more update first: it may
        // have been on its way when the levels changed.
        assert!(id >= if fence { 6 } else { 7 }, "exact again after {} updates in time (fences: {fence})", id - 2);
        // The update that was coming, and the whole picture that was asked for.
        assert_eq!(s.next(), Seen::Frame(Some(id + 1)));
        // (Updates that came sooner than the link was known to bring them: it is faster.)
        assert!(s.handle.stats().bandwidth_kbps > stats.bandwidth_kbps, "{:?}", s.handle.stats());
        let (report, canvas) = s.end();
        let lists = encodings(&report);
        assert_eq!(lists.len(), 3 + ups, "{lists:?}");
        assert_eq!(jpeg_of(lists[1]), levels.jpeg.map(i32::from));
        assert_eq!((jpeg_of(lists[0]), lists.last()), (None, Some(&lists[0])));
        // All of the picture at the start, and with each step up.
        assert_eq!(requests(&report).iter().filter(|r| !r.0).count(), 2 + ups);
        assert!(canvas.bgra == report.framebuffer, "the picture differs from the server's");
        // Behind each change of levels, a fence of ours where the server has them: its
        // answer says that what was made before the change has come.
        let fences = report.messages.iter().filter(|m| matches!(m, Message::Fence { flags, payload } if flags & crate::fence::REQUEST != 0 && payload.first() == Some(&b'q'))).count();
        assert_eq!(fences, if fence { 2 + ups } else { 0 });
    }
}

#[test]
fn what_came_as_jpeg_is_asked_for_again_exact_once_no_more_of_it_comes() {
    use crate::decode::picture::tests::{gradient, JPEG_420, SIZE};
    use crate::repair::Told;
    let (width, height) = (SIZE.0 as u16, SIZE.1 as u16);
    let shows: Vec<[u8; 3]> = (0..SIZE.0 * SIZE.1).map(|i| gradient(i % SIZE.0, i / SIZE.0)).collect();
    let body = [&[0x90][..], &crate::testserver::compact(JPEG_420.len()), JPEG_420].concat();
    let jpeg = |x, y| Draw::Sent { x, y, width, height, encoding: 7, body: body.clone(), shows: shows.clone() };
    // With a server that has fences, and with one that hasn't.
    for fence in [false, true] {
        // A JPEG picture at one place five times over, a moment apart (a film), and then
        // one at another place, lower and to the right. Then nothing.
        let mut script: Vec<Step> = (0..5).flat_map(|_| [Step::Update(vec![jpeg(3, 2)]), Step::Pause(Duration::from_millis(20))]).collect();
        script.push(Step::Update(vec![jpeg(70, 50)]));
        let opts = Options { jpeg: Some(6), repair: Some(Duration::from_millis(400)), ..options() };
        let s = start_with(Server { width: 128, height: 96, fence, script, ..Server::default() }, opts, None);
        assert_eq!(s.next(), Seen::Connected(128, 96, "test desktop".into()));
        assert_eq!((s.next(), s.next(), s.next(), s.next()), (Seen::Caps(Capabilities::NONE), Seen::Frame(None), Seen::ClipReady, Seen::Frame(Some(1))));
        // While JPEG keeps coming, nothing is asked for again.
        for id in 1..=6 {
            assert_eq!(s.after(id), [], "after frame {id}");
        }
        // Still now. The first picture's squares (of 16 pixels: 4 across, 3 down), then
        // the other's, which lie under none of the first: each asked for, each answered
        // exact, and the second asked for as soon as the first has come.
        assert_eq!(s.next(), Seen::Repair(Told::Asked((0, 0, 64, 48), 24)));
        assert_eq!(s.next(), Seen::Frame(Some(8)));
        assert!(matches!(s.next(), Seen::Repair(Told::Came(_, 12))));
        assert_eq!(s.next(), Seen::Repair(Told::Asked((64, 48, 64, 48), 12)));
        assert_eq!(s.next(), Seen::Frame(Some(9)));
        assert!(matches!(s.next(), Seen::Repair(Told::Came(_, 0))));
        // And that is all: nothing on screen is as JPEG left it.
        s.quiet();
        s.quiet();
        let (report, canvas) = s.end();
        assert!(canvas.bgra == report.framebuffer, "the picture differs from the server's");
        // No JPEG quality named while the pieces are asked for, and the one that was
        // chosen again after them.
        let lists = encodings(&report);
        assert_eq!(lists.iter().map(|l| jpeg_of(l)).collect::<Vec<_>>(), [Some(6), None, Some(6)]);
        let parts: Vec<_> = report.messages.iter().filter_map(|m| if let Message::UpdateRequest { incremental: false, x, y, width, height } = m { Some((*x, *y, *width, *height)) } else { None }).collect();
        assert_eq!(parts, [(0, 0, 128, 96), (0, 0, 64, 48), (64, 48, 64, 48)]);
        // The order the server saw: the levels, the two pieces, the levels again.
        let order: Vec<_> = report.messages.iter().filter(|m| matches!(m, Message::SetEncodings(_) | Message::UpdateRequest { incremental: false, .. })).map(|m| matches!(m, Message::SetEncodings(_))).collect();
        assert_eq!(order, [true, false, true, false, false, true]);
    }
}

#[test]
fn a_picture_that_is_exact_or_a_session_that_wasnt_asked_to_repairs_nothing() {
    use crate::decode::picture::tests::{gradient, JPEG_420, SIZE};
    let (width, height) = (SIZE.0 as u16, SIZE.1 as u16);
    let shows: Vec<[u8; 3]> = (0..SIZE.0 * SIZE.1).map(|i| gradient(i % SIZE.0, i / SIZE.0)).collect();
    let body = [&[0x90][..], &crate::testserver::compact(JPEG_420.len()), JPEG_420].concat();
    let jpeg = Draw::Sent { x: 3, y: 2, width, height, encoding: 7, body, shows };
    let raw = Draw::Raw { x: 0, y: 0, width: 64, height: 48, seed: 9 };
    let quiet = Some(Duration::from_millis(50));
    // JPEG, and no repair asked for; JPEG that exact pixels have covered since.
    for (repair, script) in [(None, vec![Step::Update(vec![jpeg.clone()])]), (quiet, vec![Step::Update(vec![jpeg.clone()]), Step::Update(vec![raw])])] {
        let updates = script.len() as u32;
        let s = start_with(Server { width: 128, height: 96, script, ..Server::default() }, Options { jpeg: Some(6), repair, ..options() }, None);
        assert_eq!(s.next(), Seen::Connected(128, 96, "test desktop".into()));
        assert_eq!((s.next(), s.next(), s.next(), s.next()), (Seen::Caps(Capabilities::NONE), Seen::Frame(None), Seen::ClipReady, Seen::Frame(Some(1))));
        for id in 1..=updates {
            assert_eq!(s.after(id), []);
        }
        s.quiet();
        s.quiet();
        let (report, _) = s.end();
        assert_eq!(encodings(&report).len(), 1);
        assert_eq!(requests(&report).iter().filter(|r| !r.0).count(), 1);
    }
}

#[test]
fn a_lower_quality_that_brings_nothing_is_taken_back() {
    // Slow, and six times slower still once JPEG is asked for: it isn't the pictures'
    // weight.
    let script = vec![slow(25), big(1), Step::UntilEncodings(2), slow(150), big(2), big(3), Step::Link(None)];
    let s = start_with(Server { width: WIDE.0, height: WIDE.1, script, ..Server::default() }, following(), None);
    begun_wide(&s);
    assert_eq!(s.after(1), []);
    let Seen::Quality(levels, why, _) = s.next() else { panic!("the quality was due to change") };
    assert!(levels.jpeg.is_some() && why == crate::follow::Why::Slow, "{levels:?} {why:?}");
    // The update that may have been on its way says nothing; the one after it does.
    assert_eq!(s.after(2), []);
    assert_eq!(s.after(3), []);
    assert_eq!(s.next(), Seen::Quality(crate::follow::Levels::default(), crate::follow::Why::NoGain, true));
    // The whole picture again.
    assert_eq!(s.next(), Seen::Frame(Some(5)));
    let (report, canvas) = s.end();
    assert!(report.played);
    let lists = encodings(&report);
    assert_eq!(lists.iter().map(|l| jpeg_of(l).is_some()).collect::<Vec<_>>(), [false, true, false]);
    assert_eq!(requests(&report).iter().map(|r| r.0).collect::<Vec<_>>(), [false, true, true, true, false]);
    assert!(canvas.bgra == report.framebuffer, "the picture differs from the server's");
}

#[test]
fn the_quality_stays_on_a_quick_link_and_where_it_was_fixed() {
    // Quick: big updates, each in a window of its own, and nothing is asked for again.
    let script: Vec<Step> = (1..=4).flat_map(|seed| [Step::Pause(Duration::from_millis(120)), big(seed)]).collect();
    let s = start_with(Server { width: WIDE.0, height: WIDE.1, script, ..Server::default() }, following(), None);
    begun_wide(&s);
    for id in 1..=4 {
        assert_eq!(s.after(id), []);
    }
    s.quiet();
    // (Each came to a socket that had been empty: the link is no slower than they came.)
    assert!(s.handle.stats().bandwidth_kbps > 0 && s.handle.stats().codec == "Raw", "{:?}", s.handle.stats());
    let (report, _) = s.end();
    assert_eq!(encodings(&report).len(), 1);

    // Slow, with a quality the connection fixed: it stays, as does one that isn't to
    // follow anything.
    for opts in [Options { jpeg: Some(5), ..following() }, options()] {
        let fixed = opts.jpeg.map(i32::from);
        let script = vec![slow(25), big(1), big(2)];
        let s = start_with(Server { width: WIDE.0, height: WIDE.1, script, ..Server::default() }, opts, None);
        begun_wide(&s);
        assert_eq!(s.after(1), []);
        assert_eq!(s.after(2), []);
        s.quiet();
        // (Measured all the same.)
        assert!(s.handle.stats().bandwidth_kbps > 0);
        let (report, _) = s.end();
        let lists = encodings(&report);
        assert_eq!((lists.len(), jpeg_of(lists[0])), (1, fixed));
    }
}

/// A session that looks for a dead link, in a test's time: asked after a tenth of a
/// second of nothing, dead two tenths later.
fn watchful() -> Options {
    Options { keepalive: Some(Keepalive { quiet: Duration::from_millis(100), answer: Duration::from_millis(200) }), ..options() }
}

/// The words for a link that `watchful` gave up (its 300 ms are said as a second).
const SILENT: &str = "nothing came from the server for 1 seconds, nor when it was asked: the connection is taken as dead";

/// The fences the server got that only ask for a sign of life.
fn alive(report: &Report) -> usize {
    report.messages.iter().filter(|m| matches!(m, Message::Fence { payload, .. } if payload == b"alive")).count()
}

/// A script that goes silent after one update, for `time`: nothing is sent, and nothing
/// read. (The update is the one asked for once the first picture is acknowledged.)
fn then_silent(time: u64) -> Vec<Step> {
    vec![picture(5), Step::Pause(Duration::from_secs(time))]
}

fn picture(seed: u32) -> Step {
    Step::Update(vec![Draw::Raw { x: 0, y: 0, width: 64, height: 48, seed }])
}

#[test]
fn a_server_that_goes_silent_is_asked_and_then_given_up() {
    // A server with fences, which says nothing more after its first picture and reads
    // nothing either, for a second.
    let s = start_with(Server { fence: true, script: then_silent(1), ..Server::default() }, watchful(), None);
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    // (Before its last bytes are asked for: what delays this thread only makes it longer.)
    let since = Instant::now();
    assert_eq!(s.after(1), []);
    assert_eq!(s.next(), Seen::Ended(EndReason::Error(SILENT.into())));
    // Asked after a tenth of a second, given up two tenths later: not before.
    assert!(since.elapsed() >= Duration::from_millis(300), "{:?}", since.elapsed());
    let (report, _) = s.ended();
    // Asked once, with a fence that waits for nothing.
    assert_eq!(alive(&report), 1);
}

#[test]
fn a_quiet_server_that_answers_is_left_alone() {
    // Quiet, but there: each of our fences is answered, and nothing ends.
    let s = start_with(Server { fence: true, script: vec![picture(5)], ..Server::default() }, watchful(), None);
    let since = Instant::now();
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    std::thread::sleep(Duration::from_millis(700));
    assert!(s.seen.try_recv().is_err() && !s.handle.is_finished());
    let (report, _) = s.end();
    // One for each tenth of a second of nothing, about: several, and no flood.
    let most = since.elapsed().as_millis() as usize / 100;
    assert!((2..=most).contains(&alive(&report)), "{} fences in {most} tenths of a second", alive(&report));

    // A server in the middle of an update reads no fence of ours, and is alive by the
    // update's bytes: a piece every 150 ms, for longer than a silent one is given.
    for fence in [true, false] {
        let slow = Step::Link(Some((3000, Duration::from_millis(150))));
        let s = start_with(Server { fence, script: vec![slow, picture(5)], ..Server::default() }, watchful(), None);
        s.begun();
        assert_eq!(s.next(), Seen::Frame(Some(1)));
        let since = Instant::now();
        assert_eq!(s.after(1), []);
        assert!(since.elapsed() >= Duration::from_millis(400), "{:?}", since.elapsed());
        s.end();
    }

    // A server without fences can't be asked, and isn't: the quiet is its own.
    let s = start_with(Server { script: vec![picture(5)], ..Server::default() }, watchful(), None);
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    std::thread::sleep(Duration::from_millis(500));
    assert!(s.seen.try_recv().is_err() && !s.handle.is_finished());
    let (report, _) = s.end();
    assert!(!report.messages.iter().any(|m| matches!(m, Message::Fence { .. })));

    // Nor is anybody asked by a session that doesn't look.
    let s = start(Server { fence: true, script: vec![picture(5)], ..Server::default() });
    s.begun();
    assert_eq!(s.next(), Seen::Frame(Some(1)));
    std::thread::sleep(Duration::from_millis(300));
    let (report, _) = s.end();
    assert_eq!(alive(&report), 0);
}

#[test]
fn a_message_that_stops_in_its_middle_is_not_waited_for() {
    // The second picture comes 2000 bytes at a time, with a second between the pieces:
    // more than the session's patience, with or without fences to ask with.
    for fence in [true, false] {
        let script = vec![picture(5), Step::Link(Some((2000, Duration::from_secs(1)))), picture(6)];
        let s = start_with(Server { fence, script, ..Server::default() }, watchful(), None);
        s.begun();
        assert_eq!(s.next(), Seen::Frame(Some(1)));
        assert_eq!(s.after(1), []);
        assert!(s.handle.ack_frame(2));
        assert_eq!(s.next(), Seen::Ended(EndReason::Error(SILENT.into())), "fences: {fence}");
        s.ended();
    }
}

/// A session that is brought back, in a test's time: up to `attempts` new connections,
/// a twentieth of a second apart, each with a fifth for the server's first word.
fn returning(attempts: u32) -> Options {
    Options { reconnect: Some(Reconnect { attempts, pause: Duration::from_millis(50), greeting: Duration::from_millis(200) }), ..watchful() }
}

/// One port and a server for each connection made to it, one after the other: the
/// port, and what each saw.
fn listening_each(servers: Vec<Server>) -> (u16, JoinHandle<Vec<Report>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    // (Each on a thread of its own: one that stands still doesn't keep the next waiting.)
    let serve = move || {
        let running: Vec<JoinHandle<Report>> = servers
            .into_iter()
            .map(|server| {
                let stream = accepted(&listener);
                std::thread::spawn(move || server.run(stream))
            })
            .collect();
        running.into_iter().map(|server| server.join().unwrap()).collect()
    };
    (port, std::thread::spawn(serve))
}

/// A session of its own connections to `port`, with `opts`.
fn returning_to(port: u16, opts: Options, password: Option<&'static str>, later: Vec<&'static str>) -> (SessionHandle, mpsc::Receiver<Seen>, Arc<Mutex<Canvas>>) {
    let (tx, seen) = mpsc::channel();
    let canvas = Arc::new(Mutex::new(Canvas::default()));
    let recorder = Recorder { tx, canvas: canvas.clone(), password, later };
    (Session::connect("127.0.0.1", port, Duration::from_secs(5), opts, recorder).unwrap(), seen, canvas)
}

#[test]
fn a_session_whose_link_went_silent_is_brought_back() {
    let shape = |hot| Draw::Cursor { hot: (hot, 0), width: 2, height: 2, bgra: vec![255; 16] };
    // The first server goes silent after its picture; the second is there as ever,
    // with another picture on the same desktop.
    let first = Server { fence: true, script: vec![Step::Update(vec![shape(1), Draw::Raw { x: 0, y: 0, width: 64, height: 48, seed: 5 }]), Step::Pause(Duration::from_secs(1))], ..Server::default() };
    let second = Server { fence: true, seed: 3, script: vec![Step::Update(vec![shape(0), Draw::Raw { x: 10, y: 10, width: 20, height: 20, seed: 9 }]), picture(11)], ..Server::default() };
    let (port, served) = listening_each(vec![first, second]);
    let (handle, seen, canvas) = returning_to(port, returning(3), None, vec![]);
    let next = || seen.recv_timeout(Duration::from_secs(5)).expect("the session said nothing for five seconds");
    assert_eq!([next(), next(), next()], [Seen::Reached(port), Seen::Connected(64, 48, "test desktop".into()), Seen::Caps(Capabilities::NONE)]);
    assert_eq!([next(), next(), next()], [Seen::Frame(None), Seen::ClipReady, Seen::Frame(Some(1))]);
    assert!(handle.ack_frame(1));
    assert_eq!([next(), next()], [Seen::Pointer("new 1: 2×2 pointing at 1,0".into()), Seen::Pointer("set 1".into())]);
    assert_eq!(next(), Seen::Frame(Some(2)));
    // Silence: the first attempt, at once, and the session is back. It says so as it
    // said it was there, but for what the connection can do, which hasn't changed.
    assert_eq!(next(), Seen::Reconnecting(1, 3, SILENT.into()));
    assert_eq!([next(), next()], [Seen::Reached(port), Seen::Reconnected(64, 48, "test desktop".into())]);
    // The new connection's frames are its own, from the first.
    assert_eq!([next(), next(), next()], [Seen::Frame(None), Seen::ClipReady, Seen::Frame(Some(1))]);
    assert!(handle.ack_frame(1));
    // The pointer's shapes are numbered on, and the old connection's is given back.
    assert_eq!([next(), next(), next()], [Seen::Pointer("new 2: 2×2 pointing at 0,0".into()), Seen::Pointer("set 2".into()), Seen::Pointer("free 1".into())]);
    assert_eq!(next(), Seen::Frame(Some(2)));
    assert!(handle.ack_frame(2));
    // The picture is the second server's, whole.
    assert_eq!(next(), Seen::Frame(Some(3)));
    handle.disconnect();
    assert_eq!(next(), Seen::Ended(EndReason::Local));
    Box::new(handle).join();
    let reports = served.join().unwrap();
    assert!(reports.iter().all(|r| r.violation.is_none()), "{:?}", reports.iter().map(|r| &r.violation).collect::<Vec<_>>());
    assert!(canvas.lock().unwrap().bgra == reports[1].framebuffer);
    // Each connection began as a session does: with a request for all of the picture.
    assert_eq!(requests(&reports[1])[0], (false, 64, 48));
}

#[test]
fn a_connection_the_server_closes_ends_the_session() {
    // The server hangs up: its desktop is gone, or another took it, or its time was
    // up. It has no way to say which, and none is a broken link.
    let (port, served) = listening_each(vec![Server { fence: true, script: vec![picture(5), Step::Close], ..Server::default() }]);
    let (handle, seen, _) = returning_to(port, returning(3), None, vec![]);
    let ended = loop {
        match seen.recv_timeout(Duration::from_secs(5)).expect("the session said nothing for five seconds") {
            Seen::Reconnecting(..) | Seen::Reconnected(..) => panic!("a session the server ended was brought back"),
            Seen::Ended(reason) => break reason,
            Seen::Frame(Some(1)) => assert!(handle.ack_frame(1)),
            _ => {}
        }
    };
    assert_eq!(ended, EndReason::Server { note: None, unexpected: true });
    Box::new(handle).join();
    served.join().unwrap();
}

#[test]
fn attempts_that_fail_are_counted_and_the_last_ends_the_session() {
    // The server goes silent for good, and its port takes connections that nobody
    // answers: each attempt is given up after its fifth of a second.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (handle, seen, _) = returning_to(port, returning(2), None, vec![]);
    // (The server's thread is left to its minute of silence: the test doesn't wait.)
    let (stream, _) = listener.accept().unwrap();
    std::thread::spawn(move || Server { fence: true, script: then_silent(60), ..Server::default() }.run(stream));
    let next = || seen.recv_timeout(Duration::from_secs(5)).expect("the session said nothing for five seconds");
    let mute = "the server took the connection and then sent nothing for 1 seconds";
    let mut said = Vec::new();
    loop {
        match next() {
            Seen::Frame(Some(1)) => assert!(handle.ack_frame(1)),
            Seen::Frame(_) | Seen::Caps(_) | Seen::ClipReady | Seen::Connected(..) => {}
            Seen::Ended(reason) => {
                assert_eq!(reason, EndReason::Error(mute.into()));
                break;
            }
            other => said.push(other),
        }
    }
    assert_eq!(said, [Seen::Reached(port), Seen::Reconnecting(1, 2, SILENT.into()), Seen::Reached(port), Seen::Reconnecting(2, 2, mute.into()), Seen::Reached(port)]);
    Box::new(handle).join();
    drop(listener);
}

#[test]
fn a_connection_that_didnt_last_or_had_no_picture_counts_as_an_attempt_that_failed() {
    use std::io::{Read, Write};
    // The attempts a session with `reconnect` says it makes at `port` before it ends.
    let attempts = |port: u16, reconnect: Reconnect| {
        let (handle, seen, _) = returning_to(port, Options { reconnect: Some(reconnect), ..watchful() }, None, vec![]);
        let mut attempts = Vec::new();
        loop {
            match seen.recv_timeout(Duration::from_secs(5)).expect("the session said nothing for five seconds") {
                Seen::Frame(Some(1)) => assert!(handle.ack_frame(1)),
                Seen::Reconnecting(attempt, ..) => attempts.push(attempt),
                Seen::Ended(reason) => {
                    assert_eq!(reason, EndReason::Error(SILENT.into()));
                    break attempts;
                }
                _ => {}
            }
        }
    };
    // Signed in, a picture, and silence, each time: gone long before the pause was over.
    let silent = || Server { fence: true, script: then_silent(1), ..Server::default() };
    let (port, served) = listening_each(vec![silent(), silent()]);
    assert_eq!(attempts(port, Reconnect { attempts: 1, pause: Duration::from_secs(30), greeting: Duration::from_secs(5) }), [1]);
    served.join().unwrap();

    // A server, by hand, that signs us in, sends a fence (so it can be asked for a sign
    // of life) and nothing more, each time.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = std::thread::spawn(move || {
        for _ in 0..3 {
            let mut theirs = accepted(&listener);
            let mut twelve = [0; 12];
            theirs.write_all(b"RFB 003.008\n").unwrap();
            theirs.read_exact(&mut twelve).unwrap();
            theirs.write_all(&[1, 1]).unwrap();
            theirs.read_exact(&mut twelve[..1]).unwrap();
            theirs.write_all(&[0, 0, 0, 0]).unwrap();
            theirs.read_exact(&mut twelve[..1]).unwrap();
            theirs.write_all(&[&[0u8, 64, 0, 48][..], &crate::PixelFormat::BGRX.bytes(), &[0, 0, 0, 1, b'x']].concat()).unwrap();
            theirs.write_all(&[248, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap();
            let _ = theirs.read_to_end(&mut Vec::new());
        }
    });
    assert_eq!(attempts(port, Reconnect { attempts: 2, pause: Duration::from_millis(1), greeting: Duration::from_secs(5) }), [1, 2]);
    served.join().unwrap();
}

#[test]
fn the_sign_in_is_asked_for_again_and_one_turned_down_then_is_the_callers_to_answer() {
    let locked = |password: &[u8], script| Server { security: vec![2], password: Some(password.to_vec()), fence: true, script, ..Server::default() };
    let silent = || then_silent(1);
    // What the session says until it is back and has a picture.
    let until_back = |handle: &SessionHandle, seen: &mpsc::Receiver<Seen>| {
        let mut said = Vec::new();
        loop {
            match seen.recv_timeout(Duration::from_secs(5)).expect("the session said nothing for five seconds") {
                Seen::Frame(Some(1)) if said.contains(&Seen::Reconnected(64, 48, "test desktop".into())) => break said,
                Seen::Frame(Some(1)) => assert!(handle.ack_frame(1)),
                Seen::Frame(_) | Seen::Caps(_) | Seen::ClipReady => {}
                other => said.push(other),
            }
        }
    };
    // The caller is asked on the new connection as on the first (nothing of the first
    // sign-in is kept here), and the same password signs in again.
    let (port, served) = listening_each(vec![locked(b"sesame12", silent()), locked(b"sesame12", vec![picture(6)])]);
    let (handle, seen, _) = returning_to(port, returning(3), Some("sesame12"), vec![]);
    assert_eq!(
        until_back(&handle, &seen),
        [
            Seen::Reached(port),
            Seen::Asked(2, false),
            Seen::Connected(64, 48, "test desktop".into()),
            Seen::Reconnecting(1, 3, SILENT.into()),
            Seen::Reached(port),
            Seen::Asked(2, false),
            Seen::Reconnected(64, 48, "test desktop".into())
        ]
    );
    handle.disconnect();
    Box::new(handle).join();
    assert_eq!(served.join().unwrap().iter().map(|r| r.signed_in).collect::<Vec<_>>(), [Some(true), Some(true)]);

    // The server wants another by then: the caller says whether to try again, as on a
    // first connection, and what it gives then signs the session in, in the same attempt.
    let (port, served) = listening_each(vec![locked(b"sesame12", silent()), locked(b"another1", vec![]), locked(b"another1", vec![picture(6)])]);
    let (handle, seen, _) = returning_to(port, returning(3), Some("sesame12"), vec!["another1"]);
    assert_eq!(
        until_back(&handle, &seen),
        [
            Seen::Reached(port),
            Seen::Asked(2, false),
            Seen::Connected(64, 48, "test desktop".into()),
            Seen::Reconnecting(1, 3, SILENT.into()),
            Seen::Reached(port),
            Seen::Asked(2, false),
            Seen::Again("Authentication failed".into()),
            Seen::Reached(port),
            Seen::Asked(2, false),
            Seen::Reconnected(64, 48, "test desktop".into())
        ]
    );
    handle.disconnect();
    Box::new(handle).join();
    assert_eq!(served.join().unwrap().iter().map(|r| r.signed_in).collect::<Vec<_>>(), [Some(true), Some(false), Some(true)]);

    // A caller with no other to give: the server's no ends the session, and no further
    // attempt is made with what it turned down.
    let (port, served) = listening_each(vec![locked(b"sesame12", silent()), locked(b"another1", vec![])]);
    let (handle, seen, _) = returning_to(port, returning(3), Some("sesame12"), vec![]);
    let ended = loop {
        match seen.recv_timeout(Duration::from_secs(5)).expect("the session said nothing for five seconds") {
            Seen::Reconnecting(attempt, ..) => assert_eq!(attempt, 1),
            Seen::Ended(reason) => break reason,
            Seen::Frame(Some(1)) => assert!(handle.ack_frame(1)),
            _ => {}
        }
    };
    assert_eq!(ended, EndReason::Error("the server didn't accept the sign-in: Authentication failed".into()));
    Box::new(handle).join();
    assert_eq!(served.join().unwrap().iter().map(|r| r.signed_in).collect::<Vec<_>>(), [Some(true), Some(false)]);
}

#[test]
fn what_was_asked_of_the_old_connection_is_not_done_on_the_new_one() {
    // The way back is held until the test lets it go.
    let first = Server { fence: true, script: then_silent(1), ..Server::default() };
    let second = Server { fence: true, script: vec![picture(6), picture(7)], ..Server::default() };
    let (port, served) = listening_each(vec![first, second]);
    let (go, wait) = mpsc::channel::<()>();
    let (tx, seen) = mpsc::channel();
    let mut dialled = 0;
    let handle = Session::connect_by(
        move || {
            dialled += 1;
            if dialled > 1 {
                let _ = wait.recv();
            }
            Ok(std::net::TcpStream::connect(("127.0.0.1", port))?)
        },
        returning(3),
        Recorder { tx, canvas: Arc::default(), password: None, later: vec![] },
    )
    .unwrap();
    let next = || seen.recv_timeout(Duration::from_secs(5)).expect("the session said nothing for five seconds");
    let until = |wanted: Seen| loop {
        if next() == wanted {
            break;
        }
    };
    until(Seen::Frame(Some(1)));
    assert!(handle.ack_frame(1));
    until(Seen::Reconnecting(1, 3, SILENT.into()));
    // Typed and clicked at a picture that stood still, and the window put away.
    assert!(handle.send(InputEvent::MouseMove { x: 5, y: 6 }) && handle.send(key(0x1e, 0x61, true)) && handle.show_output(false));
    go.send(()).unwrap();
    until(Seen::Reconnected(64, 48, "test desktop".into()));
    until(Seen::Frame(Some(1)));
    // Off screen, as it was: the next update isn't asked for until it is shown again.
    assert!(handle.ack_frame(1));
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
    assert!(handle.show_output(true));
    until(Seen::Frame(Some(2)));
    handle.disconnect();
    Box::new(handle).join();
    let reports = served.join().unwrap();
    assert!(reports.iter().all(|r| r.violation.is_none()));
    // Neither the pointer nor the key reached the new connection.
    assert!(!reports[1].messages.iter().any(|m| matches!(m, Message::Pointer { .. } | Message::Key { .. } | Message::KeyCode { .. })), "{:?}", reports[1].messages);
}

#[test]
fn a_session_given_up_between_two_attempts_ends_at_once() {
    // Nothing listens once the first connection is made: every attempt fails, and the
    // wait before the third is a long one.
    let (port, served) = listening_each(vec![Server { fence: true, script: then_silent(1), ..Server::default() }]);
    let opts = Options { reconnect: Some(Reconnect { attempts: 9, pause: Duration::from_secs(30), greeting: Duration::from_secs(30) }), ..watchful() };
    let (tx, seen) = mpsc::channel();
    let mut dialled = 0;
    let handle = Session::connect_by(
        move || {
            dialled += 1;
            if dialled > 1 {
                return Err(crate::Error::Unreachable { host: "there".into(), port, why: "nothing listens there".into() });
            }
            Ok(std::net::TcpStream::connect(("127.0.0.1", port))?)
        },
        opts,
        Recorder { tx, canvas: Arc::default(), password: None, later: vec![] },
    )
    .unwrap();
    let down = format!("no connection to there, port {port}: nothing listens there");
    loop {
        match seen.recv_timeout(Duration::from_secs(5)).expect("the session said nothing for five seconds") {
            Seen::Reconnecting(2, 9, why) => {
                assert_eq!(why, down);
                break;
            }
            Seen::Ended(reason) => panic!("ended with {reason:?}"),
            Seen::Frame(Some(1)) => assert!(handle.ack_frame(1)),
            _ => {}
        }
    }
    let asked = Instant::now();
    handle.disconnect();
    assert_eq!(seen.recv_timeout(Duration::from_secs(5)).unwrap(), Seen::Ended(EndReason::Local));
    Box::new(handle).join();
    assert!(asked.elapsed() < Duration::from_secs(2), "{:?}", asked.elapsed());
    served.join().unwrap();
}
