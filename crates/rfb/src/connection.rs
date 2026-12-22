//! A connection after the handshake: the server's messages in, as events; ours out.
use crate::client::{self, encoding};
use crate::decode::{self, Decoded};
use crate::error::{protocol, Error, Result};
use crate::handshake::{handshake, Options, Version};
use crate::security::Ask;
use crate::stream::Stream;
use crate::pixel::PixelFormat;
use crate::wire::Wire;
use remote::{GfxFrame, GfxOp, Rect, MAX_BATCH_BYTES};
use std::io::{Read, Write};
use std::time::Instant;

/// The surface the desktop is drawn on: RFB has one framebuffer.
pub const SURFACE: u16 = 0;
/// The longest side of a desktop we draw, and the most pixels (RDP's largest desktop,
/// 8192×8192). The protocol's own limit, 65535 a side, is 16 GiB of pixels.
pub const MAX_SIDE: u32 = 16384;
pub const MAX_PIXELS: u64 = 8192 * 8192;
/// Raw pixels go to the GPU in strips of about this many bytes.
const STRIP_BYTES: usize = 4 << 20;
/// The longest clipboard text taken from the server; a longer one is read and dropped.
pub const MAX_CUT_TEXT: usize = 16 << 20;

/// The encodings we ask for, the ones we would rather have first (SetEncodings).
pub const ENCODINGS: &[i32] =
    &[encoding::COPY_RECT, encoding::TIGHT, encoding::TIGHT_PNG, encoding::ZRLE, encoding::HEXTILE, encoding::RRE, encoding::RAW];

/// What the server sent.
#[derive(Debug)]
pub enum Event {
    /// Steps for the GPU. One FramebufferUpdate is one frame, whose `frame_id` is set:
    /// acknowledge it once it is on screen, and ask for the next update then. An update
    /// past `remote::MAX_BATCH_BYTES` comes in parts, the earlier ones with no id.
    Frame(GfxFrame),
    /// Bell (RFC 6143, 7.6.3).
    Bell,
    /// ServerCutText (7.6.4): the server's clipboard, Latin-1 text.
    CutText(String),
    /// A clipboard text of this many bytes, past [`MAX_CUT_TEXT`]: read, and dropped.
    CutTextTooLong(usize),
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
    started: Instant,
}

impl Update {
    fn push(&mut self, op: GfxOp) {
        self.bytes += op.bytes();
        self.ops.push(op);
    }

    /// A decoded rectangle: a fill, or its pixels in strips.
    fn draw(&mut self, x: i32, y: i32, width: i32, height: i32, decoded: Decoded) {
        if width == 0 || height == 0 {
            return;
        }
        match decoded {
            Decoded::Solid(bgra) => self.push(GfxOp::Fill { id: SURFACE, rects: vec![Rect { x, y, width, height }], bgra }),
            Decoded::Pixels(bgra) if bgra.len() <= STRIP_BYTES => self.push(GfxOp::Upload { id: SURFACE, rect: Rect { x, y, width, height }, bgra }),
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
    /// The wishes that go with every SetEncodings (the JPEG quality).
    wishes: Vec<i32>,
    next_frame: u32,
    /// Bytes of steps held before they go out mid-update (`remote::MAX_BATCH_BYTES`).
    batch_limit: usize,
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
        let wishes: Vec<i32> = opts.jpeg.iter().map(|q| encoding::JPEG_QUALITY_0 + i32::from((*q).min(9))).collect();
        wire.send(&client::set_encodings(&[ENCODINGS, &wishes[..]].concat()))?;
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
            tight: decode::tight::Tight::new(opts.jpeg.is_some()),
            wishes,
            next_frame: 1,
            batch_limit: MAX_BATCH_BYTES,
        })
    }

    /// A smaller batch, to test an update that comes in parts.
    #[cfg(test)]
    pub(crate) fn set_batch_limit(&mut self, bytes: usize) {
        self.batch_limit = bytes;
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
        let (width, height) = (u32::from(self.width), u32::from(self.height));
        GfxFrame {
            ops: vec![
                GfxOp::Reset { width, height },
                GfxOp::Create { id: SURFACE, width, height, alpha: false },
                GfxOp::Map { id: SURFACE, x: 0, y: 0, width, height, target: (width, height) },
            ],
            frame_id: None,
            started: None,
        }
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
        let ours: Vec<i32> = encodings.iter().copied().filter(|e| ENCODINGS.contains(e)).chain(self.wishes.iter().copied()).collect();
        self.wire.send(&client::set_encodings(&ours))
    }

    /// FramebufferUpdateRequest for the whole desktop (RFC 6143, 7.5.3): `incremental`
    /// for what changed since the last update, else all of it.
    pub fn request_update(&mut self, incremental: bool) -> Result<()> {
        self.wire.send(&client::update_request(incremental, 0, 0, self.width, self.height))
    }

    /// KeyEvent: a key by its X keysym.
    pub fn key(&mut self, keysym: u32, down: bool) -> Result<()> {
        self.wire.send(&client::key(keysym, down))
    }

    /// PointerEvent: the buttons held ([`client::pointer`]) and the pointer's place,
    /// kept inside the desktop.
    pub fn pointer(&mut self, buttons: u8, x: i32, y: i32) -> Result<()> {
        let inside = |v: i32, side: u16| v.clamp(0, i32::from(side.saturating_sub(1))) as u16;
        self.wire.send(&client::pointer(buttons, inside(x, self.width), inside(y, self.height)))
    }

    /// ClientCutText: our clipboard's text, as Latin-1. Returns whether all of it could
    /// be sent as it is ([`client::latin1`]).
    pub fn cut_text(&mut self, text: &str) -> Result<bool> {
        let (bytes, whole) = client::latin1(text);
        self.wire.send(&client::cut_text(&bytes))?;
        Ok(whole)
    }

    /// The server's next event. Blocks until there is one.
    pub fn read(&mut self) -> Result<Event> {
        loop {
            if self.update.is_none() {
                // 7.6: the message's type.
                match self.wire.first_u8()? {
                    None => return Ok(Event::Closed),
                    Some(0) => {
                        let started = Instant::now();
                        self.wire.u8("an update")?;
                        let rects_left = self.wire.u16("an update")?;
                        self.update = Some(Update { rects_left, raw: None, ops: Vec::new(), bytes: 0, started });
                    }
                    // SetColourMapEntries (7.6.2). We asked for true colour, so it means
                    // nothing here; its length is known, so it is read and left at that.
                    Some(1) => {
                        self.wire.u8("a colour map")?;
                        self.wire.u16("a colour map")?;
                        let colours = self.wire.u16("a colour map")?;
                        self.wire.text(usize::from(colours) * 6, 0, "a colour map")?;
                    }
                    Some(2) => return Ok(Event::Bell),
                    Some(3) => {
                        self.wire.array::<3>("the clipboard's text")?;
                        let len = self.wire.u32("the clipboard's text")? as usize;
                        if len > MAX_CUT_TEXT {
                            self.wire.text(len, 0, "the clipboard's text")?;
                            return Ok(Event::CutTextTooLong(len));
                        }
                        let latin1 = self.wire.text(len, len, "the clipboard's text")?;
                        return Ok(Event::CutText(latin1.iter().map(|&b| b as char).collect()));
                    }
                    Some(t) => {
                        return protocol(format!("a message of type {t}, which is none of RFB's own and of no extension it confirmed"));
                    }
                }
                continue;
            }
            if let Some(frame) = self.step()? {
                return Ok(Event::Frame(frame));
            }
        }
    }

    /// One more piece of the update being read: a strip of raw pixels, or the next
    /// rectangle's start. Returns a frame once the update is whole, or once what is
    /// held has reached the batch's limit.
    fn step(&mut self) -> Result<Option<GfxFrame>> {
        let (width, height) = (i32::from(self.width), i32::from(self.height));
        let batch_limit = self.batch_limit;
        let u = self.update.as_mut().expect("an update is being read");
        if let Some(raw) = &mut u.raw {
            let row = raw.width as usize * PixelFormat::BYTES;
            let rows = (STRIP_BYTES / row).max(1).min(raw.rows_left as usize);
            let mut bgra = vec![0; rows * row];
            self.wire.fill(&mut bgra, "a rectangle's pixels")?;
            // The fourth byte is unused on the wire and alpha to the compositor.
            bgra.chunks_exact_mut(4).for_each(|p| p[3] = 0xff);
            let op = GfxOp::Upload { id: SURFACE, rect: Rect { x: raw.x, y: raw.y, width: raw.width, height: rows as i32 }, bgra };
            raw.y += rows as i32;
            raw.rows_left -= rows as i32;
            if raw.rows_left == 0 {
                u.raw = None;
            }
            u.push(op);
        } else if u.rects_left > 0 {
            // 7.6.1: a rectangle's place, size and encoding.
            let x = i32::from(self.wire.u16("a rectangle")?);
            let y = i32::from(self.wire.u16("a rectangle")?);
            let w = i32::from(self.wire.u16("a rectangle")?);
            let h = i32::from(self.wire.u16("a rectangle")?);
            let enc = self.wire.i32("a rectangle")?;
            if x + w > width || y + h > height {
                return protocol(format!("a rectangle {w}×{h} at {x},{y}, outside its {width}×{height} desktop"));
            }
            u.rects_left -= 1;
            match enc {
                // 7.7.1: width × height pixels, rows from the top.
                encoding::RAW => {
                    if w > 0 && h > 0 {
                        u.raw = Some(Raw { x, y, width: w, rows_left: h });
                    }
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
                }
                encoding::RRE => u.draw(x, y, w, h, decode::rre::decode(&mut self.wire, w as usize, h as usize)?),
                encoding::HEXTILE => u.draw(x, y, w, h, decode::hextile::decode(&mut self.wire, w as usize, h as usize)?),
                encoding::TIGHT => u.draw(x, y, w, h, self.tight.decode(&mut self.wire, w as usize, h as usize, false)?),
                encoding::TIGHT_PNG => u.draw(x, y, w, h, self.tight.decode(&mut self.wire, w as usize, h as usize, true)?),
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
                }
                e => return protocol(format!("a rectangle in encoding {e}, which we never asked for")),
            }
        }
        let u = self.update.as_mut().expect("an update is being read");
        if u.rects_left == 0 && u.raw.is_none() {
            let u = self.update.take().expect("an update is being read");
            let frame_id = self.next_frame;
            self.next_frame = self.next_frame.wrapping_add(1);
            return Ok(Some(GfxFrame { ops: u.ops, frame_id: Some(frame_id), started: Some(u.started) }));
        }
        if u.bytes >= batch_limit {
            u.bytes = 0;
            return Ok(Some(GfxFrame { ops: std::mem::take(&mut u.ops), frame_id: None, started: None }));
        }
        Ok(None)
    }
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
