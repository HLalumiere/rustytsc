//! A connection: spice-client-glib's session on a thread of its own.
//!
//! The library keeps its timers and idle calls on GLib's *default* main context, so the
//! connection's thread runs that one, and a process has one SPICE connection at a time.
//!
//! What the thread does beside the library's own work happens in one place,
//! [`Driver::turn`]: the session's commands, a password to ask for, a time that has run
//! out, a frame to copy. The sources that bring it about ([`poke`]) hold nothing, so
//! none left behind in the context can outlive what it points to.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::os::fd::BorrowedFd;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use glib::prelude::*;
use glib::translate::{from_glib_full, ToGlibPtr};
use glib::{ControlFlow, MainContext, MainLoop, Object, Priority, Value};
use remote::{Capabilities, ClipFormat, ClipboardEvent, Copying, EndReason, GfxFrame, GfxOp, InputEvent, NoTunnel, PointerImage, PointerSource, PointerUpdate, Rect, Stats, MAX_BATCH_BYTES};
use spice_sys::{agent, channel, event, mouse, DisplayPrimary, Library, MonitorConfig};
use spice_sys::clipboard::{BMP, COPIED, NONE, PNG, UTF8_TEXT};
use tls::Certificate;
use zeroize::Zeroizing;

use crate::clipboard::{format_of, from_agent, is_files, to_agent, type_of};
use crate::damage::Damage;
use crate::displays::{self, Desktop, Shown};
use crate::folders::Served;
use crate::input::{Input, Step};
use crate::link::{self, Ended, Link};
use crate::pixels::{self, Format};
use crate::reach::{longest, reach, Reached, Unreached, Way};
use crate::paste::{self, Listed};
use crate::pointers::{Pointers, Shows};
use crate::usb;
use crate::sound::{self, Sound};

/// Frames that may wait to be shown before the next is copied.
pub const AHEAD: usize = 3;
/// The largest desktop we draw, each way and in all (RFB's).
pub const MAX_SIDE: u32 = 16384;
pub const MAX_PIXELS: u64 = 8192 * 8192;
/// The largest pointer shape taken, each way.
const MAX_SHAPE: i32 = 1024;
/// Displays are numbered below this, as the channels' numbers are.
const MOST: i32 = displays::MOST as i32;
/// The surface the picture is on.
const SURFACE: u16 = 0;
/// The most the clipboard carries at once, either way (what the session takes).
const MAX_CLIPBOARD: i32 = 64 << 20;
/// Questions of the agent's for our clipboard that may wait for their turn.
const MAX_WANTED: usize = 64;
/// How often the counters are read, and times looked at.
const TICK: Duration = Duration::from_millis(500);
/// How long the library gets to end its channels.
const ENDING: Duration = Duration::from_secs(2);
/// Within this, a server that closes one connection has closed them all.
const SETTLES: Duration = Duration::from_millis(100);
/// A channel the session can do without, and the session after it for this long: its end says
/// nothing of how the others will.
const ALONE: Duration = Duration::from_secs(1);
/// How long a picture may stand still while the machine's displays change one by one.
const HOLD: Duration = Duration::from_millis(500);
/// How long the displays that are on may take to their new sizes before others come on.
const FIRST: Duration = Duration::from_millis(700);
/// How long the machine may take to lay its displays out as asked, before it is said not to.
const LAYOUT_ANSWER: Duration = Duration::from_millis(2500);
/// How long the agent may take to be heard again on a new connection, before what it
/// could do is said to be gone.
const GRACE: Duration = Duration::from_secs(3);

/// Where a connection goes, and how.
#[derive(Debug, Clone)]
pub struct Options {
    pub host: String,
    /// A port with TLS or without it: the server's answer says which it is.
    pub port: u16,
    /// The server as messages name it.
    pub place: String,
    pub way: Way,
    /// Without TLS there is no session.
    pub encrypted_only: bool,
    /// The way's tunnel ends on the server's own computer.
    pub ends_there: bool,
    /// The clipboard is shared, both ways.
    pub clipboard: bool,
    /// The machine's sound is played here.
    pub sound: bool,
    /// The machine may hear this computer's microphone.
    pub microphone: bool,
    /// How long the server may take to answer, and then to show its first picture.
    pub patience: Duration,
    /// Whether a session whose connection broke is brought back, and how.
    pub reconnect: Option<Reconnect>,
    /// The session is for several monitors. Else a machine whose agent can switch its
    /// further displays off shows its first one alone.
    pub several: bool,
    /// Folders the machine may read and write, each with the name it has there.
    pub folders: Vec<(String, std::path::PathBuf)>,
    /// The machine gets USB devices of this computer's ([`Handler::usb`]).
    pub usb: bool,
    /// How the server is to pack pictures, and which video codec it is to take first.
    pub compression: Option<Compression>,
    pub codec: Option<Codec>,
}

/// How a session whose connection broke is brought back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reconnect {
    /// The most new connections tried, one after the other, before the session ends with
    /// what the last one failed on. Counted anew after one that brought it back for good:
    /// with a picture, and for `pause` at the least.
    pub attempts: u32,
    /// The wait before each attempt but the first, which is made at once.
    pub pause: Duration,
}

impl Default for Reconnect {
    /// Twenty attempts three seconds apart, as every protocol's session has.
    fn default() -> Self {
        Self { attempts: 20, pause: Duration::from_secs(3) }
    }
}

/// What a session hears of its connection, all of it on the connection's thread.
pub trait Handler: Send + 'static {
    /// The server is there. Its connections are inside TLS (`encrypted`), or have no
    /// encryption but for the password. Said once, before anything is sent: whether to
    /// go on.
    fn reached(&mut self, encrypted: bool) -> bool;
    /// The server's certificate doesn't verify: whether to go on with it.
    fn certificate(&mut self, certificate: &Certificate) -> bool;
    /// The server wants a password (a "ticket"), or another than the last (`retry`).
    /// `None` gives up. The thread waits meanwhile; no connection is open.
    fn password(&mut self, retry: bool) -> Option<Zeroizing<String>>;
    /// The first picture is there; the frames follow.
    fn connected(&mut self, width: u32, height: u32);
    /// The desktop has a new size; the frame that follows makes its surface.
    fn desktop_resized(&mut self, _width: u32, _height: u32) {}
    /// The parts of the desktop that are the machine's displays; the frame that follows
    /// has them so.
    fn screens(&mut self, _screens: Vec<Rect>) {}
    /// The displays have the layout asked for last, or won't.
    fn layout_answer(&mut self, _taken: bool) {}
    /// The server is a socket on this computer: nothing goes over a network, and there is
    /// nothing to encrypt.
    fn local(&mut self) {}
    /// How files that the user pasted are going to the machine.
    fn pasting(&mut self, _how: Copying) {}
    /// The USB device at this bus and address, there from the start or plugged in just now
    /// (`later`): its name, if the machine is to have it.
    fn usb(&mut self, _bus: u16, _address: u8, _later: bool) -> Option<String> {
        None
    }
    /// Steps for the GPU. One with an id is to be acknowledged once it is on screen.
    fn frame(&mut self, frame: GfxFrame);
    fn pointer(&mut self, _update: PointerUpdate<'_>) {}
    /// What the guest's mouse takes has changed: how far the pointer moved (`relative`),
    /// or where it is, as at the start.
    fn pointer_mode(&mut self, _relative: bool) {}
    /// What the connection can do has changed: the machine's agent came or went. (Until
    /// this is said: nothing but the picture, the keyboard and the mouse.)
    fn capabilities(&mut self, _caps: Capabilities) {}
    /// The clipboard: formats are Windows', text UTF-16.
    fn clipboard(&mut self, _ev: ClipboardEvent<'_>) {}
    /// The machine's sound. The answer to [`Sound::Data`] is how long until it is heard, in
    /// milliseconds; to the others, nothing.
    fn sound(&mut self, _sound: Sound<'_>) -> u32 {
        0
    }
    /// A program in the machine records: the microphone's sound, in this format, is for
    /// `to`, until this is called again; with `None`, it records no more.
    fn record(&mut self, _to: Option<(sound::Format, Microphone)>) {}
    /// Something of the server's that isn't used, for the log.
    fn note(&mut self, _what: &str) {}
    /// The connection broke (`why`, as the session's end would have said it), and a new one
    /// is about to be tried: the `attempt`th of `most`. Nothing of the old one is valid
    /// from here on. The questions of a first connection come again, then
    /// [`reconnected`](Self::reconnected), or this again, or the end.
    fn reconnecting(&mut self, _attempt: u32, _most: u32, _why: &str) {}
    /// The session is back: the desktop's size, and the frames follow as the first time.
    fn reconnected(&mut self, _width: u32, _height: u32) {}
    /// The session ended. Called once, last.
    fn disconnected(&mut self, reason: EndReason);
}

enum Command {
    Input(InputEvent),
    Ack(u32),
    Show(bool),
    Resize(u32, u32),
    /// A display at each of these places.
    Layout(Vec<Rect>),
    /// Our clipboard holds these.
    Offer(Vec<ClipFormat>),
    /// The machine's clipboard is wanted in this format.
    Request(u32),
    /// Our clipboard's data, as was asked.
    Respond(Option<Vec<u8>>),
    /// The user pastes: files on our clipboard go to the machine.
    Paste,
    /// The microphone's samples, for the recording of that number.
    Recorded(u64, Vec<i16>),
    Disconnect,
}

/// What the handle and the connection's thread share.
#[derive(Default)]
struct Shared {
    stats: Mutex<Stats>,
    /// A [`poke`] for the commands is on its way.
    poked: AtomicBool,
    /// Samples of the microphone's on their way to the connection's thread.
    recorded: AtomicUsize,
}

/// Have the commands seen to, unless that is on its way already.
fn call(shared: &Shared) {
    if !shared.poked.swap(true, Ordering::AcqRel) {
        poke_soon();
    }
}

/// Where the microphone's sound goes while the machine records.
pub struct Microphone {
    tx: mpsc::Sender<Command>,
    shared: Arc<Shared>,
    /// Which recording this is for.
    number: u64,
    /// The most samples that may wait.
    room: usize,
}

impl Microphone {
    /// Interleaved samples, whole frames. False once the connection is gone. (Dropped when
    /// too many wait; those of a recording that is over go nowhere.)
    pub fn send(&self, samples: Vec<i16>) -> bool {
        let count = samples.len();
        if self.shared.recorded.fetch_add(count, Ordering::AcqRel) + count > self.room {
            self.shared.recorded.fetch_sub(count, Ordering::AcqRel);
            return true;
        }
        let sent = self.tx.send(Command::Recorded(self.number, samples)).is_ok();
        call(&self.shared);
        sent
    }
}

pub struct Session;

impl Session {
    /// Start a connection; how it goes is the handler's to hear. An error is one of this
    /// machine: no library, no thread.
    pub fn connect<H: Handler>(options: Options, handler: H) -> Result<SessionHandle, String> {
        crate::available()?;
        let library = spice_sys::library()?;
        let shared = Arc::new(Shared::default());
        let (tx, rx) = mpsc::channel();
        let theirs = (tx.clone(), shared.clone());
        let thread = std::thread::Builder::new().name("spice".into()).spawn(move || run(library, options, handler, rx, theirs)).map_err(|e| e.to_string())?;
        Ok(SessionHandle { tx, shared, thread: Some(thread) })
    }
}

/// A running connection. Dropped, it ends.
pub struct SessionHandle {
    tx: mpsc::Sender<Command>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl SessionHandle {
    fn queue(&self, command: Command) -> bool {
        if self.tx.send(command).is_err() {
            return false;
        }
        call(&self.shared);
        true
    }
}

impl remote::Backend for SessionHandle {
    /// The rest is the machine's agent's, once it is there ([`Handler::capabilities`]).
    fn capabilities(&self) -> Capabilities {
        Capabilities::NONE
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
    fn paste(&self) -> bool {
        self.queue(Command::Paste)
    }
    fn file_copy(&self) -> Option<Box<dyn remote::FileCopy>> {
        Some(Box::new(paste::Files))
    }
    fn resize_desktop(&self, width: u32, height: u32) -> bool {
        self.queue(Command::Resize(width, height))
    }
    /// The machine's displays are numbered as ours lie, from left to right, for a guest
    /// that puts them so by itself.
    fn send_layout(&self, layout: &layout::Layout) -> bool {
        let mut places: Vec<Rect> = layout.monitors.iter().map(|m| Rect { x: m.left, y: m.top, width: m.width(), height: m.height() }).collect();
        places.sort_by_key(|r| (r.x, r.y));
        self.queue(Command::Layout(places))
    }
    fn ack_frame(&self, frame_id: u32) -> bool {
        self.queue(Command::Ack(frame_id))
    }
    fn show_output(&self, shown: bool) -> bool {
        self.queue(Command::Show(shown))
    }
    fn stats(&self) -> Stats {
        *self.shared.stats.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn disconnect(&self) {
        self.queue(Command::Disconnect);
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
    fn drop(&mut self) {
        if let Some(t) = self.thread.take() {
            self.queue(Command::Disconnect);
            let _ = t.join();
        }
    }
}

thread_local! {
    /// The connection this thread runs, if it runs one.
    static TURN: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
}

/// Have the connection's thread do what is due. (Called by the main context, on whichever
/// thread runs it.) Whether there is a connection.
fn poke() -> bool {
    let turn = TURN.with_borrow(Clone::clone);
    turn.inspect(|turn| turn()).is_some()
}

fn poke_soon() {
    glib::idle_add_full(Priority::DEFAULT, || {
        poke();
        ControlFlow::Break
    });
}

/// The connection's thread.
fn run<H: Handler>(library: &'static Library, options: Options, mut handler: H, rx: mpsc::Receiver<Command>, (tx, shared): (mpsc::Sender<Command>, Arc<Shared>)) {
    let context = MainContext::default();
    let Ok(_ours) = context.acquire() else {
        return handler.disconnected(EndReason::Error("another connection of this process is SPICE's already".into()));
    };
    // SAFETY: a new object, whose one reference is ours; this thread runs the context.
    let session: Object = unsafe { from_glib_full((library.session_new)()) };
    let driver = Rc::new(Driver { library, options, session, main_loop: MainLoop::new(None, false), handler: RefCell::new(handler), tx, rx, shared, state: RefCell::default() });
    let weak = Rc::downgrade(&driver);
    TURN.set(Some(Rc::new(move || on(&weak, Driver::turn))));
    glib::timeout_add_full(TICK, Priority::DEFAULT, || if poke() { ControlFlow::Continue } else { ControlFlow::Break });
    on(&Rc::downgrade(&driver), |d| Driver::start(d));
    driver.main_loop.run();
    TURN.set(None);
    // The channels first, then the session, and what the library put off till later.
    // (Nothing is borrowed as they go: they may signal.)
    let State { end, .. } = driver.state.take();
    let reason = end.unwrap_or(EndReason::Local);
    driver.session.set_property("password", None::<&str>);
    while context.pending() {
        context.iteration(false);
    }
    driver.handler.borrow_mut().disconnected(reason);
}

/// How loud the machine wants a sound channel, left and right.
fn volume(channel: &Object) -> (u16, u16) {
    let (volumes, count) = (channel.property::<spice_sys::Pointer>("volume").cast::<u16>(), channel.property::<u32>("nchannels"));
    // SAFETY: the channel's own array, as many as it says, read at once.
    let volumes = if volumes.is_null() || !volumes.is_aligned() { [].as_slice() } else { unsafe { std::slice::from_raw_parts(volumes, count.min(2) as usize) } };
    sound::loudness(volumes, channel.property::<bool>("mute"))
}

/// These flags, by their names, as `object`'s property has them.
fn flags(object: &Object, property: &str, names: &[&str]) -> Option<Value> {
    let class = glib::FlagsClass::with_type(object.find_property(property)?.value_type())?;
    names.iter().fold(class.builder(), |b, name| b.set_by_nick(name)).build()
}

/// `f` on the driver, if there still is one. A panic ends the session: it must not reach
/// the library, whose code called us.
fn on<H: Handler>(driver: &Weak<Driver<H>>, f: impl FnOnce(&Rc<Driver<H>>)) {
    let Some(driver) = driver.upgrade() else { return };
    if catch_unwind(AssertUnwindSafe(|| f(&driver))).is_err() {
        driver.end(EndReason::Error("an internal error (a panic) in the SPICE connection".into()));
    }
}

struct Driver<H: Handler> {
    library: &'static Library,
    options: Options,
    session: Object,
    main_loop: MainLoop,
    handler: RefCell<H>,
    /// For the [`Microphone`]s given out.
    tx: mpsc::Sender<Command>,
    rx: mpsc::Receiver<Command>,
    shared: Arc<Shared>,
    /// Never borrowed across a call into the library, which may signal from within it.
    state: RefCell<State>,
}

#[derive(Default)]
struct State {
    /// The server is being reached, on a thread of its own: what it finds.
    reaching: Option<mpsc::Receiver<Result<Reached, Unreached>>>,
    /// The library was told to connect: it says when it is done.
    begun: bool,
    /// The session was there once: its first picture.
    back: bool,
    /// When this connection's first picture came.
    since: Option<Instant>,
    /// The attempts made to bring it back since it last was there for good.
    attempts: u32,
    /// The next one is due.
    again: Option<Instant>,
    /// The library is still ending the channels of the connection that broke.
    parting: bool,
    /// The channels' connections.
    links: Vec<(Object, Link)>,
    /// Channels that ended: by then the others have too, or it was this one's end alone, and
    /// that is still to be said, or was.
    alone: Vec<(Object, Instant, Option<&'static str>)>,
    /// Every channel there is, for its counter.
    channels: Vec<Object>,
    main: Option<Object>,
    inputs: Option<Object>,
    /// Files are on their way to the machine.
    sending: bool,
    /// Why the first of them that failed did.
    unsent_why: Option<String>,
    /// The library's USB devices, where the machine is to have some.
    usb: Option<Object>,
    /// The machine has a place for one.
    usb_places: usize,
    /// The folders the library serves to the machine.
    served: Option<Served>,
    /// The display channels, by number.
    displays: Vec<Display>,
    /// What they make, as our surface has it.
    desktop: Desktop,
    /// Where each of the machine's displays was asked to be, last.
    asked: Vec<Rect>,
    /// That was asked while the agent wasn't there: it hears of it when it is.
    unsent: bool,
    /// It was asked since the picture was last put together.
    arrange: bool,
    /// The first so many of them are asked for already; the others are once those have
    /// their sizes, or then.
    begun_with: Option<(usize, Instant)>,
    /// By when the displays are to be so, and whether that is the whole layout asked for.
    answer: Option<(Instant, bool)>,
    /// The picture stands still until they are, or until then.
    hold: Option<Instant>,
    /// When a display that shows was first seen to have no picture.
    absent: Option<Instant>,
    /// Until then, a new connection's agent isn't missed.
    grace: Option<Instant>,
    /// The displays' pointers, a cursor channel each.
    pointers: Pointers,
    /// What the machine's agent can do ([`agent`]); 0 while there is none.
    agent: u32,
    /// The machine's sound comes.
    sound: bool,
    /// What the handler knows the connection can do.
    told: Option<Capabilities>,
    /// The format of the machine's sound while it plays.
    playing: Option<sound::Format>,
    /// How loud it is to be, as last said.
    volume: Option<(u16, u16)>,
    /// How long until its sound is heard, as last said.
    delay_ms: u32,
    record: Record,
    clip: Clip,
    /// The session was told that the clipboard is shared.
    clip_ready: bool,
    input: Input,
    /// Frames sent and not on screen yet.
    unshown: VecDeque<u32>,
    next_frame: u32,
    /// The picture is off screen: nothing is copied.
    hidden: bool,
    /// The mouse's kind, as the handler knows it.
    told_relative: bool,
    /// This connection's first picture was there.
    connected: bool,
    /// The main channel is open: the server took us in.
    opened: bool,
    /// The server turned the password (or none) down, and another is to be asked for.
    ask: bool,
    /// One was given.
    gave: bool,
    /// When something must have happened, unless a password is being asked for.
    deadline: Option<Instant>,
    end: Option<EndReason>,
    /// Bytes of channels that are gone.
    bytes_before: u64,
    updates: u64,
}

/// A display channel.
struct Display {
    number: i32,
    channel: Object,
    /// Its surface's size, as last copied.
    surface: (i32, i32),
    /// The surface is another one, or its displays are.
    fresh: bool,
    /// What changed of it since it was last copied.
    damage: Damage,
    /// The parts of it that are displays, by number.
    monitors: Vec<(i32, Rect)>,
    /// Its server was asked for the ways of packing the user chose.
    asked: bool,
}

/// A display channel's surface, as the library has it.
struct Picture<'a> {
    number: i32,
    width: i32,
    height: i32,
    stride: usize,
    format: Format,
    data: &'a [u8],
}

/// The displays a channel says its surface shows.
fn monitors(channel: &Object) -> Vec<(i32, Rect)> {
    let value = channel.property_value("monitors");
    if !value.type_().is_a(glib::Type::BOXED) {
        return Vec::new();
    }
    // SAFETY: a GArray of the library's own struct, or null; `value` holds it.
    let all = unsafe {
        let array = glib::gobject_ffi::g_value_get_boxed(value.to_glib_none().0).cast::<glib::ffi::GArray>();
        if array.is_null() || (*array).data.is_null() {
            return Vec::new();
        }
        std::slice::from_raw_parts((*array).data.cast::<MonitorConfig>(), (*array).len as usize)
    };
    let number = |v: u32| i32::try_from(v).ok();
    all.iter().filter(|m| m.surface_id == 0 && m.id < MOST as u32).filter_map(|m| Some((number(m.id)?, Rect { x: number(m.x)?, y: number(m.y)?, width: number(m.width)?, height: number(m.height)? }))).collect()
}

/// The microphone.
#[derive(Default)]
struct Record {
    channel: Option<Object>,
    /// Counts the recordings.
    number: u64,
    /// The format of the one that goes on.
    format: Option<sound::Format>,
}

/// How a server packs its pictures (`SpiceImageCompression`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    Off = 1,
    /// GLZ, or QUIC where that suits the picture better.
    AutoGlz,
    AutoLz,
    Quic,
    Glz,
    Lz,
    Lz4,
}

/// How a server packs video (`SpiceVideoCodecType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    Mjpeg = 1,
    Vp8,
    H264,
    Vp9,
    H265,
}

/// What is wanted of our clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wanted {
    /// By the machine's agent: one of its types.
    Type(u32),
    /// By the user, who pastes. (No type of the agent's stands for this: files go to the
    /// machine for the user's keys alone, never because it asks.)
    Files,
}

/// The clipboard, between the session and the agent.
#[derive(Default)]
struct Clip {
    /// What ours holds, as the session offered it.
    ours: Vec<ClipFormat>,
    /// Counts the offers: an answer of the session's is for the one it was asked under.
    round: u64,
    /// The agent was told that our clipboard holds something.
    grabbed: bool,
    /// Files are among it, and it is the latest copy of the two sides'.
    files: bool,
    /// What is wanted of ours, in order.
    wanted: VecDeque<Wanted>,
    /// The session was asked for this type, in that round, and hasn't answered. One
    /// question at a time: an answer doesn't say what it answers.
    questioned: Option<(u64, Wanted)>,
    /// The session wants the machine's in this format, which the agent has as that type.
    asked: Option<(u32, u32)>,
    /// Counts what the machine's clipboard has held.
    list: u64,
}

impl<H: Handler> Driver<H> {
    fn start(self: &Rc<Self>) {
        let s = &self.session;
        s.set_property("host", &self.options.host);
        // (Empty, not null: that would be the environment's SPICE_PROXY.)
        let proxy = self.options.way.proxy.as_ref().map(|(host, port)| if host.contains(':') { format!("http://[{host}]:{port}") } else { format!("http://{host}:{port}") });
        s.set_property("proxy", proxy.unwrap_or_default());
        // Nothing of this machine's is offered but what is asked for here: no folder
        // (~/Public by default), no smart card, no USB device. Sound is only passed on: the
        // library plays and records none unless its own player is made.
        let served = Served::new(s, self.library.phodav(), &self.options.folders).unwrap_or_else(|e| {
            self.handler.borrow_mut().note(&format!("no folder is shared: {e}"));
            None
        });
        self.state.borrow_mut().served = served;
        s.set_property("enable-smartcard", false);
        s.set_property("enable-usbredir", self.options.usb);
        if self.options.usb {
            match usb::manager(self.library, s) {
                Ok(manager) => {
                    // (By itself it would hand over whatever is plugged in.)
                    manager.set_property("auto-connect", false);
                    self.signal(&manager, "device-added", |d, v| {
                        // (One is said to be added also as the manager begins.)
                        if d.state.borrow().connected {
                            d.hand_over(usb::Device::of(d.library, &v[1]).as_slice(), true);
                        }
                    });
                    self.signal(&manager, "device-error", |d, v| {
                        let why = v[2].get::<glib::Error>().map(|e| e.to_string()).unwrap_or_default();
                        d.handler.borrow_mut().note(&format!("a USB device was taken back: {why}"));
                    });
                    #[cfg(test)]
                    if let Ok(image) = std::env::var("RUSTYTSC_TEST_CD") {
                        usb::tests::emulate(&manager, &image);
                    }
                    self.state.borrow_mut().usb = Some(manager);
                }
                Err(why) => self.handler.borrow_mut().note(&format!("no USB device can be handed over: {why}")),
            }
        }
        s.set_property("enable-audio", self.options.sound || self.options.microphone);
        // The picture in memory, not as the GPU's buffer (a local server's).
        s.set_property("gl-scanout", false);
        self.signal(s, "channel-new", |d, v| d.channel_new(&v[1].get::<Object>().expect("a channel")));
        self.signal(s, "channel-destroy", |d, v| d.channel_gone(&v[1].get::<Object>().expect("a channel")));
        self.signal(s, "disconnected", |d, _| {
            if d.state.borrow().end.is_some() {
                d.main_loop.quit();
            } else if std::mem::take(&mut d.state.borrow_mut().parting) {
                poke_soon();
            }
        });
        self.go();
    }

    /// Reach the server, for the first connection or another.
    fn go(&self) {
        let (tx, rx) = mpsc::channel();
        {
            let mut s = self.state.borrow_mut();
            s.reaching = Some(rx);
            // (A tunnel has questions to ask, and its own patience.)
            // (Else it says itself what kept it, before this.)
            s.deadline = self.options.way.tunnel.is_none().then(|| Instant::now() + longest(self.options.patience) + TICK);
        }
        // (Left to itself should the session end before.)
        let Options { host, port, way, patience, .. } = self.options.clone();
        let reaching = std::thread::Builder::new().name("spice-reach".into()).spawn(move || {
            let _ = tx.send(reach(&host, port, &way, patience));
            poke_soon();
        });
        if let Err(e) = reaching {
            self.end(EndReason::Error(e.to_string()));
        }
    }

    /// The server was reached, or not: have what it is judged, and connect.
    fn reached(self: &Rc<Self>, found: Result<Reached, Unreached>) {
        // (The questions that follow take the time they take.)
        self.state.borrow_mut().deadline = None;
        let place = self.place();
        let found = match found {
            Ok(found) => found,
            Err(Unreached::Tunnel(NoTunnel::Cancelled)) => return self.end(EndReason::Local),
            Err(Unreached::Tunnel(NoTunnel::Refused(why))) => return self.end(EndReason::Error(why)),
            Err(Unreached::Tunnel(NoTunnel::Failed(why))) => return self.fail(why),
            Err(Unreached::Connect(why)) if self.options.way.proxy.is_some() => {
                let (host, port) = self.options.way.proxy.as_ref().expect("just seen");
                return self.fail(format!("can't connect to the proxy {host}:{port}: {why}"));
            }
            Err(Unreached::Connect(why)) => return self.fail(format!("can't connect to {place}: {why}")),
            // (It says who may pass, and will say it again: a ticket of Proxmox's grows stale.)
            Err(Unreached::Proxy(why)) if ["401", "403", "407"].iter().any(|code| why.starts_with(code)) => {
                return self.end(EndReason::Error(format!("the proxy didn't connect to {place}: {why}")));
            }
            Err(Unreached::Proxy(why)) => return self.fail(format!("the proxy didn't connect to {place}: {why}")),
            Err(Unreached::Silent) => return self.fail(self.silent()),
            Err(Unreached::Tls(why)) => return self.fail(format!("no encrypted connection to {place}: {why}")),
        };
        let port = self.options.port.to_string();
        let goes_on = match found {
            Reached::Local => {
                self.session.set_property("unix-path", &self.options.host);
                self.handler.borrow_mut().local();
                true
            }
            // (Protected all the way where it ends on the server's own computer.)
            Reached::Through(socket) if self.options.ends_there || !self.options.encrypted_only => {
                self.session.set_property("unix-path", socket.to_str());
                let mut handler = self.handler.borrow_mut();
                if self.options.ends_there {
                    handler.local();
                    true
                } else {
                    handler.reached(false)
                }
            }
            Reached::Through(_) => {
                return self.end(EndReason::Error(format!("{place} has no encryption (TLS) on this port, and this connection requires it: the tunnel ends before the server")));
            }
            Reached::Plain if self.options.encrypted_only => {
                return self.end(EndReason::Error(format!("{place} has no encryption (TLS) on this port, and this connection requires it")));
            }
            Reached::Plain => {
                self.session.set_property("tls-port", None::<&str>);
                self.session.set_property("port", port);
                self.handler.borrow_mut().reached(false)
            }
            Reached::Tls { doubtful, public_key } => {
                // Only this port, so that no channel goes without TLS. What the library
                // takes there: this key, or a certificate that verifies for the host.
                self.session.set_property("port", None::<&str>);
                self.session.set_property("tls-port", port);
                self.session.set_property("pubkey", glib::ByteArray::from(&public_key[..]));
                // Another authority or name than the usual is the library's to check too, as
                // it was ours: it reads the authority only where it checks a name.
                let way = &self.options.way;
                if !way.authorities.is_empty() {
                    self.session.set_property("ca", glib::ByteArray::from(&tls::to_pem(&way.authorities)[..]));
                }
                let checks = match &way.subject {
                    Some(subject) => {
                        self.session.set_property("cert-subject", subject);
                        ["pubkey", "subject"]
                    }
                    None => ["pubkey", "hostname"],
                };
                let Some(verify) = flags(&self.session, "verify", &checks) else {
                    return self.end(EndReason::Error("the SPICE library doesn't check certificates as expected".into()));
                };
                self.session.set_property_from_value("verify", &verify);
                let mut handler = self.handler.borrow_mut();
                let goes_on = handler.reached(true);
                if goes_on && !doubtful.is_none_or(|c| handler.certificate(&c)) {
                    drop(handler);
                    // (Unless the session was called off, which takes the question away.)
                    self.commands();
                    return self.end(EndReason::Error(format!("{place}'s certificate wasn't accepted")));
                }
                goes_on
            }
        };
        if goes_on {
            self.connect();
        } else {
            self.end(EndReason::Local);
        }
    }

    fn silent(&self) -> String {
        format!("{} didn't answer in {} s", self.place(), self.options.patience.as_secs())
    }

    /// `f` for each of `object`'s `signal`s, with the object and the signal's own values.
    fn signal(self: &Rc<Self>, object: &Object, signal: &str, f: impl Fn(&Rc<Self>, &[Value]) + 'static) {
        let weak = Rc::downgrade(self);
        object.connect_local(signal, false, move |values| {
            on(&weak, |d| f(d, values));
            None
        });
    }

    /// The same for a signal that wants to know whether it was dealt with.
    fn signal_taken(self: &Rc<Self>, object: &Object, signal: &str, f: impl Fn(&Rc<Self>, &[Value]) + 'static) {
        let weak = Rc::downgrade(self);
        object.connect_local(signal, false, move |values| {
            on(&weak, |d| f(d, values));
            Some(true.to_value())
        });
    }

    fn connect(&self) {
        // (Before its time begins: a server left waiting gives up, and may crash at that.)
        if let Err(why) = self.library.ready_media() {
            self.handler.borrow_mut().note(&format!("no video from the machine: GStreamer: {why}"));
        }
        {
            let mut s = self.state.borrow_mut();
            s.opened = false;
            s.begun = true;
            s.deadline = Some(Instant::now() + self.options.patience);
        }
        // SAFETY: our session, on the context's thread (as every call below).
        if unsafe { (self.library.session_connect)(self.session.to_glib_none().0) } == 0 {
            self.end(EndReason::Error("the SPICE library didn't start the connection".into()));
        }
    }

    /// The session is over, for the first reason given. The library ends its channels,
    /// and then the loop ends; or, should it not, a little later.
    fn end(&self, reason: EndReason) {
        {
            let mut s = self.state.borrow_mut();
            if s.end.is_some() {
                return;
            }
            s.end = Some(reason);
            s.deadline = Some(Instant::now() + ENDING);
            if !s.begun {
                // (The loop may not run yet: a turn ends it.)
                return poke_soon();
            }
        }
        // SAFETY: as in `connect`.
        unsafe { (self.library.session_disconnect)(self.session.to_glib_none().0) };
    }

    /// The connection broke, or a new one didn't come about: another is tried, if the
    /// session was there before and may be brought back, or it ends with this.
    fn fail(&self, why: String) {
        let attempt = {
            let mut s = self.state.borrow_mut();
            if s.end.is_some() || s.parting {
                return;
            }
            self.options.reconnect.filter(|_| s.back).and_then(|p| {
                if s.since.take().is_some_and(|at| at.elapsed() >= p.pause) {
                    s.attempts = 0;
                }
                s.attempts += 1;
                (s.attempts <= p.attempts).then_some((s.attempts, p))
            })
        };
        let Some((attempt, policy)) = attempt else { return self.end(EndReason::Error(why)) };
        self.leave();
        self.handler.borrow_mut().reconnecting(attempt, policy.attempts, &why);
        let begun = {
            let mut s = self.state.borrow_mut();
            let now = Instant::now();
            s.again = Some(if attempt == 1 { now } else { now + policy.pause });
            let begun = std::mem::take(&mut s.begun);
            s.parting = begun;
            s.deadline = begun.then(|| now + ENDING);
            begun
        };
        if begun {
            // SAFETY: as in `connect`.
            unsafe { (self.library.session_disconnect)(self.session.to_glib_none().0) };
        }
        poke_soon();
    }

    /// Nothing of this connection is left: the handler is told what goes with it. What
    /// stays is the session's: its counters, and whether its picture is on screen.
    fn leave(&self) {
        {
            let mut s = self.state.borrow_mut();
            (s.agent, s.sound) = (0, false);
            // (The next connection's agent hears it again.)
            s.unsent = !s.asked.is_empty();
        }
        self.clipboard_shared();
        self.plays(None);
        self.records(None);
        // (Its next connection signs in anew, with nothing kept here meanwhile.)
        self.session.set_property("password", None::<&str>);
        let gone = {
            let mut s = self.state.borrow_mut();
            let s = &mut *s;
            s.bytes_before += s.channels.iter().map(read).sum::<u64>();
            (s.connected, s.opened, s.ask, s.gave) = (false, false, false, false);
            s.usb_places = 0;
            (s.reaching, s.volume, s.delay_ms) = (None, None, 0);
            s.input = Input::default();
            s.unshown.clear();
            (s.absent, s.hold, s.grace, s.begun_with, s.pointers) = (None, None, None, None, Pointers::default());
            (std::mem::take(&mut s.channels), std::mem::take(&mut s.links), std::mem::take(&mut s.alone), s.main.take(), std::mem::take(&mut s.displays), s.inputs.take(), s.record.channel.take())
        };
        // (Let go of once nothing is borrowed.)
        drop(gone);
    }

    /// How this connection's channels ended, by their sockets.
    fn ended(&self) -> Ended {
        let ended = || link::together(self.state.borrow().links.iter().map(|(_, link)| link.ended()));
        match ended() {
            // A server that goes away may reset one and close the others right after.
            Ended::Broke => {
                std::thread::sleep(SETTLES);
                ended()
            }
            // (A tunnel's are no TCP connections, which say nothing.)
            Ended::No if self.options.way.tunnel.as_ref().is_some_and(|t| t.broke()) => Ended::Broke,
            other => other,
        }
    }

    /// Watch the socket the library has for this channel now.
    fn watch(&self, c: &Object) {
        let fd = c.property::<Option<Object>>("socket").map_or(-1, |socket| socket.property::<i32>("fd"));
        if fd < 0 {
            return;
        }
        // SAFETY: the library's open socket, which this thread alone closes.
        let link = Link::new(unsafe { BorrowedFd::borrow_raw(fd) });
        let mut s = self.state.borrow_mut();
        s.links.retain(|(o, _)| o != c);
        if let Ok(link) = link {
            if s.main.as_ref() == Some(c) {
                link.meet();
            }
            s.links.push((c.clone(), link));
        }
    }

    fn place(&self) -> &str {
        &self.options.place
    }

    /// What is due.
    fn turn(self: &Rc<Self>) {
        self.shared.poked.store(false, Ordering::Release);
        self.commands();
        self.count();
        // (Let go of once nothing is borrowed.)
        let gone = {
            let mut s = self.state.borrow_mut();
            let (s, now) = (&mut *s, Instant::now());
            let gone: Vec<_> = s.alone.extract_if(.., |(_, by, _)| s.end.is_none() && now >= *by).collect();
            let links: Vec<_> = s.links.extract_if(.., |(o, _)| gone.iter().any(|(c, ..)| c == o)).collect();
            (gone, links)
        };
        for (channel, _, unsaid) in &gone.0 {
            if let Some(lost) = unsaid {
                self.lost(channel.property("channel-type"), lost);
            }
        }
        drop(gone);
        if let Some(served) = &mut self.state.borrow_mut().served {
            served.look();
        }
        let late = self.state.borrow_mut().deadline.take_if(|at| Instant::now() >= *at).is_some();
        if late {
            let (ending, parting, opened) = {
                let mut s = self.state.borrow_mut();
                (s.end.is_some(), std::mem::take(&mut s.parting), s.opened)
            };
            match (ending, opened) {
                (true, _) => return self.main_loop.quit(),
                // (The library didn't say that it was done: it is left to it.)
                _ if parting => {}
                (false, true) => self.fail(format!("{} shows no picture", self.place())),
                (false, false) => self.fail(self.silent()),
            }
        }
        let found = {
            let mut s = self.state.borrow_mut();
            if s.end.is_some() {
                if !s.begun {
                    self.main_loop.quit();
                }
                return;
            }
            let found = s.reaching.as_ref().and_then(|r| r.try_recv().ok());
            if found.is_some() {
                s.reaching = None;
            }
            found
        };
        if let Some(found) = found {
            self.reached(found);
        }
        let again = {
            let mut s = self.state.borrow_mut();
            let parting = s.parting || s.end.is_some();
            s.again.take_if(|at| !parting && Instant::now() >= *at).is_some()
        };
        if again {
            self.go();
        }
        if std::mem::take(&mut self.state.borrow_mut().ask) {
            self.ask();
        }
        self.copy();
        self.go_on();
        self.answered();
        let missed = self.state.borrow_mut().grace.take_if(|until| Instant::now() >= *until).is_some();
        if missed {
            self.can();
        }
        // (Once the picture is there: a server begins with motion, and changes to places as
        // soon as it hears that we have them.)
        let told = {
            let mut s = self.state.borrow_mut();
            let relative = s.input.relative();
            let before = if s.connected { std::mem::replace(&mut s.told_relative, relative) } else { relative };
            (before != relative).then_some(relative)
        };
        if let Some(relative) = told {
            self.handler.borrow_mut().pointer_mode(relative);
        }
    }

    fn commands(self: &Rc<Self>) {
        while let Ok(command) = self.rx.try_recv() {
            self.command(command);
        }
    }

    fn command(self: &Rc<Self>, command: Command) {
        match command {
            Command::Input(ev) => {
                let (steps, inputs) = {
                    let mut s = self.state.borrow_mut();
                    // (Typed into a picture that stands still: not for the next connection.)
                    if s.back && !s.connected {
                        return;
                    }
                    (s.input.steps(ev), s.inputs.clone())
                };
                if let Some(inputs) = inputs {
                    steps.into_iter().for_each(|step| self.step(&inputs, step));
                }
            }
            // A frame on screen, and those before it with it.
            Command::Ack(id) => {
                let mut s = self.state.borrow_mut();
                if let Some(at) = s.unshown.iter().position(|frame| *frame == id) {
                    s.unshown.drain(..=at);
                }
            }
            Command::Show(shown) => self.state.borrow_mut().hidden = !shown,
            // (Not while a layout is waited for: the window it is for makes way for that one's,
            // or asks again once the machine hasn't taken it.)
            Command::Resize(..) if self.state.borrow().answer.is_some() => {}
            Command::Resize(width, height) => self.lay_out(vec![Rect { x: 0, y: 0, width: width.min(MAX_SIDE) as i32, height: height.min(MAX_SIDE) as i32 }]),
            Command::Layout(places) => self.layout(places),
            Command::Offer(formats) => self.offer(formats),
            Command::Request(format) => self.request(format),
            Command::Respond(data) => self.respond(data),
            Command::Paste => self.paste(),
            Command::Recorded(number, samples) => self.recorded(number, samples),
            Command::Disconnect => self.end(EndReason::Local),
        }
    }

    /// The main channel, where the agent there can do `what`.
    fn agent(&self, what: u32) -> Option<Object> {
        let s = self.state.borrow();
        s.main.clone().filter(|_| s.agent & what != 0)
    }

    /// The agent came, went, or said what it can do.
    fn agent_changed(&self) {
        // (The first picture may wait for it.)
        poke_soon();
        {
            let mut s = self.state.borrow_mut();
            // (Said from the first picture on, when the session has its window.)
            let Some(main) = s.main.clone().filter(|_| s.connected) else { return };
            s.agent = if main.property::<bool>("agent-connected") { main.property::<i32>("agent-caps-0") as u32 } else { 0 };
        }
        self.can();
    }

    /// Say what the connection can do, where that has changed.
    fn can(&self) {
        let (had, has) = {
            let mut s = self.state.borrow_mut();
            if !s.connected {
                return;
            }
            let lays_out = s.agent & agent::MONITORS_CONFIG != 0;
            let has = Capabilities {
                resize: lays_out,
                monitors: lays_out,
                rich_clipboard: self.options.clipboard && s.agent & agent::CLIPBOARD_BY_DEMAND != 0,
                sound: s.sound,
                ..Capabilities::NONE
            };
            // (On a new connection the agent is heard a moment after the picture: what it
            // could do before isn't gone.)
            let had = s.told.unwrap_or(Capabilities::NONE);
            let has = if s.grace.is_some() { Capabilities::from_bits(had.bits() | has.bits()) } else { has };
            (s.told.replace(has).unwrap_or(Capabilities::NONE), has)
        };
        if had != has {
            self.handler.borrow_mut().capabilities(has);
        }
        self.clipboard_shared();
    }

    /// The clipboard is shared from now on, or no longer, as the agent is there.
    fn clipboard_shared(&self) {
        let (was, is) = {
            let mut s = self.state.borrow_mut();
            let is = self.options.clipboard && s.connected && s.agent & agent::CLIPBOARD_BY_DEMAND != 0;
            (std::mem::replace(&mut s.clip_ready, is), is)
        };
        let mut handler = self.handler.borrow_mut();
        match (was, is) {
            (false, true) => {
                // (The session forgets what it was asked before this.)
                self.state.borrow_mut().clip.questioned = None;
                handler.clipboard(ClipboardEvent::Ready);
            }
            (true, false) => {
                let (asked, list) = {
                    let mut s = self.state.borrow_mut();
                    let list = s.clip.list + 1;
                    // (A question the session has not answered yet it still answers.)
                    let before = std::mem::replace(&mut s.clip, Clip { list, ..Clip::default() });
                    (s.clip.round, s.clip.questioned) = (before.round + 1, before.questioned);
                    (before.asked, list)
                };
                if let Some((format, _)) = asked {
                    handler.clipboard(ClipboardEvent::RemoteData { format, data: None, list: list - 1 });
                }
                handler.clipboard(ClipboardEvent::RemoteFormats(&[]));
            }
            _ => {}
        }
    }

    /// Ask a display's server for the ways of packing the user chose.
    fn prefer(&self, c: &Object) {
        let (l, display) = (self.library, c.to_glib_none().0);
        let mut unasked = Vec::new();
        // SAFETY: an open channel of our session; the list is copied.
        unsafe {
            if let Some(how) = self.options.compression {
                if (l.channel_can)(display, spice_sys::display::PREF_COMPRESSION) != 0 {
                    (l.prefer_compression)(display, how as i32);
                } else {
                    unasked.push("compression");
                }
            }
            if let Some(first) = self.options.codec {
                // (The others after it: a server that lacks the first takes one of them.)
                let mut order = [Codec::Mjpeg, Codec::Vp8, Codec::H264, Codec::Vp9, Codec::H265].map(|c| c as i32);
                order.sort_by_key(|c| *c != first as i32);
                let mut error = std::ptr::null_mut();
                if (l.channel_can)(display, spice_sys::display::PREF_VIDEO_CODEC) == 0 || (l.prefer_codecs)(display, order.as_ptr(), order.len(), &mut error) == 0 {
                    unasked.push("video codec");
                }
                if !error.is_null() {
                    glib::ffi::g_error_free(error);
                }
            }
        }
        for what in unasked {
            self.handler.borrow_mut().note(&format!("the server can't be asked for a {what}: it uses its own"));
        }
    }

    /// The machine gets those of these USB devices that the session gives it.
    fn hand_over(self: &Rc<Self>, devices: &[usb::Device], later: bool) {
        let Some(manager) = self.state.borrow().usb.clone() else { return };
        for device in devices {
            let Some(name) = self.handler.borrow_mut().usb(device.bus, device.address, later) else { continue };
            if self.state.borrow().usb_places == 0 {
                return self.handler.borrow_mut().note(&format!("the machine takes no USB devices (it has no \"USB redirection\" device): {name} stays here"));
            }
            let weak = Rc::downgrade(self);
            usb::connect(self.library, &manager, device, move |how| {
                on(&weak, |d| {
                    d.handler.borrow_mut().note(&match &how {
                        Ok(()) => format!("{name} is the machine's now"),
                        Err(why) => format!("{name} stays here: {why}"),
                    });
                });
            });
        }
    }

    /// Our monitors, left to right, are to have a display of the machine's each.
    fn layout(&self, mut places: Vec<Rect>) {
        let (there, wanted) = (self.displays(), places.len());
        if there < wanted {
            let s = |n: usize| if n == 1 { "" } else { "s" };
            self.handler.borrow_mut().note(&format!("the machine has {there} display{} for {wanted} monitors", s(there)));
            if there == 1 {
                // (Nothing to lay out: the one takes its window's size.)
                return self.handler.borrow_mut().layout_answer(false);
            }
            places.truncate(there);
        }
        self.lay_out(places);
        self.state.borrow_mut().answer = Some((Instant::now() + LAYOUT_ANSWER, there >= wanted));
        poke_soon();
    }

    /// How many displays the machine can have: a device's each, or one device's outputs.
    fn displays(&self) -> usize {
        let one = {
            let s = self.state.borrow();
            match &s.displays[..] {
                [one] => one.channel.clone(),
                all => return all.len().max(1),
            }
        };
        (one.property::<u32>("monitors-max") as usize).clamp(1, displays::MOST)
    }

    /// The machine's displays are to be these, and the others off.
    fn lay_out(&self, places: Vec<Rect>) {
        {
            let mut s = self.state.borrow_mut();
            // Several change one after the other.
            let several = places.len() > 1 || s.desktop.heads.len() > 1;
            let now = Instant::now();
            s.hold = several.then(|| now + HOLD);
            (s.asked, s.answer, s.arrange) = (displays::from_zero(places), None, true);
            // KDE lets a display that is on keep its size when another comes on, and puts
            // that one beside it as it is then: so those that are on have theirs first.
            let on = s.desktop.heads.len();
            s.begun_with = (0 < on && on < s.asked.len() && !s.desktop.is(&s.asked[..on])).then(|| (on, now + FIRST));
        }
        self.tell_layout();
    }

    /// The agent hears what it wasn't told yet. And once those that were on have their
    /// sizes, or had their time, the others are asked for.
    fn go_on(&self) {
        let unsent = {
            let s = self.state.borrow();
            s.unsent && s.connected && s.agent & agent::MONITORS_CONFIG != 0
        };
        if unsent {
            self.tell_layout();
        }
        {
            let mut s = self.state.borrow_mut();
            let Some((on, by)) = s.begun_with else { return };
            let sized = s.desktop.heads.len() >= on && s.desktop.heads.iter().zip(&s.asked).all(|(h, r)| (h.from.width, h.from.height) == (r.width, r.height));
            let now = Instant::now();
            if !sized && now < by {
                return;
            }
            (s.begun_with, s.hold) = (None, Some(now + HOLD));
        }
        self.tell_layout();
    }

    /// Tell the agent what was asked for last, or once it is there.
    fn tell_layout(&self) {
        let agent = self.agent(agent::MONITORS_CONFIG);
        let asked = {
            let mut s = self.state.borrow_mut();
            s.unsent = agent.is_none();
            let first = s.begun_with.map_or(s.asked.len(), |(on, _)| on);
            s.asked[..first].to_vec()
        };
        let Some(main) = agent else { return };
        let (l, c) = (self.library, main.to_glib_none().0);
        for number in 0..displays::MOST {
            let place = asked.get(number);
            // SAFETY: the main channel, held by `main`.
            unsafe {
                (l.main_update_display_enabled)(c, number as i32, i32::from(place.is_some()), 0);
                if let Some(r) = place {
                    (l.main_update_display)(c, number as i32, r.x, r.y, r.width.max(1), r.height.max(1), 0);
                }
            }
        }
        // SAFETY: as above.
        unsafe { (l.main_send_monitor_config)(c) };
    }

    /// Say whether the displays are as asked, once they are or have had their time.
    fn answered(&self) {
        let taken = {
            let mut s = self.state.borrow_mut();
            let Some((by, whole)) = s.answer.filter(|_| s.connected) else { return };
            let is = s.desktop.is(&s.asked);
            // (Off screen, nothing is seen of them.)
            if !is && (s.hidden || Instant::now() < by) {
                return;
            }
            s.answer = None;
            is && whole
        };
        self.handler.borrow_mut().layout_answer(taken);
    }

    /// Our clipboard holds `formats` from now on. What was asked of the last one gets no
    /// answer: the agent has let go of those who waited for it.
    fn offer(&self, formats: Vec<ClipFormat>) {
        let Some(main) = self.agent(agent::CLIPBOARD_BY_DEMAND).filter(|_| self.options.clipboard) else { return };
        let mut types: Vec<u32> = formats.iter().filter_map(type_of).collect();
        types.dedup();
        let grabbed = {
            let mut s = self.state.borrow_mut();
            s.clip.files = formats.iter().any(is_files);
            s.clip.ours = formats;
            s.clip.round += 1;
            s.clip.wanted.clear();
            std::mem::replace(&mut s.clip.grabbed, !types.is_empty())
        };
        let (l, c) = (self.library, main.to_glib_none().0);
        // SAFETY: the main channel, held by `main`; the types are copied.
        unsafe {
            if !types.is_empty() {
                (l.main_clipboard_grab)(c, COPIED, types.as_mut_ptr(), types.len() as i32);
            } else if grabbed {
                (l.main_clipboard_release)(c, COPIED);
            }
        }
    }

    /// Ask the session for the next type the agent wants, unless it has a question still.
    fn give(&self) {
        loop {
            let (wanted, format) = {
                let mut s = self.state.borrow_mut();
                let clip = &mut s.clip;
                if clip.questioned.is_some() {
                    return;
                }
                let Some(wanted) = clip.wanted.pop_front() else { return };
                let format = clip.ours.iter().find(|f| match wanted {
                    Wanted::Type(kind) => type_of(f) == Some(kind),
                    Wanted::Files => is_files(f),
                });
                let format = format.map(|f| f.id);
                if format.is_some() {
                    clip.questioned = Some((clip.round, wanted));
                }
                (wanted, format)
            };
            match format {
                Some(format) => return self.handler.borrow_mut().clipboard(ClipboardEvent::DataRequest { format }),
                None => match wanted {
                    Wanted::Type(kind) => self.notify(kind, &[]),
                    Wanted::Files => {}
                },
            }
        }
    }

    /// The session's answer to the question it had.
    fn respond(self: &Rc<Self>, data: Option<Vec<u8>>) {
        let (current, wanted, crlf) = {
            let mut s = self.state.borrow_mut();
            let Some((round, wanted)) = s.clip.questioned.take() else { return };
            (round == s.clip.round, wanted, s.agent & agent::LINEEND_CRLF != 0)
        };
        match wanted {
            // (Nothing to give is an empty answer, so that the program there stops waiting.)
            Wanted::Type(kind) if current => self.notify(kind, &data.map(|d| to_agent(kind, d, crlf)).filter(|d| d.len() <= MAX_CLIPBOARD as usize).unwrap_or_default()),
            Wanted::Files if current => self.send_files(data.map(|d| Listed::unpack(&d)).unwrap_or_default()),
            _ => {}
        }
        self.give();
    }

    /// The user pasted: with files on our clipboard, and not something newer on the
    /// machine's, the session is asked for their names. (Pasted again while they are still
    /// on their way, they come once.)
    fn paste(&self) {
        {
            let mut s = self.state.borrow_mut();
            let asked = s.clip.wanted.contains(&Wanted::Files) || s.clip.questioned.is_some_and(|(_, w)| w == Wanted::Files);
            if !s.connected || !s.clip.files || asked || s.sending {
                return;
            }
            s.clip.wanted.push_back(Wanted::Files);
        }
        self.give();
    }

    fn send_files(self: &Rc<Self>, listed: Listed) {
        let Some(first) = listed.files.first() else {
            return self.handler.borrow_mut().pasting(Copying::Failed("only files can be sent, not folders".into()));
        };
        let Some(main) = self.agent(agent::CLIPBOARD_BY_DEMAND) else { return };
        if listed.left_out > 0 {
            self.handler.borrow_mut().note(&format!("{} of what was pasted can't be sent (folders, or not on this computer)", listed.left_out));
        }
        let bytes = listed.files.iter().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum();
        let first = first.file_name().unwrap_or_default().to_string_lossy().into_owned();
        {
            let mut s = self.state.borrow_mut();
            (s.sending, s.unsent_why) = (true, None);
        }
        self.handler.borrow_mut().pasting(Copying::Started { files: listed.files.len(), bytes, first });
        let (going, ending) = (Rc::downgrade(self), Rc::downgrade(self));
        let progress = move |done| on(&going, |d| d.handler.borrow_mut().pasting(Copying::Progress { done }));
        paste::send(self.library, &main, &listed.files, progress, move |how| {
            on(&ending, |d| {
                let first = {
                    let mut s = d.state.borrow_mut();
                    s.sending = false;
                    s.unsent_why.take()
                };
                d.handler.borrow_mut().pasting(match &how {
                    Ok(()) => Copying::Done,
                    Err(why) => Copying::Failed(first.unwrap_or_else(|| why.clone())),
                });
            });
        });
    }

    fn notify(&self, kind: u32, data: &[u8]) {
        let Some(main) = self.agent(agent::CLIPBOARD_BY_DEMAND) else { return };
        // SAFETY: the main channel, held by `main`; the bytes are copied.
        unsafe { (self.library.main_clipboard_notify)(main.to_glib_none().0, COPIED, kind, data.as_ptr(), data.len()) };
    }

    /// The session wants the machine's clipboard in `format`.
    fn request(&self, format: u32) {
        let kind = [UTF8_TEXT, PNG, BMP].into_iter().find(|k| format_of(*k).is_some_and(|f| f.id == format));
        let main = self.agent(agent::CLIPBOARD_BY_DEMAND).filter(|_| self.options.clipboard);
        let list = self.state.borrow().clip.list;
        let (Some(kind), Some(main)) = (kind, main) else {
            return self.handler.borrow_mut().clipboard(ClipboardEvent::RemoteData { format, data: None, list });
        };
        self.state.borrow_mut().clip.asked = Some((format, kind));
        // SAFETY: the main channel, held by `main`.
        unsafe { (self.library.main_clipboard_request)(main.to_glib_none().0, COPIED, kind) };
    }

    /// Something was copied in the machine, as these types; or, with none, nothing is any
    /// more. (What the session has asked for and not got yet, it knows to be the last one's.)
    fn copied(&self, types: &[u32]) {
        if !self.options.clipboard {
            return;
        }
        {
            let mut s = self.state.borrow_mut();
            // (Theirs takes the place of ours; theirs gone, ours stays as it is.)
            s.clip.grabbed &= types.is_empty();
            s.clip.files &= types.is_empty();
            s.clip.list += 1;
        }
        let formats: Vec<ClipFormat> = types.iter().filter_map(|t| format_of(*t)).collect();
        self.handler.borrow_mut().clipboard(ClipboardEvent::RemoteFormats(&formats));
    }

    /// The machine's clipboard, as it was asked for; as no type at all, the agent hasn't
    /// got it.
    fn came(&self, kind: u32, data: &[u8]) {
        let (asked, list) = {
            let mut s = self.state.borrow_mut();
            (s.clip.asked.take_if(|(_, k)| kind == *k || kind == NONE), s.clip.list)
        };
        if let Some((format, kind)) = asked {
            let data = if data.is_empty() { None } else { from_agent(kind, data) };
            self.handler.borrow_mut().clipboard(ClipboardEvent::RemoteData { format, data: data.as_deref(), list });
        }
    }

    /// A place in the desktop as the machine takes it: on which display, and where there.
    /// Without the agent it is for a tablet, whose places are the whole surface's.
    fn place_of(&self, x: i32, y: i32) -> (i32, i32, i32) {
        let s = self.state.borrow();
        let whole = s.displays.first().map_or((0, 0), |d| d.surface);
        if s.agent & agent::MOUSE_STATE != 0 || s.desktop.width == 0 || s.desktop.height == 0 {
            return s.desktop.at(x, y).unwrap_or((0, x, y));
        }
        let part = |at: i32, of: i32, all: i32| (i64::from(at) * i64::from(of) / i64::from(all)) as i32;
        (0, part(x, whole.0, s.desktop.width), part(y, whole.1, s.desktop.height))
    }

    fn step(&self, inputs: &Object, step: Step) {
        let (l, c) = (self.library, inputs.to_glib_none().0);
        let mut display = 0;
        let step = match step {
            Step::Position { x, y, held } => {
                let on = self.state.borrow().desktop.at(x, y).map(|(number, ..)| number);
                if let Some(on) = on {
                    self.pointers(|p| p.on(on));
                }
                let (number, x, y) = self.place_of(x, y);
                display = number;
                Step::Position { x, y, held }
            }
            step => step,
        };
        // SAFETY: the inputs channel, held by `inputs`. One that isn't open yet, or no
        // longer, ignores the call.
        unsafe {
            match step {
                Step::Key { scancode, down: true } => (l.inputs_key_press)(c, scancode),
                Step::Key { scancode, down: false } => (l.inputs_key_release)(c, scancode),
                Step::Locks(on) => (l.inputs_set_key_locks)(c, on),
                Step::Position { x, y, held } => (l.inputs_position)(c, x, y, display, held),
                Step::Motion { dx, dy, held } => (l.inputs_motion)(c, dx, dy, held),
                Step::Button { button, down: true, held } => (l.inputs_button_press)(c, button, held),
                Step::Button { button, down: false, held } => (l.inputs_button_release)(c, button, held),
            }
        }
    }

    /// Ask for the password, and connect again with it.
    fn ask(&self) {
        let retry = std::mem::replace(&mut self.state.borrow_mut().gave, true);
        let given = self.handler.borrow_mut().password(retry);
        match given {
            // (The library keeps it: each channel signs in with it.)
            Some(password) => {
                self.session.set_property("password", password.as_str());
                self.connect();
            }
            None => self.end(EndReason::Local),
        }
    }

    fn channel_new(self: &Rc<Self>, c: &Object) {
        let (kind, id) = (c.property::<i32>("channel-type"), c.property::<i32>("channel-id"));
        match (kind, id) {
            // (The library connects this one itself.)
            (channel::MAIN, _) => {
                self.signal(c, "main-mouse-update", |d, v| {
                    let relative = v[0].get::<Object>().expect("a channel").property::<i32>("mouse-mode") == mouse::SERVER;
                    d.state.borrow_mut().input.set_relative(relative);
                    poke_soon();
                });
                c.set_property("max-clipboard", MAX_CLIPBOARD);
                // (Where the displays lie is ours to say, not to be put side by side.)
                c.set_property("disable-display-align", true);
                self.signal(c, "main-agent-update", |d, _| d.agent_changed());
                // Why a file didn't arrive is said of each; of them all, only how many.
                self.signal(c, "new-file-transfer", |d, v| {
                    let task = v[1].get::<Object>().expect("a file's task");
                    d.signal(&task, "finished", |d, v| {
                        if let Ok(Some(why)) = v[1].get::<Option<glib::Error>>() {
                            d.state.borrow_mut().unsent_why.get_or_insert_with(|| why.to_string());
                        }
                    });
                });
                let number = |v: &Value| v.get::<u32>().expect("a number");
                self.signal_taken(c, "main-clipboard-selection-grab", move |d, v| {
                    let (types, count) = (v[2].get::<spice_sys::Pointer>().expect("a pointer").cast::<u32>(), number(&v[3]) as usize);
                    if number(&v[1]) == COPIED && !types.is_null() {
                        // SAFETY: the library's `count` types, in the agent's message as it
                        // came: read before we return, and wherever they begin.
                        d.copied(&(0..count).map(|i| unsafe { types.add(i).read_unaligned() }).collect::<Vec<_>>());
                    }
                });
                self.signal_taken(c, "main-clipboard-selection-request", move |d, v| {
                    if number(&v[1]) == COPIED && d.options.clipboard {
                        let kind = number(&v[2]);
                        let room = {
                            let wanted = &mut d.state.borrow_mut().clip.wanted;
                            let room = wanted.len() < MAX_WANTED;
                            if room {
                                wanted.push_back(Wanted::Type(kind));
                            }
                            room
                        };
                        if room { d.give() } else { d.notify(kind, &[]) }
                    }
                });
                self.signal(c, "main-clipboard-selection-release", move |d, v| {
                    if number(&v[1]) == COPIED {
                        d.copied(&[]);
                    }
                });
                self.signal(c, "main-clipboard-selection", move |d, v| {
                    let (data, size) = (v[3].get::<spice_sys::Pointer>().expect("a pointer").cast::<u8>(), number(&v[4]) as usize);
                    if number(&v[1]) == COPIED {
                        // SAFETY: the library's `size` bytes at `data`, good for this call.
                        let data = if data.is_null() || size == 0 { &[] } else { unsafe { std::slice::from_raw_parts(data, size) } };
                        d.came(number(&v[2]), data);
                    }
                });
                self.state.borrow_mut().main = Some(c.clone());
            }
            (channel::DISPLAY, 0..MOST) if !self.state.borrow().displays.iter().any(|d| d.number == id) => {
                // (Not when the channel opens: that is before its first message, and the server,
                // libspice-server 0.16.0, crashes on it while it plays a video.)
                self.signal(c, "display-primary-create", move |d, v| {
                    if d.state.borrow_mut().displays.iter_mut().find(|d| d.number == id).is_some_and(|d| !std::mem::replace(&mut d.asked, true)) {
                        d.prefer(&v[0].get::<Object>().expect("a channel"));
                    }
                });
                for what in ["display-primary-create", "display-primary-destroy", "display-mark"] {
                    self.signal(c, what, move |d, _| d.changed(id, None));
                }
                self.signal(c, "display-invalidate", move |d, v| {
                    let [x, y, width, height] = [1, 2, 3, 4].map(|i| v[i].get::<i32>().expect("a number"));
                    d.changed(id, Some(Rect { x, y, width, height }));
                });
                self.signal(c, "notify::monitors", move |d, v| {
                    let monitors = monitors(&v[0].get::<Object>().expect("a channel"));
                    if let Some(display) = d.state.borrow_mut().displays.iter_mut().find(|d| d.number == id) {
                        display.monitors = monitors;
                    }
                    d.changed(id, None);
                });
                let mut s = self.state.borrow_mut();
                s.displays.push(Display { number: id, channel: c.clone(), surface: (0, 0), fresh: true, damage: Damage::default(), monitors: Vec::new(), asked: false });
                s.displays.sort_by_key(|d| d.number);
            }
            (channel::INPUTS, 0) => self.state.borrow_mut().inputs = Some(c.clone()),
            (channel::CURSOR, 0..MOST) => {
                self.signal(c, "cursor-set", move |d, v| {
                    let [width, height, x, y] = [1, 2, 3, 4].map(|i| v[i].get::<i32>().expect("a number"));
                    d.shape(id, width, height, (x, y), v[5].get::<spice_sys::Pointer>().expect("a pointer"));
                });
                self.signal(c, "cursor-move", move |d, _| d.pointers(|p| p.moved(id)));
                self.signal(c, "cursor-hide", move |d, _| d.pointers(|p| p.hide(id)));
                self.signal(c, "cursor-reset", move |d, _| d.pointers(|p| p.reset(id)));
            }
            (channel::PLAYBACK, 0) if self.options.sound => {
                self.signal(c, "playback-start", |d, v| {
                    let [format, channels, rate] = [1, 2, 3].map(|i| v[i].get::<i32>().expect("a number"));
                    d.plays(sound::Format::of(format, channels, rate));
                });
                self.signal(c, "playback-data", |d, v| {
                    let (data, bytes) = (v[1].get::<spice_sys::Pointer>().expect("a pointer"), v[2].get::<i32>().expect("a number"));
                    d.heard(data.cast(), usize::try_from(bytes).unwrap_or(0) / 2);
                });
                self.signal(c, "playback-stop", |d, _| d.plays(None));
                self.signal(c, "playback-get-delay", |d, v| {
                    let (c, delay) = (v[0].get::<Object>().expect("a channel"), d.state.borrow().delay_ms);
                    // SAFETY: a channel of our session, held by `c`.
                    unsafe { (d.library.playback_set_delay)(c.to_glib_none().0, delay) };
                });
                for what in ["notify::volume", "notify::mute"] {
                    self.signal(c, what, |d, v| {
                        let now = volume(&v[0].get::<Object>().expect("a channel"));
                        // (A machine says it more often than it changes.)
                        if d.state.borrow_mut().volume.replace(now) != Some(now) {
                            d.handler.borrow_mut().sound(Sound::Volume(now.0, now.1));
                        }
                    });
                }
            }
            (channel::RECORD, 0) if self.options.microphone => {
                self.signal(c, "record-start", |d, v| {
                    let [format, channels, rate] = [1, 2, 3].map(|i| v[i].get::<i32>().expect("a number"));
                    d.records(sound::Format::of(format, channels, rate));
                });
                self.signal(c, "record-stop", |d, _| d.records(None));
                self.state.borrow_mut().record.channel = Some(c.clone());
            }
            // (Connected with the device that is handed over by it.)
            (channel::USBREDIR, _) => {
                self.state.borrow_mut().usb_places += 1;
                return;
            }
            (channel::WEBDAV, _) if self.state.borrow().served.is_some() => {
                self.signal(c, "notify::port-opened", |d, v| {
                    let open = v[0].get::<Object>().expect("a channel").property::<bool>("port-opened");
                    d.handler.borrow_mut().note(if open { "the machine can open the shared folders" } else { "the machine no longer opens the shared folders" });
                });
            }
            (channel::DISPLAY, MOST..) => return self.handler.borrow_mut().note(&format!("the machine's display {} isn't shown", id.saturating_add(1))),
            _ => return,
        }
        self.state.borrow_mut().channels.push(c.clone());
        self.signal(c, "channel-event", move |d, v| {
            let c = v[0].get::<Object>().expect("a channel");
            // SAFETY: the signal's one argument is an enum's value.
            let said = unsafe { glib::gobject_ffi::g_value_get_enum(v[1].to_glib_none().0) };
            d.channel_event(&c, kind, said);
        });
        if kind != channel::MAIN {
            // SAFETY: a channel of our session.
            unsafe { (self.library.channel_connect)(c.to_glib_none().0) };
        }
    }

    fn channel_gone(&self, c: &Object) {
        let bytes = read(c);
        // (Let go of once nothing is borrowed.)
        let _gone = {
            let mut s = self.state.borrow_mut();
            let s = &mut *s;
            let at = s.channels.iter().position(|o| o == c);
            if at.is_some() {
                s.bytes_before += bytes;
            }
            (at.map(|i| s.channels.swap_remove(i)), s.main.take_if(|o| o == c), s.displays.extract_if(.., |d| d.channel == *c).collect::<Vec<_>>(), s.inputs.take_if(|o| o == c), s.record.channel.take_if(|o| o == c), s.links.extract_if(.., |(o, _)| o == c).collect::<Vec<_>>())
        };
    }

    fn channel_event(&self, c: &Object, kind: i32, said: i32) {
        let main = kind == channel::MAIN;
        {
            let s = self.state.borrow();
            // (Or it is one of a connection that was left.)
            if s.end.is_some() || !s.channels.contains(c) {
                return;
            }
        }
        if said == event::OPENED {
            self.watch(c);
        }
        // SAFETY: the channel's own error, or null, read at once.
        let why = unsafe {
            let error = (self.library.channel_get_error)(c.to_glib_none().0);
            if error.is_null() { String::new() } else { spice_sys::text((*error).message) }
        };
        let with = |what: String| if why.is_empty() { what } else { format!("{what}: {why}") };
        let lost = match kind {
            channel::CURSOR => Some("the pointer's shapes no longer come"),
            channel::PLAYBACK => Some("the machine's sound no longer comes"),
            channel::RECORD => Some("the machine no longer hears the microphone"),
            channel::WEBDAV => Some("the machine no longer opens the shared folders"),
            _ => None,
        };
        if lost.is_some() && !matches!(said, event::OPENED | event::SWITCHING) {
            let mut s = self.state.borrow_mut();
            // (An error is said at once, and its end may follow.)
            if !s.alone.iter().any(|(o, ..)| o == c) {
                s.alone.push((c.clone(), Instant::now() + ALONE, lost.filter(|_| said == event::CLOSED)));
            }
        }
        match said {
            event::OPENED if main => {
                let mut s = self.state.borrow_mut();
                s.opened = true;
                s.deadline = (!s.connected).then(|| Instant::now() + self.options.patience);
            }
            event::ERROR_AUTH if main => {
                let mut s = self.state.borrow_mut();
                s.ask = true;
                s.deadline = None;
                drop(s);
                poke_soon();
            }
            event::OPENED if kind == channel::PLAYBACK => {
                self.state.borrow_mut().sound = true;
                self.can();
            }
            event::OPENED | event::SWITCHING => {}
            // What isn't the picture or the keyboard is all that is lost. (Closed, it goes
            // with the others.)
            event::CLOSED if lost.is_some() => {}
            _ if lost.is_some() => {
                self.lost(kind, lost.unwrap_or_default());
            }
            event::CLOSED => {
                let (back, connected) = {
                    let s = self.state.borrow();
                    (s.back, s.connected)
                };
                match self.ended() {
                    Ended::Broke => self.fail(format!("the connection to {} broke", self.place())),
                    // (One that is starting, or on its way out: it may be there yet.)
                    _ if back && !connected => self.fail(format!("{} closed the connection", self.place())),
                    _ => self.end(EndReason::Server { note: Some("the server closed the connection".into()), unexpected: true }),
                }
            }
            event::ERROR_CONNECT => self.fail(with(format!("can't connect to {}", self.place()))),
            // (It answered in TLS a moment ago, or it wouldn't have been tried.)
            event::ERROR_TLS => self.fail(with(format!("no encrypted connection to {}: its certificate isn't the one it showed first, or doesn't come with those that signed it", self.place()))),
            event::ERROR_LINK if !main => self.fail(with(format!("{} refused a part of the session", self.place()))),
            event::ERROR_LINK => self.fail(with(format!("{} doesn't answer as a SPICE server does", self.place()))),
            event::ERROR_AUTH => self.end(EndReason::Error(with(format!("{} refused a part of the session", self.place())))),
            _ => self.fail(with(format!("the connection to {} broke", self.place()))),
        }
    }

    /// The session goes on without a channel of this kind.
    fn lost(&self, kind: i32, what: &str) {
        self.handler.borrow_mut().note(what);
        if kind == channel::PLAYBACK {
            self.state.borrow_mut().sound = false;
            self.can();
        }
    }

    /// The picture changed: this part of it, or all.
    fn changed(&self, number: i32, part: Option<Rect>) {
        {
            let mut s = self.state.borrow_mut();
            s.updates += 1;
            let Some(d) = s.displays.iter_mut().find(|d| d.number == number) else { return };
            match part {
                Some(r) => d.damage.add(r.x, r.y, r.width, r.height),
                // Its size is seen as it is copied.
                None => d.fresh = true,
            }
        }
        // One turn for all that the library reads now.
        if !self.shared.poked.swap(true, Ordering::AcqRel) {
            poke_soon();
        }
    }

    /// Copy what changed, as a frame, unless enough wait to be shown already.
    fn copy(self: &Rc<Self>) {
        let channels: Vec<(i32, Object)> = {
            let s = self.state.borrow();
            if s.hidden || s.unshown.len() >= AHEAD || !(s.arrange || s.displays.iter().any(|d| d.fresh || !d.damage.is_empty())) {
                return;
            }
            s.displays.iter().map(|d| (d.number, d.channel.clone())).collect()
        };
        let refused = |why: String| self.end(EndReason::Error(format!("{} sent a picture that can't be shown: {why}", self.place())));
        let mut pictures = Vec::new();
        for (number, channel) in &channels {
            // SAFETY: nothing below lets the library run while the pictures are in use.
            match unsafe { self.picture(*number, channel) } {
                Ok(picture) => pictures.extend(picture),
                Err(why) => return refused(why),
            }
        }

        let (desktop, waits) = {
            let mut s = self.state.borrow_mut();
            let shown: Vec<Shown> = pictures.iter().map(|p| Shown { channel: p.number, surface: (p.width, p.height), monitors: s.displays.iter().find(|d| d.number == p.number).map_or(Vec::new(), |d| d.monitors.clone()) }).collect();
            let desktop = Desktop::of(&shown, &s.asked);
            // (Left on by a session on several monitors, say. An agent has a moment to say
            // whether it can switch them off, before the first picture, and hears of it after.)
            let one = !self.options.several && s.asked.is_empty() && desktop.heads.len() > 1;
            let agent = s.main.as_ref().filter(|m| one && m.property::<bool>("agent-connected")).map(|m| m.property::<i32>("agent-caps-0") as u32);
            match (agent, desktop.heads.first()) {
                (Some(can), Some(first)) if can & agent::MONITORS_CONFIG != 0 => {
                    (s.asked, s.unsent) = (vec![Rect { x: 0, y: 0, ..first.from }], true);
                    (Desktop::of(&shown, &s.asked), false)
                }
                (can, _) => (desktop, can == Some(0) || s.connected && shown.iter().any(|d| d.unsettled() && s.desktop.heads.iter().any(|h| h.channel == d.channel))),
            }
        };
        let (width, height) = (desktop.width as u32, desktop.height as u32);
        if width == 0 || height == 0 {
            return;
        }
        if width > MAX_SIDE || height > MAX_SIDE || u64::from(width) * u64::from(height) > MAX_PIXELS {
            return refused(format!("{} displays, {width}x{height} in all", desktop.heads.len()));
        }
        let (resized, new, first, back, id, mut damage) = {
            let mut s = self.state.borrow_mut();
            let s = &mut *s;
            let now = Instant::now();
            // The first display's picture comes first, and one that changes is without for a
            // moment. (The next turn looks again.)
            let has = |channel: i32| pictures.iter().any(|p| p.number == channel);
            let there = !waits && if s.connected { s.desktop.heads.iter().all(|h| has(h.channel)) } else { has(0) };
            if there {
                s.absent = None;
            } else if now < *s.absent.get_or_insert(now) + HOLD {
                return;
            }
            let changes = desktop != s.desktop;
            if changes && s.hold.is_some_and(|until| now < until) && !desktop.is(&s.asked) {
                // (What is asked for first is there: on with the others.)
                if let Some((_, by)) = s.begun_with.as_mut().filter(|(on, by)| now < *by && desktop.is(&s.asked[..*on])) {
                    *by = now;
                    poke_soon();
                }
                return;
            }
            if changes || s.hold.is_some_and(|until| now >= until) {
                s.hold = None;
            }
            s.arrange = s.hold.is_some();
            let new = changes || !s.connected;
            let resized = (desktop.width, desktop.height) != (s.desktop.width, s.desktop.height);
            for d in &mut s.displays {
                let Some(p) = pictures.iter().find(|p| p.number == d.number) else {
                    d.fresh = false;
                    continue;
                };
                if new || d.fresh || d.surface != (p.width, p.height) {
                    (d.surface, d.fresh) = ((p.width, p.height), false);
                    d.damage = Damage::new(p.width, p.height);
                    d.damage.all();
                }
            }
            s.input.resized(desktop.width, desktop.height);
            s.desktop = desktop.clone();
            let first = !std::mem::replace(&mut s.connected, true);
            let back = s.back;
            if first {
                s.deadline = None;
                (s.back, s.since) = (true, Some(now));
                if let Some((_, link)) = s.links.iter().find(|(c, _)| s.main.as_ref() == Some(c)) {
                    link.let_go();
                }
                s.grace = back.then(|| now + GRACE);
                // (What was asked of the last connection's agent, this one's hears now.)
                if let Some((by, _)) = &mut s.answer {
                    *by = now + LAYOUT_ANSWER;
                }
            }
            let damage: Vec<(i32, Vec<Rect>)> = s.displays.iter_mut().map(|d| (d.number, d.damage.take())).collect();
            // (What changed may be no display's part.)
            if !new && !damage.iter().any(|(number, rects)| rects.iter().any(|r| desktop.parts(*number, *r).next().is_some())) {
                return;
            }
            let id = s.next_frame;
            s.next_frame = id.wrapping_add(1);
            s.unshown.push_back(id);
            (resized, new, first, back, id, damage)
        };
        let all = Rect { x: 0, y: 0, width: desktop.width, height: desktop.height };
        let mut handler = self.handler.borrow_mut();
        if first && back {
            handler.reconnected(width, height);
        } else if first {
            handler.connected(width, height);
        } else if resized {
            handler.desktop_resized(width, height);
        }
        let started = Some(Instant::now());
        let mut ops = Vec::new();
        if new {
            handler.screens(desktop.screens());
            ops.push(GfxOp::Reset { width, height });
            ops.push(GfxOp::Create { id: SURFACE, width, height, alpha: false });
            ops.push(GfxOp::Map { id: SURFACE, x: 0, y: 0, width, height, target: (width, height) });
            if !desktop.full() {
                ops.push(GfxOp::Fill { id: SURFACE, rects: vec![all], bgra: [0, 0, 0, 0xff] });
            }
        }
        // (With a new surface all of it is drawn, by the last frame of this copy.)
        let (mut held, mut whole) = (0, new);
        for p in &pictures {
            let rects = damage.iter_mut().find(|(number, _)| *number == p.number).map(|(_, rects)| std::mem::take(rects)).unwrap_or_default();
            for (part, dx, dy) in rects.into_iter().flat_map(|r| desktop.parts(p.number, r)) {
                whole |= Rect { x: part.x + dx, y: part.y + dy, ..part } == all;
                for from in bands(&part) {
                    let Some(bgra) = pixels::copy(p.data, p.format, p.stride, &from) else { continue };
                    // A part of a frame too large to queue as one.
                    if held + bgra.len() > MAX_BATCH_BYTES {
                        handler.frame(GfxFrame { ops: std::mem::take(&mut ops), frame_id: None, started: None, whole: false });
                        held = 0;
                    }
                    held += bgra.len();
                    ops.push(GfxOp::Upload { id: SURFACE, rect: Rect { x: from.x + dx, y: from.y + dy, ..from }, bgra });
                }
            }
        }
        handler.frame(GfxFrame { ops, frame_id: Some(id), started, whole });
        drop(handler);
        if first {
            // The agent may have been there before the picture.
            self.agent_changed();
            let manager = self.state.borrow().usb.clone();
            if let Some(manager) = manager {
                self.hand_over(&usb::devices(self.library, &manager), false);
            }
        }
    }

    /// What `channel` shows now, if anything; why it can't be shown.
    ///
    /// # Safety
    /// The library may not run while the picture is in use: it frees the surface and draws
    /// into it, on this thread alone, by calls of the main context.
    unsafe fn picture<'a>(&self, number: i32, channel: &'a Object) -> Result<Option<Picture<'a>>, String> {
        let mut p = DisplayPrimary { format: 0, width: 0, height: 0, stride: 0, shmid: 0, data: std::ptr::null_mut(), marked: 0 };
        // SAFETY: a display channel, held by `channel`; `p` is the struct it fills.
        // (None between two pictures; the next one's signal brings us back.)
        if unsafe { (self.library.display_get_primary)(channel.to_glib_none().0, 0, &mut p) } == 0 || p.data.is_null() || p.marked == 0 {
            return Ok(None);
        }
        let (Ok(width), Ok(height), Ok(stride)) = (u32::try_from(p.width), u32::try_from(p.height), usize::try_from(p.stride)) else {
            return Err(format!("{}x{}, {} bytes a row", p.width, p.height, p.stride));
        };
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE || u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err(format!("{width}x{height}"));
        }
        let Some(format) = Format::of(p.format).filter(|f| stride >= width as usize * f.bytes()) else {
            return Err(format!("format {}, {stride} bytes a row of {width} pixels", p.format));
        };
        let Some(length) = stride.checked_mul(height as usize).filter(|l| isize::try_from(*l).is_ok()) else { return Err(format!("{stride} bytes a row")) };
        // SAFETY: the surface the library allocated for these sizes, whole rows of it.
        let data = unsafe { std::slice::from_raw_parts(p.data, length) };
        Ok(Some(Picture { number, width: p.width, height: p.height, stride, format, data }))
    }

    /// Something about the displays' pointers, and what is to be seen then.
    fn pointers(&self, change: impl FnOnce(&mut Pointers) -> Option<Shows>) {
        let shows = change(&mut self.state.borrow_mut().pointers);
        if let Some(shows) = shows {
            self.handler.borrow_mut().pointer(match shows {
                Shows::Default => PointerUpdate::Default,
                Shows::Hidden => PointerUpdate::Hidden,
                Shows::Shape(number) => PointerUpdate::Set { id: number as _ },
            });
        }
    }

    fn shape(&self, number: i32, width: i32, height: i32, hotspot: (i32, i32), rgba: spice_sys::Pointer) {
        let id = number as _;
        // None: a kind of shape the library doesn't draw. The arrow shows for it.
        if rgba.is_null() {
            self.handler.borrow_mut().pointer(PointerUpdate::Free { id });
            return self.pointers(|p| p.set(number));
        }
        if !(1..=MAX_SHAPE).contains(&width) || !(1..=MAX_SHAPE).contains(&height) {
            return self.handler.borrow_mut().note(&format!("a pointer of {width}x{height} isn't shown"));
        }
        let length = width as usize * height as usize * 4;
        // SAFETY: the signal's shape, four bytes a pixel, good while it is handled.
        let bgra = pixels::swapped(unsafe { std::slice::from_raw_parts(rgba.cast::<u8>(), length) });
        let (width, height) = (width as u32, height as u32);
        let inside = |v: i32, side: u32| (v.max(0) as u32).min(side - 1);
        // One shape a display is all we keep: the library has the server's cache of them.
        let image = PointerImage { width, height, hotspot_x: inside(hotspot.0, width), hotspot_y: inside(hotspot.1, height), bgra: &bgra, source: PointerSource { width, height, xor_bpp: 32, xor_len: length as u32, and_len: 0 } };
        self.handler.borrow_mut().pointer(PointerUpdate::New { id, image });
        self.pointers(|p| p.set(number));
    }

    /// The machine's sound begins, in this format, or ends.
    fn plays(&self, format: Option<sound::Format>) {
        let before = std::mem::replace(&mut self.state.borrow_mut().playing, format);
        let mut handler = self.handler.borrow_mut();
        match format {
            Some(format) => drop(handler.sound(Sound::Begin(format))),
            None if before.is_some() => drop(handler.sound(Sound::End)),
            None => {}
        }
    }

    /// `count` samples of the machine's.
    fn heard(&self, data: *const i16, count: usize) {
        let Some(format) = self.state.borrow().playing else { return };
        let count = format.whole(count);
        if count == 0 || data.is_null() || !data.is_aligned() {
            return;
        }
        // SAFETY: the library's samples, as many as it says or fewer, good for this call.
        let samples = unsafe { std::slice::from_raw_parts(data, count) };
        let delay = self.handler.borrow_mut().sound(Sound::Data(samples));
        self.state.borrow_mut().delay_ms = delay;
    }

    /// A program in the machine records in this format, or no longer does.
    fn records(&self, format: Option<sound::Format>) {
        let (before, number) = {
            let mut s = self.state.borrow_mut();
            s.record.number += 1;
            (std::mem::replace(&mut s.record.format, format), s.record.number)
        };
        let to = format.map(|f| {
            let room = f.rate as usize * usize::from(f.channels) * sound::MAX_WAITING_MS / 1000;
            (f, Microphone { tx: self.tx.clone(), shared: self.shared.clone(), number, room })
        });
        if to.is_some() || before.is_some() {
            self.handler.borrow_mut().record(to);
        }
    }

    /// The microphone's samples: to the machine, as loud as it wants them.
    fn recorded(&self, number: u64, mut samples: Vec<i16>) {
        self.shared.recorded.fetch_sub(samples.len(), Ordering::AcqRel);
        let (channel, format) = {
            let s = self.state.borrow();
            let Some((channel, format)) = s.record.channel.clone().zip(s.record.format).filter(|_| s.record.number == number) else { return };
            (channel, format)
        };
        sound::scale(&mut samples, format.channels, volume(&channel));
        // SAFETY: the record channel, held by `channel`; the samples are copied or encoded
        // before it returns.
        unsafe { (self.library.record_send_data)(channel.to_glib_none().0, samples.as_mut_ptr().cast(), std::mem::size_of_val(&samples[..]), 0) };
    }

    /// The overlay's counters.
    fn count(&self) {
        let s = self.state.borrow();
        let bytes_in = s.bytes_before + s.channels.iter().map(read).sum::<u64>();
        let gfx_bytes = s.displays.iter().map(|d| read(&d.channel)).sum();
        *self.shared.stats.lock().unwrap_or_else(PoisonError::into_inner) = Stats { bytes_in, gfx_commands: s.updates, gfx_bytes, codec: "SPICE", transport: "TCP", ..Stats::default() };
    }
}

/// What a channel has read so far.
fn read(channel: &Object) -> u64 {
    channel.property::<glib::ULong>("total-read-bytes").0
}

/// `rect` in pieces that each fit in a batch.
fn bands(rect: &Rect) -> impl Iterator<Item = Rect> {
    let rect = *rect;
    let rows = (MAX_BATCH_BYTES / (rect.width.max(1) as usize * 4)).max(1).min(i32::MAX as usize);
    (0..rect.height).step_by(rows).map(move |y| Rect { y: rect.y + y, height: (rect.height - y).min(rows as i32), ..rect })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_rectangle_goes_in_pieces_that_make_it_up() {
        let small = Rect { x: 3, y: 4, width: 100, height: 50 };
        assert_eq!(bands(&small).collect::<Vec<_>>(), [small]);
        let large = Rect { x: 0, y: 7, width: 16384, height: 4096 };
        let pieces: Vec<Rect> = bands(&large).collect();
        assert_eq!(pieces.iter().map(|r| r.height).collect::<Vec<_>>(), [1024; 4]);
        assert_eq!((pieces[0].y, pieces[3].y), (7, 7 + 3 * 1024));
        assert!(pieces.iter().all(|r| r.width as usize * r.height as usize * 4 <= MAX_BATCH_BYTES));
    }

    /// The library as it is installed here has every function we name; without it, the
    /// error names the package.
    #[test]
    fn the_library_is_there_or_named() {
        match crate::available() {
            Ok(version) => assert!(version.starts_with("0."), "{version}"),
            Err(why) => assert!(why.contains("libspice-client-glib-2.0-8"), "{why}"),
        }
    }

    struct Ends {
        ends: mpsc::Sender<EndReason>,
        /// The answer to a certificate that doesn't verify.
        trusts: bool,
        /// What was heard before the end.
        heard: Arc<Mutex<Vec<String>>>,
    }
    impl Handler for Ends {
        fn reached(&mut self, encrypted: bool) -> bool {
            self.heard.lock().unwrap().push(if encrypted { "TLS" } else { "plain" }.into());
            true
        }
        fn certificate(&mut self, c: &Certificate) -> bool {
            self.heard.lock().unwrap().push(c.common_name.clone());
            self.trusts
        }
        fn password(&mut self, _: bool) -> Option<Zeroizing<String>> {
            None
        }
        fn connected(&mut self, _: u32, _: u32) {}
        fn frame(&mut self, _: GfxFrame) {}
        fn disconnected(&mut self, reason: EndReason) {
            let _ = self.ends.send(reason);
        }
    }

    /// The library has one main context: the tests that use it take turns.
    static ALONE: Mutex<()> = Mutex::new(());

    /// A session with 127.0.0.1's `port` to its end: how it ended, and what it heard.
    fn session(port: u16, encrypted_only: bool, trusts: bool) -> (EndReason, Vec<String>) {
        let (ends, rx) = mpsc::channel();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let options = Options { host: "127.0.0.1".into(), port, place: format!("127.0.0.1:{port}"), way: Way::default(), encrypted_only, ends_there: false, clipboard: true, sound: true, microphone: true, patience: Duration::from_secs(1), reconnect: None, several: true, folders: Vec::new(), usb: false, compression: None, codec: None };
        let session = Session::connect(options, Ends { ends, trusts, heard: heard.clone() }).unwrap();
        let end = rx.recv_timeout(Duration::from_secs(10)).expect("an end");
        Box::new(session).join_it();
        let heard = heard.lock().unwrap().clone();
        (end, heard)
    }

    /// A machine with a USB redirection channel (RUSTYTSC_TEST_SPICE: its port) gets the one
    /// device the session gives it, the library's own CD (RUSTYTSC_TEST_CD: its image), and
    /// none of this computer's:
    ///
    /// `qemu-system-x86_64 -display none -spice port=P,disable-ticketing=on -device
    /// qemu-xhci -chardev spicevmc,id=c,name=usbredir -device usb-redir,chardev=c,debug=4`
    #[test]
    #[ignore = "needs a QEMU"]
    fn a_usb_device_is_handed_over() {
        struct Gives(mpsc::Sender<String>);
        impl Handler for Gives {
            fn reached(&mut self, _: bool) -> bool {
                true
            }
            fn certificate(&mut self, _: &Certificate) -> bool {
                false
            }
            fn password(&mut self, _: bool) -> Option<Zeroizing<String>> {
                None
            }
            fn connected(&mut self, _: u32, _: u32) {}
            fn frame(&mut self, _: GfxFrame) {}
            fn note(&mut self, what: &str) {
                let _ = self.0.send(what.into());
            }
            fn usb(&mut self, bus: u16, address: u8, later: bool) -> Option<String> {
                let _ = self.0.send(format!("asked for {bus}-{address}, later: {later}"));
                (bus == u16::MAX).then(|| "the CD".into())
            }
            fn disconnected(&mut self, reason: EndReason) {
                let _ = self.0.send(format!("ended: {reason:?}"));
            }
        }
        let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        let port = std::env::var("RUSTYTSC_TEST_SPICE").unwrap().parse().unwrap();
        let (heard, rx) = mpsc::channel();
        let options = Options { host: "127.0.0.1".into(), port, place: String::new(), way: Way::default(), encrypted_only: false, ends_there: false, clipboard: false, sound: false, microphone: false, patience: Duration::from_secs(5), reconnect: None, several: false, folders: Vec::new(), usb: true, compression: None, codec: None };
        let session = Session::connect(options, Gives(heard)).unwrap();
        let until = Instant::now() + Duration::from_secs(8);
        let mut all = Vec::new();
        while let Ok(what) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            eprintln!("{what}");
            let done = what.contains("the CD");
            all.push(what);
            if done {
                break;
            }
        }
        std::thread::sleep(Duration::from_secs(1));
        remote::Backend::disconnect(&session);
        Box::new(session).join_it();
        let wanted = std::env::var("RUSTYTSC_TEST_USB").unwrap_or_else(|_| "the CD is the machine's now".into());
        assert!(all.iter().any(|w| w.contains(&wanted)), "{all:?}");
    }

    /// A TLS server that shows each of `acceptors` in turn, a connection each, and hangs up
    /// once it has the client's first four bytes: how each connection began.
    fn shows(acceptors: Vec<openssl::ssl::SslAcceptor>) -> (u16, JoinHandle<Vec<Option<[u8; 4]>>>) {
        use std::io::Read;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let serving = std::thread::spawn(move || {
            let mut began = Vec::new();
            for acceptor in acceptors {
                let (s, _) = listener.accept().unwrap();
                s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut first = [0; 4];
                began.push(acceptor.accept(s).ok().and_then(|mut s| s.read_exact(&mut first).ok()).map(|()| first));
            }
            began
        });
        (port, serving)
    }

    /// The library sends its first message (`REDQ`) to the server that was judged, and to
    /// no other: whatever comes with an impostor's certificate.
    #[test]
    fn a_session_goes_only_to_the_certificate_that_was_judged() {
        use tls::testing::Identity;
        if crate::available().is_err() {
            return;
        }
        let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        let lone = Identity::self_signed("vm.test");
        let (signed, root) = Identity::with_authority("vm.test");
        let named = |name: &str| vec!["TLS".to_string(), name.to_string()];
        // Nobody vouches for it, and the user does: by itself, and with the authority that
        // signed it sent along or left out.
        for (what, first, then) in [
            ("self-signed", lone.acceptor(), lone.acceptor()),
            ("its authority sent along", signed.acceptor_with(&[&root]), signed.acceptor_with(&[&root])),
            ("its authority left out", signed.acceptor(), signed.acceptor()),
        ] {
            let (port, serving) = shows(vec![first, then]);
            let (_, heard) = session(port, true, true);
            assert_eq!(heard, named("vm.test"), "{what}");
            // (Nothing is sent on the connection that only looks.)
            assert_eq!(serving.join().unwrap(), [None, Some(*b"REDQ")], "{what}");
        }
        // Another key than the one judged, though the name and the authority are the same.
        let again = Identity::make("vm.test", Some(&root), false);
        for (what, first, then) in [
            ("another self-signed one", lone.acceptor(), Identity::self_signed("vm.test").acceptor()),
            ("another of the same authority's", signed.acceptor_with(&[&root]), again.acceptor_with(&[&root])),
            ("one that nobody signed", signed.acceptor_with(&[&root]), lone.acceptor()),
        ] {
            let (port, serving) = shows(vec![first, then]);
            let (end, _) = session(port, false, true);
            assert!(matches!(&end, EndReason::Error(e) if e.starts_with(&format!("no encrypted connection to 127.0.0.1:{port}"))), "{what}: {end:?}");
            assert_eq!(serving.join().unwrap(), [None, None], "{what}");
        }
        // The user says no: the library never connects.
        let (port, serving) = shows(vec![lone.acceptor()]);
        assert_eq!(session(port, false, false), (EndReason::Error(format!("127.0.0.1:{port}'s certificate wasn't accepted")), named("vm.test")));
        assert_eq!(serving.join().unwrap(), [None]);
    }

    /// A server that speaks TLS and can't agree on it isn't one without encryption.
    #[test]
    fn a_failed_handshake_isnt_taken_for_a_plain_port() {
        if crate::available().is_err() {
            return;
        }
        let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        // (No certificate: the handshake ends in an alert.)
        let empty = openssl::ssl::SslAcceptor::mozilla_intermediate_v5(openssl::ssl::SslMethod::tls_server()).unwrap().build();
        let (port, serving) = shows(vec![empty]);
        let (end, heard) = session(port, false, true);
        assert!(matches!(&end, EndReason::Error(e) if e.starts_with("no encrypted connection to")), "{end:?}");
        assert!(heard.is_empty(), "{heard:?}");
        serving.join().unwrap();
    }

    /// A port nobody listens on, one that says nothing, one that isn't SPICE's, and a
    /// session called off: each ends with its reason, on the same main context in turn.
    #[test]
    fn a_connection_that_comes_to_nothing_says_why() {
        if crate::available().is_err() {
            return;
        }
        use std::io::Write;
        let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (end, heard) = session(free, false, true);
        assert!(matches!(&end, EndReason::Error(e) if e.starts_with(&format!("can't connect to 127.0.0.1:{free}: "))), "{end:?}");
        assert!(heard.is_empty());

        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (end, _) = session(silent.local_addr().unwrap().port(), false, true);
        assert!(matches!(&end, EndReason::Error(e) if e.contains("didn't answer in 1 s")), "{end:?}");

        // It is asked twice: whether it has TLS, and then as a SPICE server.
        let other = || {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            std::thread::spawn(move || {
                for s in listener.incoming() {
                    let mut s = s.unwrap();
                    std::thread::spawn(move || {
                        let _ = s.write_all(&[b"RFB 003.008\n".as_slice(), &[0; 64]].concat());
                        std::thread::sleep(Duration::from_millis(500));
                    });
                }
            });
            port
        };
        let (end, heard) = session(other(), false, true);
        assert!(matches!(&end, EndReason::Error(e) if e.contains("doesn't answer as a SPICE server does")), "{end:?}");
        assert_eq!(heard, ["plain"]);
        // Nor is it asked the second time where TLS is required.
        let (end, heard) = session(other(), true, true);
        assert!(matches!(&end, EndReason::Error(e) if e.contains("has no encryption (TLS)")), "{end:?}");
        assert!(heard.is_empty());

        // Called off while the server is being reached: at once.
        let (ends, rx) = mpsc::channel();
        let options = Options { host: "127.0.0.1".into(), port: silent.local_addr().unwrap().port(), place: String::new(), way: Way::default(), encrypted_only: false, ends_there: false, clipboard: true, sound: false, microphone: false, patience: Duration::from_secs(9), reconnect: None, several: true, folders: Vec::new(), usb: false, compression: None, codec: None };
        let started = Instant::now();
        let session = Session::connect(options, Ends { ends, trusts: true, heard: Arc::default() }).unwrap();
        remote::Backend::disconnect(&session);
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(EndReason::Local));
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
        Box::new(session).join_it();
    }

    impl SessionHandle {
        fn join_it(self: Box<Self>) {
            remote::Backend::join(self);
        }
    }
}
