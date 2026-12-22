//! A server's side of a session without the server: its bytes from a file or from a
//! fuzzer, read from memory, with what we write thrown away.
//!
//! Three uses. **Recorded streams** (`tests/streams`): what a real server sent, once,
//! replayed in `cargo test` and checked by the picture's hash: a decoder that changes
//! what it draws is caught without that server. **The recorder** ([`Tee`]): the stream
//! as it is read, kept. **Fuzzing** ([`fuzz`]): any bytes at all must end in a picture
//! or an error in our words, never a panic, a hang, or a step outside the surface.
use crate::connection::{Connection, Event};
use crate::error::{Error, Result};
use crate::handshake::Options;
use crate::security::ra2::ServerKey;
use crate::security::Ask;
use crate::stream::Certificate;
use crate::testserver::Canvas;
use remote::{Credentials, GfxFrame, GfxOp, Rect};
use std::io::{self, Read, Write};

/// A server that says what `data` holds and then hangs up; what is written to it is
/// gone.
pub struct Feed<'a>(pub &'a [u8]);

impl Read for Feed<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = out.len().min(self.0.len());
        out[..n].copy_from_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        Ok(n)
    }
}

impl Write for Feed<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A stream that keeps a copy of what is read from it: the recorder. (The parser reads
/// a field at a time, so what is kept is what was parsed, to the byte: a recording
/// stopped between two messages ends between two messages.)
pub struct Tee<S, W> {
    inner: S,
    copy: W,
}

impl<S, W> Tee<S, W> {
    pub fn new(inner: S, copy: W) -> Self {
        Self { inner, copy }
    }
    pub fn get_ref(&self) -> &S {
        &self.inner
    }
    /// What was kept.
    pub fn copy(&self) -> &W {
        &self.copy
    }
}

impl<S: Read, W: Write> Read for Tee<S, W> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(out)?;
        self.copy.write_all(&out[..n])?;
        Ok(n)
    }
}

impl<S: Write, W> Write for Tee<S, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// The user of a replayed session: any password will do (nobody checks the answer),
/// and nothing is trusted (a session inside TLS can't be replayed: its keys are new
/// each time).
struct Nobody;

impl Ask for Nobody {
    fn credentials(&mut self, _security: u8, _name: bool) -> Option<Credentials> {
        Some(Credentials { username: Some("replay".into()), domain: None, password: Some("replay".into()) })
    }
    fn certificate(&mut self, _certificate: &Certificate) -> bool {
        false
    }
    fn server_key(&mut self, _key: &ServerKey) -> bool {
        false
    }
}

/// How a replayed session went.
#[derive(Debug)]
pub struct Replayed {
    /// The picture at the end.
    pub canvas: Canvas,
    /// Whole updates read.
    pub updates: u32,
    /// Everything else the server said (the pointer's shapes, bells, layouts, ...).
    pub others: u32,
    /// `Ok`: the stream ended between two messages. Else where it went wrong.
    pub end: Result<()>,
}

impl Replayed {
    /// The picture's SHA-256, in hex.
    pub fn sha256(&self) -> String {
        openssl::sha::sha256(&self.canvas.bgra).iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// Read `data` as a server's whole side of a session, from its first byte, and draw
/// it. A step the crate shouldn't have made (outside the surface, the wrong number of
/// pixels) is an [`Error::Ours`].
pub fn replay(data: &[u8], opts: &Options) -> Replayed {
    let mut r = Replayed { canvas: Canvas::default(), updates: 0, others: 0, end: Ok(()) };
    r.end = (|| {
        let mut c = Connection::open(Feed(data), opts, &mut Nobody)?;
        r.canvas.apply(&c.desktop()).map_err(Error::Ours)?;
        loop {
            match c.read()? {
                Event::Frame(frame) => {
                    r.canvas.apply(&frame).map_err(Error::Ours)?;
                    r.updates += u32::from(frame.frame_id.is_some());
                }
                Event::Closed => return Ok(()),
                _ => r.others += 1,
            }
        }
    })();
    r
}

/// What the crate promises of a frame's steps, checked without drawing them (a fuzzer
/// may claim a desktop of 8192×8192, and needn't be given the memory for it).
struct Bounds {
    width: i64,
    height: i64,
}

impl Bounds {
    fn inside(&self, r: &Rect) -> bool {
        let (x, y, w, h) = (i64::from(r.x), i64::from(r.y), i64::from(r.width), i64::from(r.height));
        x >= 0 && y >= 0 && w > 0 && h > 0 && x + w <= self.width && y + h <= self.height
    }
    fn check(&mut self, frame: &GfxFrame) {
        for op in &frame.ops {
            let ok = match op {
                GfxOp::Reset { .. } => true,
                GfxOp::Create { id: 0, width, height, alpha: false } => {
                    (self.width, self.height) = (i64::from(*width), i64::from(*height));
                    *width > 0 && *height > 0 && u64::from(*width) * u64::from(*height) <= crate::MAX_PIXELS
                }
                GfxOp::Map { id: 0, x: 0, y: 0, width, height, target } => (i64::from(*width), i64::from(*height)) == (self.width, self.height) && target == &(*width, *height),
                GfxOp::Upload { id: 0, rect, bgra } => self.inside(rect) && bgra.len() as i64 == i64::from(rect.width) * i64::from(rect.height) * 4,
                GfxOp::Fill { id: 0, rects, .. } => rects.iter().all(|r| self.inside(r)),
                GfxOp::Copy { src: 0, dst: 0, rect, to } => self.inside(rect) && to.iter().all(|&(x, y)| self.inside(&Rect { x, y, ..*rect })),
                _ => false,
            };
            assert!(ok, "a step the crate shouldn't make on a {}×{} surface: {}", self.width, self.height, describe(op));
        }
    }
}

fn describe(op: &GfxOp) -> String {
    match op {
        GfxOp::Upload { id, rect, bgra } => format!("Upload {{ id: {id}, rect: {rect:?}, {} bytes }}", bgra.len()),
        other => format!("{other:?}"),
    }
}

/// The fuzzer's ways in. Each takes any bytes and returns; whatever goes wrong inside
/// must come out as an [`Error`]. A panic is a finding, as is a step that
/// [`Bounds::check`] refuses.
pub mod fuzz {
    use super::*;
    use crate::pixel::PixelFormat;

    /// The desktop the prepared handshakes announce.
    pub const SIDE: u16 = 256;

    fn options() -> Options {
        // Everything we can be made to read: no sign-in refused, JPEG asked for.
        Options { allow_none: true, jpeg: Some(8), ..Options::default() }
    }

    fn run(data: &[u8]) {
        let Ok(mut c) = Connection::open(Feed(data), &options(), &mut Nobody) else { return };
        let (width, height) = c.size();
        let mut bounds = Bounds { width: width.into(), height: height.into() };
        bounds.check(&c.desktop());
        // Our side of a session too, as far as the server lets it go: what we may send
        // depends on what it said.
        let mut said = 0u32;
        loop {
            match c.read() {
                Ok(Event::Frame(frame)) => bounds.check(&frame),
                Ok(Event::Closed) | Err(_) => return,
                Ok(Event::ClipboardRequest(_)) => {
                    let _ = c.clipboard_provide(&crate::clipboard::Clip { text: Some("fuzz".into()), ..Default::default() });
                }
                Ok(Event::ClipboardFormats(formats)) => {
                    let _ = c.clipboard_request(formats);
                }
                Ok(Event::Layout(layout)) => {
                    let _ = c.set_desktop_size(layout.width, layout.height, &layout.screens);
                }
                Ok(_) => {}
            }
            said += 1;
            if said.is_multiple_of(16) {
                let _ = c.key_code(0x61, 0x1e, false, true);
                let _ = c.request_update(true);
            }
        }
    }

    /// A handshake as short as RFB has one (3.8, no sign-in), and a desktop of
    /// [`SIDE`] pixels a side in our own pixel format.
    pub fn hello() -> Vec<u8> {
        let mut out = b"RFB 003.008\n".to_vec();
        // One security type, None; its result; ServerInit.
        out.extend_from_slice(&[1, 1, 0, 0, 0, 0]);
        out.extend_from_slice(&SIDE.to_be_bytes());
        out.extend_from_slice(&SIDE.to_be_bytes());
        out.extend_from_slice(&PixelFormat::BGRX.bytes());
        out.extend_from_slice(&[0, 0, 0, 4]);
        out.extend_from_slice(b"fuzz");
        out
    }

    /// A whole session, from the server's first byte: the handshake, the sign-in, and
    /// what follows.
    pub fn session(data: &[u8]) {
        run(data);
    }

    /// The server's messages, after [`hello`].
    pub fn messages(data: &[u8]) {
        run(&[&hello()[..], data].concat());
    }

    /// [`hello`], then a FramebufferUpdate of one rectangle of `encoding`, as far as
    /// its header: `place` is x, y, and width and height less one, kept inside the
    /// desktop, where a decoder is reached.
    fn begun(encoding: i32, place: &[u8; 4]) -> Vec<u8> {
        let (x, y) = (u16::from(place[0]), u16::from(place[1]));
        let (width, height) = ((u16::from(place[2]) + 1).min(SIDE - x), (u16::from(place[3]) + 1).min(SIDE - y));
        let mut stream = hello();
        stream.extend_from_slice(&[0, 0, 0, 1]);
        [x, y, width, height].iter().for_each(|v| stream.extend_from_slice(&v.to_be_bytes()));
        stream.extend_from_slice(&encoding.to_be_bytes());
        stream
    }

    /// One rectangle of `encoding` (a pseudo-encoding too): the first four bytes place
    /// it, the rest is its data, and whatever follows it.
    pub fn rectangle(encoding: i32, data: &[u8]) {
        let Some((place, rest)) = data.split_first_chunk::<4>() else { return };
        run(&[&begun(encoding, place)[..], rest].concat());
    }

    /// `data` as one zlib stream, flushed. A fuzzer finds its way through a parser
    /// by what each byte reaches, and rarely through a compressor's own format first:
    /// where a decoder reads compressed data, these give it the fuzzer's bytes inside.
    fn deflated(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() * 2 + 128);
        flate2::Compress::new(flate2::Compression::fast(), true).compress_vec(data, &mut out, flate2::FlushCompress::Sync).expect("room for it");
        out
    }

    /// One rectangle in ZRLE whose zlib stream holds the bytes after the place: the
    /// tiles themselves.
    pub fn zrle_tiles(data: &[u8]) {
        let Some((place, rest)) = data.split_first_chunk::<4>() else { return };
        let tiles = deflated(rest);
        run(&[&begun(crate::encoding::ZRLE, place)[..], &(tiles.len() as u32).to_be_bytes(), &tiles].concat());
    }

    /// One rectangle in Tight (or TightPNG, by the fifth byte's lowest bit) with
    /// compressed pixels: after the place and that byte, a count and so many bytes as
    /// they are (the control byte, the filter, a palette), then the bytes that go
    /// through zlib, behind their length.
    pub fn tight_pixels(data: &[u8]) {
        let Some((place, rest)) = data.split_first_chunk::<4>() else { return };
        let Some((&[which, count], rest)) = rest.split_first_chunk::<2>() else { return };
        let (plain, pixels) = rest.split_at(usize::from(count).min(rest.len()));
        let pixels = deflated(pixels);
        let encoding = if which & 1 == 0 { crate::encoding::TIGHT } else { crate::encoding::TIGHT_PNG };
        run(&[&begun(encoding, place)[..], plain, &crate::testserver::compact(pixels.len()), &pixels].concat());
    }

    /// The Extended Clipboard's data ("provide"), after the server's own capabilities:
    /// the first byte's low bits are the formats, and the rest goes through zlib (the
    /// lengths and the bytes of each format).
    pub fn clipboard_data(data: &[u8]) {
        let Some((formats, rest)) = data.split_first() else { return };
        let all = crate::clipboard::Caps { sizes: [1 << 20; 4], ..crate::clipboard::OURS };
        let body = deflated(rest);
        let provide = crate::clipboard::message(3, 0x1000_0000 | u32::from(formats & 0x0f), &body);
        run(&[&hello()[..], &crate::clipboard::caps(3, &all), &provide].concat());
    }

    /// An Extended Clipboard message after [`hello`]: the first four bytes are its
    /// flags, the rest what follows them (ServerCutText with a negative length).
    pub fn clipboard(data: &[u8]) {
        let Ok(length) = i32::try_from(data.len()) else { return };
        let mut stream = hello();
        stream.extend_from_slice(&[3, 0, 0, 0]);
        stream.extend_from_slice(&(-length).to_be_bytes());
        stream.extend_from_slice(data);
        run(&stream);
    }
}
