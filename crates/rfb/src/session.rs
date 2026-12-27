//! A connection on a thread of its own, as the session controls every protocol's:
//! [`remote::Backend`]. What comes back goes to a [`Handler`], on that thread.
//!
//! [`Session::connect`] makes the connection too: the name looked up, each of its
//! addresses tried, on the session's own thread, so that nothing waits for a network
//! and [`remote::Backend::disconnect`] ends a connection that is still being made.
//!
//! One thread reads and writes. It waits for the socket and for the other threads'
//! commands together, and reads an update a rectangle at a time, so input goes out
//! between the rectangles of a long one. (Two threads on one stream wouldn't do: what
//! TLS reads and writes shares its state.)
//!
//! **Pacing:** the server sends no faster than we show, and nothing while the picture
//! isn't on screen ([`remote::Backend::show_output`]).
//! - A server with ContinuousUpdates sends its updates as they come, with no request
//!   for each and so no trip there and back between two frames. It is held to what we
//!   show by what we read: past [`AHEAD`] frames that aren't on screen yet
//!   ([`remote::Backend::ack_frame`]) nothing more is read, so its fences wait for their
//!   answers and what it sends fills the connection, and it slows down, as it would on
//!   a slow link. (A frame nobody acknowledges for a second is taken as shown.) Off
//!   screen, the updates are switched off.
//! - Any other server gets the next FramebufferUpdateRequest when the frame of the
//!   last update is acknowledged.
//!
//! **The trip there and back** is measured with a fence of ours, where the server has
//! fences: one a second at the most, while updates come ([`remote::Stats::rtt_ms`]).
//!
//! **The link** is measured by how long each update takes to arrive: the time waited
//! for its bytes once the first has come. Its speed ([`remote::Stats::bandwidth_kbps`])
//! is that of the updates we mostly waited for, and no less than that of one that came
//! whole after the socket had been empty. Where the quality is left to us
//! ([`Options::follow`]), it follows the link: [`crate::follow`].
//!
//! **A dead link** is noticed where the session is told to look ([`Keepalive`]): a
//! server that has fences is sent one when nothing came from it for a while, and a
//! connection on which nothing comes after that either is taken as dead
//! ([`Error::Silent`]). Any byte is a sign of life, so a server busy with an update
//! isn't asked. A read or a write that stops in the middle of a message has the same
//! patience, and TCP's own keepalive watches the connections we make ourselves, for
//! the servers without fences.
//!
//! **The handshake** has limits of its own ([`Patience`]): a port where something else
//! listens and waits for us to speak, or a server that stands still in the middle of
//! the sign-in, ends the attempt. The time the user takes to answer isn't counted.
//!
//! **Brought back** ([`Reconnect`]): a session whose link broke or went silent makes a
//! new connection and signs in again, a few times over, and goes on with the server's
//! desktop as it is then ([`Handler::reconnecting`], [`Handler::reconnected`]). Nothing
//! of a sign-in is kept here: the caller is asked for it on each connection, the one
//! that brings a session back like the first. Not one
//! the server closed: RFB has no word for why, and a server that closes a connection
//! has ended the session (its desktop is gone, another viewer took it, its time was up).
use crate::clipboard::{Clip, Format, Formats};
use crate::connection::{Connection, Event};
use crate::error::{Error, Result};
use crate::follow::{self, Follow, Levels};
use crate::repair;
use crate::handshake::Options;
use crate::pseudo::{Cause, Layout, Leds, Outcome, Screen};
use crate::security::Ask;
use crate::transport::{shut, Transport, Wake};
use crate::{encoding, fence, MAX_SIDE};
use remote::{Capabilities, ClipFormat, ClipboardEvent, EndReason, GfxFrame, InputEvent, MouseButton, PointerImage, PointerSource, PointerUpdate, Stats, CF_UNICODETEXT};
use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// Windows' bitmap with a version 5 header: what the Extended Clipboard's bitmap is.
pub const CF_DIBV5: u32 = 17;
/// The same with an older header: either is a bitmap, whichever a program offers.
pub const CF_DIB: u32 = 8;
/// The numbers we give the two formats Windows knows by name alone.
pub const HTML_ID: u32 = 0xC001;
pub const RTF_ID: u32 = 0xC002;
pub const HTML_NAME: &str = "HTML Format";
pub const RTF_NAME: &str = "Rich Text Format";

/// With updates coming unasked: the frames that may wait to be shown before nothing more
/// is read from the server. One being drawn, one behind it, one arriving.
pub const AHEAD: usize = 3;
/// The longest the server is left unread for frames that aren't shown: past it, the
/// oldest of them is taken as shown, so a picture nobody acknowledges still moves, a
/// frame at a time.
const HOLD: Duration = Duration::from_secs(1);
/// How long a format asked of the server's clipboard may take to come before the
/// request is taken as failed: the protocol lets a server leave one unanswered. (What
/// is being read meanwhile, a large picture of the clipboard's too, isn't cut short.)
const CLIPBOARD_ANSWER: Duration = if cfg!(test) { Duration::from_secs(2) } else { Duration::from_secs(60) };
/// How long the answer to a request that was given up, since the server's clipboard has
/// changed, may still come and be taken for the answer to the next one: that one waits.
const CLIPBOARD_LATE: Duration = Duration::from_secs(2);
/// The least time between two fences that measure the trip there and back.
const MEASURE_EVERY: Duration = Duration::from_secs(1);

/// How a session notices a link that died without a word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keepalive {
    /// With nothing from the server for this long, it is asked for a sign of life: a
    /// fence, where it has them.
    pub quiet: Duration,
    /// With nothing for this long after that either, the connection is taken as dead.
    /// A read or a write in the middle of a message waits for both together.
    pub answer: Duration,
}

impl Default for Keepalive {
    /// Asked after three seconds, dead after six more: nine in all, as long as an RDP
    /// session waits for TCP's acknowledgements.
    fn default() -> Self {
        Self { quiet: Duration::from_secs(3), answer: Duration::from_secs(6) }
    }
}

impl Keepalive {
    /// From the last byte to the connection's end.
    pub fn dead(&self) -> Duration {
        self.quiet + self.answer
    }
}

/// How long a session waits for the server during the handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Patience {
    /// For its first word (RFB's server speaks first), on the session's first
    /// connection; one that brings it back has [`Reconnect::greeting`]. A server may
    /// look up our name before it speaks, which takes a while where no name server
    /// answers.
    pub greeting: Duration,
    /// For each thing it says after that, until the session runs. Long: some servers
    /// ask a person there whether to let the viewer in, and say nothing meanwhile
    /// (x11vnc gives that person two minutes).
    pub sign_in: Duration,
}

impl Patience {
    pub const USUAL: Self = Self { greeting: Duration::from_secs(30), sign_in: Duration::from_secs(180) };
}

impl Default for Patience {
    fn default() -> Self {
        Self::USUAL
    }
}

/// How a session whose link broke is brought back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reconnect {
    /// The most new connections tried, one after the other, before the session ends
    /// with what the last one failed on. Counted anew after one that brought it back
    /// for good: with a picture, and for `pause` at the least. (A server that signs us
    /// in and is gone again at once, or says nothing more, isn't asked for ever.)
    pub attempts: u32,
    /// The wait before each attempt but the first, which is made at once.
    pub pause: Duration,
    /// How long a server that took the new connection may take to say its first word
    /// (RFB's server speaks first): one that stands still is given up, for the next
    /// attempt.
    pub greeting: Duration,
}

impl Default for Reconnect {
    /// Twenty attempts three seconds apart, as an RDP session's.
    fn default() -> Self {
        Self { attempts: 20, pause: Duration::from_secs(3), greeting: Duration::from_secs(10) }
    }
}

/// What a connection tells the session, on the connection's thread. The sign-in's
/// questions ([`Ask`]) come first, then [`connected`](Self::connected), and
/// [`disconnected`](Self::disconnected) once, last.
pub trait Handler: Ask + Send + 'static {
    /// [`Session::connect`] reached the server at `address`; the sign-in follows.
    fn reached(&mut self, address: SocketAddr) {
        let _ = address;
    }
    /// Signed in: the desktop's size and name. The surface's first steps follow as a
    /// frame, then the first picture.
    fn connected(&mut self, width: u32, height: u32, name: &str) {
        let _ = (width, height, name);
    }
    /// What the connection can do, now that the server has shown it: at the start, and
    /// whenever that changes.
    fn capabilities(&mut self, caps: Capabilities) {
        let _ = caps;
    }
    /// Steps for the GPU. One with an id is an update's last: acknowledge it once it
    /// is on screen.
    fn frame(&mut self, frame: GfxFrame) {
        let _ = frame;
    }
    /// The desktop has a new size; the frame that follows makes its surface.
    fn desktop_resized(&mut self, width: u32, height: u32) {
        let _ = (width, height);
    }
    /// The desktop's screens, as the server reports them.
    fn screens(&mut self, layout: &Layout) {
        let _ = layout;
    }
    /// The pointer's shape.
    fn pointer(&mut self, update: PointerUpdate<'_>) {
        let _ = update;
    }
    /// The clipboard: formats are Windows', text UTF-16.
    fn clipboard(&mut self, ev: ClipboardEvent<'_>) {
        let _ = ev;
    }
    /// The keyboard's lights on the server: bit 0 scroll, 1 num, 2 caps lock.
    fn keyboard_indicators(&mut self, flags: u16) {
        let _ = flags;
    }
    /// The server's mouse changed its kind: `relative`, it is told how far the pointer
    /// moved and not where it is, so its own pointer follows ours only while ours is
    /// locked ([`InputEvent::RelMove`]); else it is told where ours is, as at the start.
    fn pointer_mode(&mut self, relative: bool) {
        let _ = relative;
    }
    fn bell(&mut self) {}
    /// The server's sound ([`crate::audio`]), where [`Options::audio`] asked for it:
    /// that it was asked for, a stream's start and end, and its samples.
    fn audio(&mut self, audio: crate::Audio) {
        let _ = audio;
    }
    /// A rectangle of H.264 couldn't be decoded, and why: all of the picture is asked
    /// for again, or, that having brought nothing, H.264 is `given_up`
    /// ([`crate::Event::Undecoded`]).
    fn undecoded(&mut self, why: &str, given_up: bool) {
        let _ = (why, given_up);
    }
    /// Our clipboard's text, of this many bytes, wasn't sent: longer than a server that
    /// takes text as it is copied is given ([`crate::MAX_OUR_CUT_TEXT`]).
    fn text_too_long(&mut self, bytes: usize) {
        let _ = bytes;
    }
    /// The server's clipboard has a text of this many bytes, which isn't taken: longer
    /// than [`crate::MAX_CUT_TEXT`]. (Its clipboard then holds nothing for us.)
    fn their_text_too_long(&mut self, bytes: usize) {
        let _ = bytes;
    }
    /// How updates come from now on: as the server has them (`continuous`), or one for
    /// each request. Said when it changes, not for a picture that is off screen.
    fn paced(&mut self, continuous: bool) {
        let _ = continuous;
    }
    /// The picture's quality follows the link, and has changed: what is asked for
    /// from now on, and why.
    fn quality(&mut self, step: &follow::Step) {
        let _ = step;
    }
    /// A part of the picture that came as JPEG is asked for again, exact, or its answer
    /// came, or didn't ([`repair`]).
    fn repair(&mut self, told: repair::Told) {
        let _ = told;
    }
    /// The link broke (`why`, as the session's end would have said it) and a new
    /// connection is about to be tried: the `attempt`th of `most`. Nothing of the old
    /// connection is valid from here on: no frame of it is to be acknowledged, and
    /// what was asked of it and not done yet is dropped. The sign-in's questions
    /// ([`Ask`]) come again, then [`reconnected`](Self::reconnected), or this again,
    /// or [`disconnected`](Self::disconnected).
    fn reconnecting(&mut self, attempt: u32, most: u32, why: &str) {
        let _ = (attempt, most, why);
    }
    /// Signed in again, on a new connection: the desktop's size and name, as
    /// [`connected`](Self::connected) says them the first time, and the same frames
    /// after it.
    fn reconnected(&mut self, width: u32, height: u32, name: &str) {
        let _ = (width, height, name);
    }
    /// The session ended. Called once, last.
    fn disconnected(&mut self, reason: EndReason) {
        let _ = reason;
    }
}

enum Command {
    Input(InputEvent),
    Offer(Vec<ClipFormat>),
    Request(u32),
    Respond(Option<Vec<u8>>),
    Resize(u32, u32),
    Layout(layout::Layout),
    Ack(u32),
    Show(bool),
    Redraw,
}

struct Shared {
    /// The socket again, for waiting on it and for ending it from another thread.
    /// There before anything is read: from the start, or from when the connection is
    /// made (and another's after a sign-in that is tried again).
    socket: Mutex<Option<Arc<OwnedFd>>>,
    wake: Wake,
    stop: AtomicBool,
    bytes_in: Arc<AtomicU64>,
    stats: Mutex<Stats>,
    caps: Mutex<Capabilities>,
}

impl Shared {
    fn new() -> io::Result<Arc<Self>> {
        Ok(Arc::new(Self {
            socket: Mutex::new(None),
            wake: Wake::new()?,
            stop: AtomicBool::new(false),
            bytes_in: Arc::default(),
            stats: Mutex::new(Stats::default()),
            caps: Mutex::new(Capabilities::NONE),
        }))
    }
    /// The socket, which is there from before the sign-in.
    fn socket(&self) -> Arc<OwnedFd> {
        self.socket.lock().unwrap().clone().expect("a session reads nothing before it has a socket")
    }
    fn set_socket(&self, socket: OwnedFd) {
        *self.socket.lock().unwrap() = Some(Arc::new(socket));
    }
    /// End the socket both ways, if there is one yet: a read that waits on it ends.
    fn shut(&self) {
        if let Some(socket) = self.socket.lock().unwrap().as_ref() {
            shut(socket.as_fd());
        }
    }
}

/// A running connection. Dropping it ends the session and waits for its thread.
pub struct SessionHandle {
    tx: mpsc::Sender<Command>,
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Where connections start (see [`Session::start`]).
pub struct Session;

impl Session {
    /// Sign in on `stream` and run the session, on a new thread. Returns at once: a
    /// failure comes later, through [`Handler::disconnected`].
    pub fn start<S, H>(stream: S, opts: Options, handler: H) -> io::Result<SessionHandle>
    where
        S: Read + Write + AsFd + Send + 'static,
        H: Handler,
    {
        let shared = Shared::new()?;
        shared.set_socket(stream.as_fd().try_clone_to_owned()?);
        let mut transport = Some(Transport::counted(stream, shared.bytes_in.clone()));
        // The one stream we were given: a sign-in turned down isn't tried again.
        let reach = move |_: &Arc<Shared>, _: &mut H| transport.take().ok_or(Error::Closed("a stream that was used"));
        spawn(shared, reach, false, opts, handler)
    }

    /// Connect to `host` at `port`, sign in and run the session, on a new thread. The
    /// name is looked up and each of its addresses tried in turn, for up to `timeout`
    /// each. Returns at once, as [`start`](Self::start) does: a name without an
    /// address, a server that doesn't answer and everything after come through
    /// [`Handler::disconnected`], and [`remote::Backend::disconnect`] ends a connection
    /// that is still being made. A sign-in the server turns down is tried again on a
    /// new connection for as long as [`Ask::again`] says so.
    pub fn connect<H: Handler>(host: &str, port: u16, timeout: Duration, opts: Options, handler: H) -> io::Result<SessionHandle> {
        let host = host.to_owned();
        Self::connect_by(move || dial(&host, port, timeout), opts, handler)
    }

    /// [`connect`](Self::connect) with the caller's own way to the server. `dial` runs
    /// on a thread of its own, since neither a lookup nor a connect can be interrupted:
    /// a session given up meanwhile ends at once, and what `dial` gives then is dropped.
    /// It runs once more for each sign-in that is tried again.
    pub fn connect_by<D, H>(dial: D, opts: Options, handler: H) -> io::Result<SessionHandle>
    where
        D: FnMut() -> Result<TcpStream> + Send + 'static,
        H: Handler,
    {
        // With the session's thread between two connections, on its own while it runs.
        let mut dial = Some(dial);
        let keepalive = opts.keepalive;
        let reach = move |shared: &Arc<Shared>, handler: &mut H| {
            let (tx, rx) = mpsc::channel();
            let theirs = shared.clone();
            let mut dialling = dial.take().ok_or(Error::Closed("a connection given up while it was made"))?;
            std::thread::Builder::new().name("rfb-connect".into()).spawn(move || {
                let dialled = dialling();
                let _ = tx.send((dialled, dialling));
                theirs.wake.wake();
            })?;
            let stream = loop {
                if shared.stop.load(Ordering::SeqCst) {
                    return Err(Error::Cancelled);
                }
                match rx.try_recv() {
                    Ok((dialled, back)) => {
                        dial = Some(back);
                        break dialled?;
                    }
                    Err(mpsc::TryRecvError::Empty) => shared.wake.sleep()?,
                    Err(mpsc::TryRecvError::Disconnected) => return Err(Error::Io(io::Error::other("the connection's thread ended without one"))),
                }
            };
            // Input is a few bytes at a time, and each must go when it is written.
            stream.set_nodelay(true)?;
            // The kernel's own watch, from the sign-in on. (On what isn't TCP's it
            // fails, and the session's own is all there is.)
            if let Some(k) = keepalive {
                let _ = crate::transport::keep_alive(stream.as_fd(), k.quiet, k.dead());
            }
            if let Ok(address) = stream.peer_addr() {
                handler.reached(address);
            }
            shared.set_socket(stream.as_fd().try_clone_to_owned()?);
            // A disconnect that found no socket to end: it ends here.
            if shared.stop.load(Ordering::SeqCst) {
                return Err(Error::Cancelled);
            }
            Ok(Transport::counted(stream, shared.bytes_in.clone()))
        };
        spawn(Shared::new()?, reach, true, opts, handler)
    }
}

/// The session's thread: `reach` gives it its stream, on that thread, and another for a
/// sign-in tried again where `again` says it can.
fn spawn<S, H, R>(shared: Arc<Shared>, reach: R, again: bool, opts: Options, handler: H) -> io::Result<SessionHandle>
where
    S: Read + Write + 'static,
    H: Handler,
    R: FnMut(&Arc<Shared>, &mut H) -> Result<Transport<S>> + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    let theirs = shared.clone();
    let thread = std::thread::Builder::new().name("rfb-session".into()).spawn(move || run(reach, again, opts, handler, rx, theirs))?;
    Ok(SessionHandle { tx, shared, thread: Some(thread) })
}

/// A TCP connection to `host`: the first of its addresses that takes one.
fn dial(host: &str, port: u16, timeout: Duration) -> Result<TcpStream> {
    // The name is the user's or a file's, and is shown in the error.
    let name = crate::wire::shown(host.as_bytes());
    let addresses: Vec<SocketAddr> = match (host, port).to_socket_addrs() {
        Ok(found) => found.collect(),
        Err(e) => {
            let why = e.to_string();
            return Err(Error::Lookup { host: name, why: why.strip_prefix("failed to lookup address information: ").unwrap_or(&why).to_owned() });
        }
    };
    let mut why = "the name has no address".to_owned();
    for address in &addresses {
        match TcpStream::connect_timeout(address, timeout) {
            Ok(stream) => return Ok(stream),
            Err(e) => {
                why = match e.kind() {
                    io::ErrorKind::ConnectionRefused => "nothing listens there".into(),
                    io::ErrorKind::TimedOut => format!("no answer in {} seconds", timeout.as_secs().max(1)),
                    io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable => "no route to it from here".into(),
                    _ => e.to_string(),
                }
            }
        }
    }
    if addresses.len() > 1 {
        why += &format!(" (the last of {} addresses tried)", addresses.len());
    }
    Err(Error::Unreachable { host: name, port, why })
}

impl SessionHandle {
    fn queue(&self, command: Command) -> bool {
        let ok = self.tx.send(command).is_ok();
        if ok {
            self.shared.wake.wake();
        }
        ok
    }
    /// Ask the server for all of the picture again: what was drawn of it is gone (the
    /// surface it was on was made anew by something else than this connection). False
    /// once the session has ended.
    pub fn redraw(&self) -> bool {
        self.queue(Command::Redraw)
    }
    /// True once the thread has ended (after [`Handler::disconnected`]). Doesn't block.
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
}

impl remote::Backend for SessionHandle {
    /// What the server has shown so far: nothing but the picture and the input at the
    /// start; [`Handler::capabilities`] says when that changes.
    fn capabilities(&self) -> Capabilities {
        *self.shared.caps.lock().unwrap()
    }
    fn send(&self, ev: InputEvent) -> bool {
        self.queue(Command::Input(ev))
    }
    fn clipboard_offer(&self, formats: Vec<ClipFormat>) -> bool {
        self.queue(Command::Offer(formats))
    }
    fn clipboard_request(&self, format: u32) -> bool {
        self.queue(Command::Request(format))
    }
    fn clipboard_respond(&self, data: Option<Vec<u8>>) -> bool {
        self.queue(Command::Respond(data))
    }
    fn resize_desktop(&self, width: u32, height: u32) -> bool {
        self.queue(Command::Resize(width, height))
    }
    fn send_layout(&self, layout: &layout::Layout) -> bool {
        self.queue(Command::Layout(layout.clone()))
    }
    fn ack_frame(&self, frame_id: u32) -> bool {
        self.queue(Command::Ack(frame_id))
    }
    fn show_output(&self, shown: bool) -> bool {
        self.queue(Command::Show(shown))
    }
    fn stats(&self) -> Stats {
        Stats { bytes_in: self.shared.bytes_in.load(Ordering::Relaxed), ..*self.shared.stats.lock().unwrap() }
    }
    fn disconnect(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.wake.wake();
        // A read in the middle of the sign-in, or of a rectangle, ends with the socket.
        // (A connection still being made has none: the wake-up ends that wait.)
        self.shared.shut();
    }
    fn join(mut self: Box<Self>) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl Drop for SessionHandle {
    /// Ends the session and waits for the thread. Not to be run inside a [`Handler`]
    /// call: the thread would wait for itself.
    fn drop(&mut self) {
        if let Some(t) = self.thread.take() {
            remote::Backend::disconnect(self);
            let _ = t.join();
        }
    }
}

/// The name of an encoding, for the statistics' "Codec" line.
fn encoding_name(e: Option<i32>, jpeg: Option<u8>) -> &'static str {
    const TIGHT_JPEG: [&str; 10] = [
        "Tight, JPEG 0", "Tight, JPEG 1", "Tight, JPEG 2", "Tight, JPEG 3", "Tight, JPEG 4",
        "Tight, JPEG 5", "Tight, JPEG 6", "Tight, JPEG 7", "Tight, JPEG 8", "Tight, JPEG 9",
    ];
    match e {
        Some(encoding::TIGHT) if jpeg.is_some() => TIGHT_JPEG[usize::from(jpeg.unwrap_or(0).min(9))],
        Some(encoding::RAW) => "Raw",
        Some(encoding::COPY_RECT) => "CopyRect",
        Some(encoding::RRE) => "RRE",
        Some(encoding::HEXTILE) => "Hextile",
        Some(encoding::TIGHT) => "Tight",
        Some(encoding::ZRLE) => "ZRLE",
        Some(encoding::TIGHT_PNG) => "TightPNG",
        Some(encoding::OPEN_H264) => "H.264",
        _ => "-",
    }
}

fn run<S, H, R>(mut reach: R, again: bool, opts: Options, mut handler: H, rx: mpsc::Receiver<Command>, shared: Arc<Shared>)
where
    S: Read + Write,
    H: Handler,
    R: FnMut(&Arc<Shared>, &mut H) -> Result<Transport<S>>,
{
    let stopped = || shared.stop.load(Ordering::SeqCst);
    // Brought back only where we make our own connections.
    let policy = opts.reconnect.filter(|p| again && p.attempts > 0);
    // What a connection leaves to the next.
    let mut carried = Carried::default();
    // The session has been there, and the attempts made to bring it back since.
    let (mut back, mut attempts) = (false, 0u32);
    let ended = loop {
        let opened = reach(&shared, &mut handler).and_then(|transport| {
            // The server says its first word in time, or isn't waited for.
            greeted(&shared, policy.filter(|_| back).map_or(opts.patience.greeting, |p| p.greeting))?;
            // And the rest, a read or a write at a time. (On a stream that isn't a
            // socket this fails, and there is no limit.)
            let _ = crate::transport::patience(shared.socket().as_fd(), opts.patience.sign_in);
            Connection::open(transport, &opts, &mut handler).map_err(|e| match e {
                Error::Io(e) if e.kind() == io::ErrorKind::WouldBlock => Error::Stalled(opts.patience.sign_in),
                e => e,
            })
        });
        let ended = match opened {
            // RFB has no second sign-in on a connection (the server has closed it): a
            // new one, where we make our own and the caller says so: on the session's
            // first connection, and on one that brings it back (the same attempt).
            Err(Error::SignIn(why)) if again && !stopped() && handler.again(&why) => {
                *shared.socket.lock().unwrap() = None;
                continue;
            }
            Ok(c) => {
                // (What was asked while the new connection was made is the old one's too.)
                if back {
                    carried.take(&rx);
                }
                let begun = Instant::now();
                let mut driver = Driver::new(c, &shared, &opts, &carried);
                let ended = match driver.run(&mut handler, &rx, back).map_err(|e| silent(e, opts.keepalive)) {
                    // What failed on a connection the server had closed (something of
                    // ours written after it, mostly) is the server's end, not the link's.
                    Err(Error::Io(_)) if crate::transport::closed_by_peer(shared.socket().as_fd()) => Ok(()),
                    ended => ended,
                };
                carried = driver.carry();
                back = true;
                if policy.is_some_and(|p| begun.elapsed() >= p.pause) && !driver.unsettled {
                    attempts = 0;
                }
                if !matches!(&ended, Err(e) if e.broke()) {
                    break ended;
                }
                ended
            }
            // The first connection, or a failure that the next attempt would meet too.
            Err(e) if !back || !e.passing() => break Err(e),
            Err(e) => Err(e),
        };
        let Some(p) = policy.filter(|p| attempts < p.attempts && !stopped()) else { break ended };
        attempts += 1;
        // Between two connections: no socket, and nothing that was asked of the old one
        // is done on the new one (what was typed into a picture that stood still isn't
        // typed minutes later). Whether the picture is on screen is kept.
        *shared.socket.lock().unwrap() = None;
        carried.take(&rx);
        handler.reconnecting(attempts, p.attempts, &ended.err().map_or(String::new(), |e| e.to_string()));
        if attempts > 1 {
            let until = Instant::now() + p.pause;
            while !stopped() && Instant::now() < until {
                if shared.wake.sleep_for(until.saturating_duration_since(Instant::now())).is_err() {
                    break;
                }
            }
            carried.take(&rx);
        }
        if stopped() {
            break Ok(());
        }
    };
    let reason = match ended {
        // Whatever it ended with, it ended because we said so.
        _ if shared.stop.load(Ordering::SeqCst) => EndReason::Local,
        Ok(()) => EndReason::Server { note: None, unexpected: true },
        Err(Error::Cancelled) => EndReason::Local,
        Err(e) => EndReason::Error(e.to_string()),
    };
    // No command is taken from here on: the callers are told so. And the server is
    // told now, not when the handle goes: its copy of the socket would keep the
    // connection open.
    drop(rx);
    shared.shut();
    handler.disconnected(reason);
}

/// A read or a write that ran out of patience, or that the kernel ended as timed out,
/// in the session's words: the server was silent.
fn silent(e: Error, keepalive: Option<Keepalive>) -> Error {
    match (e, keepalive) {
        (Error::Io(e), Some(k)) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => Error::Silent(k.dead()),
        (e, _) => e,
    }
}

/// Wait for the server's first word on a new connection, for `limit` at the most.
fn greeted(shared: &Shared, limit: Duration) -> Result<()> {
    let (socket, begun) = (shared.socket(), Instant::now());
    loop {
        if shared.stop.load(Ordering::SeqCst) {
            return Err(Error::Cancelled);
        }
        let left = limit.saturating_sub(begun.elapsed());
        if left.is_zero() {
            return Err(Error::NoGreeting(limit));
        }
        if shared.wake.wait_for(socket.as_fd(), Some(left))? {
            return Ok(());
        }
    }
}

/// What a connection leaves to the one that brings the session back.
struct Carried {
    /// The picture is on screen.
    shown: bool,
    /// The pointer shapes given out so far, and the one that is set: the next ones
    /// are numbered after them, and the first frees it.
    cursors: u64,
    cursor: Option<u64>,
    /// The clipboard's lists so far.
    list: u64,
    /// What the session was last told the connection can do.
    caps: Capabilities,
}

impl Default for Carried {
    fn default() -> Self {
        Self { shown: true, cursors: 0, cursor: None, list: 0, caps: Capabilities::NONE }
    }
}

impl Carried {
    /// Drop what was asked of a connection that is gone, keeping what is true of the
    /// session whatever its connection.
    fn take(&mut self, rx: &mpsc::Receiver<Command>) {
        for command in rx.try_iter() {
            if let Command::Show(shown) = command {
                self.shown = shown;
            }
        }
    }
}

/// After a change of levels: what is waited for before updates are judged again.
#[derive(Clone, Copy)]
enum Settling {
    Done,
    /// The answer to our fence of this number.
    Fence(u32),
    /// This many updates.
    Updates(u32),
}

/// A piece of the picture asked for again, exact ([`repair`]), and not answered yet.
#[derive(Clone, Copy)]
struct Mending {
    piece: repair::Place,
    asked: Instant,
    /// The levels to ask for again when the repair ends, where it changed them.
    restore: Option<Levels>,
}

/// Our clipboard's answer to the server, being gathered format by format.
enum Giving {
    /// For the Extended Clipboard: the formats still to ask the session for (each with
    /// its Windows number), and what came so far.
    Formats(VecDeque<(Format, u32)>, Clip),
    /// The text alone, for a server that takes text as it is copied.
    Text,
}

/// What the server's clipboard holds, as far as we know.
enum Theirs {
    Nothing,
    /// Text that came whole (ServerCutText).
    Text(String),
    /// Formats to ask for (the Extended Clipboard).
    Formats(Formats),
}

struct Driver<'a, S> {
    c: Connection<Transport<S>>,
    shared: &'a Shared,
    size: (u16, u16),
    caps: Capabilities,
    /// Our SetDesktopSize came back "prohibited": no more are sent.
    prohibited: bool,
    /// How many of our SetDesktopSizes the server hasn't answered yet.
    sizes_out: usize,
    /// [`Options::view_only`]: nothing of ours changes anything on the server.
    view_only: bool,
    /// [`Options::clipboard`].
    clipboard: bool,
    // Pacing.
    shown: bool,
    /// The frames handed out and not acknowledged yet, oldest first.
    unshown: VecDeque<u32>,
    wanted: bool,
    /// Updates come unasked, for a desktop of this size.
    continuous: Option<(u16, u16)>,
    /// What the session was last told of that ([`Handler::paced`]).
    said_continuous: bool,
    /// Since when the server is left unread for the frames that aren't shown.
    holding: Option<Instant>,
    // The trip there and back.
    /// The fence that is out: its number, and when it went.
    measuring: Option<(u32, Instant)>,
    measured: Option<Instant>,
    /// How long the server was left unread since that fence went.
    paused: Duration,
    fences: u32,
    /// In milliseconds, smoothed.
    rtt: Option<f64>,
    // The link.
    /// How the updates arrive, and the levels that follow from it.
    link: Follow,
    /// [`Options::follow`]: the levels are ours to change.
    following: bool,
    /// The update being read: its bytes so far, and how long we waited for them.
    arriving: (u64, Duration),
    /// The socket had nothing when we came to wait on it, and has had nothing since.
    empty: bool,
    /// When the socket, empty before, last had something: all that was read since came
    /// since. Taken by the update that begins next.
    first: Option<Instant>,
    /// That moment for the update being read: all of it came since.
    fresh: Option<Instant>,
    /// The whole picture is asked for again, now, where updates are asked for.
    again: bool,
    /// The levels have changed, and what the server made before it heard of it may
    /// still come: the fence whose answer says that is over, or (without fences) the
    /// updates still to pass. Nothing is judged meanwhile.
    settling: Settling,
    // The repair.
    /// [`Options::repair`]: how long no JPEG must have come before one begins.
    repair: Option<Duration>,
    /// When the last update with JPEG in it came.
    jpeg_at: Option<Instant>,
    mending: Option<Mending>,
    /// The tries in a row that failed.
    mend_failures: u32,
    /// What an exact pixel weighs on this desktop, in bytes, going by the answers.
    exact_weight: f64,
    // The link's life.
    keepalive: Option<Keepalive>,
    /// When the server was last heard: something of it was there to read.
    heard: Instant,
    /// When it was asked for a sign of life, with nothing heard since.
    probed: Option<Instant>,
    /// What the connection can do isn't told yet: a session brought back says nothing
    /// before the server has shown itself, with its first update (until then it could
    /// only say "nothing", of a server that could what it can now a moment ago).
    unsettled: bool,
    // Input.
    buttons: u8,
    /// The ninth button, "forward", is held.
    forward: bool,
    at: (i32, i32),
    wheel: [i32; 2],
    /// Keys held, by scancode, with the keysym each was pressed with.
    held: HashMap<u32, u32>,
    /// The first half of a character outside the basic plane, by down and up.
    high: [Option<u16>; 2],
    leds: Option<Leds>,
    keys_dropped: u64,
    // The pointer.
    cursors: u64,
    cursor: Option<u64>,
    // The clipboard.
    ours: Vec<ClipFormat>,
    giving: Option<Giving>,
    /// Counts what `giving` was set to: an answer of the session's is for the count its
    /// question went out with.
    round: u64,
    /// The session was asked for a format, in this round, and hasn't answered. One
    /// question at a time: an answer doesn't say what it answers.
    questioned: Option<u64>,
    theirs: Theirs,
    list: u64,
    /// The format wanted of the server's clipboard and not come yet.
    asked: Option<Asked>,
    /// The requests that were given up and whose answers may still come, oldest first:
    /// one of a format at most.
    late: Vec<Late>,
    gfx_bytes: u64,
}

/// A format wanted of the server's clipboard.
#[derive(Clone, Copy)]
struct Asked {
    /// As the session has it, and as the server does.
    id: u32,
    format: Format,
    /// When the server was asked; `None`: not yet, for the sake of a late answer.
    sent: Option<Instant>,
}

/// A request to the server that was given up: of which list, and when. (An answer says
/// neither what it answers nor which list it is of, only its formats.)
struct Late {
    format: Format,
    list: u64,
    since: Instant,
}

/// A command the server hasn't confirmed, or that RFB hasn't: dropped, as
/// [`remote::Backend`] says. Anything else ends the session.
fn dropped(r: Result<()>) -> Result<()> {
    match r {
        Err(Error::NotConfirmed(_) | Error::Ours(_)) => Ok(()),
        other => other,
    }
}

/// The keysym of a character (RFC 6143, 7.5.4; the community specification's "Keysyms"):
/// Latin-1's are their own, the control keys have theirs, and any other character is
/// its code with bit 24 set.
fn keysym_of(c: u32) -> u32 {
    match c {
        0x08 | 0x09 | 0x0a | 0x0d | 0x1b => 0xff00 | c,
        0x7f => 0xffff,
        0x20..=0x7e | 0xa0..=0xff => c,
        _ => 0x0100_0000 | c,
    }
}

/// Windows' Unicode text (UTF-16, lines ending in CR LF, a NUL at its end) as ours.
fn text_from_windows(data: &[u8]) -> String {
    let units: Vec<u16> = data.as_chunks().0.iter().map(|b| u16::from_le_bytes(*b)).take_while(|u| *u != 0).collect();
    String::from_utf16_lossy(&units).replace("\r\n", "\n")
}

fn text_to_windows(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 2 + 2);
    let mut before = '\0';
    for c in text.chars().filter(|c| *c != '\0') {
        if c == '\n' && before != '\r' {
            out.extend_from_slice(&[b'\r', 0]);
        }
        let mut units = [0u16; 2];
        c.encode_utf16(&mut units).iter().for_each(|u| out.extend_from_slice(&u.to_le_bytes()));
        before = c;
    }
    out.extend_from_slice(&[0, 0]);
    out
}

/// The Extended Clipboard's format for one of Windows', by number or by name.
fn format_of(f: &ClipFormat) -> Option<Format> {
    match (f.id, f.name.as_deref()) {
        (_, Some(HTML_NAME)) => Some(Format::Html),
        (_, Some(RTF_NAME)) => Some(Format::Rtf),
        (CF_UNICODETEXT, None) => Some(Format::Text),
        (CF_DIB | CF_DIBV5, None) => Some(Format::Dib),
        _ => None,
    }
}

/// The Extended Clipboard's format for one of ours, and the number to ask for it by: a
/// bitmap with the header it is sent with, whichever was offered.
fn asked_as(f: &ClipFormat) -> Option<(Format, u32)> {
    let format = format_of(f)?;
    Some((format, if format == Format::Dib { CF_DIBV5 } else { f.id }))
}

/// And back, with the numbers we give.
fn windows_format(f: Format) -> ClipFormat {
    match f {
        Format::Text => ClipFormat { id: CF_UNICODETEXT, name: None },
        Format::Rtf => ClipFormat { id: RTF_ID, name: Some(RTF_NAME.into()) },
        Format::Html => ClipFormat { id: HTML_ID, name: Some(HTML_NAME.into()) },
        Format::Dib => ClipFormat { id: CF_DIBV5, name: None },
    }
}

impl<'a, S: Read + Write> Driver<'a, S> {
    fn new(c: Connection<Transport<S>>, shared: &'a Shared, opts: &Options, carried: &Carried) -> Self {
        Self {
            size: c.size(),
            c,
            shared,
            caps: carried.caps,
            prohibited: false,
            sizes_out: 0,
            view_only: opts.view_only,
            clipboard: opts.clipboard,
            shown: carried.shown,
            unshown: VecDeque::new(),
            wanted: false,
            continuous: None,
            said_continuous: false,
            holding: None,
            measuring: None,
            measured: None,
            paused: Duration::ZERO,
            fences: 0,
            rtt: None,
            buttons: 0,
            forward: false,
            at: (0, 0),
            wheel: [0; 2],
            held: HashMap::new(),
            high: [None; 2],
            leds: None,
            keys_dropped: 0,
            cursors: carried.cursors,
            cursor: carried.cursor,
            ours: Vec::new(),
            giving: None,
            round: 0,
            questioned: None,
            theirs: Theirs::Nothing,
            list: carried.list,
            asked: None,
            late: Vec::new(),
            gfx_bytes: 0,
            link: Follow::new(opts.follow.unwrap_or(follow::WINDOW), opts.compress, Instant::now()).fixed_encoding(opts.encoding.is_some()),
            // A quality that was fixed stays.
            following: opts.follow.is_some() && opts.jpeg.is_none(),
            arriving: (0, Duration::ZERO),
            empty: false,
            first: None,
            fresh: None,
            again: false,
            settling: Settling::Done,
            repair: opts.repair,
            jpeg_at: None,
            mending: None,
            mend_failures: 0,
            exact_weight: repair::WEIGHT,
            keepalive: opts.keepalive,
            heard: Instant::now(),
            probed: None,
            unsettled: false,
        }
    }

    /// What the next connection takes over.
    fn carry(&self) -> Carried {
        Carried { shown: self.shown, cursors: self.cursors, cursor: self.cursor, list: self.list, caps: self.caps }
    }

    /// How long the wait for the server may last before it is asked for a sign of
    /// life, or given up. `None`: as long as it takes (nobody looks, or the server has
    /// no fences to ask with: the kernel's watch is all there is).
    fn patience(&self) -> Option<Duration> {
        let k = self.keepalive?;
        match self.probed {
            Some(asked) => Some(k.answer.saturating_sub(asked.elapsed())),
            None if self.c.confirmed().fence => Some(k.quiet.saturating_sub(self.heard.elapsed())),
            // Nothing to ask with, but the rest of an update is due: as long as an
            // answer would be waited for, in all.
            None if self.c.in_update() => Some(k.dead().saturating_sub(self.heard.elapsed())),
            None => None,
        }
    }

    /// The socket had nothing just now: the server is asked for a sign of life if it
    /// has been quiet long enough, and given up if it was asked long enough ago.
    fn alive(&mut self) -> Result<()> {
        let Some(k) = self.keepalive else { return Ok(()) };
        let (fences, quiet) = (self.c.confirmed().fence, self.heard.elapsed());
        match self.probed {
            Some(asked) if asked.elapsed() >= k.answer => Err(Error::Silent(k.dead())),
            None if fences && quiet >= k.quiet => {
                self.probed = Some(Instant::now());
                self.c.fence(0, b"alive")
            }
            None if !fences && self.c.in_update() && quiet >= k.dead() => Err(Error::Silent(k.dead())),
            _ => Ok(()),
        }
    }

    /// Run the session on its connection until that ends. `back`: the session had a
    /// connection before this one.
    fn run<H: Handler>(&mut self, handler: &mut H, rx: &mpsc::Receiver<Command>, back: bool) -> Result<()> {
        let (width, height) = self.size;
        let transport = match (self.c.encrypted(), self.c.security()) {
            (true, 19) => "TLS",
            (true, _) => "RSA-AES",
            (false, _) => "TCP",
        };
        self.shared.stats.lock().unwrap().transport = transport;
        let socket = self.shared.socket();
        // No message that stops in its middle is waited for longer than a silent server.
        // (And for as long as it takes where nobody looks: the sign-in's limit is over.)
        match self.keepalive {
            Some(k) => crate::transport::patience(socket.as_fd(), k.dead()).map_err(Error::Io)?,
            None => drop(crate::transport::patience(socket.as_fd(), Duration::ZERO)),
        }
        if back {
            self.unsettled = true;
            handler.reconnected(width.into(), height.into(), self.c.name());
        } else {
            handler.connected(width.into(), height.into(), self.c.name());
            handler.capabilities(self.caps);
        }
        handler.frame(self.c.desktop());
        if self.clipboard {
            handler.clipboard(ClipboardEvent::Ready);
        }
        self.c.request_update(false)?;
        loop {
            if self.shared.stop.load(Ordering::SeqCst) {
                return Ok(());
            }
            // What the other threads want, first: of several sizes asked for, the last.
            let mut commands: Vec<Command> = rx.try_iter().collect();
            let last_size = commands.iter().rposition(|c| matches!(c, Command::Resize(..)));
            for (i, command) in commands.drain(..).enumerate() {
                if matches!(command, Command::Resize(..)) && Some(i) != last_size {
                    continue;
                }
                self.command(handler, command)?;
            }
            self.follow(handler)?;
            // (Asked for now: the server may be waiting with an answer for a change.)
            self.again |= self.c.recover_video()?;
            self.pace(handler)?;
            // With updates coming unasked, the server is held to what we show.
            if self.continuous.is_some() && self.unshown.len() >= AHEAD {
                let left = HOLD.saturating_sub(self.holding.get_or_insert_with(Instant::now).elapsed());
                if !left.is_zero() {
                    let begun = Instant::now();
                    self.shared.wake.sleep_for(left).map_err(Error::Io)?;
                    // (A fence out meanwhile isn't to measure our own wait.)
                    self.paused += begun.elapsed();
                    continue;
                }
                self.unshown.pop_front();
            }
            self.holding = None;
            // Then one step of what the server sent, if it sent something.
            let buffered = self.c.pending() || self.c.stream().is_some_and(|t| t.buffered() > 0);
            let in_update = self.c.in_update();
            if !buffered {
                // A socket with nothing in it: what it has next, and all after it, comes
                // from then on (the link's speed is told by that).
                self.empty |= self.shared.wake.nothing(socket.as_fd()).map_err(Error::Io)?;
                // Nothing of the server's is waiting: a still picture's repair, if due.
                self.mend(handler)?;
                let answer = self.asked.map(|asked| match asked.sent {
                    Some(at) => CLIPBOARD_ANSWER.saturating_sub(at.elapsed()),
                    None => self.held(asked.format),
                });
                if answer.is_some_and(|left| left.is_zero()) {
                    if self.asked.is_some_and(|asked| asked.sent.is_some()) {
                        self.unanswered(handler);
                    } else {
                        self.ask(handler)?;
                    }
                    continue;
                }
                let patience = [self.patience(), self.mend_due(), self.c.video_due(), answer].into_iter().flatten().min();
                let begun = Instant::now();
                let readable = self.shared.wake.wait_for(socket.as_fd(), patience).map_err(Error::Io)?;
                // Inside an update, the wait is for its bytes: the link's time.
                if in_update {
                    self.arriving.1 += begun.elapsed();
                }
                if !readable {
                    self.alive()?;
                    continue;
                }
                if std::mem::take(&mut self.empty) {
                    self.first = Some(Instant::now());
                }
            }
            // Something of the server's is there: it lives.
            (self.heard, self.probed) = (Instant::now(), None);
            let before = self.shared.bytes_in.load(Ordering::Relaxed);
            let waited = |c: &Connection<Transport<S>>| c.stream().map_or(Duration::ZERO, Transport::waited);
            let waited_before = waited(&self.c);
            let event = self.c.advance()?;
            // (An update that begins without the socket having been empty since the
            // one before it began: when its bytes came isn't known.)
            if !in_update && self.c.in_update() {
                self.fresh = self.first.take();
            }
            if in_update || self.c.in_update() {
                let bytes = self.shared.bytes_in.load(Ordering::Relaxed) - before;
                self.gfx_bytes += bytes;
                self.arriving.0 += bytes;
            }
            // (Not the wait for an update's first byte: that is the screen's stillness.)
            if in_update {
                self.arriving.1 += waited(&self.c).saturating_sub(waited_before);
            }
            match event {
                Some(Event::Closed) => return Ok(()),
                Some(event) => self.event(handler, event)?,
                None => {}
            }
            self.told(handler);
        }
    }

    /// The counters, and what the connection can do, where either changed.
    fn told<H: Handler>(&mut self, handler: &mut H) {
        let (rectangles, last) = self.c.rectangles();
        {
            let mut stats = self.shared.stats.lock().unwrap();
            (stats.gfx_commands, stats.gfx_bytes, stats.codec) = (rectangles, self.gfx_bytes, encoding_name(last, self.c.asked_levels().jpeg));
            stats.bandwidth_kbps = self.link.kbps().unwrap_or(0);
        }
        let confirmed = self.c.confirmed();
        let sizes = confirmed.desktop_size && !self.prohibited && !self.view_only;
        let rich = confirmed.clipboard.is_some_and(|caps| [Format::Rtf, Format::Html, Format::Dib].iter().any(|f| caps.formats.has(*f)));
        let caps = Capabilities { resize: sizes, monitors: sizes, sound: confirmed.audio, rich_clipboard: rich, ..Capabilities::NONE };
        if caps != self.caps && !self.unsettled {
            self.caps = caps;
            *self.shared.caps.lock().unwrap() = caps;
            handler.capabilities(caps);
        }
    }

    /// What the picture's next update takes: nothing off screen; updates as they come
    /// from a server that has them; else the next request, once the last frame is on
    /// screen.
    fn pace<H: Handler>(&mut self, handler: &mut H) -> Result<()> {
        if !self.shown {
            // Off screen: the server is told to send nothing unasked, and isn't asked.
            if self.continuous.take().is_some() {
                self.c.continuous_updates(false)?;
            }
            return Ok(());
        }
        if !self.c.confirmed().continuous {
            // All of the picture again: now, whatever else is asked for and waited on.
            if std::mem::take(&mut self.again) {
                self.wanted = false;
                self.c.request_update(false)?;
            } else if self.wanted && self.unshown.is_empty() {
                self.wanted = false;
                self.c.request_update(true)?;
            }
            return Ok(());
        }
        self.again = false;
        // For the whole desktop, and again when its size has changed.
        if self.continuous != Some(self.c.size()) {
            self.c.continuous_updates(true)?;
            self.continuous = Some(self.c.size());
            if !std::mem::replace(&mut self.said_continuous, true) {
                handler.paced(true);
            }
        }
        // A new, empty surface: all of the picture is asked for, which a server
        // answers whether or not its updates come unasked.
        if self.c.stale() {
            self.c.request_update(false)?;
        }
        self.wanted = false;
        Ok(())
    }

    /// The levels asked for, where they follow the link and it is time to change them.
    fn follow<H: Handler>(&mut self, handler: &mut H) -> Result<()> {
        if !self.following {
            return Ok(());
        }
        if let Some(step) = self.link.decide(Instant::now()) {
            self.c.levels(step.levels)?;
            self.settle()?;
            // (A repair that was going on has its levels no longer: its piece comes as
            // these say, and is asked for again later if that is JPEG.)
            self.mending = None;
            if step.refresh {
                self.c.all_again();
                self.again = true;
            }
            handler.quality(&step);
        }
        Ok(())
    }

    /// The levels have just changed. A fence behind them: its answer comes once the
    /// server has taken the levels, after everything it made before. Without fences,
    /// one update may be on its way where each is asked for, and is let pass.
    fn settle(&mut self) -> Result<()> {
        self.settling = if self.c.confirmed().fence {
            self.fences = self.fences.wrapping_add(1);
            self.c.fence(fence::BLOCK_BEFORE, &[&b"q"[..], &self.fences.to_be_bytes()].concat())?;
            Settling::Fence(self.fences)
        } else {
            Settling::Updates(1)
        };
        Ok(())
    }

    /// How long until the repair's next step is due ([`repair`]): a piece to ask for,
    /// once no JPEG has come for long enough, or a piece's answer to give up. `None`:
    /// there is nothing to repair, or now isn't the time (nobody looks, levels or the
    /// whole picture are on their way, an update is being read).
    fn mend_due(&self) -> Option<Duration> {
        let quiet = self.repair?;
        if let Some(m) = &self.mending {
            return Some(repair::ANSWER.saturating_sub(m.asked.elapsed()));
        }
        let idle = self.shown && !self.c.in_update() && matches!(self.settling, Settling::Done) && !self.again && !self.c.stale();
        let at = self.jpeg_at.filter(|_| idle && self.c.lossy().any())?;
        Some(repair::wait(quiet, self.mend_failures).saturating_sub(at.elapsed()))
    }

    /// The repair's next step, if it is due: the first piece that holds JPEG is asked
    /// for again with no JPEG quality named, so that it comes exact.
    fn mend<H: Handler>(&mut self, handler: &mut H) -> Result<()> {
        if !self.mend_due().is_some_and(|left| left.is_zero()) {
            return Ok(());
        }
        // A piece is out, and its answer is overdue.
        if self.mending.is_some() {
            return self.mended(handler, true);
        }
        let Some(piece) = self.c.lossy().piece(repair::budget(self.link.kbps(), self.exact_weight)) else { return Ok(()) };
        let levels = self.c.asked_levels();
        let restore = levels.jpeg.is_some().then_some(levels);
        if restore.is_some() {
            self.c.levels(Levels { jpeg: None, ..levels })?;
        }
        self.c.request_part(piece)?;
        self.mending = Some(Mending { piece, asked: Instant::now(), restore });
        handler.repair(repair::Told::Asked(piece, self.c.lossy().squares_left()));
        Ok(())
    }

    /// A whole update came while a piece is out: its answer, or not yet. `bytes`: what
    /// the update weighed.
    fn mend_answer<H: Handler>(&mut self, handler: &mut H, bytes: u64) -> Result<()> {
        let Some(Mending { piece, restore, .. }) = self.mending else { return Ok(()) };
        // JPEG all the same: made before the server heard of the levels (the picture
        // moves again), or by a server that sends it whatever is asked.
        if self.c.last_had_jpeg() {
            return self.mended(handler, true);
        }
        // Exact, but the piece isn't: an update that was on its way.
        if !self.c.lossy().clean(piece) {
            return Ok(());
        }
        let (area, asked) = (self.c.last_area(), u64::from(piece.2) * u64::from(piece.3));
        self.exact_weight = repair::weight(bytes, area).unwrap_or(self.exact_weight);
        self.mend_failures = 0;
        let left = self.c.lossy().squares_left();
        handler.repair(repair::Told::Came(bytes, left));
        // More to do, and the answer was the piece alone: the next, at once. Had
        // something else come with it, the picture moves: the wait begins anew.
        let next = if area <= asked { self.c.lossy().piece(repair::budget(self.link.kbps(), self.exact_weight)) } else { None };
        match next {
            Some(piece) => {
                self.c.request_part(piece)?;
                self.mending = Some(Mending { piece, asked: Instant::now(), restore });
                handler.repair(repair::Told::Asked(piece, left));
                Ok(())
            }
            None => {
                self.jpeg_at = Some(Instant::now());
                self.mended(handler, false)
            }
        }
    }

    /// The repair ends, for now: the levels are asked for as they were. `failed`: the
    /// piece's answer wasn't exact, or never came.
    fn mended<H: Handler>(&mut self, handler: &mut H, failed: bool) -> Result<()> {
        let Some(m) = self.mending.take() else { return Ok(()) };
        if let Some(levels) = m.restore {
            self.c.levels(levels)?;
            self.settle()?;
        }
        if failed {
            self.mend_failures += 1;
            self.jpeg_at = Some(Instant::now());
            handler.repair(repair::Told::Failed(self.mend_failures));
        }
        Ok(())
    }

    /// A fence to measure the trip there and back with, when it is time for one: its
    /// answer comes once the server has done everything we sent before it.
    fn measure(&mut self) -> Result<()> {
        let due = self.measured.is_none_or(|at| at.elapsed() >= MEASURE_EVERY);
        if self.c.confirmed().fence && self.measuring.is_none() && due {
            self.fences = self.fences.wrapping_add(1);
            let now = Instant::now();
            (self.measuring, self.measured, self.paused) = (Some((self.fences, now)), Some(now), Duration::ZERO);
            self.c.fence(fence::BLOCK_BEFORE, &self.fences.to_be_bytes())?;
        }
        Ok(())
    }

    fn event<H: Handler>(&mut self, handler: &mut H, event: Event) -> Result<()> {
        // A clipboard that isn't shared: the server's is dropped. Looking only: ours
        // isn't given either, asked for or not.
        let theirs = matches!(event, Event::CutText(_) | Event::ClipboardFormats(_) | Event::Clipboard(_) | Event::CutTextTooLong(_) | Event::ClipboardTooLong(_));
        let wants_ours = matches!(event, Event::ClipboardRequest(_));
        if (theirs || wants_ours) && !self.clipboard || wants_ours && self.view_only {
            return Ok(());
        }
        match event {
            Event::Frame(frame) => {
                if self.c.size() != self.size {
                    self.size = self.c.size();
                    handler.desktop_resized(self.size.0.into(), self.size.1.into());
                }
                // Every update, asked for or not, is followed by one request (where
                // updates are asked for).
                let mut answer = None;
                if let Some(id) = frame.frame_id {
                    self.unsettled = false;
                    self.unshown.push_back(id);
                    self.wanted = true;
                    self.measure()?;
                    let (bytes, waited) = std::mem::take(&mut self.arriving);
                    let took = frame.started.map_or(waited, |at| at.elapsed());
                    self.link.measure(bytes, took, waited, self.fresh.take().map(|at| at.elapsed()));
                    let asked_whole = self.c.last_answered_all();
                    if asked_whole {
                        self.link.whole(bytes, self.c.last_had_jpeg());
                    }
                    // (Nor does what comes while a piece is asked for exact: it is exact
                    // whatever the levels were.)
                    let mending = self.mending.is_some();
                    if self.c.last_had_jpeg() {
                        self.jpeg_at = Some(Instant::now());
                    }
                    answer = Some(bytes);
                    match self.settling {
                        // (The picture we asked for whole says nothing of the others.)
                        Settling::Done if !asked_whole && !mending => {
                            // (An update's rectangles are of one encoding, as a rule.)
                            if matches!(self.c.rectangles().1, Some(encoding::TIGHT | encoding::ZRLE)) && !self.c.last_had_jpeg() {
                                self.link.inflated(bytes);
                            }
                            self.link.update(bytes, self.c.last_area(), self.c.last_had_jpeg(), took, waited);
                        }
                        Settling::Updates(left) => self.settling = if left > 1 { Settling::Updates(left - 1) } else { Settling::Done },
                        _ => {}
                    }
                }
                handler.frame(frame);
                // A piece that was asked for again, exact: this may be it.
                if let Some(bytes) = answer {
                    self.mend_answer(handler, bytes)?;
                }
            }
            // The answer to our fence: the trip there and back, smoothed as TCP's is
            // (RFC 6298: an eighth of each new one).
            Event::Fence { payload, .. } => {
                if matches!(self.settling, Settling::Fence(number) if payload[..] == [&b"q"[..], &number.to_be_bytes()].concat()[..]) {
                    self.settling = Settling::Done;
                }
                if let Some((_, sent)) = self.measuring.take_if(|(number, _)| payload == number.to_be_bytes()) {
                    let ms = sent.elapsed().saturating_sub(self.paused).as_secs_f64() * 1000.0;
                    let rtt = self.rtt.map_or(ms, |old| old + (ms - old) / 8.0);
                    self.rtt = Some(rtt);
                    self.shared.stats.lock().unwrap().rtt_ms = rtt.round().max(1.0) as u32;
                }
            }
            Event::Bell => handler.bell(),
            Event::Audio(audio) => handler.audio(audio),
            Event::Undecoded { why, given_up } => handler.undecoded(&why, given_up),
            Event::CutText(text) => {
                self.unanswered(handler);
                self.theirs = Theirs::Text(text);
                self.list += 1;
                handler.clipboard(ClipboardEvent::RemoteFormats(&[windows_format(Format::Text)]));
            }
            // (What was asked of the clipboard that is gone won't come, or comes late.)
            Event::ClipboardFormats(formats) => {
                self.unanswered(handler);
                self.theirs = Theirs::Formats(formats);
                self.list += 1;
                let formats: Vec<ClipFormat> = formats.iter().map(windows_format).collect();
                handler.clipboard(ClipboardEvent::RemoteFormats(&formats));
            }
            Event::Clipboard(clip) => {
                let has = |f| match f {
                    Format::Text => clip.text.is_some(),
                    Format::Rtf => clip.rtf.is_some(),
                    Format::Html => clip.html.is_some(),
                    Format::Dib => clip.dib.is_some(),
                };
                match self.asked.take_if(|asked| asked.sent.is_some() && has(asked.format)) {
                    Some(Asked { id, format, .. }) => {
                        let data = match format {
                            Format::Text => clip.text.as_deref().map(text_to_windows),
                            Format::Rtf => clip.rtf,
                            Format::Html => clip.html,
                            Format::Dib => clip.dib,
                        };
                        handler.clipboard(ClipboardEvent::RemoteData { format: id, data: data.as_deref(), list: self.list });
                    }
                    // Not what is wanted: the answer to a request that was given up, or
                    // a server that hasn't got it.
                    None => {
                        let nothing = clip == Clip::default();
                        self.other_answer(handler, |f| nothing || has(f))?;
                    }
                }
            }
            // Copied there, and too long to keep. What was copied before it is gone from
            // the server's clipboard: a paste here mustn't give that.
            Event::CutTextTooLong(bytes) => {
                self.unanswered(handler);
                self.theirs = Theirs::Nothing;
                self.list += 1;
                handler.clipboard(ClipboardEvent::RemoteFormats(&[]));
                handler.their_text_too_long(bytes);
            }
            // Too long to keep: a request for it has failed, and nothing else is said.
            Event::ClipboardTooLong(_) => self.other_answer(handler, |_| true)?,
            Event::ClipboardRequest(formats) => {
                let wanted: VecDeque<(Format, u32)> = self.ours.iter().filter_map(asked_as).filter(|(f, _)| formats.has(*f)).collect();
                self.begin_giving(Some(Giving::Formats(wanted, Clip::default())));
                self.give(handler)?;
            }
            Event::Cursor(shape) => {
                let before = self.cursor.take();
                if shape.width == 0 || shape.height == 0 {
                    handler.pointer(PointerUpdate::Hidden);
                } else {
                    self.cursors += 1;
                    let (id, width, height) = (self.cursors, shape.width.into(), shape.height.into());
                    let source = PointerSource { width, height, xor_bpp: 32, xor_len: shape.bgra.len() as u32, and_len: 0 };
                    let image = PointerImage { width, height, hotspot_x: shape.hot_x.into(), hotspot_y: shape.hot_y.into(), bgra: &shape.bgra, source };
                    handler.pointer(PointerUpdate::New { id, image });
                    handler.pointer(PointerUpdate::Set { id });
                    self.cursor = Some(id);
                }
                if let Some(id) = before {
                    handler.pointer(PointerUpdate::Free { id });
                }
            }
            Event::Layout(layout) => {
                if layout.cause == Cause::Us && layout.outcome == Outcome::Prohibited {
                    self.prohibited = true;
                }
                // (Passed on to someone: what comes of it is still to come.)
                if layout.cause == Cause::Us && layout.outcome != Outcome::Forwarded {
                    self.sizes_out = self.sizes_out.saturating_sub(1);
                }
                handler.screens(&layout);
            }
            Event::Leds(leds) => {
                self.leds = Some(leds);
                handler.keyboard_indicators(u16::from(leds.scroll) | u16::from(leds.num) << 1 | u16::from(leds.caps) << 2);
            }
            Event::PointerMode { relative } => handler.pointer_mode(relative),
            Event::Closed => {}
        }
        Ok(())
    }

    /// What was asked of the server's clipboard, if something was, won't come, or comes
    /// late.
    fn unanswered<H: Handler>(&mut self, handler: &mut H) {
        if let Some(asked) = self.asked.take() {
            self.give_up(asked);
            handler.clipboard(ClipboardEvent::RemoteData { format: asked.id, data: None, list: self.list });
        }
    }

    /// A request nobody waits for any more: its answer may still come.
    fn give_up(&mut self, asked: Asked) {
        if asked.sent.is_some() {
            self.late.retain(|l| l.format != asked.format);
            self.late.push(Late { format: asked.format, list: self.list, since: Instant::now() });
        }
    }

    /// How long a request for this format waits yet: while the answer to one that was
    /// given up may come, and would be an older clipboard's.
    fn held(&self, format: Format) -> Duration {
        let late = self.late.iter().find(|l| l.format == format && l.list != self.list);
        late.map_or(Duration::ZERO, |l| CLIPBOARD_LATE.saturating_sub(l.since.elapsed()))
    }

    /// Ask the server for the format that is wanted, unless that has to wait.
    fn ask<H: Handler>(&mut self, handler: &mut H) -> Result<()> {
        let Some(asked) = self.asked.filter(|asked| asked.sent.is_none()) else { return Ok(()) };
        let format = asked.format;
        if !self.held(format).is_zero() {
            return Ok(());
        }
        match self.c.clipboard_request(Formats::of(&[format])) {
            Ok(()) => {
                // (What comes in this format from now on is taken for the answer.)
                self.late.retain(|l| l.format != format);
                self.asked = Some(Asked { sent: Some(Instant::now()), ..asked });
            }
            Err(Error::NotConfirmed(_)) => self.unanswered(handler),
            Err(e) => return Err(e),
        }
        Ok(())
    }

    /// The server answered, without what is wanted now: the oldest request given up that
    /// this can be the answer to has it, and what waited for that is asked for. With no
    /// such request, the server hasn't got what is wanted.
    fn other_answer<H: Handler>(&mut self, handler: &mut H, answers: impl Fn(Format) -> bool) -> Result<()> {
        // (One left unanswered for that long is taken for ignored.)
        self.late.retain(|l| l.since.elapsed() < CLIPBOARD_ANSWER);
        if let Some(i) = self.late.iter().position(|l| answers(l.format)) {
            self.late.remove(i);
            return self.ask(handler);
        }
        if let Some(asked) = self.asked.take_if(|asked| asked.sent.is_some()) {
            handler.clipboard(ClipboardEvent::RemoteData { format: asked.id, data: None, list: self.list });
        }
        Ok(())
    }

    /// Something else of our clipboard is to be given from now on, or nothing.
    fn begin_giving(&mut self, giving: Option<Giving>) {
        self.giving = giving;
        self.round += 1;
    }

    /// Ask the session for the next format the server wants of our clipboard, or, with
    /// all of them in hand, send them. While the session has a question it hasn't
    /// answered, the next one waits.
    fn give<H: Handler>(&mut self, handler: &mut H) -> Result<()> {
        let format = match &mut self.giving {
            Some(Giving::Formats(wanted, clip)) => match wanted.front() {
                Some((_, id)) => *id,
                None => {
                    let clip = std::mem::take(clip);
                    self.giving = None;
                    return dropped(self.c.clipboard_provide(&clip));
                }
            },
            Some(Giving::Text) => CF_UNICODETEXT,
            None => return Ok(()),
        };
        if self.questioned.is_none() {
            self.questioned = Some(self.round);
            handler.clipboard(ClipboardEvent::DataRequest { format });
        }
        Ok(())
    }

    fn command<H: Handler>(&mut self, handler: &mut H, command: Command) -> Result<()> {
        // Looking only: nothing that would change the server's side. (What paces the
        // picture, and asking for what the server copied, still go.)
        let changes = matches!(command, Command::Input(_) | Command::Resize(..) | Command::Layout(_) | Command::Offer(_) | Command::Respond(_));
        let clipboard = matches!(command, Command::Offer(_) | Command::Respond(_) | Command::Request(_));
        if changes && self.view_only || clipboard && !self.clipboard {
            return Ok(());
        }
        match command {
            Command::Input(ev) => self.input(ev),
            // A frame on screen, and those before it with it.
            Command::Ack(id) => {
                if let Some(at) = self.unshown.iter().position(|frame| *frame == id) {
                    self.unshown.drain(..=at);
                }
                Ok(())
            }
            Command::Show(shown) => {
                self.shown = shown;
                Ok(())
            }
            // All of the picture again, with the next request: as after a change of
            // quality.
            Command::Redraw => {
                self.c.all_again();
                self.again = true;
                Ok(())
            }
            Command::Resize(width, height) => {
                let side = |v: u32| v.clamp(1, MAX_SIDE) as u16;
                let (width, height) = (side(width), side(height));
                // The size it has already isn't asked for, unless another is on its way:
                // the desktop would stay at that one.
                if self.prohibited || self.sizes_out == 0 && (width, height) == self.c.size() {
                    return Ok(());
                }
                // One screen, the server's first where it has one: its number is kept.
                let first = self.c.screens().first().copied().unwrap_or(Screen { id: 0, x: 0, y: 0, width, height, flags: 0 });
                self.ask_size(width, height, &[Screen { x: 0, y: 0, width, height, ..first }])
            }
            Command::Layout(layout) => {
                if self.prohibited {
                    return Ok(());
                }
                // Our monitors as the desktop's screens, keeping the numbers of those
                // the server has and numbering the new ones after them.
                let known: Vec<Screen> = self.c.screens().to_vec();
                let mut fresh = known.iter().map(|s| s.id).max().map_or(0, |id| id.wrapping_add(1));
                let side = |v: i32| v.clamp(0, MAX_SIDE as i32) as u16;
                let mut screens = Vec::new();
                for (i, m) in layout.monitors.iter().enumerate() {
                    let (id, flags) = known.get(i).map_or_else(
                        || {
                            fresh = fresh.wrapping_add(1);
                            (fresh.wrapping_sub(1), 0)
                        },
                        |s| (s.id, s.flags),
                    );
                    screens.push(Screen { id, x: side(m.left - layout.desktop_left), y: side(m.top - layout.desktop_top), width: side(m.width()), height: side(m.height()), flags });
                }
                self.ask_size(side(layout.desktop_width), side(layout.desktop_height), &screens)
            }
            Command::Offer(formats) => {
                self.ours = formats;
                self.begin_giving(None);
                let ours = Formats::of(&self.ours.iter().filter_map(format_of).collect::<Vec<_>>());
                if self.c.confirmed().clipboard.is_some_and(|caps| caps.notify) {
                    return dropped(self.c.clipboard_offer(ours));
                }
                // A server that isn't told what our clipboard holds is given its text.
                if ours.has(Format::Text) {
                    self.begin_giving(Some(Giving::Text));
                    self.give(handler)?;
                }
                Ok(())
            }
            Command::Respond(data) => {
                // The answer to a question of an earlier round: of a clipboard that has
                // changed, or for a request that another replaced. What is wanted now is
                // asked for instead.
                if self.questioned.take() != Some(self.round) {
                    return self.give(handler);
                }
                match self.giving.take() {
                    Some(Giving::Formats(mut wanted, mut clip)) => {
                        match (wanted.pop_front(), data) {
                            (Some((Format::Text, _)), Some(data)) => clip.text = Some(text_from_windows(&data)),
                            (Some((Format::Rtf, _)), data) => clip.rtf = data,
                            (Some((Format::Html, _)), data) => clip.html = data,
                            (Some((Format::Dib, _)), data) => clip.dib = data,
                            _ => {}
                        }
                        self.giving = Some(Giving::Formats(wanted, clip));
                        self.give(handler)
                    }
                    Some(Giving::Text) => {
                        let Some(text) = data.as_deref().map(text_from_windows) else { return Ok(()) };
                        // Through the Extended Clipboard where the server takes text
                        // unasked, at this length: it keeps every character.
                        let unasked = self.c.confirmed().clipboard.filter(|caps| caps.provide && caps.formats.has(Format::Text)).map_or(0, |caps| caps.sizes[0]);
                        if text.len() < unasked as usize {
                            dropped(self.c.clipboard_provide(&Clip { text: Some(text), ..Clip::default() }))
                        } else {
                            match self.c.cut_text(&text) {
                                Err(Error::Ours(_)) => handler.text_too_long(text.len()),
                                sent => drop(sent?),
                            }
                            Ok(())
                        }
                    }
                    None => Ok(()),
                }
            }
            Command::Request(format) => {
                let failed = |handler: &mut H, list| handler.clipboard(ClipboardEvent::RemoteData { format, data: None, list });
                match (&self.theirs, format_of(&windows_format_by_id(format))) {
                    (Theirs::Text(text), Some(Format::Text)) => {
                        let data = text_to_windows(text);
                        handler.clipboard(ClipboardEvent::RemoteData { format, data: Some(&data), list: self.list });
                    }
                    // (One request at a time: a caller that asks again has given up the
                    // one before.)
                    (Theirs::Formats(formats), Some(wanted)) if formats.has(wanted) => {
                        if let Some(before) = self.asked.replace(Asked { id: format, format: wanted, sent: None }) {
                            self.give_up(before);
                        }
                        self.ask(handler)?;
                    }
                    _ => failed(handler, self.list),
                }
                Ok(())
            }
        }
    }

    /// Ask for a size of the desktop, with these screens, where the server takes one.
    fn ask_size(&mut self, width: u16, height: u16, screens: &[Screen]) -> Result<()> {
        let asked = self.c.set_desktop_size(width, height, screens);
        self.sizes_out += usize::from(asked.is_ok());
        dropped(asked)
    }

    /// A key, down or up, by scancode where the server takes them and else by keysym.
    fn key(&mut self, scancode: u32, keysym: u32, down: bool) -> Result<()> {
        let (code, extended) = ((scancode & 0xff) as u8, scancode & 0x100 != 0);
        if self.c.confirmed().key_codes && (1..=0x7f).contains(&code) && scancode < 0x200 {
            self.c.key_code(keysym, code, extended, down)
        } else if keysym != 0 {
            self.c.key(keysym, down)
        } else {
            // Neither a place the server takes nor a name: RFB has no message for it.
            self.keys_dropped += 1;
            Ok(())
        }
    }

    /// A lock key goes down: the server's lock turns, which is taken as done. The lock
    /// state the session sends right after its key is then no difference to make up
    /// for with a second press, before the server's lights could say so. (Its next
    /// report says how it is.) By the key's name where it has one: a layout may have
    /// another key at a lock's place.
    fn lock_pressed(&mut self, scancode: u32, keysym: u32) {
        let Some(leds) = self.leds.as_mut() else { return };
        let lock = match (keysym, scancode) {
            (0xffe5, _) | (0, 0x3a) => &mut leds.caps,
            (0xff7f, _) | (0, 0x45) => &mut leds.num,
            (0xff14, _) | (0, 0x46) => &mut leds.scroll,
            _ => return,
        };
        *lock = !*lock;
    }

    fn tap(&mut self, scancode: u32, keysym: u32) -> Result<()> {
        self.key(scancode, keysym, true)?;
        self.key(scancode, keysym, false)
    }

    /// The buttons as they are held now, and the pointer: where it is (`at`), or, for
    /// a server whose mouse takes motion, how far it moved (`by`).
    fn pointer(&mut self, by: (i32, i32)) -> Result<()> {
        if self.c.relative() {
            return self.c.pointer_by(self.buttons, self.forward, by.0, by.1);
        }
        let (width, height) = self.c.size();
        self.at = (self.at.0.clamp(0, i32::from(width) - 1), self.at.1.clamp(0, i32::from(height) - 1));
        self.c.pointer_at(self.buttons, self.forward, self.at.0, self.at.1)
    }

    /// The pointer is at (`x`, `y`) of the desktop now: how far that is from where it
    /// was, for a server that takes motion.
    fn moved_to(&mut self, x: i32, y: i32) -> (i32, i32) {
        let by = (x.saturating_sub(self.at.0), y.saturating_sub(self.at.1));
        self.at = (x, y);
        by
    }

    fn button(&mut self, button: MouseButton, down: bool, by: (i32, i32)) -> Result<()> {
        // RFC 6143, 7.5.5: bits 0 to 2 are left, middle and right; 3 to 6 the wheel;
        // 7 is the eighth button, "back". A ninth, "forward", has a bit only in the
        // second mask of a server that takes one: no other server hears of it.
        let bit = match button {
            MouseButton::Left => 1,
            MouseButton::Middle => 2,
            MouseButton::Right => 4,
            MouseButton::X1 => 0x80,
            MouseButton::X2 if self.c.confirmed().extended_buttons || self.forward => {
                self.forward = down;
                return self.pointer(by);
            }
            MouseButton::X2 => return Ok(()),
        };
        self.buttons = if down { self.buttons | bit } else { self.buttons & !bit };
        self.pointer(by)
    }

    fn input(&mut self, ev: InputEvent) -> Result<()> {
        match ev {
            InputEvent::Key { scancode, down: true, keysym, repeat } => {
                // A press without a name (the session presses a held modifier again when
                // its window has the keyboard back) is the key as it was pressed.
                // One held before our window had the keyboard was never pressed here: a
                // modifier is named by its place then.
                let keysym = if keysym == 0 { self.held.get(&scancode).copied().unwrap_or_else(|| modifier_keysym(scancode)) } else { keysym };
                self.held.insert(scancode, keysym);
                if !repeat {
                    self.lock_pressed(scancode, keysym);
                }
                self.key(scancode, keysym, true)
            }
            // A release names the key as its press did, whatever the layout says now.
            InputEvent::Key { scancode, down: false, keysym, .. } => {
                let keysym = self.held.remove(&scancode).unwrap_or(keysym);
                self.key(scancode, keysym, false)
            }
            // XK_Pause; QEMU's code for it is 0xc6.
            InputEvent::Pause => self.tap(0x146, 0xff13),
            InputEvent::Unicode { code, down } => {
                let slot = usize::from(down);
                let character = match code {
                    0xd800..=0xdbff => {
                        self.high[slot] = Some(code);
                        return Ok(());
                    }
                    0xdc00..=0xdfff => match self.high[slot].take() {
                        Some(high) => 0x10000 + ((u32::from(high) - 0xd800) << 10) + (u32::from(code) - 0xdc00),
                        None => return Ok(()),
                    },
                    _ => u32::from(code),
                };
                self.c.key(keysym_of(character), down)
            }
            InputEvent::MouseMove { x, y } => {
                let by = self.moved_to(x, y);
                self.pointer(by)
            }
            InputEvent::MouseButton { button, down, x, y } => {
                let by = self.moved_to(x, y);
                self.button(button, down, by)
            }
            // The pointer is locked here: its motion goes as it is to a server that
            // takes motion (ours stays where it was locked), and moves the place we
            // name to any other.
            InputEvent::RelMove { dx, dy } => {
                if !self.c.relative() {
                    self.at = (self.at.0.saturating_add(dx), self.at.1.saturating_add(dy));
                }
                self.pointer((dx, dy))
            }
            InputEvent::RelButton { button, down } => self.button(button, down, (0, 0)),
            // A step of the wheel is a press and a release of its button: 4 up, 5 down,
            // 6 left, 7 right.
            InputEvent::Wheel { delta, horizontal } => {
                let axis = usize::from(horizontal);
                self.wheel[axis] += i32::from(delta);
                while self.wheel[axis].abs() >= 120 {
                    let forward = self.wheel[axis] > 0;
                    self.wheel[axis] -= if forward { 120 } else { -120 };
                    let bit = match (horizontal, forward) {
                        (false, true) => 0x08,
                        (false, false) => 0x10,
                        (true, false) => 0x20,
                        (true, true) => 0x40,
                    };
                    self.buttons |= bit;
                    self.pointer((0, 0))?;
                    self.buttons &= !bit;
                    self.pointer((0, 0))?;
                }
                Ok(())
            }
            // RFB can't set a lock: where the server reports its lights, a lock that
            // differs from ours is pressed once. Where it doesn't, nothing is known,
            // and nothing done.
            InputEvent::FocusIn { toggle_states } | InputEvent::SyncLocks { toggle_states } => {
                let Some(mut leds) = self.leds else { return Ok(()) };
                let locks: [(u16, &mut bool, u32, u32); 3] = [(1, &mut leds.scroll, 0x46, 0xff14), (2, &mut leds.num, 0x45, 0xff7f), (4, &mut leds.caps, 0x3a, 0xffe5)];
                let mut taps = Vec::new();
                for (bit, on, scancode, keysym) in locks {
                    if (toggle_states & bit != 0) != *on {
                        // (Taken as done, until the server's next report says otherwise.)
                        *on = !*on;
                        taps.push((scancode, keysym));
                    }
                }
                self.leds = Some(leds);
                taps.into_iter().try_for_each(|(scancode, keysym)| self.tap(scancode, keysym))
            }
        }
    }
}

/// What a modifier's key is called whatever the layout, by its scancode; 0 for any other
/// key. Not the right Alt: a layout makes AltGr of it, or leaves it Alt.
fn modifier_keysym(scancode: u32) -> u32 {
    match scancode {
        0x2a => 0xffe1,  // Shift_L
        0x36 => 0xffe2,  // Shift_R
        0x1d => 0xffe3,  // Control_L
        0x11d => 0xffe4, // Control_R
        0x38 => 0xffe9,  // Alt_L
        0x15b => 0xffeb, // Super_L
        0x15c => 0xffec, // Super_R
        _ => 0,
    }
}

/// The format a number stands for, among those we give out.
fn windows_format_by_id(id: u32) -> ClipFormat {
    match id {
        HTML_ID => windows_format(Format::Html),
        RTF_ID => windows_format(Format::Rtf),
        id => ClipFormat { id, name: None },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_have_their_keysyms() {
        assert_eq!(keysym_of('a' as u32), 0x61);
        assert_eq!(keysym_of('é' as u32), 0xe9);
        assert_eq!(keysym_of('\r' as u32), 0xff0d);
        assert_eq!(keysym_of('\t' as u32), 0xff09);
        assert_eq!(keysym_of(0x7f), 0xffff);
        assert_eq!(keysym_of('€' as u32), 0x0100_20ac);
        assert_eq!(keysym_of(0x1f600), 0x0101_f600);
    }

    #[test]
    fn text_goes_to_windows_form_and_back() {
        let windows = text_to_windows("a\nb\r\n€\u{1f600}");
        let units: Vec<u16> = windows.as_chunks().0.iter().map(|b| u16::from_le_bytes(*b)).collect();
        assert_eq!(units, [0x61, 0x0d, 0x0a, 0x62, 0x0d, 0x0a, 0x20ac, 0xd83d, 0xde00, 0]);
        assert_eq!(text_from_windows(&windows), "a\nb\n€\u{1f600}");
        // Up to the NUL, and an odd byte at the end is left out.
        assert_eq!(text_from_windows(&[b'x', 0, 0, 0, b'y', 0]), "x");
        assert_eq!(text_from_windows(&[b'x', 0, b'y']), "x");
    }

    #[test]
    fn clipboard_formats_map_both_ways() {
        for f in Format::ALL {
            assert_eq!(format_of(&windows_format(f)), Some(f));
            assert_eq!(format_of(&windows_format_by_id(windows_format(f).id)), Some(f));
        }
        // Another program's number for HTML: the name decides.
        assert_eq!(format_of(&ClipFormat { id: 0xC123, name: Some(HTML_NAME.into()) }), Some(Format::Html));
        // A bitmap is one with either header, and is asked for with the one that is sent.
        let old = ClipFormat { id: CF_DIB, name: None };
        assert_eq!(format_of(&old), Some(Format::Dib));
        assert_eq!(asked_as(&old), Some((Format::Dib, CF_DIBV5)));
        assert_eq!(asked_as(&ClipFormat { id: 0xC123, name: Some(HTML_NAME.into()) }), Some((Format::Html, 0xC123)));
        // Windows' plain text and what we don't know: not ours.
        for id in [1, 0xC050] {
            assert_eq!(format_of(&ClipFormat { id, name: None }), None);
        }
    }
}
