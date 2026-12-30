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
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use glib::prelude::*;
use glib::translate::{from_glib_full, ToGlibPtr};
use glib::{ControlFlow, MainContext, MainLoop, Object, Priority, Value};
use remote::{Capabilities, ClipFormat, ClipboardEvent, EndReason, GfxFrame, GfxOp, InputEvent, PointerImage, PointerSource, PointerUpdate, Rect, Stats, MAX_BATCH_BYTES};
use spice_sys::{agent, channel, event, mouse, DisplayPrimary, Library};
use spice_sys::clipboard::{BMP, COPIED, NONE, PNG, UTF8_TEXT};
use tls::Certificate;
use zeroize::Zeroizing;

use crate::clipboard::{format_of, from_agent, to_agent, type_of};
use crate::damage::Damage;
use crate::input::{Input, Step};
use crate::pixels::{self, Format};
use crate::reach::{reach, Reached, Unreached};

/// Frames that may wait to be shown before the next is copied.
pub const AHEAD: usize = 3;
/// The largest desktop we draw, each way and in all (RFB's).
pub const MAX_SIDE: u32 = 16384;
pub const MAX_PIXELS: u64 = 8192 * 8192;
/// The largest pointer shape taken, each way.
const MAX_SHAPE: i32 = 1024;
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

/// Where a connection goes, and how.
#[derive(Debug, Clone)]
pub struct Options {
    pub host: String,
    /// A port with TLS or without it: the server's answer says which it is.
    pub port: u16,
    /// Without TLS there is no session.
    pub encrypted_only: bool,
    /// The clipboard is shared, both ways.
    pub clipboard: bool,
    /// How long the server may take to answer, and then to show its first picture.
    pub patience: Duration,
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
    /// Something of the server's that isn't used, for the log.
    fn note(&mut self, _what: &str) {}
    /// The session ended. Called once, last.
    fn disconnected(&mut self, reason: EndReason);
}

enum Command {
    Input(InputEvent),
    Ack(u32),
    Show(bool),
    Resize(u32, u32),
    /// Our clipboard holds these.
    Offer(Vec<ClipFormat>),
    /// The machine's clipboard is wanted in this format.
    Request(u32),
    /// Our clipboard's data, as was asked.
    Respond(Option<Vec<u8>>),
    Disconnect,
}

/// What the handle and the connection's thread share.
#[derive(Default)]
struct Shared {
    stats: Mutex<Stats>,
    /// A [`poke`] for the commands is on its way.
    poked: AtomicBool,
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
        let theirs = shared.clone();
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
        if !self.shared.poked.swap(true, Ordering::AcqRel) {
            poke_soon();
        }
        true
    }

    /// For a call nothing is done on: whether the session still runs.
    fn alive(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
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
    fn resize_desktop(&self, width: u32, height: u32) -> bool {
        self.queue(Command::Resize(width, height))
    }
    fn send_layout(&self, _: &layout::Layout) -> bool {
        self.alive()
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
fn run<H: Handler>(library: &'static Library, options: Options, mut handler: H, rx: mpsc::Receiver<Command>, shared: Arc<Shared>) {
    let context = MainContext::default();
    let Ok(_ours) = context.acquire() else {
        return handler.disconnected(EndReason::Error("another connection of this process is SPICE's already".into()));
    };
    // SAFETY: a new object, whose one reference is ours; this thread runs the context.
    let session: Object = unsafe { from_glib_full((library.session_new)()) };
    let driver = Rc::new(Driver { library, options, session, main_loop: MainLoop::new(None, false), handler: RefCell::new(handler), rx, shared, state: RefCell::default() });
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
    /// Every channel there is, for its counter.
    channels: Vec<Object>,
    main: Option<Object>,
    display: Option<Object>,
    inputs: Option<Object>,
    /// What the machine's agent can do ([`agent`]); 0 while there is none.
    agent: u32,
    clip: Clip,
    input: Input,
    /// What changed of the picture since it was last copied.
    damage: Damage,
    /// The picture's size, as our surface has it.
    size: (i32, i32),
    /// The surface is to be made anew with the next frame.
    fresh: bool,
    /// Frames sent and not on screen yet.
    unshown: VecDeque<u32>,
    next_frame: u32,
    /// The picture is off screen: nothing is copied.
    hidden: bool,
    /// The mouse's kind, as the handler knows it.
    told_relative: bool,
    /// The first picture was there.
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

/// The clipboard, between the session and the agent.
#[derive(Default)]
struct Clip {
    /// What ours holds, as the session offered it.
    ours: Vec<ClipFormat>,
    /// Counts the offers: an answer of the session's is for the one it was asked under.
    round: u64,
    /// The agent was told that our clipboard holds something.
    grabbed: bool,
    /// Types the agent wants of ours, in its order.
    wanted: VecDeque<u32>,
    /// The session was asked for this type, in that round, and hasn't answered. One
    /// question at a time: an answer doesn't say what it answers.
    questioned: Option<(u64, u32)>,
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
        s.set_property("proxy", "");
        // Nothing of this machine's is offered but what is asked for here: no folder
        // (~/Public by default), no smart card, no USB device. Sound comes with S2.
        s.set_property("shared-dir", None::<&str>);
        s.set_property("enable-smartcard", false);
        s.set_property("enable-usbredir", false);
        s.set_property("enable-audio", false);
        // The picture in memory, not as the GPU's buffer (a local server's).
        s.set_property("gl-scanout", false);
        self.signal(s, "channel-new", |d, v| d.channel_new(&v[1].get::<Object>().expect("a channel")));
        self.signal(s, "channel-destroy", |d, v| d.channel_gone(&v[1].get::<Object>().expect("a channel")));
        self.signal(s, "disconnected", |d, _| {
            if d.state.borrow().end.is_some() {
                d.main_loop.quit();
            }
        });
        let (tx, rx) = mpsc::channel();
        {
            let mut s = self.state.borrow_mut();
            s.reaching = Some(rx);
            s.deadline = Some(Instant::now() + self.options.patience);
        }
        // (Left to itself should the session end before: it has the same patience.)
        let Options { host, port, patience, .. } = self.options.clone();
        let reaching = std::thread::Builder::new().name("spice-reach".into()).spawn(move || {
            let _ = tx.send(reach(&host, port, patience));
            poke_soon();
        });
        if let Err(e) = reaching {
            self.end(EndReason::Error(e.to_string()));
        }
    }

    /// The server was reached, or not: have what it is judged, and connect.
    fn reached(&self, found: Result<Reached, Unreached>) {
        // (The questions that follow take the time they take.)
        self.state.borrow_mut().deadline = None;
        let place = self.place();
        let found = match found {
            Ok(found) => found,
            Err(Unreached::Connect(why)) => return self.end(EndReason::Error(format!("can't connect to {place}: {why}"))),
            Err(Unreached::Silent) => return self.end(self.silent()),
            Err(Unreached::Tls(why)) => return self.end(EndReason::Error(format!("no encrypted connection to {place}: {why}"))),
        };
        let port = self.options.port.to_string();
        let goes_on = match found {
            Reached::Plain if self.options.encrypted_only => {
                return self.end(EndReason::Error(format!("{place} has no encryption (TLS) on this port, and this connection requires it")));
            }
            Reached::Plain => {
                self.session.set_property("port", port);
                self.handler.borrow_mut().reached(false)
            }
            Reached::Tls { doubtful, public_key } => {
                // Only this port, so that no channel goes without TLS. What the library
                // takes there: this key, or a certificate that verifies for the host.
                self.session.set_property("tls-port", port);
                self.session.set_property("pubkey", glib::ByteArray::from(&public_key[..]));
                let Some(verify) = flags(&self.session, "verify", &["pubkey", "hostname"]) else {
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

    fn silent(&self) -> EndReason {
        EndReason::Error(format!("{} didn't answer in {} s", self.place(), self.options.patience.as_secs()))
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

    fn place(&self) -> String {
        let Options { host, port, .. } = &self.options;
        if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") }
    }

    /// What is due.
    fn turn(self: &Rc<Self>) {
        self.shared.poked.store(false, Ordering::Release);
        self.commands();
        self.count();
        let late = self.state.borrow_mut().deadline.take_if(|at| Instant::now() >= *at).is_some();
        if late {
            let (ending, opened) = {
                let s = self.state.borrow();
                (s.end.is_some(), s.opened)
            };
            match (ending, opened) {
                (true, _) => return self.main_loop.quit(),
                (false, true) => self.end(EndReason::Error(format!("{} shows no picture", self.place()))),
                (false, false) => self.end(self.silent()),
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
        if std::mem::take(&mut self.state.borrow_mut().ask) {
            self.ask();
        }
        self.copy();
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

    fn commands(&self) {
        while let Ok(command) = self.rx.try_recv() {
            self.command(command);
        }
    }

    fn command(&self, command: Command) {
        match command {
            Command::Input(ev) => {
                let (steps, inputs) = {
                    let mut s = self.state.borrow_mut();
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
            Command::Resize(width, height) => self.resize(width, height),
            Command::Offer(formats) => self.offer(formats),
            Command::Request(format) => self.request(format),
            Command::Respond(data) => self.respond(data),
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
        let (had, has) = {
            let mut s = self.state.borrow_mut();
            // (Said from the first picture on, when the session has its window.)
            let Some(main) = s.main.clone().filter(|_| s.connected) else { return };
            let has = if main.property::<bool>("agent-connected") { main.property::<i32>("agent-caps-0") as u32 } else { 0 };
            (std::mem::replace(&mut s.agent, has), has)
        };
        let caps = |agent: u32| Capabilities {
            resize: agent & agent::MONITORS_CONFIG != 0,
            rich_clipboard: self.options.clipboard && agent & agent::CLIPBOARD_BY_DEMAND != 0,
            ..Capabilities::NONE
        };
        let mut handler = self.handler.borrow_mut();
        if caps(had) != caps(has) {
            handler.capabilities(caps(has));
        }
        match (caps(had).rich_clipboard, caps(has).rich_clipboard) {
            (false, true) => handler.clipboard(ClipboardEvent::Ready),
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

    /// The machine's first display is to have this size.
    fn resize(&self, width: u32, height: u32) {
        let Some(main) = self.agent(agent::MONITORS_CONFIG) else { return };
        let side = |v: u32| v.clamp(1, MAX_SIDE) as i32;
        let (l, c) = (self.library, main.to_glib_none().0);
        // SAFETY: the main channel, held by `main`.
        unsafe {
            (l.main_update_display_enabled)(c, 0, 1, 0);
            (l.main_update_display)(c, 0, 0, 0, side(width), side(height), 0);
            (l.main_send_monitor_config)(c);
        }
    }

    /// Our clipboard holds `formats` from now on. What was asked of the last one gets no
    /// answer: the agent has let go of those who waited for it.
    fn offer(&self, formats: Vec<ClipFormat>) {
        let Some(main) = self.agent(agent::CLIPBOARD_BY_DEMAND).filter(|_| self.options.clipboard) else { return };
        let mut types: Vec<u32> = formats.iter().filter_map(type_of).collect();
        types.dedup();
        let grabbed = {
            let mut s = self.state.borrow_mut();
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
            let (kind, format) = {
                let mut s = self.state.borrow_mut();
                let clip = &mut s.clip;
                if clip.questioned.is_some() {
                    return;
                }
                let Some(kind) = clip.wanted.pop_front() else { return };
                let format = clip.ours.iter().find(|f| type_of(f) == Some(kind)).map(|f| f.id);
                if format.is_some() {
                    clip.questioned = Some((clip.round, kind));
                }
                (kind, format)
            };
            match format {
                Some(format) => return self.handler.borrow_mut().clipboard(ClipboardEvent::DataRequest { format }),
                None => self.notify(kind, &[]),
            }
        }
    }

    /// The session's answer to the question it had.
    fn respond(&self, data: Option<Vec<u8>>) {
        let (current, kind, crlf) = {
            let mut s = self.state.borrow_mut();
            let Some((round, kind)) = s.clip.questioned.take() else { return };
            (round == s.clip.round, kind, s.agent & agent::LINEEND_CRLF != 0)
        };
        if current {
            // (Nothing to give is an empty answer, so that the program there stops waiting.)
            self.notify(kind, &data.map(|d| to_agent(kind, d, crlf)).filter(|d| d.len() <= MAX_CLIPBOARD as usize).unwrap_or_default());
        }
        self.give();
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

    fn step(&self, inputs: &Object, step: Step) {
        let (l, c) = (self.library, inputs.to_glib_none().0);
        // SAFETY: the inputs channel, held by `inputs`. One that isn't open yet, or no
        // longer, ignores the call.
        unsafe {
            match step {
                Step::Key { scancode, down: true } => (l.inputs_key_press)(c, scancode),
                Step::Key { scancode, down: false } => (l.inputs_key_release)(c, scancode),
                Step::Locks(on) => (l.inputs_set_key_locks)(c, on),
                Step::Position { x, y, held } => (l.inputs_position)(c, x, y, 0, held),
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
                self.signal(c, "main-agent-update", |d, _| d.agent_changed());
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
                                wanted.push_back(kind);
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
            (channel::DISPLAY, 0) => {
                self.signal(c, "display-primary-create", |d, _| d.changed(None));
                self.signal(c, "display-mark", |d, _| d.changed(None));
                self.signal(c, "display-invalidate", |d, v| {
                    let [x, y, width, height] = [1, 2, 3, 4].map(|i| v[i].get::<i32>().expect("a number"));
                    d.changed(Some(Rect { x, y, width, height }));
                });
                self.state.borrow_mut().display = Some(c.clone());
            }
            (channel::INPUTS, 0) => self.state.borrow_mut().inputs = Some(c.clone()),
            (channel::CURSOR, 0) => {
                self.signal(c, "cursor-set", |d, v| {
                    let [width, height, x, y] = [1, 2, 3, 4].map(|i| v[i].get::<i32>().expect("a number"));
                    d.shape(width, height, (x, y), v[5].get::<spice_sys::Pointer>().expect("a pointer"));
                });
                self.signal(c, "cursor-hide", |d, _| d.handler.borrow_mut().pointer(PointerUpdate::Hidden));
                self.signal(c, "cursor-reset", |d, _| d.handler.borrow_mut().pointer(PointerUpdate::Default));
            }
            (channel::DISPLAY, _) => return self.handler.borrow_mut().note(&format!("the machine's display {} isn't shown", id.saturating_add(1))),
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
            (at.map(|i| s.channels.swap_remove(i)), s.main.take_if(|o| o == c), s.display.take_if(|o| o == c), s.inputs.take_if(|o| o == c))
        };
    }

    fn channel_event(&self, c: &Object, kind: i32, said: i32) {
        let main = kind == channel::MAIN;
        if self.state.borrow().end.is_some() {
            return;
        }
        // SAFETY: the channel's own error, or null, read at once.
        let why = unsafe {
            let error = (self.library.channel_get_error)(c.to_glib_none().0);
            if error.is_null() { String::new() } else { spice_sys::text((*error).message) }
        };
        let with = |what: String| EndReason::Error(if why.is_empty() { what } else { format!("{what}: {why}") });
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
            event::OPENED | event::SWITCHING => {}
            // The pointer's shapes are all that is lost. (Closed, it goes with the others.)
            event::CLOSED if kind == channel::CURSOR => {}
            _ if kind == channel::CURSOR => self.handler.borrow_mut().note("the pointer's shapes no longer come"),
            event::CLOSED => self.end(EndReason::Server { note: Some("the server closed the connection".into()), unexpected: true }),
            event::ERROR_CONNECT => self.end(with(format!("can't connect to {}", self.place()))),
            // (It answered in TLS a moment ago, or it wouldn't have been tried.)
            event::ERROR_TLS => self.end(with(format!("no encrypted connection to {}: its certificate isn't the one it showed first, or doesn't come with those that signed it", self.place()))),
            event::ERROR_LINK if !main => self.end(with(format!("{} refused a part of the session", self.place()))),
            event::ERROR_LINK => self.end(with(format!("{} doesn't answer as a SPICE server does", self.place()))),
            event::ERROR_AUTH => self.end(with(format!("{} refused a part of the session", self.place()))),
            _ => self.end(with(format!("the connection to {} broke", self.place()))),
        }
    }

    /// The picture changed: this part of it, or all.
    fn changed(&self, part: Option<Rect>) {
        {
            let mut s = self.state.borrow_mut();
            s.updates += 1;
            match part {
                Some(r) => s.damage.add(r.x, r.y, r.width, r.height),
                // Its size is seen as it is copied.
                None => s.fresh = true,
            }
        }
        // One turn for all that the library reads now.
        if !self.shared.poked.swap(true, Ordering::AcqRel) {
            poke_soon();
        }
    }

    /// Copy what changed, as a frame, unless enough wait to be shown already.
    fn copy(&self) {
        let (display, fresh) = {
            let s = self.state.borrow();
            if s.hidden || s.unshown.len() >= AHEAD || !s.fresh && s.damage.is_empty() {
                return;
            }
            let Some(display) = s.display.clone() else { return };
            (display, s.fresh)
        };
        let mut p = DisplayPrimary { format: 0, width: 0, height: 0, stride: 0, shmid: 0, data: std::ptr::null_mut(), marked: 0 };
        // SAFETY: the display channel, held by `display`; `p` is the struct it fills.
        // (None between two pictures; the next one's signal brings us back.)
        if unsafe { (self.library.display_get_primary)(display.to_glib_none().0, 0, &mut p) } == 0 || p.data.is_null() || p.marked == 0 {
            return;
        }
        let refused = |why: String| self.end(EndReason::Error(format!("{} sent a picture that can't be shown: {why}", self.place())));
        let (Ok(width), Ok(height), Ok(stride)) = (u32::try_from(p.width), u32::try_from(p.height), usize::try_from(p.stride)) else {
            return refused(format!("{}x{}, {} bytes a row", p.width, p.height, p.stride));
        };
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE || u64::from(width) * u64::from(height) > MAX_PIXELS {
            return refused(format!("{width}x{height}"));
        }
        let Some(format) = Format::of(p.format).filter(|f| stride >= width as usize * f.bytes()) else {
            return refused(format!("format {}, {stride} bytes a row of {width} pixels", p.format));
        };
        let Some(length) = stride.checked_mul(height as usize).filter(|l| isize::try_from(*l).is_ok()) else { return refused(format!("{stride} bytes a row")) };
        // SAFETY: the surface the library allocated for these sizes, whole rows of it. It
        // is freed and written on this thread alone, by calls of the main context, and
        // nothing below makes one while `data` is in use.
        let data = unsafe { std::slice::from_raw_parts(p.data, length) };

        let (rects, new, first, id) = {
            let mut s = self.state.borrow_mut();
            let s = &mut *s;
            let new = s.size != (p.width, p.height) || !s.connected;
            if new || fresh {
                s.size = (p.width, p.height);
                s.input.resized(p.width, p.height);
                s.damage = Damage::new(p.width, p.height);
                s.damage.all();
                s.fresh = false;
            }
            let first = !std::mem::replace(&mut s.connected, true);
            if first {
                s.deadline = None;
            }
            let id = s.next_frame;
            s.next_frame = id.wrapping_add(1);
            s.unshown.push_back(id);
            (s.damage.take(), new, first, id)
        };
        let mut handler = self.handler.borrow_mut();
        if first {
            handler.connected(width, height);
        } else if new {
            handler.desktop_resized(width, height);
        }
        let started = Some(Instant::now());
        let whole = rects == [Rect { x: 0, y: 0, width: p.width, height: p.height }];
        let mut ops = Vec::new();
        if new {
            ops.push(GfxOp::Reset { width, height });
            ops.push(GfxOp::Create { id: SURFACE, width, height, alpha: false });
            ops.push(GfxOp::Map { id: SURFACE, x: 0, y: 0, width, height, target: (width, height) });
        }
        let mut held = 0;
        for rect in rects.iter().flat_map(bands) {
            let Some(bgra) = pixels::copy(data, format, stride, &rect) else { continue };
            // A part of a frame too large to queue as one.
            if held + bgra.len() > MAX_BATCH_BYTES {
                handler.frame(GfxFrame { ops: std::mem::take(&mut ops), frame_id: None, started: None, whole: false });
                held = 0;
            }
            held += bgra.len();
            ops.push(GfxOp::Upload { id: SURFACE, rect, bgra });
        }
        handler.frame(GfxFrame { ops, frame_id: Some(id), started, whole });
        drop(handler);
        if first {
            // The agent may have been there before the picture.
            self.agent_changed();
        }
    }

    fn shape(&self, width: i32, height: i32, hotspot: (i32, i32), rgba: spice_sys::Pointer) {
        let mut handler = self.handler.borrow_mut();
        // None: a kind of shape the library doesn't draw.
        if rgba.is_null() {
            return handler.pointer(PointerUpdate::Default);
        }
        if !(1..=MAX_SHAPE).contains(&width) || !(1..=MAX_SHAPE).contains(&height) {
            return handler.note(&format!("a pointer of {width}x{height} isn't shown"));
        }
        let length = width as usize * height as usize * 4;
        // SAFETY: the signal's shape, four bytes a pixel, good while it is handled.
        let bgra = pixels::swapped(unsafe { std::slice::from_raw_parts(rgba.cast::<u8>(), length) });
        let (width, height) = (width as u32, height as u32);
        let inside = |v: i32, side: u32| (v.max(0) as u32).min(side - 1);
        // One shape is all we keep: the library has the server's cache of them.
        let image = PointerImage { width, height, hotspot_x: inside(hotspot.0, width), hotspot_y: inside(hotspot.1, height), bgra: &bgra, source: PointerSource { width, height, xor_bpp: 32, xor_len: length as u32, and_len: 0 } };
        handler.pointer(PointerUpdate::New { id: 0, image });
        handler.pointer(PointerUpdate::Set { id: 0 });
    }

    /// The overlay's counters.
    fn count(&self) {
        let s = self.state.borrow();
        let bytes_in = s.bytes_before + s.channels.iter().map(read).sum::<u64>();
        let gfx_bytes = s.display.as_ref().map_or(0, read);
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
        let options = Options { host: "127.0.0.1".into(), port, encrypted_only, clipboard: true, patience: Duration::from_secs(1) };
        let session = Session::connect(options, Ends { ends, trusts, heard: heard.clone() }).unwrap();
        let end = rx.recv_timeout(Duration::from_secs(10)).expect("an end");
        Box::new(session).join_it();
        let heard = heard.lock().unwrap().clone();
        (end, heard)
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
        let options = Options { host: "127.0.0.1".into(), port: silent.local_addr().unwrap().port(), encrypted_only: false, clipboard: true, patience: Duration::from_secs(9) };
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
