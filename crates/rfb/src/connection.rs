//! A connection after the handshake: the server's messages in, as events; ours out.
use crate::audio::{self, Audio};
use crate::client::{self, encoding, fence};
use crate::clipboard::{self, Clip, Formats};
use crate::decode::{self, Decoded, STRIP_BYTES};
use crate::error::{protocol, Error, Result};
use crate::follow::Levels;
use crate::handshake::{handshake, Options, Version};
use crate::security::Ask;
use crate::stream::Stream;
use crate::pixel::PixelFormat;
use crate::pseudo::{self, Cause, Confirmed, Cursor, Layout, Leds, Outcome, Screen};
use crate::repair::{self, Lossy};
use crate::wire::Wire;
use remote::{GfxFrame, GfxOp, Rect, MAX_BATCH_BYTES, MAX_BATCH_COVER};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

/// The surface the desktop is drawn on: RFB has one framebuffer.
pub const SURFACE: u16 = 0;
/// The longest side of a desktop we draw, and the most pixels (RDP's largest desktop,
/// 8192×8192). The protocol's own limit, 65535 a side, is 16 GiB of pixels.
pub const MAX_SIDE: u32 = 16384;
pub const MAX_PIXELS: u64 = 8192 * 8192;

/// The longest clipboard text taken from the server; a longer one is read and dropped.
pub const MAX_CUT_TEXT: usize = 16 << 20;
/// The longest text of ours sent as ClientCutText. The protocol has no limit, but
/// libvncserver (x11vnc and others) closes the connection of a client that sends more.
pub const MAX_OUR_CUT_TEXT: usize = 1 << 20;

/// The encodings we ask for, the ones we would rather have first (SetEncodings).
pub const ENCODINGS: &[i32] =
    &[encoding::COPY_RECT, encoding::TIGHT, encoding::TIGHT_PNG, encoding::ZRLE, encoding::HEXTILE, encoding::RRE, encoding::RAW];

/// [`ENCODINGS`], and Open H.264 where there is a decoder for it (`video`), with `first`
/// before the others. CopyRect stays where it is: it is no way to send pixels, and a
/// server takes as its own the first encoding that is. Open H.264 comes after Tight:
/// a server that goes by our order sends the exact picture unless H.264 is asked for
/// first.
fn ordered(first: Option<i32>, video: bool) -> Vec<i32> {
    let ours = ours(video);
    let first = first.filter(|e| *e != encoding::COPY_RECT && ours.contains(e));
    let rest = ours.iter().copied().filter(|e| *e != encoding::COPY_RECT && Some(*e) != first);
    std::iter::once(encoding::COPY_RECT).chain(first).chain(rest).collect()
}

/// The encodings we decode: [`ENCODINGS`], and Open H.264 after Tight with a decoder.
fn ours(video: bool) -> Vec<i32> {
    let mut list = ENCODINGS.to_vec();
    if video {
        let after = list.iter().position(|e| *e == encoding::TIGHT).map_or(list.len(), |at| at + 1);
        list.insert(after, encoding::OPEN_H264);
    }
    list
}

/// A SetEncodings: the encodings, the pseudo-encodings, and the levels asked for.
fn list(asked: &[i32], extras: &[i32], levels: Levels) -> Vec<i32> {
    let jpeg = levels.jpeg.map(|q| encoding::JPEG_QUALITY_0 + i32::from(q.min(9)));
    let compress = levels.compress.map(|l| encoding::COMPRESS_LEVEL_0 + i32::from(l.min(9)));
    // Hextile first, where the levels say so: a server takes the first it has. (CopyRect
    // stays the first of all.)
    let tiles = levels.hextile && asked.contains(&encoding::HEXTILE);
    let is_copy = |e: &&i32| **e == encoding::COPY_RECT;
    let rest = asked.iter().filter(|e| !is_copy(e) && !(tiles && **e == encoding::HEXTILE));
    let ways = asked.iter().filter(is_copy).chain(tiles.then_some(&encoding::HEXTILE)).chain(rest);
    ways.chain(extras).copied().chain(jpeg).chain(compress).collect()
}

/// What the server sent.
#[derive(Debug)]
pub enum Event {
    /// Steps for the GPU. One FramebufferUpdate is one frame, whose `frame_id` is set:
    /// acknowledge it once it is on screen, and ask for the next update then. An update
    /// past `remote::MAX_BATCH_BYTES` or `remote::MAX_BATCH_COVER` comes in parts, the
    /// earlier ones with no id.
    Frame(GfxFrame),
    /// Bell (RFC 6143, 7.6.3).
    Bell,
    /// ServerCutText (7.6.4): the server's clipboard, Latin-1 text.
    CutText(String),
    /// The server's clipboard holds a text of this many bytes, past [`MAX_CUT_TEXT`]:
    /// read, and dropped.
    CutTextTooLong(usize),
    /// A message of the Extended Clipboard of this many bytes, too long to keep: read, and
    /// dropped.
    ClipboardTooLong(usize),
    /// The pointer's shape, to draw here.
    Cursor(Cursor),
    /// The desktop's size and screens, as the server reports them; where the size
    /// changed, the steps that make the new surface are in the update's frame.
    Layout(Layout),
    /// The keyboard's lights on the server.
    Leds(Leds),
    /// The server's mouse changed its kind: `relative`, it takes how far the pointer
    /// moved ([`Connection::pointer_by`]); else where it is ([`Connection::pointer`]).
    PointerMode { relative: bool },
    /// The server's clipboard holds these formats (the Extended Clipboard): ask for
    /// them with [`Connection::clipboard_request`].
    ClipboardFormats(Formats),
    /// The server wants these formats of our clipboard: answer with
    /// [`Connection::clipboard_provide`].
    ClipboardRequest(Formats),
    /// The server's clipboard, in the formats asked for.
    Clipboard(Clip),
    /// A fence that asks for no answer: the answer to one of ours, with the bytes ours
    /// went with, and of its flags those the server knows. (A fence of the server's
    /// that wants an answer has had it, and is no event.)
    Fence { flags: u32, payload: Vec<u8> },
    /// The server's sound (QEMU's audio), where it was asked for: that it was, a
    /// stream's start and end, and its samples.
    Audio(Audio),
    /// A rectangle of H.264 couldn't be decoded, and why: it wasn't drawn, and what its context shows may be wrong until the
    /// server sends it a whole picture. The next request is for all of the picture. Said
    /// again where that didn't help, seconds later; and at the last with `given_up`:
    /// H.264 isn't asked for any more, and the picture comes in another encoding.
    Undecoded { why: String, given_up: bool },
    /// The server closed the connection, between two messages.
    Closed,
}

/// The FramebufferUpdate being read.
struct Update {
    rects_left: u16,
    /// The Raw rectangle being read, strip by strip.
    raw: Option<Raw>,
    ops: Vec<GfxOp>,
    bytes: usize,
    /// The pixels `ops` draw: a rectangle of a few bytes may cover the whole desktop.
    cover: u64,
    /// The pixels its rectangles have covered so far, to say when it is the whole desktop.
    area: u64,
    /// One of its rectangles was a JPEG picture.
    jpeg: bool,
    started: Instant,
}

impl Update {
    fn push(&mut self, op: GfxOp) {
        self.bytes += op.bytes();
        self.cover += op.cover();
        self.ops.push(op);
    }

    /// A decoded rectangle: a fill, or its pixels in strips.
    fn draw(&mut self, x: i32, y: i32, width: i32, height: i32, decoded: Decoded) {
        if width == 0 || height == 0 {
            return;
        }
        match decoded {
            Decoded::Solid(bgra) => self.push(GfxOp::Fill { id: SURFACE, rects: vec![Rect { x, y, width, height }], bgra }),
            Decoded::Planes { yuv, planes } => self.push(GfxOp::UploadPlanes { id: SURFACE, rect: Rect { x, y, width, height }, yuv, planes }),
            Decoded::Pixels(bgra) if bgra.len() <= STRIP_BYTES => self.push(GfxOp::Upload { id: SURFACE, rect: Rect { x, y, width, height }, bgra }),
            Decoded::Strips(rows, strips) => {
                for (i, bgra) in strips.into_iter().enumerate() {
                    let height = bgra.len() / (width as usize * PixelFormat::BYTES);
                    self.push(GfxOp::Upload { id: SURFACE, rect: Rect { x, y: y + (i * rows) as i32, width, height: height as i32 }, bgra });
                }
            }
            Decoded::Pixels(bgra) => {
                let row = width as usize * PixelFormat::BYTES;
                let rows = (STRIP_BYTES / row).max(1);
                for (i, strip) in bgra.chunks(rows * row).enumerate() {
                    let rect = Rect { x, y: y + (i * rows) as i32, width, height: (strip.len() / row) as i32 };
                    self.push(GfxOp::Upload { id: SURFACE, rect, bgra: strip.to_vec() });
                }
            }
        }
    }
}

struct Raw {
    x: i32,
    y: i32,
    width: i32,
    rows_left: i32,
}

/// An RFB connection, signed in.
pub struct Connection<S> {
    wire: Wire<Stream<S>>,
    version: Version,
    security: u8,
    subtype: Option<u32>,
    name: String,
    server_format: PixelFormat,
    width: u16,
    height: u16,
    update: Option<Update>,
    /// ZRLE's zlib stream, one for the connection (RFC 6143, 7.7.6).
    zrle: decode::inflate::Inflater,
    /// Tight's four.
    tight: decode::tight::Tight,
    /// Open H.264's contexts, where there are decoders for them.
    video: Option<decode::h264::Contexts>,
    /// Pictures that have planes go to the GPU as those ([`Options::planes`]).
    planes: bool,
    /// H.264's colours made here are guided by the brightness ([`Options::guided`]).
    guided: bool,
    /// The sound wanted of a server that has it ([`Options::audio`]).
    audio: Option<audio::Format>,
    /// The encodings asked for, in their order.
    asked: Vec<i32>,
    /// What goes with every SetEncodings after the encodings: the pseudo-encodings.
    extras: Vec<i32>,
    /// And after those: the JPEG quality and the compression level asked for now.
    levels: Levels,
    /// The pixels of the last whole update's rectangles.
    last_area: u64,
    /// All of the picture is asked for, and hasn't come yet.
    asked_all: bool,
    /// The last whole update was that picture.
    last_answered_all: bool,
    /// Which parts of the desktop hold what came as JPEG ([`repair`]).
    lossy: Lossy,
    /// The last whole update had JPEG in it.
    last_had_jpeg: bool,
    /// What the server has confirmed of the extensions.
    confirmed: Confirmed,
    /// The server takes how far the pointer moved, not where it is.
    relative: bool,
    /// A whole update has come: what the server confirms "as soon as possible" would
    /// have been in it.
    updated: bool,
    /// The desktop's screens, where the server reports them.
    screens: Vec<Screen>,
    /// The surface is new and empty: the next request is for all of the picture.
    stale: bool,
    /// What our clipboard holds, as we last told the server.
    offered: Formats,
    /// Events read and not handed out yet.
    pending: VecDeque<Event>,
    rectangles: u64,
    last_encoding: Option<i32>,
    next_frame: u32,
    /// Bytes of steps held before they go out mid-update (`remote::MAX_BATCH_BYTES`), and the
    /// pixels they may draw (`remote::MAX_BATCH_COVER`).
    batch_limit: usize,
    cover_limit: u64,
}

impl<S: Read + Write> Connection<S> {
    /// The handshake on a fresh stream, then our pixel format and encodings (RFC 6143,
    /// 7.5.1 and 7.5.2). `ask` answers what the sign-in needs from the user. No update is
    /// asked for yet: see [`Self::request_update`].
    pub fn open(stream: S, opts: &Options, ask: &mut dyn Ask) -> Result<Self> {
        let mut wire = Wire::new(Stream::Plain(stream));
        let h = handshake(&mut wire, opts, ask)?;
        check_size(h.init.width, h.init.height)?;
        wire.send(&client::set_pixel_format(&PixelFormat::BGRX))?;
        let mut extras = Vec::new();
        if opts.cursor {
            extras.extend([encoding::CURSOR_ALPHA, encoding::CURSOR]);
        }
        extras.extend(pseudo::PSEUDO);
        let audio = opts.audio.filter(|format| format.valid());
        if audio.is_some() {
            extras.push(encoding::QEMU_AUDIO);
        }
        let asked = ordered(opts.encoding, opts.video.is_some());
        let levels = Levels { jpeg: opts.jpeg, compress: opts.compress, hextile: false };
        wire.send(&client::set_encodings(&list(&asked, &extras, levels)))?;
        Ok(Self {
            wire,
            version: h.version,
            security: h.security,
            subtype: h.subtype,
            name: h.init.name,
            server_format: h.init.format,
            width: h.init.width,
            height: h.init.height,
            update: None,
            zrle: Default::default(),
            tight: decode::tight::Tight::new(opts.jpeg.is_some()).with_planes(opts.planes).with_plain(opts.compress == Some(0)),
            video: opts.video.map(decode::h264::Contexts::new),
            planes: opts.planes,
            guided: opts.guided,
            audio,
            asked,
            extras,
            levels,
            last_area: 0,
            asked_all: false,
            last_answered_all: false,
            lossy: Lossy::new(h.init.width, h.init.height),
            last_had_jpeg: false,
            confirmed: Confirmed::default(),
            relative: false,
            updated: false,
            screens: Vec::new(),
            stale: false,
            offered: Formats::NONE,
            pending: VecDeque::new(),
            rectangles: 0,
            last_encoding: None,
            next_frame: 1,
            batch_limit: MAX_BATCH_BYTES,
            cover_limit: MAX_BATCH_COVER,
        })
    }

    /// A smaller batch, to test an update that comes in parts.
    #[cfg(test)]
    pub(crate) fn set_batch_limit(&mut self, bytes: usize) {
        self.batch_limit = bytes;
    }

    /// And once they draw this many pixels, however few bytes hold them.
    #[cfg(test)]
    pub(crate) fn set_cover_limit(&mut self, pixels: u64) {
        self.cover_limit = pixels;
    }

    /// As if all of the picture had been asked for again as often as it is, for H.264
    /// that still can't be decoded, and the last time were long ago.
    #[cfg(test)]
    pub(crate) fn video_tried(&mut self) {
        self.video.as_mut().expect("a decoder").tried();
    }

    pub fn version(&self) -> Version {
        self.version
    }
    /// The security type the handshake used ([`crate::security`]).
    pub fn security(&self) -> u8 {
        self.security
    }
    /// VeNCrypt's type within ([`crate::security::vencrypt`]), when that was the type.
    pub fn security_subtype(&self) -> Option<u32> {
        self.subtype
    }
    /// Whether the session's bytes are encrypted. Where they aren't, the user is told.
    pub fn encrypted(&mut self) -> bool {
        self.wire.stream_mut().encrypted()
    }
    /// The desktop's name, as the server gave it.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// The server's own pixel format (not the one its updates come in: that is ours).
    pub fn server_format(&self) -> PixelFormat {
        self.server_format
    }
    /// The desktop's size, in pixels.
    pub fn size(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    /// The steps that set up the desktop's one surface at its size: the first frame for
    /// the compositor, before any update.
    pub fn desktop(&self) -> GfxFrame {
        GfxFrame { ops: surface(self.width, self.height), frame_id: None, started: None, whole: false }
    }

    /// What the server has confirmed of the extensions: what may be sent.
    pub fn confirmed(&self) -> &Confirmed {
        &self.confirmed
    }
    /// The desktop's screens, where the server reports them (ExtendedDesktopSize).
    pub fn screens(&self) -> &[Screen] {
        &self.screens
    }

    /// The stream under the security type's layers: for its owner to set a timeout on,
    /// or to close from another thread. `None` once a failure took the stream away.
    pub fn stream(&self) -> Option<&S> {
        self.wire.stream().inner()
    }

    /// SetEncodings again (RFC 6143, 7.5.2), with these alone and in this order: a
    /// narrower choice than [`ENCODINGS`], for a tool or a test. What isn't one of ours
    /// is left out: we ask for nothing we don't decode.
    pub fn prefer(&mut self, encodings: &[i32]) -> Result<()> {
        let ours = ours(self.video.is_some());
        self.asked = encodings.iter().copied().filter(|e| ours.contains(e)).collect();
        self.wire.send(&client::set_encodings(&list(&self.asked, &self.extras, self.levels)))
    }

    /// SetEncodings again, with another JPEG quality and compression level (each 0 to
    /// 9, or none) and everything else as it was asked for. A server takes the levels
    /// for its next updates; what is on its way comes as it was made.
    pub fn levels(&mut self, levels: Levels) -> Result<()> {
        if levels.jpeg.is_some() {
            self.tight.allow_jpeg();
        }
        if levels.compress == Some(0) {
            self.tight.allow_plain();
        }
        self.levels = levels;
        self.wire.send(&client::set_encodings(&list(&self.asked, &self.extras, levels)))
    }
    /// The levels asked for now.
    pub fn asked_levels(&self) -> Levels {
        self.levels
    }

    /// The next request is for all of the picture, whatever it says: what is on screen
    /// is to be replaced (after JPEG, by the exact picture).
    pub fn all_again(&mut self) {
        self.stale = true;
    }
    /// The pixels of the last whole update's rectangles: how much picture it was.
    pub fn last_area(&self) -> u64 {
        self.last_area
    }
    /// Whether the last whole update was all of the picture, which we had asked for:
    /// the answer to a request, and no ordinary update.
    pub fn last_answered_all(&self) -> bool {
        self.last_answered_all
    }

    /// How long until [`recover_video`](Self::recover_video) has something to do: `None`
    /// while H.264 decodes, or none comes.
    pub fn video_due(&self) -> Option<Duration> {
        self.video.as_ref()?.due(Instant::now())
    }

    /// Where H.264 came that can't be decoded, and it is time to do something about it:
    /// the next request is for all of the picture, or, once that was tried a few times,
    /// H.264 isn't asked for any more either. Whether something was done.
    pub fn recover_video(&mut self) -> Result<bool> {
        let Some((step, why)) = self.video.as_mut().and_then(|v| v.recover(Instant::now())) else { return Ok(false) };
        let given_up = step == decode::h264::Step::GiveUp;
        if given_up {
            // (What is on its way still comes as H.264, and is read.)
            self.asked.retain(|e| *e != encoding::OPEN_H264);
            self.wire.send(&client::set_encodings(&list(&self.asked, &self.extras, self.levels)))?;
        }
        self.stale = true;
        self.pending.push_back(Event::Undecoded { why, given_up });
        Ok(true)
    }

    /// Which parts of the desktop hold what came as JPEG.
    pub fn lossy(&self) -> &Lossy {
        &self.lossy
    }
    /// Whether the last whole update had a JPEG picture in it.
    pub fn last_had_jpeg(&self) -> bool {
        self.last_had_jpeg
    }

    /// FramebufferUpdateRequest for a part of the desktop, all of it and not what
    /// changed (RFC 6143, 7.5.3): the server sends that part as it is now, in the
    /// encodings and at the levels asked for last. The part is cut to the desktop;
    /// nothing is sent for one that is empty.
    pub fn request_part(&mut self, (x, y, width, height): repair::Place) -> Result<()> {
        let (width, height) = (width.min(self.width.saturating_sub(x)), height.min(self.height.saturating_sub(y)));
        if width == 0 || height == 0 {
            return Ok(());
        }
        self.wire.send(&client::update_request(false, x, y, width, height))
    }

    /// FramebufferUpdateRequest for the whole desktop (RFC 6143, 7.5.3): `incremental`
    /// for what changed since the last update, else all of it. After the desktop's size
    /// changed the surface is new and empty, and the request is for all of it whatever
    /// `incremental` says.
    pub fn request_update(&mut self, incremental: bool) -> Result<()> {
        // (Asked for now, whichever way: the surface is stale no longer.)
        let stale = std::mem::take(&mut self.stale);
        let incremental = incremental && !stale;
        self.asked_all |= !incremental;
        self.wire.send(&client::update_request(incremental, 0, 0, self.width, self.height))
    }

    /// SetDesktopSize: the desktop's size and screens as we would have them. The
    /// server's answer is an [`Event::Layout`] whose cause is us. Only for a server that
    /// has reported its layout ([`Confirmed::desktop_size`]).
    pub fn set_desktop_size(&mut self, width: u16, height: u16, screens: &[Screen]) -> Result<()> {
        if !self.confirmed.desktop_size {
            return Err(Error::NotConfirmed("a change of the desktop's size"));
        }
        if width == 0 || height == 0 {
            return Err(Error::Ours(format!("a desktop of {width}×{height} pixels")));
        }
        // (What we don't draw isn't asked for: the answer would end the session.)
        if check_size(width, height).is_err() {
            return Err(Error::Ours(format!("a desktop of {width}×{height} pixels, more than rustytsc draws")));
        }
        pseudo::check_screens(width, height, screens).map_err(Error::Ours)?;
        self.wire.send(&client::set_desktop_size(width, height, screens))
    }

    /// A key by its XT scancode (QEMU's extended key event), for a server that takes
    /// them ([`Confirmed::key_codes`]): `extended` for the keys whose scancode follows
    /// 0xe0. `keysym` is the key's X keysym, or 0 where it isn't known.
    pub fn key_code(&mut self, keysym: u32, scancode: u8, extended: bool, down: bool) -> Result<()> {
        if !self.confirmed.key_codes {
            return Err(Error::NotConfirmed("keys by their scancodes"));
        }
        if scancode == 0 || scancode > 0x7f {
            return Err(Error::Ours(format!("a key with scancode {scancode:#04x}")));
        }
        self.wire.send(&client::qemu_key(keysym, scancode | if extended { 0x80 } else { 0 }, down))
    }

    /// A fence of ours ("ClientFence"): the server answers it with an [`Event::Fence`]
    /// that has the same bytes, once it has done what `flags` say
    /// ([`fence::BLOCK_BEFORE`] and the others; that it is a request is added here).
    /// Only for a server that has sent a fence itself ([`Confirmed::fence`]).
    pub fn fence(&mut self, flags: u32, payload: &[u8]) -> Result<()> {
        if !self.confirmed.fence {
            return Err(Error::NotConfirmed("a fence"));
        }
        if payload.len() > fence::MAX_PAYLOAD {
            return Err(Error::Ours(format!("a fence with {} bytes", payload.len())));
        }
        self.wire.send(&client::fence(flags & fence::KNOWN | fence::REQUEST, payload))
    }

    /// EnableContinuousUpdates for the whole desktop: its updates as they come, with no
    /// request for each; or, with `enable` false, for each request alone again. While
    /// they come unasked the server ignores incremental requests; one for all of the
    /// picture is still answered. Only for a server that has said it does this
    /// ([`Confirmed::continuous`]).
    pub fn continuous_updates(&mut self, enable: bool) -> Result<()> {
        if !self.confirmed.continuous {
            return Err(Error::NotConfirmed("updates as they come"));
        }
        self.wire.send(&client::continuous_updates(enable, 0, 0, self.width, self.height))
    }

    /// The surface is new and empty (the desktop's size changed) and all of the picture
    /// hasn't been asked for since: the next [`request_update`](Self::request_update)
    /// asks for all of it.
    pub fn stale(&self) -> bool {
        self.stale
    }

    /// What the server's Extended Clipboard takes, or the error of a server without it.
    fn clipboard_caps(&self) -> Result<clipboard::Caps> {
        self.confirmed.clipboard.ok_or(Error::NotConfirmed("the Extended Clipboard"))
    }

    /// Our clipboard changed and now holds these formats (none: it is empty). The
    /// server asks for the data when it wants it ([`Event::ClipboardRequest`]).
    pub fn clipboard_offer(&mut self, formats: Formats) -> Result<()> {
        let caps = self.clipboard_caps()?;
        if !caps.notify {
            return Err(Error::NotConfirmed("word of what our clipboard holds"));
        }
        self.offered = formats;
        self.wire.send(&clipboard::notify(6, formats.and(caps.formats)))
    }

    /// Ask what the server's clipboard holds: an [`Event::ClipboardFormats`] follows.
    pub fn clipboard_peek(&mut self) -> Result<()> {
        if !self.clipboard_caps()?.peek {
            return Err(Error::NotConfirmed("a question about what its clipboard holds"));
        }
        self.wire.send(&clipboard::peek(6))
    }

    /// Ask for the server's clipboard in these formats: an [`Event::Clipboard`] follows.
    pub fn clipboard_request(&mut self, formats: Formats) -> Result<()> {
        let caps = self.clipboard_caps()?;
        if !caps.request {
            return Err(Error::NotConfirmed("a request for its clipboard"));
        }
        self.wire.send(&clipboard::request(6, formats.and(caps.formats)))
    }

    /// Our clipboard's data, in answer to [`Event::ClipboardRequest`]. Formats the
    /// server doesn't take are left out.
    pub fn clipboard_provide(&mut self, clip: &Clip) -> Result<()> {
        let caps = self.clipboard_caps()?;
        if !caps.provide {
            return Err(Error::NotConfirmed("our clipboard's data"));
        }
        let takes = |f| caps.formats.has(f);
        let clip = Clip {
            text: clip.text.clone().filter(|_| takes(clipboard::Format::Text)),
            rtf: clip.rtf.clone().filter(|_| takes(clipboard::Format::Rtf)),
            html: clip.html.clone().filter(|_| takes(clipboard::Format::Html)),
            dib: clip.dib.clone().filter(|_| takes(clipboard::Format::Dib)),
        };
        self.wire.send(&clipboard::provide(6, &clip))
    }

    /// KeyEvent: a key by its X keysym.
    pub fn key(&mut self, keysym: u32, down: bool) -> Result<()> {
        self.wire.send(&client::key(keysym, down))
    }

    /// PointerEvent: the buttons held ([`client::pointer`], bit 7 "back") and the
    /// pointer's place, kept inside the desktop.
    pub fn pointer(&mut self, buttons: u8, x: i32, y: i32) -> Result<()> {
        self.pointer_at(buttons, false, x, y)
    }

    /// [`pointer`](Self::pointer) with the ninth button, "forward", which only a server
    /// that takes a second mask hears of ([`Confirmed::extended_buttons`]). Not for a
    /// server whose mouse is a relative one ([`relative`](Self::relative)).
    pub fn pointer_at(&mut self, buttons: u8, forward: bool, x: i32, y: i32) -> Result<()> {
        if self.relative {
            return Err(Error::Ours("the pointer's place, for a server that takes how far it moved".into()));
        }
        let inside = |v: i32, side: u16| v.clamp(0, i32::from(side.saturating_sub(1))) as u16;
        let (x, y) = (inside(x, self.width), inside(y, self.height));
        self.pointer_event(buttons, forward, x, y)
    }

    /// PointerEvent for a server whose mouse is a relative one
    /// ([`Event::PointerMode`]): the buttons, and how far the pointer moved since the
    /// last one, up to 32767 pixels each way.
    pub fn pointer_by(&mut self, buttons: u8, forward: bool, dx: i32, dy: i32) -> Result<()> {
        if !self.relative {
            return Err(Error::NotConfirmed("the pointer by how far it moved"));
        }
        self.pointer_event(buttons, forward, client::motion(dx), client::motion(dy))
    }

    /// Whether the server takes how far the pointer moved, not where it is.
    pub fn relative(&self) -> bool {
        self.relative
    }

    /// The buttons in the message the server takes. With a second mask confirmed,
    /// "back" and "forward" go in it, and the first mask's top bit says so; an event
    /// with neither is the short one, which says that neither is held. Without, the top
    /// bit is "back" (RFC 6143, 7.5.5) and "forward" has no place; and until a whole
    /// update came, in which a server that has the second mask would have said so, that
    /// bit isn't set at all: such a server reads it as the marker from our SetEncodings
    /// on, and would take the next message's first byte for a mask.
    fn pointer_event(&mut self, buttons: u8, forward: bool, x: u16, y: u16) -> Result<()> {
        let (back, low) = (buttons & 0x80 != 0, buttons & 0x7f);
        if self.confirmed.extended_buttons && (back || forward) {
            return self.wire.send(&client::pointer_extended(low, u8::from(back) | u8::from(forward) << 1, x, y));
        }
        let back = back && !self.confirmed.extended_buttons && self.updated;
        self.wire.send(&client::pointer(low | if back { 0x80 } else { 0 }, x, y))
    }

    /// ClientCutText: our clipboard's text, as Latin-1. Returns whether all of it could
    /// be sent as it is ([`client::latin1`]). Nothing is sent of one longer than
    /// [`MAX_OUR_CUT_TEXT`].
    pub fn cut_text(&mut self, text: &str) -> Result<bool> {
        let (bytes, whole) = client::latin1(text);
        if bytes.len() > MAX_OUR_CUT_TEXT {
            return Err(Error::Ours(format!("a clipboard text of {} bytes, where servers take {MAX_OUR_CUT_TEXT}", bytes.len())));
        }
        self.wire.send(&client::cut_text(&bytes))?;
        Ok(whole)
    }

    /// The server's next event. Blocks until there is one.
    pub fn read(&mut self) -> Result<Event> {
        loop {
            if let Some(event) = self.advance()? {
                return Ok(event);
            }
        }
    }

    /// Whether [`advance`](Self::advance) has something to do without a byte from the
    /// stream: an event read and not handed out, or bytes the encryption has already
    /// taken off the stream.
    pub fn pending(&self) -> bool {
        !self.pending.is_empty() || self.wire.stream().pending() > 0
    }

    /// Rectangles read so far, and the encoding of the last one that was a picture.
    pub fn rectangles(&self) -> (u64, Option<i32>) {
        (self.rectangles, self.last_encoding)
    }

    /// Whether an update is being read.
    pub fn in_update(&self) -> bool {
        self.update.is_some()
    }

    /// One step of reading: a message, or one rectangle of the update being read (of a
    /// Raw one, a strip), and the event that makes ready, if any. It blocks for the
    /// bytes of that step and no further: called when the stream has something (or
    /// [`pending`](Self::pending) says so), it lets a caller do other work between a
    /// long update's rectangles.
    pub fn advance(&mut self) -> Result<Option<Event>> {
        #[allow(clippy::never_loop)]
        loop {
            if let Some(event) = self.pending.pop_front() {
                return Ok(Some(event));
            }
            if self.update.is_none() {
                // 7.6: the message's type.
                match self.wire.first_u8()? {
                    None => return Ok(Some(Event::Closed)),
                    Some(0) => {
                        let started = Instant::now();
                        self.wire.u8("an update")?;
                        let rects_left = self.wire.u16("an update")?;
                        self.update = Some(Update { rects_left, raw: None, ops: Vec::new(), bytes: 0, cover: 0, area: 0, jpeg: false, started });
                        // One with no rectangles is whole already.
                        if rects_left > 0 {
                            return Ok(None);
                        }
                        break;
                    }
                    // SetColourMapEntries (7.6.2). We asked for true colour, so it means
                    // nothing here; its length is known, so it is read and left at that.
                    Some(1) => {
                        self.wire.u8("a colour map")?;
                        self.wire.u16("a colour map")?;
                        let colours = self.wire.u16("a colour map")?;
                        self.wire.text(usize::from(colours) * 6, 0, "a colour map")?;
                    }
                    Some(2) => return Ok(Some(Event::Bell)),
                    Some(3) => {
                        self.wire.array::<3>("the clipboard's text")?;
                        let len = self.wire.i32("the clipboard's text")?;
                        // A negative length: a message of the Extended Clipboard.
                        if len < 0 {
                            use clipboard::Message::*;
                            let message = clipboard::read(&mut self.wire, len.unsigned_abs() as usize)?;
                            let caps = match (&message, self.confirmed.clipboard) {
                                (Caps(caps), _) => *caps,
                                (_, Some(caps)) => caps,
                                (_, None) => return protocol("a message of the Extended Clipboard before the server said what its clipboard takes"),
                            };
                            match message {
                                // What the server takes; we answer with what we take.
                                Caps(_) => {
                                    self.confirmed.clipboard = Some(caps);
                                    self.wire.send(&clipboard::caps(6, &clipboard::OURS))?;
                                }
                                Peek if caps.notify => self.wire.send(&clipboard::notify(6, self.offered.and(caps.formats)))?,
                                Peek => {}
                                Request(formats) => return Ok(Some(Event::ClipboardRequest(formats))),
                                Notify(formats) => return Ok(Some(Event::ClipboardFormats(formats))),
                                Provide(clip) => return Ok(Some(Event::Clipboard(clip))),
                                TooLong(bytes) => return Ok(Some(Event::ClipboardTooLong(bytes))),
                            }
                            return Ok(None);
                        }
                        let len = len as usize;
                        if len > MAX_CUT_TEXT {
                            self.wire.text(len, 0, "the clipboard's text")?;
                            return Ok(Some(Event::CutTextTooLong(len)));
                        }
                        let latin1 = self.wire.text(len, len, "the clipboard's text")?;
                        return Ok(Some(Event::CutText(latin1.iter().map(|&b| b as char).collect())));
                    }
                    // "EndOfContinuousUpdates": the first says the server has continuous
                    // updates; a later one, that they have ended as we asked. (What we
                    // go by is what we asked for last: the texts differ on when this
                    // message comes.)
                    Some(150) => self.confirmed.continuous = true,
                    // "ServerFence": one that asks for an answer gets it here, now, with
                    // the bytes it came with and those of its flags that have a meaning.
                    // Messages are read and done one at a time, in order, so everything
                    // before it is done and nothing after it begun, as its flags may ask.
                    Some(248) => {
                        const WHAT: &str = "a fence";
                        self.wire.array::<3>(WHAT)?;
                        let flags = self.wire.u32(WHAT)?;
                        let length = usize::from(self.wire.u8(WHAT)?);
                        if length > fence::MAX_PAYLOAD {
                            return protocol(format!("a fence with {length} bytes, where {} are the most", fence::MAX_PAYLOAD));
                        }
                        let payload = self.wire.text(length, length, WHAT)?;
                        self.confirmed.fence = true;
                        if flags & fence::REQUEST == 0 {
                            return Ok(Some(Event::Fence { flags, payload }));
                        }
                        self.wire.send(&client::fence(flags & fence::KNOWN, &payload))?;
                    }
                    // "QEMU Audio Server Message", from a server that was asked for its
                    // sound: a stream begins or ends, or its samples.
                    Some(255) if self.confirmed.audio => {
                        const WHAT: &str = "a message of QEMU's audio";
                        let kind = self.wire.u8(WHAT)?;
                        if kind != 1 {
                            return protocol(format!("a QEMU message of kind {kind}, where 1 (audio) is the one a server sends"));
                        }
                        let event = match self.wire.u16(WHAT)? {
                            0 => Audio::End,
                            1 => Audio::Begin,
                            2 => {
                                let length = self.wire.u32(WHAT)? as usize;
                                let frame = self.audio.map_or(1, audio::Format::frame);
                                if length > audio::MAX_DATA {
                                    return protocol(format!("{length} bytes of sound in one message, where {} are the most rustytsc takes", audio::MAX_DATA));
                                }
                                if !length.is_multiple_of(frame) {
                                    return protocol(format!("{length} bytes of sound, which aren't whole samples of {frame} bytes for all the channels"));
                                }
                                Audio::Data(audio::samples(&self.wire.text(length, length, WHAT)?))
                            }
                            other => return protocol(format!("a QEMU audio message with operation {other}, where 0 (end), 1 (begin) and 2 (data) are the three there are")),
                        };
                        return Ok(Some(Event::Audio(event)));
                    }
                    Some(t) => {
                        return protocol(format!("a message of type {t}, which is none of RFB's own and of no extension it confirmed"));
                    }
                }
                return Ok(None);
            }
            break;
        }
        if let Some(frame) = self.step()? {
            self.pending.push_back(Event::Frame(frame));
        }
        Ok(self.pending.pop_front())
    }

    /// The desktop has this size now: a new surface, where it isn't the old size.
    fn resize(&mut self, u: &mut Update, width: u16, height: u16) -> Result<()> {
        if (width, height) != (self.width, self.height) {
            check_size(width, height)?;
            (self.width, self.height) = (width, height);
            self.stale = true;
            self.lossy.resize(width, height);
            surface(width, height).into_iter().for_each(|op| u.push(op));
        }
        Ok(())
    }

    /// One more piece of the update being read: a strip of raw pixels, or the next
    /// rectangle's start. Returns a frame once the update is whole, or once what is
    /// held has reached the batch's limit.
    fn step(&mut self) -> Result<Option<GfxFrame>> {
        let mut u = self.update.take().expect("an update is being read");
        if let Some(raw) = &mut u.raw {
            let row = raw.width as usize * PixelFormat::BYTES;
            let rows = (STRIP_BYTES / row).max(1).min(raw.rows_left as usize);
            let mut bgra = vec![0; rows * row];
            self.wire.fill(&mut bgra, "a rectangle's pixels")?;
            // The fourth byte is unused on the wire and alpha to the compositor.
            bgra.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 0xff);
            let op = GfxOp::Upload { id: SURFACE, rect: Rect { x: raw.x, y: raw.y, width: raw.width, height: rows as i32 }, bgra };
            raw.y += rows as i32;
            raw.rows_left -= rows as i32;
            if raw.rows_left == 0 {
                u.raw = None;
            }
            u.push(op);
        } else if u.rects_left > 0 {
            // 7.6.1: a rectangle's place, size and encoding.
            let (x16, y16) = (self.wire.u16("a rectangle")?, self.wire.u16("a rectangle")?);
            let (w16, h16) = (self.wire.u16("a rectangle")?, self.wire.u16("a rectangle")?);
            let (x, y, w, h) = (i32::from(x16), i32::from(y16), i32::from(w16), i32::from(h16));
            let enc = self.wire.i32("a rectangle")?;
            let (width, height) = (i32::from(self.width), i32::from(self.height));
            let place = (x16, y16, w16, h16);
            // A pseudo-encoding's rectangle is no part of the picture: its four numbers
            // mean what the extension says.
            let pseudo = enc < 0 && enc != encoding::TIGHT_PNG;
            if pseudo && !self.extras.contains(&enc) {
                return protocol(format!("a rectangle in encoding {enc}, which we never asked for"));
            }
            if !pseudo && (x + w > width || y + h > height) {
                return protocol(format!("a rectangle {w}×{h} at {x},{y}, outside its {width}×{height} desktop"));
            }
            u.rects_left -= 1;
            self.rectangles += 1;
            if !pseudo {
                self.last_encoding = Some(enc);
                u.area += u64::from(w16) * u64::from(h16);
            }
            match enc {
                // "LastRect": the update ends here, whatever its count said.
                encoding::LAST_RECT => u.rects_left = 0,
                // "DesktopSize": the desktop's new size.
                encoding::DESKTOP_SIZE => self.resize(&mut u, w16, h16)?,
                // "ExtendedDesktopSize": who changed what and how it went, the size,
                // and the screens.
                encoding::EXTENDED_DESKTOP_SIZE => {
                    const WHAT: &str = "the desktop's screens";
                    let [count, ..] = self.wire.array::<4>(WHAT)?;
                    let mut screens = Vec::with_capacity(usize::from(count));
                    for _ in 0..count {
                        screens.push(Screen::parse(&self.wire.array(WHAT)?));
                    }
                    let cause = match x16 {
                        1 => Cause::Us,
                        2 => Cause::Other,
                        _ => Cause::Server,
                    };
                    let outcome = match (cause, y16) {
                        (Cause::Us, 1) => Outcome::Prohibited,
                        (Cause::Us, 2) => Outcome::OutOfResources,
                        (Cause::Us, 3) => Outcome::InvalidLayout,
                        (Cause::Us, 4) => Outcome::Forwarded,
                        (Cause::Us, status @ 5..) => Outcome::Failed(status),
                        _ => Outcome::Done,
                    };
                    // (What a request that didn't take comes back with isn't the desktop's.)
                    if outcome == Outcome::Done {
                        if let Err(wrong) = pseudo::check_screens(w16, h16, &screens) {
                            return protocol(wrong);
                        }
                        self.resize(&mut u, w16, h16)?;
                        self.screens.clone_from(&screens);
                    }
                    self.confirmed.desktop_size = true;
                    self.pending.push_back(Event::Layout(Layout { cause, outcome, width: w16, height: h16, screens }));
                }
                // "Cursor": the shape's pixels in our format, and its mask.
                encoding::CURSOR => {
                    pseudo::check_cursor(w16, h16)?;
                    let mut pixels = vec![0; usize::from(w16) * usize::from(h16) * PixelFormat::BYTES];
                    self.wire.fill(&mut pixels, "the pointer's shape")?;
                    let mut mask = vec![0; Cursor::mask_bytes(w16, h16)];
                    self.wire.fill(&mut mask, "the pointer's shape")?;
                    self.pending.push_back(Event::Cursor(Cursor::classic(w16, h16, (x16, y16), &pixels, &mask)));
                }
                // "Cursor With Alpha": an encoding, and the shape in it.
                encoding::CURSOR_ALPHA => {
                    pseudo::check_cursor(w16, h16)?;
                    let inner = self.wire.i32("the pointer's shape")?;
                    if inner != encoding::RAW {
                        return protocol(format!("a pointer shape with alpha in encoding {inner}: rustytsc reads it as Raw alone, the one encoding sure to keep the alpha"));
                    }
                    let mut rgba = vec![0; usize::from(w16) * usize::from(h16) * 4];
                    self.wire.fill(&mut rgba, "the pointer's shape")?;
                    self.pending.push_back(Event::Cursor(Cursor::alpha(w16, h16, (x16, y16), &rgba)));
                }
                // "QEMU Extended Key Event": the server takes keys by their scancodes.
                encoding::QEMU_KEY => self.confirmed.key_codes = true,
                // "QEMU Audio": the server has sound. It is asked for now, in our
                // format, the first time the server says so (QEMU says so again after
                // every SetEncodings, and takes a second asking for a mistake).
                encoding::QEMU_AUDIO => {
                    if let Some(format) = self.audio.filter(|_| !self.confirmed.audio) {
                        self.wire.send(&client::qemu_audio_format(audio::S16, format.channels, format.rate))?;
                        self.wire.send(&client::qemu_audio(true))?;
                        self.confirmed.audio = true;
                        self.pending.push_back(Event::Audio(Audio::Asked(format)));
                    }
                }
                // "ExtendedMouseButtons": the server takes a second mask of buttons.
                encoding::EXTENDED_MOUSE_BUTTONS => self.confirmed.extended_buttons = true,
                // "QEMU Pointer Motion Change": 1 for a mouse that takes the pointer's
                // place, 0 for one that takes how far it moved.
                encoding::POINTER_MOTION => {
                    let relative = match x16 {
                        0 => true,
                        1 => false,
                        other => return protocol(format!("a pointer motion change to kind {other}, where 0 (motion) and 1 (place) are the two there are")),
                    };
                    if std::mem::replace(&mut self.relative, relative) != relative {
                        self.pending.push_back(Event::PointerMode { relative });
                    }
                }
                // "LED State": a byte, a bit for each light.
                encoding::LED_STATE => {
                    let state = self.wire.u8("the keyboard's lights")?;
                    self.pending.push_back(Event::Leds(Leds { scroll: state & 1 != 0, num: state & 2 != 0, caps: state & 4 != 0 }));
                }
                e if pseudo => return protocol(format!("a rectangle of pseudo-encoding {e}, which has no rectangle")),
                // 7.7.1: width × height pixels, rows from the top.
                encoding::RAW => {
                    if w > 0 && h > 0 {
                        u.raw = Some(Raw { x, y, width: w, rows_left: h });
                    }
                    self.lossy.exact(place);
                }
                // 7.7.2: where on the desktop the rectangle's pixels are now.
                encoding::COPY_RECT => {
                    let sx = i32::from(self.wire.u16("a copied rectangle")?);
                    let sy = i32::from(self.wire.u16("a copied rectangle")?);
                    if sx + w > width || sy + h > height {
                        return protocol(format!("a copy of {w}×{h} from {sx},{sy}, outside its {width}×{height} desktop"));
                    }
                    if w > 0 && h > 0 {
                        u.push(GfxOp::Copy { src: SURFACE, dst: SURFACE, rect: Rect { x: sx, y: sy, width: w, height: h }, to: vec![(x, y)] });
                    }
                    self.lossy.copied((sx as u16, sy as u16), place);
                }
                encoding::RRE => {
                    u.draw(x, y, w, h, decode::rre::decode(&mut self.wire, w as usize, h as usize)?);
                    self.lossy.exact(place);
                }
                encoding::HEXTILE => {
                    u.draw(x, y, w, h, decode::hextile::decode(&mut self.wire, w as usize, h as usize)?);
                    self.lossy.exact(place);
                }
                // Tight's JPEG is the one picture that isn't the server's to the bit.
                encoding::TIGHT | encoding::TIGHT_PNG => {
                    u.draw(x, y, w, h, self.tight.decode(&mut self.wire, w as usize, h as usize, enc == encoding::TIGHT_PNG)?);
                    if self.tight.was_jpeg() {
                        u.jpeg = true;
                        self.lossy.jpeg(place);
                    } else {
                        self.lossy.exact(place);
                    }
                }
                // 7.7.6: a length, and that many bytes of the connection's zlib stream.
                encoding::ZRLE => {
                    let length = self.wire.u32("a ZRLE rectangle")? as usize;
                    if length > decode::zrle::most(w as usize, h as usize) {
                        return protocol(format!("{length} compressed bytes for a ZRLE rectangle of {w}×{h}"));
                    }
                    let compressed = self.wire.text(length, length, "a ZRLE rectangle")?;
                    let mut data = Wire::new(self.zrle.reading(&compressed));
                    let decoded = decode::zrle::decode(&mut data, w as usize, h as usize)?;
                    data.into_inner().finish()?;
                    u.draw(x, y, w, h, decoded);
                    self.lossy.exact(place);
                }
                // "Open H.264 Encoding": flags and data for the context of this place
                // and size. What it decodes to is drawn; what can't be decoded isn't,
                // and all of the picture is asked for again.
                encoding::OPEN_H264 if self.video.is_some() => {
                    let contexts = self.video.as_mut().expect("just seen");
                    if let Some(frame) = contexts.rectangle(&mut self.wire, (x16, y16, w16, h16), Instant::now())? {
                        let planes = decode::h264::planes(frame.colours);
                        let (fw, fh) = (frame.width as usize, frame.height as usize);
                        // (Without a GPU the colours are made here, by the same sums.)
                        let decoded = if self.planes {
                            Some(Decoded::Planes { yuv: frame.yuv, planes })
                        } else if self.guided {
                            planes.to_bgra_guided(fw, fh, &frame.yuv).map(Decoded::Pixels)
                        } else {
                            planes.to_bgra(fw, fh, &frame.yuv).map(Decoded::Pixels)
                        };
                        if let Some(decoded) = decoded {
                            u.draw(x, y, fw as i32, fh as i32, decoded);
                        }
                    }
                    self.recover_video()?;
                    // A film's picture is no JPEG left behind: asking for it again
                    // would bring the film's again (`repair`).
                    self.lossy.exact(place);
                }
                e => return protocol(format!("a rectangle in encoding {e}, which we never asked for")),
            }
        }
        if u.rects_left == 0 && u.raw.is_none() {
            let frame_id = self.next_frame;
            self.next_frame = self.next_frame.wrapping_add(1);
            // As many pixels as the desktop has (as it is now, had the update resized it):
            // the answer to a request for all of it.
            let whole = u.area >= u64::from(self.width) * u64::from(self.height);
            self.last_area = u.area;
            self.last_answered_all = whole && std::mem::take(&mut self.asked_all);
            self.last_had_jpeg = u.jpeg;
            self.lossy.end_update();
            self.updated = true;
            return Ok(Some(GfxFrame { ops: u.ops, frame_id: Some(frame_id), started: Some(u.started), whole }));
        }
        let part = (u.bytes >= self.batch_limit || u.cover >= self.cover_limit).then(|| {
            (u.bytes, u.cover) = (0, 0);
            GfxFrame { ops: std::mem::take(&mut u.ops), frame_id: None, started: None, whole: false }
        });
        self.update = Some(u);
        Ok(part)
    }
}

/// The steps that make the desktop's one surface, at this size.
fn surface(width: u16, height: u16) -> Vec<GfxOp> {
    let (width, height) = (u32::from(width), u32::from(height));
    vec![
        GfxOp::Reset { width, height },
        GfxOp::Create { id: SURFACE, width, height, alpha: false },
        GfxOp::Map { id: SURFACE, x: 0, y: 0, width, height, target: (width, height) },
    ]
}

/// A desktop of this size is one we draw.
fn check_size(width: u16, height: u16) -> Result<()> {
    let (w, h) = (u32::from(width), u32::from(height));
    if w == 0 || h == 0 {
        return protocol(format!("a desktop of {w}×{h} pixels"));
    }
    if w > MAX_SIDE || h > MAX_SIDE || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(Error::TooLarge { width: w, height: h, max_side: MAX_SIDE, max_pixels: MAX_PIXELS });
    }
    Ok(())
}

#[cfg(test)]
mod order {
    use super::*;

    #[test]
    fn hextile_goes_first_where_the_levels_say_so() {
        use encoding::{COPY_RECT, HEXTILE, OPEN_H264, RAW, RRE, TIGHT, TIGHT_PNG, ZRLE};
        let asked = ordered(None, true);
        let tiles = Levels { hextile: true, ..Levels::default() };
        assert_eq!(list(&asked, &[-1], Levels::default()), [COPY_RECT, TIGHT, OPEN_H264, TIGHT_PNG, ZRLE, HEXTILE, RRE, RAW, -1]);
        assert_eq!(list(&asked, &[-1], tiles), [COPY_RECT, HEXTILE, TIGHT, OPEN_H264, TIGHT_PNG, ZRLE, RRE, RAW, -1]);
        // Not one that wasn't asked for (`prefer`).
        assert_eq!(list(&[TIGHT, RAW], &[], tiles), [TIGHT, RAW]);
    }
}
