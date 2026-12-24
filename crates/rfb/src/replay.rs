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
pub(crate) struct Nobody;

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
    let mut canvas = Canvas::default();
    let mut updates = 0;
    let (others, end) = frames(data, opts, |frame| {
        updates += u32::from(frame.frame_id.is_some());
        canvas.apply(frame)
    });
    (r.canvas, r.updates, r.others, r.end) = (canvas, updates, others, end);
    r
}

/// Read `data` as [`replay`] does, giving each frame of steps to `draw` in turn (the
/// desktop's surface first), for another drawer of them to be compared with the
/// [`Canvas`]. Returns how many other things the server said, and how it ended; an
/// error from `draw` ends it as an [`Error::Ours`].
pub fn frames(data: &[u8], opts: &Options, mut draw: impl FnMut(&GfxFrame) -> std::result::Result<(), String>) -> (u32, Result<()>) {
    let mut others = 0;
    let end = (|| {
        let mut c = Connection::open(Feed(data), opts, &mut Nobody)?;
        draw(&c.desktop()).map_err(Error::Ours)?;
        loop {
            match c.read()? {
                Event::Frame(frame) => draw(&frame).map_err(Error::Ours)?,
                Event::Closed => return Ok(()),
                _ => others += 1,
            }
        }
    })();
    (others, end)
}

/// A stream recorded from a real server (`tests/streams`, written by
/// `scripts/rfb-record.sh`), with what it gave when it was recorded.
pub struct Recorded {
    pub name: String,
    /// The options the session had.
    pub opts: Options,
    /// The desktop at the end.
    pub size: (usize, usize),
    /// Whole updates.
    pub updates: u32,
    /// The picture at the end ([`Replayed::sha256`]).
    pub sha256: String,
    pub data: Vec<u8>,
}

/// Where the recorded streams are, in this crate's sources.
pub fn streams() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/streams")
}

/// The streams `streams.txt` lists: "FILE OPTIONS WIDTHxHEIGHT UPDATES SHA-256".
/// Panics on a line or a file that isn't as it should be: this is for tests.
pub fn recorded() -> Vec<Recorded> {
    let list = std::fs::read_to_string(streams().join("streams.txt")).expect("tests/streams/streams.txt");
    let mut all = Vec::new();
    for line in list.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [name, options, size, updates, sha256] = fields[..] else { panic!("not a stream's line: {line}") };
        let mut opts = Options { allow_none: true, cursor: false, ..Options::default() };
        for option in options.split(',') {
            match option.split_once('=') {
                None if option == "cursor" => opts.cursor = true,
                None if option == "-" => {}
                Some(("jpeg", quality)) => opts.jpeg = Some(quality.parse().expect("a quality")),
                _ => panic!("{name}: an option this list's reader doesn't know: {option}"),
            }
        }
        let (width, height) = size.split_once('x').expect("WIDTHxHEIGHT");
        all.push(Recorded {
            name: name.to_owned(),
            opts,
            size: (width.parse().unwrap(), height.parse().unwrap()),
            updates: updates.parse().unwrap(),
            sha256: sha256.to_owned(),
            data: std::fs::read(streams().join(name)).unwrap_or_else(|e| panic!("{name}: {e}")),
        });
    }
    all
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
                GfxOp::UploadPlanes { id: 0, rect, yuv, planes } => self.inside(rect) && planes.valid() && yuv.len() == planes.bytes(rect.width as usize, rect.height as usize),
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
        GfxOp::UploadPlanes { id, rect, yuv, planes } => format!("UploadPlanes {{ id: {id}, rect: {rect:?}, {} bytes, {planes:?} }}", yuv.len()),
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

    fn options(planes: bool, guided: bool) -> Options {
        // Everything we can be made to read: no sign-in refused, JPEG asked for, as
        // pixels or as its planes, H.264 through the stand-in for a decoder (its colours
        // made here either way), and sound.
        Options { allow_none: true, jpeg: Some(8), planes, guided, video: Some(crate::video::fake::FAKE), audio: Some(crate::audio::Format::STEREO), ..Options::default() }
    }

    fn run(data: &[u8]) {
        // (Some of the inputs each way, by their length: the same input always the same.)
        let Ok(mut c) = Connection::open(Feed(data), &options(data.len() % 2 == 1, data.len() % 4 >= 2), &mut Nobody) else { return };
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
    /// its header: `place` is x, y, width and height (none too, and 255 for all of the
    /// desktop's 256), kept inside the desktop, where a decoder is reached.
    fn begun(encoding: i32, place: &[u8; 4]) -> Vec<u8> {
        let (x, y) = (u16::from(place[0]), u16::from(place[1]));
        let long = |byte: u8| if byte == 255 { SIDE } else { byte.into() };
        let (width, height) = (long(place[2]).min(SIDE - x), long(place[3]).min(SIDE - y));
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

    /// One rectangle of Open H.264, and then more at the same place: after the place,
    /// each takes a byte of flags (its two lowest bits are the two there are), a
    /// length of one byte, and so many bytes for the stand-in decoder
    /// ([`crate::video::fake`]). What follows the first is in the update too, so
    /// that contexts are found again, reset and broken.
    pub fn h264(data: &[u8]) {
        let Some((place, mut rest)) = data.split_first_chunk::<4>() else { return };
        let mut stream = begun(crate::encoding::OPEN_H264, place);
        let header = stream[stream.len() - 12..].to_vec();
        let mut count = 0u16;
        while let Some((&[flags, length], after)) = rest.split_first_chunk::<2>() {
            let (frames, after) = after.split_at(usize::from(length).min(after.len()));
            if count > 0 {
                stream.extend_from_slice(&header);
            }
            stream.extend_from_slice(&(frames.len() as u32).to_be_bytes());
            stream.extend_from_slice(&u32::from(flags).to_be_bytes());
            stream.extend_from_slice(frames);
            (rest, count) = (after, count + 1);
        }
        // The update's count of rectangles stands just before the first one's place.
        let at = stream.len().min(hello().len() + 2);
        stream[at..at + 2].copy_from_slice(&count.max(1).to_be_bytes());
        run(&stream);
    }

    /// QEMU's audio, from a server that has said it has sound: after [`hello`] and
    /// that word, `data` as the messages that follow (a fuzzer's own), then once more
    /// as the samples of one data message, whole or cut short.
    pub fn audio(data: &[u8]) {
        let mut stream = hello();
        stream.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 0]);
        stream.extend_from_slice(&SIDE.to_be_bytes());
        stream.extend_from_slice(&SIDE.to_be_bytes());
        stream.extend_from_slice(&crate::encoding::QEMU_AUDIO.to_be_bytes());
        let (claimed, samples) = data.split_first().map_or((0, data), |(first, rest)| (usize::from(*first), rest));
        stream.extend_from_slice(&[255, 1, 0, 2]);
        stream.extend_from_slice(&(samples.len().min(claimed * 4) as u32).to_be_bytes());
        stream.extend_from_slice(samples);
        stream.extend_from_slice(data);
        run(&stream);
    }

    /// The RSA-AES types after the exchange of keys, whose numbers no fuzzer can guess:
    /// under keys known here, the server's proof and its side of the sign-in. The first
    /// byte's bits: the type that encrypts the session too, or the sign-in alone; the
    /// proof made right, before the rest; and the rest as it comes, or in messages that
    /// pass their check, each a length of one byte and so many bytes. Returns whether the
    /// sign-in went through.
    pub fn rsa_aes(data: &[u8]) -> bool {
        use crate::security::{eax::{Eax, Key}, ra2, RA2, RA2NE};
        use crate::{stream::Stream, wire::Wire};
        let Some((&how, mut rest)) = data.split_first() else { return false };
        let (ours, theirs) = (Key::new([1; 16]), Key::new([2; 16]));
        let (mut server, mut sent, mut bytes, mut room) = (Eax::new(&theirs), 0u128, Vec::new(), Vec::new());
        let mut message = |plain: &[u8], bytes: &mut Vec<u8>| {
            let length = (plain.len() as u16).to_be_bytes();
            let tag = server.seal(&sent.to_le_bytes(), &length, plain, &mut room);
            sent += 1;
            [&length[..], &room, &tag].iter().for_each(|part| bytes.extend_from_slice(part));
        };
        let (our_key, their_key) = (ra2::key_message(1024, &[3; 128], &[4; 128]), ra2::key_message(1024, &[5; 128], &[6; 128]));
        if how & 2 != 0 {
            message(&openssl::sha::sha1(&[&their_key[..], &our_key].concat()), &mut bytes);
        }
        if how & 4 != 0 {
            bytes.extend_from_slice(rest);
        } else {
            while let Some((&length, after)) = rest.split_first() {
                let (plain, after) = after.split_at(usize::from(length).min(after.len()));
                message(plain, &mut bytes);
                rest = after;
            }
        }
        let mut wire = Wire::new(Stream::Plain(Feed(&bytes)));
        wire.stream_mut().start_aes(ours, theirs).expect("a stream as it is");
        let security = if how & 1 == 0 { RA2 } else { RA2NE };
        let signed_in = ra2::sign_in(&mut wire, security, &our_key, &their_key, &mut Nobody).is_ok();
        if signed_in {
            // What the session would read next.
            while let Ok(Some(_)) = wire.first_u8() {}
        }
        signed_in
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
