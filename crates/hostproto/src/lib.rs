//! The host protocol: the rustytsc app and a session it shows in a tab (PLAN.md, "The
//! app", §5.1).
//!
//! A second socket pair beside the prompt socket, given to the session as `--host-fd=N`.
//! It is a stream socket carrying binary messages, each one
//!
//! ```text
//! u32 length (little-endian, of what follows) | u8 tag | u8 descriptors | payload
//! ```
//!
//! with any file descriptors (shared-memory buffers) passed beside it by SCM_RIGHTS.
//! Linux delivers a message's descriptors no later than its first byte, so the reader
//! keeps them in arrival order and each message takes as many as its header says.
//! Everything read is checked: the size limit, known tags, the descriptor count each
//! message must carry, string and list lengths against what is left, and no trailing
//! bytes.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io::{self, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;

pub mod shm;

/// The session's option naming its end of the host socket.
pub const OPTION: &str = "--host-fd";

/// The protocol version, sent in [`ToApp::Hello`]; the app refuses another. Hello's
/// payload starts with it whatever the version, so another's Hello still reads as one.
pub const VERSION: u16 = 15;

pub use remote::Capabilities;

/// The largest message (header excluded): a 512 × 512 cursor, or a clipboard chunk.
pub const MAX_MESSAGE: usize = 4 * 1024 * 1024;

/// Clipboard data travels in chunks of at most this many bytes.
pub const CLIP_CHUNK: usize = 1024 * 1024;

/// Starts the MIME type offered with every clipboard that holds remote data (a session's
/// own, or the app's for one). Each session adds an id of its own, so it doesn't offer
/// its own copy back to its server but does offer another session's.
pub const OWNER_MIME: &str = "application/x-rustytsc-remote";

/// `mime` marks a clipboard holding some session's remote data (see [`OWNER_MIME`]).
pub fn is_owner_mime(mime: &str) -> bool {
    mime.starts_with(OWNER_MIME)
}

/// The most descriptors one message carries (a pool of buffers).
pub const MAX_FDS: usize = 4;

/// The longest string (a MIME type, a title, a cursor name).
pub const MAX_STRING: usize = 4096;

/// The longest program name and arguments of a [`ToSession::StartProgram`]: RDP's 260 and
/// 8000 UTF-16 units, in UTF-8.
pub const MAX_PROGRAM: usize = 260 * 3;
pub const MAX_ARGUMENTS: usize = 8000 * 3;

/// The most rectangles a [`ToApp::Frame`] lists: a session collapses more into the box
/// around them, and the app makes a GL upload of each.
pub const MAX_DAMAGE: usize = 64;

/// The most MIME types a session's clipboard offers ([`ToApp::ClipOffer`]): its few
/// kinds and the owner mark. The app keeps each one for the process's life (GDK
/// interns them) and offers them all on the desktop's clipboard.
pub const MAX_MIMES: usize = 64;

const HEADER: usize = 6;

/// The tags of [`ToApp::ClipData`] and [`ToSession::ClipData`], which [`ClipChunk`] also
/// writes.
const APP_CLIP_DATA: u8 = 9;
const SESSION_CLIP_DATA: u8 = 13;

/// [`Channel::fill`] reads at least this much at a time.
const READ: usize = 64 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("host socket: {0}")]
    Io(#[from] io::Error),
    #[error("the other end closed the host socket")]
    Closed,
    #[error("the other end stopped reading ({0} bytes wait)")]
    Stalled(usize),
    #[error("malformed host message: {0}")]
    Malformed(String),
}

fn bad<T>(what: impl Into<String>) -> Result<T, Error> {
    Err(Error::Malformed(what.into()))
}

/// A rectangle in device pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Pixel formats, as DRM fourcc codes.
pub mod fourcc {
    /// `XR24`: 32-bit BGRx, little-endian (what the session renders).
    pub const XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
    /// `AR24`: 32-bit BGRA, little-endian (cursor images).
    pub const ARGB8888: u32 = u32::from_le_bytes(*b"AR24");
}

/// The modifier of a dmabuf whose driver doesn't say how it is laid out: imported without
/// one (`DRM_FORMAT_MOD_INVALID`).
pub const MODIFIER_UNKNOWN: u64 = 0x00ff_ffff_ffff_ffff;

/// One buffer of a pool: its descriptor travels beside the message, in the same order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferInfo {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    /// A [`fourcc`] code.
    pub format: u32,
    pub offset: u32,
    /// The DRM format modifier of a dmabuf; 0 (linear) for shared memory.
    pub modifier: u64,
}

/// Whether a pool is shared memory (memfd) or dmabuf.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferKind {
    Shm,
    Dmabuf,
}

/// Session → app.
#[derive(Debug)]
pub enum ToApp {
    /// First message: the protocol version, whether it can export dmabuf, whether it
    /// shows itself in windows of its own (full screen, several monitors, RemoteApp: then
    /// no frames come until the app attaches it), and whether it is in its own full screen
    /// (leaving it asks the app to take it back: [`ToApp::WantAttach`]; with several
    /// monitors the app then shows one at a time, [`ToApp::Monitor`]).
    Hello { version: u16, dmabuf: bool, own_window: bool, fullscreen: bool },
    /// A new pool of buffers (up to 4), replacing the last one; `serial` names it in frames.
    /// Shared memory, or dmabufs (GPU memory, one plane each, the first row on top) once
    /// the app has said it can draw them ([`ToSession::Dmabuf`]).
    Buffers { serial: u32, kind: BufferKind, buffers: Vec<BufferInfo>, fds: Vec<OwnedFd> },
    /// Buffer `buffer` of pool `pool` holds a new frame; only `damage` changed since
    /// this buffer was last shown. The app sends [`ToSession::Release`] once shown.
    Frame { pool: u32, buffer: u8, damage: Vec<Rect> },
    /// A cursor image (ARGB8888, `width * 4` per row, never empty) with its hotspot, one
    /// of its pixels `scale` device pixels large (as the desktop's are in the view).
    Cursor { width: u32, height: u32, hot_x: u32, hot_y: u32, scale: f64, pixels: Vec<u8> },
    /// A system cursor by its CSS name (`text`, `pointer`, ...).
    CursorNamed(String),
    CursorHidden,
    /// The statistics overlay as its own image (ARGB8888, premultiplied), shown 1:1 at
    /// `x`, `y` (device pixels from the view's top left); empty to hide it.
    Overlay { x: u32, y: u32, width: u32, height: u32, pixels: Vec<u8> },
    /// The live test runner's panel, as [`ToApp::Overlay`] but a layer of its own above
    /// the statistics; empty to hide it. Clicks on it still come as pointer events: the
    /// session keeps them from the remote.
    TestPanel { x: u32, y: u32, width: u32, height: u32, pixels: Vec<u8> },
    /// The remote clipboard changed: what it offers, as MIME types.
    ClipOffer { mimes: Vec<String> },
    /// Data the app asked for with the [`ToSession::ClipRequest`] numbered `paste`, in
    /// chunks (`more` until the last). One paste's answer may come after a later one's: a
    /// file copy under way outlives the remote clipboard it is of.
    ClipData { paste: u32, data: Vec<u8>, more: bool },
    /// The app asked for a format the remote doesn't give (or it failed).
    ClipFailed { paste: u32 },
    /// The remote pastes what was copied locally: send it as `mime`
    /// ([`ToSession::ClipData`], or [`ToSession::ClipFailed`]). A [`ToSession::ClipOffer`]
    /// ends the request: no answer to it follows.
    ClipRequest { mime: String },
    Title(String),
    /// Hold the pointer in the view (for games and 3D programs), or let it go. The app
    /// answers with [`ToSession::PointerHeld`] once it does, or if it can't; letting it go
    /// when asked has no answer.
    HoldPointer(Hold),
    /// The session shows itself in its own windows now; frames stop.
    Detached,
    /// Back in the tab; frames come again (a new pool first).
    Attached,
    /// In its own full screen (from `Detach(Fullscreen)` or from the start), the user
    /// left full screen: the app shows it again and sends `Attach`.
    WantAttach,
    /// A multi-monitor desktop shows one remote monitor at a time: monitor `index` (from
    /// 0) of `count`, `width` × `height` desktop pixels. Sent on attaching and on each
    /// change; `count` 1 or less: no choice.
    Monitor { index: u32, count: u32, width: u32, height: u32 },
    /// How the desktop fits the view (sent on attaching and when it changes).
    Scaling(Scaling),
    /// Whether the compositor's own shortcuts (Alt+Tab, Super, ...) go to the remote
    /// computer while the view has keyboard focus (`keyboardhook:i:1`); sent after
    /// [`ToApp::Hello`]. Off unless sent.
    Shortcuts(bool),
    /// What the connection can do, for the app's menus to hide what it can't; sent once
    /// the session knows and when it changes. Everything unless sent.
    Capabilities(Capabilities),
    /// What the session's own windows say of it where their titles start, for the app's
    /// windows and tabs to say too; sent when one comes true. None unless sent.
    Marks(Marks),
    /// The connection broke and the session tries to bring it back: attempt `attempt` of
    /// `max`, which the app says over the picture; attempt 0 once it is over.
    Reconnecting { attempt: u32, max: u32 },
    /// What became of the program of a [`ToSession::StartProgram`] (`id` is its number
    /// there): started, or why not. `id` 0 is the session's first program: told only when it
    /// didn't start and the session goes on, for others.
    ProgramStarted { id: u32, error: Option<String> },
    /// That program is over, as far as the session can tell: its last window has closed.
    /// The session goes on, for others (else its end says it).
    ProgramEnded { id: u32 },
    /// The last window of a RemoteApp session closed, and it only waits a while for another
    /// program before it logs off (`true`); or a window shows again. `false` unless sent.
    Unused(bool),
}

/// What a session says of itself wherever it is named.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Marks {
    /// It only looks: no key, click or clipboard of ours goes to the remote computer.
    pub view_only: bool,
    /// It isn't encrypted: what is seen and typed can be read on the network.
    pub unencrypted: bool,
}

/// How the remote desktop fits the app's view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scaling {
    /// The remote desktop (with several monitors, the one shown) takes the view's size.
    Resize,
    /// The desktop keeps its size; the picture is stretched to the view.
    Stretch,
    /// The desktop keeps its size; the picture is scaled to fit, its shape kept, black
    /// around it.
    Fit,
}

impl Scaling {
    fn code(self) -> u8 {
        match self {
            Scaling::Resize => 0,
            Scaling::Stretch => 1,
            Scaling::Fit => 2,
        }
    }

    fn from_code(c: u8) -> Result<Self, Error> {
        Ok(match c {
            0 => Scaling::Resize,
            1 => Scaling::Stretch,
            2 => Scaling::Fit,
            _ => return bad("unknown scaling"),
        })
    }
}

/// Keyboard combinations the app sends rather than captures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keys {
    CtrlAltDel,
    /// Alt+Tab, Win and the like while keys are given back to the app.
    AltTab,
    Win,
    PrintScreen,
}

/// Touch event kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchKind {
    Down,
    Motion,
    Up,
    Cancel,
}

/// Where a detached session goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Detach {
    /// Full screen on these monitors (the app's monitor indexes, as the session lists
    /// them); none: where the session would go full screen by itself.
    Fullscreen { monitors: Vec<u32> },
    /// Its own window.
    Window,
}

/// How the pointer is held in the view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Hold {
    /// Not at all.
    #[default]
    Free,
    /// It moves as ever, and can't leave the picture.
    Inside,
    /// It stays where it is, unseen; only how far the mouse moved is told.
    Locked,
}

impl Hold {
    fn byte(self) -> u8 {
        self as u8
    }

    fn from_byte(b: u8) -> Result<Self, Error> {
        Ok(match b {
            0 => Self::Free,
            1 => Self::Inside,
            2 => Self::Locked,
            _ => return bad(format!("a pointer hold {b}")),
        })
    }
}

/// App → session.
#[derive(Debug, Clone, PartialEq)]
pub enum ToSession {
    /// The tab's size in device pixels, and the scale (device pixels per logical one).
    Size { width: u32, height: u32, scale: f64 },
    /// The viewport got or lost the keyboard; `keys` are evdev codes held on entering,
    /// `locks` the lock keys' state then (the remote computer's follow them).
    Focus { focused: bool, keys: Vec<u32>, locks: Locks },
    /// A key by evdev code, and what it types in the app's layout as an X keysym (0
    /// where that isn't known): a protocol that names keys by what they type goes by
    /// it. A release needs none.
    Key { code: u32, pressed: bool, keysym: u32 },
    /// The pointer at device pixels inside the viewport.
    Pointer { x: f64, y: f64 },
    /// A button by evdev code (`BTN_LEFT` = 0x110, ...).
    Button { button: u32, pressed: bool },
    /// Scrolling in 120ths of a wheel step (positive: down or right).
    Axis { horizontal: bool, value120: i32 },
    /// The pointer moved by this while locked, as the mouse did (no acceleration).
    Relative { dx: f64, dy: f64 },
    Touch { id: i32, kind: TouchKind, x: f64, y: f64 },
    /// A pen: position, pressure 0–1, tilt in degrees, and whether it touches.
    Tablet { x: f64, y: f64, pressure: f64, tilt_x: f64, tilt_y: f64, down: bool },
    /// Buffer `buffer` of pool `pool` is shown: the session may draw into it again.
    Release { pool: u32, buffer: u8 },
    /// The local clipboard changed: what it offers.
    ClipOffer { mimes: Vec<String> },
    /// Ask for the remote clipboard as `mime`; `paste` is the app's number for it, which
    /// the answer names.
    ClipRequest { paste: u32, mime: String },
    /// Local clipboard data the session asked for with [`ToApp::ClipRequest`], in chunks
    /// (`more` until the last).
    ClipData { mime: String, data: Vec<u8>, more: bool },
    /// The local clipboard couldn't give what the session asked for.
    ClipFailed { mime: String },
    Detach(Detach),
    Attach,
    Scaling(Scaling),
    Stats(bool),
    SendKeys(Keys),
    Disconnect,
    /// Show the next (`true`) or previous remote monitor (see [`ToApp::Monitor`]).
    Monitor { next: bool },
    /// Buffer `buffer` of pool `pool` was drawn on screen (a tab not shown draws none):
    /// the session's frames reached the screen.
    Drawn { pool: u32, buffer: u8 },
    /// The lock keys changed while the viewport has the keyboard.
    Locks(Locks),
    /// The app can draw a pool of dmabufs, sent once it knows and only to a session that
    /// can export them ([`ToApp::Hello`]): a new pool follows. `false`: it can't, or not
    /// yet, or drawing one failed; the next pool is shared memory (again). The app answers
    /// each Hello of its own version with one or the other at once.
    Dmabuf(bool),
    /// The pointer is held as [`ToApp::HoldPointer`] asked, or not any more, or can't be
    /// ([`Hold::Free`]: the session must ask again). While it is locked, motion comes as
    /// [`ToSession::Relative`], and buttons have no place.
    PointerHeld(Hold),
    /// Start another RemoteApp program in the session: answered with
    /// [`ToApp::ProgramStarted`], unless the session ends. `id` is the app's, from 1 up.
    StartProgram { id: u32, program: String, arguments: String },
    /// A desktop is to open on the same computer: a session that is [`ToApp::Unused`] waits
    /// for no other program, and logs off now. Any other goes on.
    MakeWay,
}

/// The keyboard's lock keys: on or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Locks {
    pub caps: bool,
    pub num: bool,
    pub scroll: bool,
}

impl Locks {
    /// As RDP's toggle flags (MS-RDPBCGR 2.2.8.1.1.3.1.1.5): bit 0 Scroll Lock, bit 1
    /// Num Lock, bit 2 Caps Lock; also the byte on the wire.
    pub fn toggle_flags(self) -> u8 {
        u8::from(self.scroll) | u8::from(self.num) << 1 | u8::from(self.caps) << 2
    }

    fn from_flags(f: u8) -> Result<Self, Error> {
        if f & !7 != 0 {
            return bad("unknown lock keys");
        }
        Ok(Locks { scroll: f & 1 != 0, num: f & 2 != 0, caps: f & 4 != 0 })
    }
}

// --- Encoding --------------------------------------------------------------------

/// A message being written: its payload, appended to what `buf` holds (the header's
/// room, in [`frame`]).
#[derive(Default)]
struct Writer {
    buf: Vec<u8>,
}

/// Room [`Writer::bytes`] leaves after a byte string for the fixed-size fields that may
/// follow it (ClipData's flag), so they don't make a large buffer grow, and copy, again.
const AFTER_BYTES: usize = 16;

impl Writer {
    fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    fn bool(&mut self, v: bool) {
        self.u8(v as u8);
    }
    fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn f64(&mut self, v: f64) {
        self.u64(v.to_bits());
    }
    fn bytes(&mut self, v: &[u8]) {
        self.buf.reserve(4 + v.len() + AFTER_BYTES);
        self.u32(v.len() as u32);
        self.buf.extend_from_slice(v);
    }
    fn str(&mut self, v: &str) {
        self.bytes(v.as_bytes());
    }
    fn strs(&mut self, v: &[String]) {
        self.u32(v.len() as u32);
        for s in v {
            self.str(s);
        }
    }
    fn rect(&mut self, r: &Rect) {
        for v in [r.x, r.y, r.width, r.height] {
            self.u32(v);
        }
    }
    /// A clipboard chunk's payload, after what it is of.
    fn clip_data(&mut self, of: ClipOf, data: &[u8], more: bool) {
        match of {
            ClipOf::Mime(mime) => self.str(mime),
            ClipOf::Paste(paste) => self.u32(paste),
        }
        self.bytes(data);
        self.bool(more);
    }
}

/// A message being read, every read bounded by what is left.
struct Reader<'a> {
    buf: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if n > self.buf.len() {
            return bad("cut short");
        }
        let (a, b) = self.buf.split_at(n);
        self.buf = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }
    fn bool(&mut self) -> Result<bool, Error> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => bad("not a boolean"),
        }
    }
    fn u16(&mut self) -> Result<u16, Error> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().expect("2 bytes")))
    }
    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("4 bytes")))
    }
    fn i32(&mut self) -> Result<i32, Error> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().expect("4 bytes")))
    }
    fn u64(&mut self) -> Result<u64, Error> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().expect("8 bytes")))
    }
    fn f64(&mut self) -> Result<f64, Error> {
        let v = f64::from_bits(self.u64()?);
        if !v.is_finite() {
            return bad("not a finite number");
        }
        Ok(v)
    }
    fn bytes(&mut self) -> Result<Vec<u8>, Error> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }
    fn str(&mut self) -> Result<String, Error> {
        self.str_of(MAX_STRING)
    }
    /// A string of `max` bytes at most.
    fn str_of(&mut self, max: usize) -> Result<String, Error> {
        let n = self.u32()? as usize;
        if n > max {
            return bad("string too long");
        }
        String::from_utf8(self.take(n)?.to_vec()).or_else(|_| bad("not UTF-8"))
    }
    /// A count of items each at least `min` bytes long: no more than could fit.
    fn count(&mut self, min: usize) -> Result<usize, Error> {
        let n = self.u32()? as usize;
        if n.saturating_mul(min) > self.buf.len() {
            return bad("list longer than the message");
        }
        Ok(n)
    }
    fn strs(&mut self) -> Result<Vec<String>, Error> {
        let n = self.count(4)?;
        (0..n).map(|_| self.str()).collect()
    }
    fn rect(&mut self) -> Result<Rect, Error> {
        Ok(Rect { x: self.u32()?, y: self.u32()?, width: self.u32()?, height: self.u32()? })
    }
    fn end(&self) -> Result<(), Error> {
        if self.buf.is_empty() {
            Ok(())
        } else {
            bad("trailing bytes")
        }
    }
}

/// What [`Channel::send`] and [`Channel::queue`] take: a [`Message`] of either direction,
/// or a [`ClipChunk`].
pub trait Encode {
    /// Append the payload to `out`; the tag, and the descriptors to pass with it.
    fn encode_to(&self, out: &mut Vec<u8>) -> (u8, Vec<RawFd>);
}

/// A message of either direction.
pub trait Message: Encode + Sized {
    /// The tag and payload, and the descriptors to pass with it.
    fn encode(&self) -> (u8, Vec<u8>, Vec<RawFd>) {
        let mut payload = Vec::new();
        let (tag, fds) = self.encode_to(&mut payload);
        (tag, payload, fds)
    }
    /// The message from its tag, payload and descriptors.
    fn decode(tag: u8, payload: &[u8], fds: Vec<OwnedFd>) -> Result<Self, Error>;
}

/// What a clipboard chunk is of: the type the session asked the app for, or the number of
/// the app's paste.
#[derive(Debug, Clone, Copy)]
enum ClipOf<'a> {
    Mime(&'a str),
    Paste(u32),
}

/// A clipboard chunk sent from data the caller keeps: on the wire the same as
/// [`ToApp::ClipData`] or [`ToSession::ClipData`], without copying the data into one
/// first. Made by [`ToApp::clip_chunk`] or [`ToSession::clip_chunk`].
#[derive(Debug, Clone, Copy)]
pub struct ClipChunk<'a> {
    tag: u8,
    of: ClipOf<'a>,
    data: &'a [u8],
    more: bool,
}

impl Encode for ClipChunk<'_> {
    fn encode_to(&self, out: &mut Vec<u8>) -> (u8, Vec<RawFd>) {
        let mut w = Writer { buf: std::mem::take(out) };
        w.clip_data(self.of, self.data, self.more);
        *out = w.buf;
        (self.tag, Vec::new())
    }
}

impl ToApp {
    /// [`ToApp::ClipData`] of `data`, borrowed.
    pub fn clip_chunk(paste: u32, data: &[u8], more: bool) -> ClipChunk<'_> {
        ClipChunk { tag: APP_CLIP_DATA, of: ClipOf::Paste(paste), data, more }
    }
}

impl ToSession {
    /// [`ToSession::ClipData`] of `data`, borrowed.
    pub fn clip_chunk<'a>(mime: &'a str, data: &'a [u8], more: bool) -> ClipChunk<'a> {
        ClipChunk { tag: SESSION_CLIP_DATA, of: ClipOf::Mime(mime), data, more }
    }
}

fn no_fds(fds: &[OwnedFd]) -> Result<(), Error> {
    if fds.is_empty() {
        Ok(())
    } else {
        bad("unexpected descriptors")
    }
}

/// Room in a message with an image for all but its pixels.
const IMAGE_REST: usize = 64;

/// The most an image may be a side.
const IMAGE_SIDE: u32 = 4096;

/// How small and how large a cursor's pixels may be shown ([`ToApp::Cursor`]).
pub const CURSOR_SCALE_MIN: f64 = 0.05;
pub const CURSOR_SCALE_MAX: f64 = 16.0;

/// Whether an image of this size goes in one message: a larger one can't be sent.
pub fn image_fits(width: u32, height: u32) -> bool {
    width <= IMAGE_SIDE && height <= IMAGE_SIDE && width as usize * height as usize * 4 <= MAX_MESSAGE - IMAGE_REST
}

/// Image pixels: exactly `width * height * 4` bytes, within the limits.
fn check_image(width: u32, height: u32, pixels: &[u8]) -> Result<(), Error> {
    if !image_fits(width, height) || pixels.len() != width as usize * height as usize * 4 {
        return bad("image size doesn't match its pixels");
    }
    Ok(())
}

impl Encode for ToApp {
    fn encode_to(&self, out: &mut Vec<u8>) -> (u8, Vec<RawFd>) {
        let mut w = Writer { buf: std::mem::take(out) };
        let mut fds = Vec::new();
        let tag = match self {
            ToApp::Hello { version, dmabuf, own_window, fullscreen } => {
                w.u16(*version);
                w.bool(*dmabuf);
                w.bool(*own_window);
                w.bool(*fullscreen);
                1
            }
            ToApp::Buffers { serial, kind, buffers, fds: f } => {
                w.u32(*serial);
                w.u8(match kind {
                    BufferKind::Shm => 0,
                    BufferKind::Dmabuf => 1,
                });
                w.u32(buffers.len() as u32);
                for b in buffers {
                    for v in [b.width, b.height, b.stride, b.format, b.offset] {
                        w.u32(v);
                    }
                    w.u64(b.modifier);
                }
                fds = f.iter().map(|f| f.as_raw_fd()).collect();
                2
            }
            ToApp::Frame { pool, buffer, damage } => {
                w.u32(*pool);
                w.u8(*buffer);
                w.u32(damage.len() as u32);
                for r in damage {
                    w.rect(r);
                }
                3
            }
            ToApp::Cursor { width, height, hot_x, hot_y, scale, pixels } => {
                for v in [*width, *height, *hot_x, *hot_y] {
                    w.u32(v);
                }
                w.f64(*scale);
                w.bytes(pixels);
                4
            }
            ToApp::CursorNamed(name) => {
                w.str(name);
                5
            }
            ToApp::CursorHidden => 6,
            ToApp::Overlay { x, y, width, height, pixels } => {
                for v in [*x, *y, *width, *height] {
                    w.u32(v);
                }
                w.bytes(pixels);
                7
            }
            ToApp::TestPanel { x, y, width, height, pixels } => {
                for v in [*x, *y, *width, *height] {
                    w.u32(v);
                }
                w.bytes(pixels);
                19
            }
            ToApp::ClipOffer { mimes } => {
                w.strs(mimes);
                8
            }
            ToApp::ClipData { paste, data, more } => {
                w.clip_data(ClipOf::Paste(*paste), data, *more);
                APP_CLIP_DATA
            }
            ToApp::ClipFailed { paste } => {
                w.u32(*paste);
                10
            }
            ToApp::Title(t) => {
                w.str(t);
                11
            }
            ToApp::HoldPointer(hold) => {
                w.u8(hold.byte());
                12
            }
            ToApp::Detached => 13,
            ToApp::Attached => 14,
            ToApp::WantAttach => 15,
            ToApp::Monitor { index, count, width, height } => {
                for v in [*index, *count, *width, *height] {
                    w.u32(v);
                }
                16
            }
            ToApp::Scaling(s) => {
                w.u8(s.code());
                17
            }
            ToApp::ClipRequest { mime } => {
                w.str(mime);
                18
            }
            ToApp::Shortcuts(on) => {
                w.bool(*on);
                20
            }
            ToApp::Capabilities(c) => {
                w.u32(c.bits());
                21
            }
            ToApp::Marks(m) => {
                w.bool(m.view_only);
                w.bool(m.unencrypted);
                22
            }
            ToApp::Reconnecting { attempt, max } => {
                w.u32(*attempt);
                w.u32(*max);
                23
            }
            ToApp::ProgramStarted { id, error } => {
                w.u32(*id);
                w.bool(error.is_none());
                w.str(error.as_deref().unwrap_or_default());
                24
            }
            ToApp::ProgramEnded { id } => {
                w.u32(*id);
                25
            }
            ToApp::Unused(on) => {
                w.bool(*on);
                26
            }
        };
        *out = w.buf;
        (tag, fds)
    }
}

impl Message for ToApp {
    fn decode(tag: u8, payload: &[u8], fds: Vec<OwnedFd>) -> Result<Self, Error> {
        let mut r = Reader { buf: payload };
        if tag != 2 {
            no_fds(&fds)?;
        }
        let m = match tag {
            1 => {
                let version = r.u16()?;
                if version != VERSION {
                    // The rest may have another shape: only the version, for the app to
                    // refuse by name rather than as a malformed message.
                    return Ok(ToApp::Hello { version, dmabuf: false, own_window: false, fullscreen: false });
                }
                ToApp::Hello { version, dmabuf: r.bool()?, own_window: r.bool()?, fullscreen: r.bool()? }
            }
            2 => {
                let serial = r.u32()?;
                let kind = match r.u8()? {
                    0 => BufferKind::Shm,
                    1 => BufferKind::Dmabuf,
                    _ => return bad("unknown buffer kind"),
                };
                let n = r.count(28)?;
                if n == 0 || n > MAX_FDS || n != fds.len() {
                    return bad("a pool needs 1 to 4 buffers, each with its descriptor");
                }
                let mut buffers = Vec::with_capacity(n);
                for _ in 0..n {
                    let b = BufferInfo { width: r.u32()?, height: r.u32()?, stride: r.u32()?, format: r.u32()?, offset: r.u32()?, modifier: r.u64()? };
                    if b.width == 0 || b.height == 0 || b.width > 16384 || b.height > 16384 || (b.stride as u64) < b.width as u64 * 4 {
                        return bad("buffer size out of range");
                    }
                    buffers.push(b);
                }
                ToApp::Buffers { serial, kind, buffers, fds }
            }
            3 => {
                let pool = r.u32()?;
                let buffer = r.u8()?;
                let n = r.count(16)?;
                if n > MAX_DAMAGE {
                    return bad("too many damaged rectangles");
                }
                let damage = (0..n).map(|_| r.rect()).collect::<Result<_, _>>()?;
                ToApp::Frame { pool, buffer, damage }
            }
            4 => {
                let (width, height, hot_x, hot_y, scale) = (r.u32()?, r.u32()?, r.u32()?, r.u32()?, r.f64()?);
                let pixels = r.bytes()?;
                check_image(width, height, &pixels)?;
                // An empty image is no cursor (GTK makes no texture of it): the session
                // sends CursorHidden for that.
                if width == 0 || height == 0 {
                    return bad("an empty cursor image");
                }
                if hot_x >= width || hot_y >= height {
                    return bad("cursor hotspot outside the image");
                }
                if !(CURSOR_SCALE_MIN..=CURSOR_SCALE_MAX).contains(&scale) {
                    return bad("cursor scale out of range");
                }
                ToApp::Cursor { width, height, hot_x, hot_y, scale, pixels }
            }
            5 => ToApp::CursorNamed(r.str()?),
            6 => ToApp::CursorHidden,
            7 => {
                let (x, y, width, height) = (r.u32()?, r.u32()?, r.u32()?, r.u32()?);
                let pixels = r.bytes()?;
                check_image(width, height, &pixels)?;
                ToApp::Overlay { x, y, width, height, pixels }
            }
            8 => {
                let mimes = r.strs()?;
                if mimes.len() > MAX_MIMES || mimes.iter().any(String::is_empty) {
                    return bad("too many clipboard types, or an empty one");
                }
                ToApp::ClipOffer { mimes }
            }
            APP_CLIP_DATA => {
                let (paste, data, more) = (r.u32()?, r.bytes()?, r.bool()?);
                if data.len() > CLIP_CHUNK {
                    return bad("clipboard chunk too large");
                }
                ToApp::ClipData { paste, data, more }
            }
            10 => ToApp::ClipFailed { paste: r.u32()? },
            11 => ToApp::Title(r.str()?),
            12 => ToApp::HoldPointer(Hold::from_byte(r.u8()?)?),
            13 => ToApp::Detached,
            14 => ToApp::Attached,
            15 => ToApp::WantAttach,
            16 => {
                let (index, count, width, height) = (r.u32()?, r.u32()?, r.u32()?, r.u32()?);
                if count > 64 || (count > 0 && index >= count) {
                    return bad("monitor index outside the count");
                }
                ToApp::Monitor { index, count, width, height }
            }
            17 => ToApp::Scaling(Scaling::from_code(r.u8()?)?),
            18 => ToApp::ClipRequest { mime: r.str()? },
            19 => {
                let (x, y, width, height) = (r.u32()?, r.u32()?, r.u32()?, r.u32()?);
                let pixels = r.bytes()?;
                check_image(width, height, &pixels)?;
                ToApp::TestPanel { x, y, width, height, pixels }
            }
            20 => ToApp::Shortcuts(r.bool()?),
            21 => ToApp::Capabilities(Capabilities::from_bits(r.u32()?)),
            22 => ToApp::Marks(Marks { view_only: r.bool()?, unencrypted: r.bool()? }),
            23 => ToApp::Reconnecting { attempt: r.u32()?, max: r.u32()? },
            24 => {
                let (id, started, why) = (r.u32()?, r.bool()?, r.str()?);
                ToApp::ProgramStarted { id, error: (!started).then_some(why) }
            }
            25 => ToApp::ProgramEnded { id: r.u32()? },
            26 => ToApp::Unused(r.bool()?),
            _ => return bad(format!("unknown message {tag}")),
        };
        r.end()?;
        Ok(m)
    }
}

impl Encode for ToSession {
    fn encode_to(&self, out: &mut Vec<u8>) -> (u8, Vec<RawFd>) {
        let mut w = Writer { buf: std::mem::take(out) };
        let tag = match self {
            ToSession::Size { width, height, scale } => {
                w.u32(*width);
                w.u32(*height);
                w.f64(*scale);
                1
            }
            ToSession::Focus { focused, keys, locks } => {
                w.bool(*focused);
                w.u32(keys.len() as u32);
                for k in keys {
                    w.u32(*k);
                }
                w.u8(locks.toggle_flags());
                2
            }
            ToSession::Key { code, pressed, keysym } => {
                w.u32(*code);
                w.bool(*pressed);
                w.u32(*keysym);
                3
            }
            ToSession::Pointer { x, y } => {
                w.f64(*x);
                w.f64(*y);
                4
            }
            ToSession::Button { button, pressed } => {
                w.u32(*button);
                w.bool(*pressed);
                5
            }
            ToSession::Axis { horizontal, value120 } => {
                w.bool(*horizontal);
                w.i32(*value120);
                6
            }
            ToSession::Relative { dx, dy } => {
                w.f64(*dx);
                w.f64(*dy);
                7
            }
            ToSession::Touch { id, kind, x, y } => {
                w.i32(*id);
                w.u8(match kind {
                    TouchKind::Down => 0,
                    TouchKind::Motion => 1,
                    TouchKind::Up => 2,
                    TouchKind::Cancel => 3,
                });
                w.f64(*x);
                w.f64(*y);
                8
            }
            ToSession::Tablet { x, y, pressure, tilt_x, tilt_y, down } => {
                for v in [*x, *y, *pressure, *tilt_x, *tilt_y] {
                    w.f64(v);
                }
                w.bool(*down);
                9
            }
            ToSession::Release { pool, buffer } => {
                w.u32(*pool);
                w.u8(*buffer);
                10
            }
            ToSession::ClipOffer { mimes } => {
                w.strs(mimes);
                11
            }
            ToSession::ClipRequest { paste, mime } => {
                w.u32(*paste);
                w.str(mime);
                12
            }
            ToSession::ClipData { mime, data, more } => {
                w.clip_data(ClipOf::Mime(mime), data, *more);
                SESSION_CLIP_DATA
            }
            ToSession::Detach(d) => {
                match d {
                    Detach::Window => w.u8(0),
                    Detach::Fullscreen { monitors } => {
                        w.u8(1);
                        w.u32(monitors.len() as u32);
                        for m in monitors {
                            w.u32(*m);
                        }
                    }
                }
                14
            }
            ToSession::Attach => 15,
            ToSession::Scaling(s) => {
                w.u8(s.code());
                16
            }
            ToSession::Stats(on) => {
                w.bool(*on);
                17
            }
            ToSession::SendKeys(k) => {
                w.u8(match k {
                    Keys::CtrlAltDel => 0,
                    Keys::AltTab => 1,
                    Keys::Win => 2,
                    Keys::PrintScreen => 3,
                });
                18
            }
            ToSession::Disconnect => 19,
            ToSession::Monitor { next } => {
                w.bool(*next);
                20
            }
            ToSession::ClipFailed { mime } => {
                w.str(mime);
                21
            }
            ToSession::Drawn { pool, buffer } => {
                w.u32(*pool);
                w.u8(*buffer);
                22
            }
            ToSession::Locks(l) => {
                w.u8(l.toggle_flags());
                23
            }
            ToSession::Dmabuf(on) => {
                w.bool(*on);
                24
            }
            ToSession::PointerHeld(hold) => {
                w.u8(hold.byte());
                25
            }
            ToSession::StartProgram { id, program, arguments } => {
                w.u32(*id);
                w.str(program);
                w.str(arguments);
                26
            }
            ToSession::MakeWay => 27,
        };
        *out = w.buf;
        (tag, Vec::new())
    }
}

impl Message for ToSession {
    fn decode(tag: u8, payload: &[u8], fds: Vec<OwnedFd>) -> Result<Self, Error> {
        no_fds(&fds)?;
        let mut r = Reader { buf: payload };
        let m = match tag {
            1 => {
                let (width, height, scale) = (r.u32()?, r.u32()?, r.f64()?);
                if width == 0 || height == 0 || width > 16384 || height > 16384 || !(0.25..=8.0).contains(&scale) {
                    return bad("size out of range");
                }
                ToSession::Size { width, height, scale }
            }
            2 => {
                let focused = r.bool()?;
                let n = r.count(4)?;
                if n > 256 {
                    return bad("too many keys held");
                }
                let keys = (0..n).map(|_| r.u32()).collect::<Result<_, _>>()?;
                ToSession::Focus { focused, keys, locks: Locks::from_flags(r.u8()?)? }
            }
            3 => ToSession::Key { code: r.u32()?, pressed: r.bool()?, keysym: r.u32()? },
            4 => ToSession::Pointer { x: r.f64()?, y: r.f64()? },
            5 => ToSession::Button { button: r.u32()?, pressed: r.bool()? },
            6 => ToSession::Axis { horizontal: r.bool()?, value120: r.i32()? },
            7 => ToSession::Relative { dx: r.f64()?, dy: r.f64()? },
            8 => {
                let id = r.i32()?;
                let kind = match r.u8()? {
                    0 => TouchKind::Down,
                    1 => TouchKind::Motion,
                    2 => TouchKind::Up,
                    3 => TouchKind::Cancel,
                    _ => return bad("unknown touch kind"),
                };
                ToSession::Touch { id, kind, x: r.f64()?, y: r.f64()? }
            }
            9 => ToSession::Tablet { x: r.f64()?, y: r.f64()?, pressure: r.f64()?.clamp(0.0, 1.0), tilt_x: r.f64()?, tilt_y: r.f64()?, down: r.bool()? },
            10 => ToSession::Release { pool: r.u32()?, buffer: r.u8()? },
            11 => ToSession::ClipOffer { mimes: r.strs()? },
            12 => ToSession::ClipRequest { paste: r.u32()?, mime: r.str()? },
            SESSION_CLIP_DATA => {
                let (mime, data, more) = (r.str()?, r.bytes()?, r.bool()?);
                if data.len() > CLIP_CHUNK {
                    return bad("clipboard chunk too large");
                }
                ToSession::ClipData { mime, data, more }
            }
            14 => ToSession::Detach(match r.u8()? {
                0 => Detach::Window,
                1 => {
                    let n = r.count(4)?;
                    if n > 64 {
                        return bad("full screen on more than 64 monitors");
                    }
                    Detach::Fullscreen { monitors: (0..n).map(|_| r.u32()).collect::<Result<_, _>>()? }
                }
                _ => return bad("unknown detach target"),
            }),
            15 => ToSession::Attach,
            16 => ToSession::Scaling(Scaling::from_code(r.u8()?)?),
            17 => ToSession::Stats(r.bool()?),
            18 => ToSession::SendKeys(match r.u8()? {
                0 => Keys::CtrlAltDel,
                1 => Keys::AltTab,
                2 => Keys::Win,
                3 => Keys::PrintScreen,
                _ => return bad("unknown keys"),
            }),
            19 => ToSession::Disconnect,
            20 => ToSession::Monitor { next: r.bool()? },
            21 => ToSession::ClipFailed { mime: r.str()? },
            22 => ToSession::Drawn { pool: r.u32()?, buffer: r.u8()? },
            23 => ToSession::Locks(Locks::from_flags(r.u8()?)?),
            24 => ToSession::Dmabuf(r.bool()?),
            25 => ToSession::PointerHeld(Hold::from_byte(r.u8()?)?),
            26 => {
                let (id, program, arguments) = (r.u32()?, r.str_of(MAX_PROGRAM)?, r.str_of(MAX_ARGUMENTS)?);
                if id == 0 || program.is_empty() {
                    return bad("no program to start");
                }
                ToSession::StartProgram { id, program, arguments }
            }
            27 => ToSession::MakeWay,
            _ => return bad(format!("unknown message {tag}")),
        };
        r.end()?;
        Ok(m)
    }
}

/// A message as it goes on the wire: header and payload, with its descriptors.
pub fn frame<M: Encode + ?Sized>(m: &M) -> Result<(Vec<u8>, Vec<RawFd>), Error> {
    // The payload is written after room for the header, which is filled in once its
    // length is known: the payload is copied once, not again behind a header.
    let mut out = vec![0; HEADER];
    let (tag, fds) = m.encode_to(&mut out);
    let payload = out.len() - HEADER;
    if payload + 2 > MAX_MESSAGE {
        return bad("message too large");
    }
    if fds.len() > MAX_FDS {
        return bad("too many descriptors");
    }
    out[..4].copy_from_slice(&((payload + 2) as u32).to_le_bytes());
    out[4] = tag;
    out[5] = fds.len() as u8;
    Ok((out, fds))
}

/// The most [`Channel::queue`] holds for a peer that doesn't read: past this, it has
/// stopped (the largest message the app queues is a clipboard's, at most 64 MiB).
pub const MAX_QUEUED: usize = 256 << 20;

/// One end of the host socket: sends messages of one direction, reads the other's.
pub struct Channel {
    sock: UnixStream,
    /// Bytes read; the first `at` of them are messages [`Channel::try_next`] took.
    buf: Vec<u8>,
    at: usize,
    fds: VecDeque<OwnedFd>,
    eof: bool,
    /// Messages [`Channel::queue`] framed and the socket hasn't taken yet, whole; the
    /// first `out_at` bytes of the front one are gone.
    out: RefCell<VecDeque<Vec<u8>>>,
    out_at: Cell<usize>,
}

impl Channel {
    pub fn new(sock: UnixStream) -> Channel {
        Channel { sock, buf: Vec::new(), at: 0, fds: VecDeque::new(), eof: false, out: RefCell::default(), out_at: Cell::new(0) }
    }

    /// A connected pair: (the app's end, the session's end).
    pub fn pair() -> io::Result<(Channel, UnixStream)> {
        let (a, b) = UnixStream::pair()?;
        Ok((Channel::new(a), b))
    }

    /// The socket, to watch it in a main loop or set it non-blocking.
    pub fn socket(&self) -> &UnixStream {
        &self.sock
    }

    /// Send `m`: its descriptors go with its first bytes. Blocks until it is all written
    /// (after anything [`Channel::queue`] left).
    pub fn send<M: Encode + ?Sized>(&self, m: &M) -> Result<(), Error> {
        while !self.flush()? {
            wait_writable(self.sock.as_raw_fd())?;
        }
        let (bytes, fds) = frame(m)?;
        let mut sent = send_with_fds(self.sock.as_fd().as_raw_fd(), &bytes, &fds)?;
        while sent < bytes.len() {
            match (&self.sock).write(&bytes[sent..]) {
                Ok(0) => return Err(Error::Closed),
                Ok(n) => sent += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => wait_writable(self.sock.as_raw_fd())?,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    /// Queue `m` and write what the socket takes now, never blocking: for an end whose
    /// loop mustn't wait for a peer that stops reading (the app's main thread). True if
    /// nothing is left; else [`Channel::flush`] goes on once the socket is writable.
    /// Messages with descriptors can't be queued; past [`MAX_QUEUED`] the peer has
    /// stopped ([`Error::Stalled`]).
    pub fn queue<M: Encode + ?Sized>(&self, m: &M) -> Result<bool, Error> {
        let (bytes, fds) = frame(m)?;
        if !fds.is_empty() {
            return bad("descriptors can't be queued");
        }
        let waiting = self.queued();
        if waiting + bytes.len() > MAX_QUEUED {
            return Err(Error::Stalled(waiting));
        }
        self.out.borrow_mut().push_back(bytes);
        self.flush()
    }

    /// Write what the socket takes of the queue now, never blocking. True if nothing is
    /// left.
    pub fn flush(&self) -> Result<bool, Error> {
        let mut out = self.out.borrow_mut();
        while let Some(front) = out.front() {
            let at = self.out_at.get();
            let rest = &front[at..];
            // SAFETY: a live buffer for the call; MSG_DONTWAIT never blocks, MSG_NOSIGNAL
            // turns a closed peer into EPIPE.
            let n = unsafe { libc::send(self.sock.as_raw_fd(), rest.as_ptr().cast(), rest.len(), libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL) };
            if n < 0 {
                let e = io::Error::last_os_error();
                match e.kind() {
                    io::ErrorKind::Interrupted => continue,
                    io::ErrorKind::WouldBlock => return Ok(false),
                    _ => return Err(e.into()),
                }
            }
            if at + n as usize == front.len() {
                out.pop_front();
                self.out_at.set(0);
            } else {
                self.out_at.set(at + n as usize);
            }
        }
        Ok(true)
    }

    /// Bytes queued and not written yet.
    pub fn queued(&self) -> usize {
        self.out.borrow().iter().map(Vec::len).sum::<usize>() - self.out_at.get()
    }

    /// How much of what was written the other end has yet to read: nothing (0), or a
    /// measure of it that only grows with a write and shrinks with a read (the kernel's
    /// memory for it, not its bytes). 0 too where the kernel doesn't say.
    pub fn unread(&self) -> usize {
        let mut left: libc::c_int = 0;
        // SAFETY: SIOCOUTQ (unix(7)'s, under its terminal name) writes one int.
        let r = unsafe { libc::ioctl(self.sock.as_raw_fd(), libc::TIOCOUTQ, &mut left) };
        if r < 0 { 0 } else { left.max(0) as usize }
    }

    /// Read what has arrived (blocking if the socket blocks): bytes and descriptors.
    /// `Ok(false)` once the other end has closed.
    pub fn fill(&mut self) -> Result<bool, Error> {
        if self.eof {
            return Ok(false);
        }
        // What try_next took goes once a read, not once a message: only the part of a
        // message not read whole yet moves to the front.
        if self.at > 0 {
            self.buf.drain(..self.at);
            self.at = 0;
        }
        // Read straight into the buffer's spare room: at least READ bytes, or all that
        // is missing of a message whose header has come.
        let missing = match self.buf.get(..4) {
            Some(len) => {
                let len = u32::from_le_bytes(len.try_into().expect("4 bytes")) as usize;
                if len <= MAX_MESSAGE { (4 + len).saturating_sub(self.buf.len()) } else { 0 }
            }
            None => 0,
        };
        self.buf.reserve(missing.max(READ));
        let (n, fds) = recv_with_fds(self.sock.as_raw_fd(), self.buf.spare_capacity_mut())?;
        self.fds.extend(fds);
        if n == 0 {
            self.eof = true;
            return Ok(false);
        }
        // SAFETY: recvmsg wrote the first `n` bytes of the spare room.
        unsafe { self.buf.set_len(self.buf.len() + n) };
        Ok(true)
    }

    /// The next whole message already read, if any.
    pub fn try_next<M: Message>(&mut self) -> Result<Option<M>, Error> {
        let rest = &self.buf[self.at..];
        if rest.len() < HEADER {
            self.check_spare_fds()?;
            return Ok(None);
        }
        let len = u32::from_le_bytes(rest[..4].try_into().expect("4 bytes")) as usize;
        if !(2..=MAX_MESSAGE).contains(&len) {
            return bad("message length out of range");
        }
        if rest.len() < 4 + len {
            self.check_spare_fds()?;
            return Ok(None);
        }
        let (tag, nfds) = (rest[4], rest[5] as usize);
        if nfds > MAX_FDS {
            return bad("too many descriptors");
        }
        if self.fds.len() < nfds {
            return bad("descriptors missing");
        }
        let fds: Vec<OwnedFd> = self.fds.drain(..nfds).collect();
        let m = M::decode(tag, &rest[HEADER..4 + len], fds);
        self.at += 4 + len;
        if self.at == self.buf.len() {
            self.buf.clear();
            self.at = 0;
        }
        m.map(Some)
    }

    /// With no whole message left: refuse descriptors no message can take. A message's
    /// descriptors arrive with its first bytes (Linux's stream recvmsg stops after the
    /// piece that carries them, and a pool goes in one sendmsg), so only the message not
    /// read whole yet may own pending ones, at most [`MAX_FDS`]; with nothing unread,
    /// none. Without this, descriptors sent beside messages that claim none would pile
    /// up for the channel's life, until the process runs out.
    fn check_spare_fds(&self) -> Result<(), Error> {
        if self.fds.len() > MAX_FDS || (self.at == self.buf.len() && !self.fds.is_empty()) {
            return bad("descriptors no message carries");
        }
        Ok(())
    }

    /// The next message, reading as needed (blocking).
    pub fn recv<M: Message>(&mut self) -> Result<M, Error> {
        loop {
            if let Some(m) = self.try_next()? {
                return Ok(m);
            }
            if !self.fill()? {
                return Err(Error::Closed);
            }
        }
    }
}

fn wait_writable(fd: RawFd) -> io::Result<()> {
    let mut p = libc::pollfd { fd, events: libc::POLLOUT, revents: 0 };
    // SAFETY: one valid pollfd.
    if unsafe { libc::poll(&mut p, 1, -1) } < 0 {
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
    Ok(())
}

/// `sendmsg` with the descriptors as SCM_RIGHTS: how many bytes went.
fn send_with_fds(sock: RawFd, bytes: &[u8], fds: &[RawFd]) -> io::Result<usize> {
    let mut iov = libc::iovec { iov_base: bytes.as_ptr() as *mut _, iov_len: bytes.len() };
    // SAFETY: CMSG_SPACE is a size computation.
    let space = unsafe { libc::CMSG_SPACE(std::mem::size_of_val(fds) as u32) } as usize;
    let mut control = vec![0u8; if fds.is_empty() { 0 } else { space }];
    // SAFETY: msghdr is plain data; zeroed is a valid empty one.
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    if !fds.is_empty() {
        msg.msg_control = control.as_mut_ptr() as *mut _;
        msg.msg_controllen = control.len() as _;
        // SAFETY: the control buffer has room for one header and the descriptors.
        unsafe {
            let c = libc::CMSG_FIRSTHDR(&msg);
            (*c).cmsg_level = libc::SOL_SOCKET;
            (*c).cmsg_type = libc::SCM_RIGHTS;
            (*c).cmsg_len = libc::CMSG_LEN(std::mem::size_of_val(fds) as u32) as _;
            std::ptr::copy_nonoverlapping(fds.as_ptr(), libc::CMSG_DATA(c) as *mut RawFd, fds.len());
        }
    }
    loop {
        // SAFETY: msg points at live buffers for the call.
        let n = unsafe { libc::sendmsg(sock, &msg, libc::MSG_NOSIGNAL) };
        if n >= 0 {
            return Ok(n as usize);
        }
        let e = io::Error::last_os_error();
        match e.kind() {
            io::ErrorKind::Interrupted => {}
            io::ErrorKind::WouldBlock => wait_writable(sock)?,
            _ => return Err(e),
        }
    }
}

/// `recvmsg` into `buf`: the bytes read (the first ones of `buf`, now written) and any
/// descriptors (close-on-exec).
fn recv_with_fds(sock: RawFd, buf: &mut [MaybeUninit<u8>]) -> io::Result<(usize, Vec<OwnedFd>)> {
    let mut iov = libc::iovec { iov_base: buf.as_mut_ptr() as *mut _, iov_len: buf.len() };
    // Room for a few messages' worth of descriptors in one read, on the stack (u64s, for
    // the alignment a cmsghdr needs).
    // SAFETY: CMSG_SPACE is a size computation.
    let space = unsafe { libc::CMSG_SPACE((4 * MAX_FDS * std::mem::size_of::<RawFd>()) as u32) } as usize;
    let mut control = [0u64; 16];
    assert!(space <= std::mem::size_of_val(&control), "control buffer");
    // SAFETY: as above.
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control.as_mut_ptr() as *mut _;
    msg.msg_controllen = space as _;
    let n = loop {
        // SAFETY: msg points at live buffers for the call.
        let n = unsafe { libc::recvmsg(sock, &mut msg, libc::MSG_CMSG_CLOEXEC) };
        if n >= 0 {
            break n as usize;
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    };
    let mut fds = Vec::new();
    // SAFETY: walking the control messages the kernel filled in.
    unsafe {
        let mut c = libc::CMSG_FIRSTHDR(&msg);
        while !c.is_null() {
            if (*c).cmsg_level == libc::SOL_SOCKET && (*c).cmsg_type == libc::SCM_RIGHTS {
                let data = libc::CMSG_DATA(c) as *const RawFd;
                let count = ((*c).cmsg_len as usize - libc::CMSG_LEN(0) as usize) / std::mem::size_of::<RawFd>();
                for i in 0..count {
                    fds.push(OwnedFd::from_raw_fd(std::ptr::read_unaligned(data.add(i))));
                }
            }
            c = libc::CMSG_NXTHDR(&msg, c);
        }
    }
    if msg.msg_flags & libc::MSG_CTRUNC != 0 {
        return Err(io::Error::other("descriptors cut short (too many in one read)"));
    }
    Ok((n, fds))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An image said to fit goes in a message and is taken at the other end; one that
    /// doesn't fit is neither sent nor taken.
    #[test]
    fn images_that_fit_can_be_sent() {
        let cursor = |width: u32, height: u32| ToApp::Cursor { width, height, hot_x: 0, hot_y: 0, scale: 1.0, pixels: vec![0; (width * height * 4) as usize] };
        assert!(image_fits(1024, 1023) && !image_fits(1024, 1024) && !image_fits(u32::MAX, u32::MAX));
        assert!(matches!(round_app(cursor(1024, 1023)), ToApp::Cursor { height: 1023, .. }));
        assert!(frame(&cursor(1024, 1024)).is_err());
        // The largest there can be, in the messages with an image.
        let (width, height) = (4080, 257);
        assert!(image_fits(width, height) && width as usize * height as usize * 4 == MAX_MESSAGE - IMAGE_REST);
        let pixels = vec![0; (width * height * 4) as usize];
        assert!(frame(&ToApp::Overlay { x: 0, y: 0, width, height, pixels: pixels.clone() }).is_ok());
        assert!(frame(&ToApp::TestPanel { x: 0, y: 0, width, height, pixels }).is_ok());
    }

    /// A peer that doesn't read: queuing never blocks, the rest goes once it reads, in
    /// order, and a blocking send waits for the queue first (issue #13).
    #[test]
    fn queued_messages_wait_for_a_peer_that_reads() {
        let (app, sock) = Channel::pair().unwrap();
        let mut session = Channel::new(sock);
        let big = ToSession::ClipData { mime: "text/plain".into(), data: vec![7; 512 * 1024], more: true };
        let mut all_sent = true;
        let mut queued = 0;
        while all_sent {
            all_sent = app.queue(&big).unwrap();
            queued += 1;
        }
        assert!(app.queued() > 0 && queued < 16, "the socket filled ({queued} queued, {} waiting)", app.queued());
        app.queue(&ToSession::Stats(true)).unwrap();
        let writer = std::thread::spawn(move || {
            app.send(&ToSession::Attach).unwrap();
            assert_eq!(app.queued(), 0);
        });
        for _ in 0..queued {
            assert!(matches!(session.recv::<ToSession>().unwrap(), ToSession::ClipData { data, .. } if data.len() == 512 * 1024));
        }
        assert!(matches!(session.recv::<ToSession>().unwrap(), ToSession::Stats(true)));
        assert!(matches!(session.recv::<ToSession>().unwrap(), ToSession::Attach));
        writer.join().unwrap();
    }

    /// Whether the peer reads can be seen: a session tells so an app that gave up on it
    /// from one that has nothing to say (review 2026-12-26 #2).
    #[test]
    fn a_peer_that_reads_is_told_from_one_that_doesnt() {
        let (app, sock) = Channel::pair().unwrap();
        let mut session = Channel::new(sock);
        assert_eq!(app.unread(), 0);
        app.send(&ToSession::Attach).unwrap();
        assert!(app.unread() > 0);
        assert!(matches!(session.recv::<ToSession>().unwrap(), ToSession::Attach));
        assert_eq!(app.unread(), 0);
    }

    fn round_app(m: ToApp) -> ToApp {
        let (bytes, fds) = frame(&m).unwrap();
        assert!(fds.is_empty());
        let len = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        assert_eq!(len + 4, bytes.len());
        ToApp::decode(bytes[4], &bytes[HEADER..], Vec::new()).unwrap()
    }

    fn round_session(m: ToSession) {
        let (bytes, _) = frame(&m).unwrap();
        assert_eq!(ToSession::decode(bytes[4], &bytes[HEADER..], Vec::new()).unwrap(), m);
    }

    #[test]
    fn every_message_to_the_session_round_trips() {
        for m in [
            ToSession::Size { width: 1920, height: 1080, scale: 1.25 },
            ToSession::Focus { focused: true, keys: vec![29, 56], locks: Locks { caps: false, num: true, scroll: false } },
            ToSession::Focus { focused: false, keys: vec![], locks: Locks::default() },
            ToSession::Locks(Locks { caps: true, num: true, scroll: true }),
            ToSession::Key { code: 30, pressed: true, keysym: 0x61 },
            ToSession::Key { code: 30, pressed: false, keysym: 0 },
            ToSession::Pointer { x: 10.5, y: 20.25 },
            ToSession::Button { button: 0x110, pressed: false },
            ToSession::Axis { horizontal: true, value120: -120 },
            ToSession::Relative { dx: -1.5, dy: 2.0 },
            ToSession::Touch { id: 3, kind: TouchKind::Motion, x: 1.0, y: 2.0 },
            ToSession::Tablet { x: 1.0, y: 2.0, pressure: 0.5, tilt_x: -10.0, tilt_y: 5.0, down: true },
            ToSession::Release { pool: 7, buffer: 2 },
            ToSession::ClipOffer { mimes: vec!["text/plain;charset=utf-8".into(), "image/png".into()] },
            ToSession::ClipRequest { paste: 5, mime: "text/html".into() },
            ToSession::ClipData { mime: "text/plain".into(), data: b"hello".to_vec(), more: true },
            ToSession::ClipFailed { mime: "image/png".into() },
            ToSession::Detach(Detach::Window),
            ToSession::Detach(Detach::Fullscreen { monitors: vec![0, 1] }),
            ToSession::Detach(Detach::Fullscreen { monitors: vec![] }),
            ToSession::Attach,
            ToSession::Scaling(Scaling::Fit),
            ToSession::Scaling(Scaling::Resize),
            ToSession::Stats(false),
            ToSession::SendKeys(Keys::CtrlAltDel),
            ToSession::Disconnect,
            ToSession::Monitor { next: true },
            ToSession::Monitor { next: false },
            ToSession::Drawn { pool: 7, buffer: 3 },
            ToSession::Dmabuf(true),
            ToSession::Dmabuf(false),
            ToSession::PointerHeld(Hold::Free),
            ToSession::PointerHeld(Hold::Inside),
            ToSession::PointerHeld(Hold::Locked),
            ToSession::StartProgram { id: 1, program: "||word".into(), arguments: String::new() },
            ToSession::StartProgram { id: 2, program: "p".repeat(MAX_PROGRAM), arguments: "a".repeat(MAX_ARGUMENTS) },
            ToSession::MakeWay,
        ] {
            round_session(m);
        }
    }

    /// Another version's Hello, whatever else it holds, reads as a Hello of that version.
    #[test]
    fn another_versions_hello_still_says_its_version() {
        for rest in [&[][..], &[1][..], &[1, 0, 1, 1, 9, 9][..]] {
            let payload: Vec<u8> = (VERSION + 1).to_le_bytes().iter().chain(rest).copied().collect();
            assert!(matches!(ToApp::decode(1, &payload, Vec::new()), Ok(ToApp::Hello { version, .. }) if version == VERSION + 1), "{rest:?}");
        }
        // This version's is checked as before.
        let payload: Vec<u8> = VERSION.to_le_bytes().iter().chain(&[1, 0]).copied().collect();
        assert!(ToApp::decode(1, &payload, Vec::new()).is_err());
    }

    #[test]
    fn every_message_to_the_app_round_trips() {
        assert!(matches!(
            round_app(ToApp::Hello { version: VERSION, dmabuf: true, own_window: true, fullscreen: false }),
            ToApp::Hello { version: VERSION, dmabuf: true, own_window: true, fullscreen: false }
        ));
        let damage = vec![Rect { x: 1, y: 2, width: 3, height: 4 }];
        assert!(matches!(round_app(ToApp::Frame { pool: 3, buffer: 1, damage: damage.clone() }), ToApp::Frame { pool: 3, buffer: 1, damage: d } if d == damage));
        let px = vec![7u8; 2 * 3 * 4];
        assert!(matches!(round_app(ToApp::Cursor { width: 2, height: 3, hot_x: 1, hot_y: 2, scale: 0.5, pixels: px.clone() }), ToApp::Cursor { width: 2, hot_y: 2, scale: 0.5, pixels, .. } if pixels == px));
        assert!(matches!(round_app(ToApp::CursorNamed("text".into())), ToApp::CursorNamed(n) if n == "text"));
        assert!(matches!(round_app(ToApp::CursorHidden), ToApp::CursorHidden));
        assert!(matches!(round_app(ToApp::ProgramStarted { id: 2, error: None }), ToApp::ProgramStarted { id: 2, error: None }));
        assert!(matches!(round_app(ToApp::ProgramStarted { id: 0, error: Some("no".into()) }), ToApp::ProgramStarted { id: 0, error: Some(e) } if e == "no"));
        assert!(matches!(round_app(ToApp::ProgramEnded { id: 7 }), ToApp::ProgramEnded { id: 7 }));
        assert!(matches!(round_app(ToApp::Unused(true)), ToApp::Unused(true)));
        assert!(matches!(round_app(ToApp::Overlay { x: 5, y: 6, width: 0, height: 0, pixels: Vec::new() }), ToApp::Overlay { x: 5, y: 6, .. }));
        assert!(matches!(round_app(ToApp::ClipOffer { mimes: vec!["a".into()] }), ToApp::ClipOffer { mimes } if mimes == ["a"]));
        assert!(matches!(round_app(ToApp::ClipData { paste: 3, data: vec![1, 2], more: false }), ToApp::ClipData { paste: 3, data, more: false } if data == [1, 2]));
        assert!(matches!(round_app(ToApp::ClipFailed { paste: 4 }), ToApp::ClipFailed { paste: 4 }));
        assert!(matches!(round_app(ToApp::ClipRequest { mime: "c".into() }), ToApp::ClipRequest { mime } if mime == "c"));
        assert!(matches!(round_app(ToApp::Shortcuts(true)), ToApp::Shortcuts(true)));
        let fixed = Capabilities { resize: false, ..Capabilities::ALL };
        assert!(matches!(round_app(ToApp::Capabilities(fixed)), ToApp::Capabilities(c) if c == fixed));
        for (attempt, max) in [(2, 20), (0, 0)] {
            assert!(matches!(round_app(ToApp::Reconnecting { attempt, max }), ToApp::Reconnecting { attempt: a, max: m } if (a, m) == (attempt, max)));
        }
        for marks in [Marks::default(), Marks { view_only: true, unencrypted: false }, Marks { view_only: false, unencrypted: true }] {
            assert!(matches!(round_app(ToApp::Marks(marks)), ToApp::Marks(m) if m == marks));
        }
        assert!(matches!(round_app(ToApp::Title("x".into())), ToApp::Title(t) if t == "x"));
        for h in [Hold::Free, Hold::Inside, Hold::Locked] {
            assert!(matches!(round_app(ToApp::HoldPointer(h)), ToApp::HoldPointer(got) if got == h));
        }
        assert!(Hold::from_byte(3).is_err());
        assert!(matches!(round_app(ToApp::Detached), ToApp::Detached));
        assert!(matches!(round_app(ToApp::Attached), ToApp::Attached));
        assert!(matches!(round_app(ToApp::WantAttach), ToApp::WantAttach));
        assert!(matches!(round_app(ToApp::Scaling(Scaling::Stretch)), ToApp::Scaling(Scaling::Stretch)));
        assert!(matches!(
            round_app(ToApp::Monitor { index: 1, count: 3, width: 1920, height: 1080 }),
            ToApp::Monitor { index: 1, count: 3, width: 1920, height: 1080 }
        ));
        assert!(matches!(round_app(ToApp::Overlay { x: 12, y: 12, width: 0, height: 0, pixels: Vec::new() }), ToApp::Overlay { width: 0, .. }));
        let px = vec![9u8; 2 * 2 * 4];
        assert!(matches!(round_app(ToApp::TestPanel { x: 3, y: 4, width: 2, height: 2, pixels: px.clone() }), ToApp::TestPanel { x: 3, y: 4, width: 2, pixels, .. } if pixels == px));
    }

    #[test]
    fn malformed_messages_are_refused() {
        let decode = |tag, p: &[u8]| ToSession::decode(tag, p, Vec::new());
        assert!(decode(99, &[]).is_err(), "unknown tag");
        assert!(decode(3, &[1, 0, 0]).is_err(), "cut short");
        assert!(decode(3, &[1, 0, 0, 0, 1, 9]).is_err(), "trailing bytes");
        assert!(decode(3, &[1, 0, 0, 0, 2]).is_err(), "a boolean of 2");
        // A list claiming more items than the message holds.
        assert!(decode(11, &u32::MAX.to_le_bytes()).is_err());
        // No program, no number, and a program or arguments no server takes.
        let start = |id, program: usize, arguments: usize| frame(&ToSession::StartProgram { id, program: "p".repeat(program), arguments: "a".repeat(arguments) }).map(|(b, _)| decode(26, &b[HEADER..]));
        assert!(start(1, 1, 0).unwrap().is_ok());
        for (id, program, arguments) in [(0, 1, 0), (1, 0, 0), (1, MAX_PROGRAM + 1, 0), (1, 1, MAX_ARGUMENTS + 1)] {
            assert!(start(id, program, arguments).is_ok_and(|m| m.is_err()), "{id} {program} {arguments}");
        }
        // A size out of range, and a NaN.
        let (b, _) = frame(&ToSession::Size { width: 1, height: 1, scale: 1.0 }).unwrap();
        let mut p = b[HEADER..].to_vec();
        p[8..16].copy_from_slice(&f64::NAN.to_bits().to_le_bytes());
        assert!(decode(1, &p).is_err());
        let mut p = b[HEADER..].to_vec();
        p[..4].copy_from_slice(&0u32.to_le_bytes());
        assert!(decode(1, &p).is_err());
        // A cursor whose pixels don't match its size, or whose hotspot is outside.
        let mut w = Writer::default();
        for v in [2u32, 2, 0, 0] {
            w.u32(v);
        }
        w.bytes(&[0; 15]);
        assert!(ToApp::decode(4, &w.buf, Vec::new()).is_err());
        let mut w = Writer::default();
        for v in [2u32, 2, 2, 0] {
            w.u32(v);
        }
        w.bytes(&[0; 16]);
        assert!(ToApp::decode(4, &w.buf, Vec::new()).is_err());
        let mut w = Writer::default();
        for v in [0u32, 0, 0, 0] {
            w.u32(v);
        }
        w.bytes(&[]);
        assert!(ToApp::decode(4, &w.buf, Vec::new()).is_err(), "an empty cursor");
        // Descriptors where none belong; a pool without them.
        let (a, b) = UnixStream::pair().unwrap();
        assert!(ToSession::decode(19, &[], vec![a.into()]).is_err());
        let info = BufferInfo { width: 4, height: 4, stride: 16, format: fourcc::XRGB8888, offset: 0, modifier: 0 };
        let (bytes, _) = frame(&ToApp::Buffers { serial: 1, kind: BufferKind::Shm, buffers: vec![info], fds: vec![b.into()] }).unwrap();
        assert!(ToApp::decode(2, &bytes[HEADER..], Vec::new()).is_err());
    }

    /// A frame or clipboard offer longer than an honest session sends is refused.
    #[test]
    fn long_lists_to_the_app_are_refused() {
        let rects = |n| ToApp::Frame { pool: 1, buffer: 0, damage: vec![Rect { x: 0, y: 0, width: 1, height: 1 }; n] };
        let decode = |m: &ToApp| {
            let (b, _) = frame(m).unwrap();
            ToApp::decode(b[4], &b[HEADER..], Vec::new())
        };
        assert!(decode(&rects(MAX_DAMAGE)).is_ok());
        assert!(decode(&rects(MAX_DAMAGE + 1)).is_err());
        let mimes = |n: usize| ToApp::ClipOffer { mimes: (0..n).map(|i| format!("type/{i}")).collect() };
        assert!(decode(&mimes(MAX_MIMES)).is_ok());
        assert!(decode(&mimes(0)).is_ok(), "an empty offer lets the clipboard go");
        assert!(decode(&mimes(MAX_MIMES + 1)).is_err());
        assert!(decode(&ToApp::ClipOffer { mimes: vec!["text/plain".into(), String::new()] }).is_err());
    }

    /// Descriptors beside a message that claims none are refused once no message can
    /// take them, and so are more than one message carries.
    #[test]
    fn descriptors_no_message_takes_are_refused() {
        let (mut app, sess) = Channel::pair().unwrap();
        let (bytes, _) = frame(&ToApp::CursorHidden).unwrap();
        let fd = shm::create("test", 64).unwrap();
        assert_eq!(send_with_fds(sess.as_raw_fd(), &bytes, &[fd.as_raw_fd()]).unwrap(), bytes.len());
        assert!(app.fill().unwrap());
        assert!(matches!(app.try_next::<ToApp>(), Ok(Some(ToApp::CursorHidden))));
        assert!(matches!(app.try_next::<ToApp>(), Err(Error::Malformed(_))));

        // Part of a message, with more descriptors than any message carries.
        let (mut app, sess) = Channel::pair().unwrap();
        let fds: Vec<OwnedFd> = (0..=MAX_FDS).map(|_| shm::create("test", 64).unwrap()).collect();
        let raw: Vec<RawFd> = fds.iter().map(|f| f.as_raw_fd()).collect();
        send_with_fds(sess.as_raw_fd(), &bytes[..3], &raw).unwrap();
        assert!(app.fill().unwrap());
        assert!(matches!(app.try_next::<ToApp>(), Err(Error::Malformed(_))));

        // A pool's descriptors with the first bytes of its message: they wait for the rest.
        let (mut app, sess) = Channel::pair().unwrap();
        let info = BufferInfo { width: 4, height: 4, stride: 16, format: fourcc::XRGB8888, offset: 0, modifier: 0 };
        let pool = ToApp::Buffers { serial: 1, kind: BufferKind::Shm, buffers: vec![info], fds: vec![shm::create("test", 64).unwrap()] };
        let (bytes, raw) = frame(&pool).unwrap();
        send_with_fds(sess.as_raw_fd(), &bytes[..3], &raw).unwrap();
        assert!(app.fill().unwrap());
        assert!(matches!(app.try_next::<ToApp>(), Ok(None)));
        (&sess).write_all(&bytes[3..]).unwrap();
        assert!(app.fill().unwrap());
        assert!(matches!(app.try_next::<ToApp>(), Ok(Some(ToApp::Buffers { .. }))));
        assert!(matches!(app.try_next::<ToApp>(), Ok(None)));
    }

    #[test]
    fn oversized_messages_are_refused() {
        assert!(frame(&ToSession::ClipData { mime: "a".into(), data: vec![0; MAX_MESSAGE], more: false }).is_err());
        let (app, sess) = Channel::pair().unwrap();
        let mut sess = Channel::new(sess);
        // A header announcing more than the limit.
        (&app.sock).write_all(&((MAX_MESSAGE + 1) as u32).to_le_bytes()).unwrap();
        (&app.sock).write_all(&[1, 0]).unwrap();
        assert!(matches!(sess.recv::<ToSession>(), Err(Error::Malformed(_))));
    }

    #[test]
    fn messages_and_descriptors_cross_a_real_socket() {
        let (mut app, sess) = Channel::pair().unwrap();
        // The session writes while the app reads: each small message is a kernel buffer
        // of its own, so hundreds unread would fill the socket and block the writer.
        let writer = std::thread::spawn(move || {
            let sess = Channel::new(sess);
            // A pool of two shared-memory buffers, written by the session.
            let mut fds = Vec::new();
            for i in 0..2u8 {
                let fd = shm::create("test", 64).unwrap();
                let mut map = shm::Mapping::new(fd.as_fd(), 64, true).unwrap();
                map.as_mut_slice()[0] = 0xA0 + i;
                fds.push(fd);
            }
            let info = BufferInfo { width: 4, height: 4, stride: 16, format: fourcc::XRGB8888, offset: 0, modifier: 0 };
            sess.send(&ToApp::Hello { version: VERSION, dmabuf: false, own_window: false, fullscreen: true }).unwrap();
            sess.send(&ToApp::Buffers { serial: 9, kind: BufferKind::Shm, buffers: vec![info, info], fds }).unwrap();
            // Many small messages between, so reads split them anywhere.
            for i in 0..500 {
                sess.send(&ToApp::Frame { pool: 9, buffer: (i % 2) as u8, damage: vec![Rect { x: i, y: 0, width: 1, height: 1 }] }).unwrap();
            }
            sess.send(&ToApp::Title("done".into())).unwrap();
            sess
        });
        assert!(matches!(app.recv::<ToApp>().unwrap(), ToApp::Hello { version: VERSION, .. }));
        match app.recv::<ToApp>().unwrap() {
            ToApp::Buffers { serial: 9, buffers, fds, .. } => {
                assert_eq!(buffers.len(), 2);
                for (i, fd) in fds.iter().enumerate() {
                    let map = shm::Mapping::new(fd.as_fd(), 64, false).unwrap();
                    assert_eq!(map.as_slice()[0], 0xA0 + i as u8, "the app sees what the session wrote");
                }
            }
            other => panic!("{other:?}"),
        }
        for i in 0..500 {
            assert!(matches!(app.recv::<ToApp>().unwrap(), ToApp::Frame { pool: 9, damage, .. } if damage[0].x == i));
        }
        assert!(matches!(app.recv::<ToApp>().unwrap(), ToApp::Title(t) if t == "done"));
        // The other way, then the session going away.
        app.send(&ToSession::Release { pool: 9, buffer: 1 }).unwrap();
        let mut sess = writer.join().unwrap();
        assert_eq!(sess.recv::<ToSession>().unwrap(), ToSession::Release { pool: 9, buffer: 1 });
        drop(sess);
        assert!(matches!(app.recv::<ToApp>(), Err(Error::Closed)));
    }

    #[test]
    fn a_large_message_crosses_in_pieces() {
        let (mut app, sess) = Channel::pair().unwrap();
        let data: Vec<u8> = (0..CLIP_CHUNK).map(|i| i as u8).collect();
        let sender = std::thread::spawn(move || {
            let sess = Channel::new(sess);
            sess.send(&ToApp::ClipData { paste: 1, data, more: false }).unwrap();
        });
        match app.recv::<ToApp>().unwrap() {
            ToApp::ClipData { data, .. } => assert!(data.len() == CLIP_CHUNK && data.iter().enumerate().all(|(i, b)| *b == i as u8)),
            other => panic!("{other:?}"),
        }
        sender.join().unwrap();
    }

    /// The wire format, byte for byte: the header in front of the payload, and a borrowed
    /// clipboard chunk the same as the message it stands for.
    #[test]
    fn frames_are_laid_out_as_documented() {
        let (b, fds) = frame(&ToSession::Key { code: 30, pressed: true, keysym: 0xfe51 }).unwrap();
        assert!(fds.is_empty());
        assert_eq!(b, [11, 0, 0, 0, 3, 0, 30, 0, 0, 0, 1, 0x51, 0xfe, 0, 0]);
        let (b, _) = frame(&ToApp::CursorHidden).unwrap();
        assert_eq!(b, [2, 0, 0, 0, 6, 0]);
        // ClipData: the paste's number or the MIME type, the data and the flag.
        let want = [13, 0, 0, 0, 9, 0, 7, 0, 0, 0, 2, 0, 0, 0, 1, 2, 1];
        assert_eq!(frame(&ToApp::ClipData { paste: 7, data: vec![1, 2], more: true }).unwrap().0, want);
        assert_eq!(frame(&ToApp::clip_chunk(7, &[1, 2], true)).unwrap().0, want);
        let want = [14, 0, 0, 0, 13, 0, 1, 0, 0, 0, b'a', 2, 0, 0, 0, 1, 2, 1];
        assert_eq!(frame(&ToSession::ClipData { mime: "a".into(), data: vec![1, 2], more: true }).unwrap().0, want);
        assert_eq!(frame(&ToSession::clip_chunk("a", &[1, 2], true)).unwrap().0, want);
        // A full chunk as well, and the payload alone from encode().
        let data: Vec<u8> = (0..CLIP_CHUNK).map(|i| (i * 7) as u8).collect();
        let owned = frame(&ToApp::ClipData { paste: 9, data: data.clone(), more: false }).unwrap().0;
        assert_eq!(owned, frame(&ToApp::clip_chunk(9, &data, false)).unwrap().0);
        let (tag, payload, _) = ToApp::Title("x".into()).encode();
        assert_eq!((tag, payload), (11, vec![1, 0, 0, 0, b'x']));
        // Too large through the borrowed chunk too.
        assert!(frame(&ToSession::clip_chunk("a", &vec![0; MAX_MESSAGE], false)).is_err());
    }

    /// A message of each kind and size, `i` choosing.
    fn varied(i: u32) -> ToSession {
        match i % 5 {
            0 => ToSession::Pointer { x: f64::from(i), y: 0.5 },
            1 => ToSession::Key { code: i, pressed: i.is_multiple_of(2), keysym: i },
            2 => ToSession::ClipOffer { mimes: vec![format!("type/{i}")] },
            3 => ToSession::Focus { focused: true, keys: (0..i % 40).collect(), locks: Locks { num: i.is_multiple_of(2), ..Locks::default() } },
            // Larger than one read, now and then.
            _ => ToSession::ClipData { mime: "m".into(), data: vec![i as u8; if i % 25 == 4 { 3 * READ + 11 } else { 300 }], more: false },
        }
    }

    /// Thousands of messages written in large batches, so one read holds many of them
    /// and breaks others anywhere, come out whole and in order.
    #[test]
    fn many_messages_cross_a_socketpair_in_order() {
        const N: u32 = 5000;
        let (app, sess) = Channel::pair().unwrap();
        let mut sess = Channel::new(sess);
        let writer = std::thread::spawn(move || {
            let mut batch = Vec::new();
            for i in 0..N {
                batch.extend_from_slice(&frame(&varied(i)).unwrap().0);
                if batch.len() > 200_000 || i == N - 1 {
                    (&app.sock).write_all(&batch).unwrap();
                    batch.clear();
                }
            }
            app
        });
        for i in 0..N {
            assert_eq!(sess.recv::<ToSession>().unwrap(), varied(i), "message {i}");
        }
        drop(writer.join().unwrap());
        assert!(matches!(sess.recv::<ToSession>(), Err(Error::Closed)));
    }

    /// Bytes arriving a few at a time, in pieces of every size, a message's header split
    /// too: each read keeps what came, and each message comes once whole.
    #[test]
    fn split_reads_keep_partial_messages() {
        let (app, sess) = Channel::pair().unwrap();
        let mut sess = Channel::new(sess);
        let msgs: Vec<ToSession> = (0..60).map(varied).collect();
        let bytes: Vec<u8> = msgs.iter().flat_map(|m| frame(m).unwrap().0).collect();
        let mut got = Vec::new();
        let (mut at, mut piece) = (0, 1usize);
        while at < bytes.len() {
            // Small pieces, and now and then one larger than a read.
            let n = if piece.is_multiple_of(9) { READ + 5 * piece } else { piece % 13 + 1 }.min(bytes.len() - at);
            (&app.sock).write_all(&bytes[at..at + n]).unwrap();
            at += n;
            piece += 1;
            // Everything written is readable now: read until it is all in, as a main loop
            // would on each readable event.
            let mut read = 0;
            while read < n {
                let before = sess.buf.len() - sess.at;
                assert!(sess.fill().unwrap());
                read += sess.buf.len() - sess.at - before;
                while let Some(m) = sess.try_next::<ToSession>().unwrap() {
                    got.push(m);
                }
            }
        }
        assert_eq!(got, msgs);
        assert!(sess.buf.is_empty() && sess.at == 0, "nothing left over");
    }

    /// A large clipboard sent in chunks from borrowed data, blocking and queued, comes out
    /// the same.
    #[test]
    fn clipboard_chunks_from_borrowed_data_round_trip() {
        let (app, sess) = Channel::pair().unwrap();
        let data: Vec<u8> = (0..3 * CLIP_CHUNK + 123).map(|i| (i % 251) as u8).collect();
        let sent = data.clone();
        let session = std::thread::spawn(move || {
            let sess = Channel::new(sess);
            let mut chunks = sent.chunks(CLIP_CHUNK).peekable();
            while let Some(c) = chunks.next() {
                sess.send(&ToApp::clip_chunk(1, c, chunks.peek().is_some())).unwrap();
            }
            sess.send(&ToApp::clip_chunk(2, &[], false)).unwrap();
            let mut sess = sess;
            let mut back = Vec::new();
            loop {
                match sess.recv::<ToSession>().unwrap() {
                    ToSession::ClipData { mime, data, more } => {
                        assert_eq!(mime, "text/html");
                        back.extend_from_slice(&data);
                        if !more {
                            break back;
                        }
                    }
                    other => panic!("{other:?}"),
                }
            }
        });
        let mut app = app;
        let mut got = Vec::new();
        loop {
            match app.recv::<ToApp>().unwrap() {
                ToApp::ClipData { paste, data, more } => {
                    assert_eq!(paste, 1);
                    assert!(data.len() <= CLIP_CHUNK);
                    got.extend_from_slice(&data);
                    if !more {
                        break;
                    }
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(got == data, "the clipboard came out the same");
        assert!(matches!(app.recv::<ToApp>().unwrap(), ToApp::ClipData { paste: 2, data, more: false } if data.is_empty()));
        // The other way through the queue, as the app sends.
        let mut chunks = data.chunks(CLIP_CHUNK).peekable();
        while let Some(c) = chunks.next() {
            app.queue(&ToSession::clip_chunk("text/html", c, chunks.peek().is_some())).unwrap();
        }
        while !app.flush().unwrap() {
            wait_writable(app.sock.as_raw_fd()).unwrap();
        }
        assert!(session.join().unwrap() == data, "and back the same");
    }
}
