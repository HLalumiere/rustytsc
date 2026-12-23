//! Open H.264 (the community specification, "Open H.264 Encoding"): a rectangle is a
//! length, flags, and that many bytes of H.264 for the rectangle's context.
//!
//! A context is one decoder and what it remembers of its stream; a rectangle finds its
//! own by its place and size. The decoders are the caller's ([`crate::video`]); the
//! contexts, their number and what the flags do to them are kept here.
//!
//! The bytes are the server's and untrusted. A rectangle's data is at most
//! [`most`] bytes, there are at most [`CONTEXTS`] contexts, and together they are for
//! at most [`CONTEXT_PIXELS`] pixels; a decoder's picture is drawn only where it is no
//! larger than its rectangle and its planes have their size.
use crate::error::{protocol, Result};
use crate::video::{Decoder, Frame, Video};
use crate::wire::Wire;
use std::io::Read;

/// The contexts a client keeps at the most: "The client must support 64 simultaneously
/// contexts." One more, and the oldest goes.
pub(crate) const CONTEXTS: usize = 64;
/// The pixels all contexts' rectangles have together, at the most: twice the largest
/// desktop, which is 64 contexts of 1920×1080 and a little. A decoder keeps several
/// pictures of its rectangle's size, and 64 contexts of the largest desktop would be
/// tens of gigabytes: past this the oldest go, as they do past 64. (Our rule: the text
/// has none for a context's size. One context is never too many.)
pub(crate) const CONTEXT_PIXELS: u64 = 2 * crate::MAX_PIXELS;

/// "ResetContext": this rectangle's context is deleted, and a new one made.
pub(crate) const RESET: u32 = 1;
/// "ResetAllContexts": all of them are deleted.
pub(crate) const RESET_ALL: u32 = 2;

/// The most bytes of H.264 read for one rectangle: as many as its pixels take as they
/// are, and a megabyte for a small one. (Our limit: the length is 32 bits, and the
/// text has none. H.264 that takes more room than its pixels isn't compression.)
pub(crate) fn most(width: usize, height: usize) -> usize {
    (width * height * 4).max(1 << 20)
}

/// A rectangle's place and size: x, y, width, height.
pub(crate) type Place = (u16, u16, u16, u16);

struct Context {
    place: Place,
    /// `None`: no decoder opened for it.
    decoder: Option<Box<dyn Decoder>>,
    /// When it last had data ([`Contexts::clock`]).
    used: u64,
    /// Its last data couldn't be decoded, and nothing since could.
    broken: bool,
}

impl Context {
    fn pixels(&self) -> u64 {
        u64::from(self.place.2) * u64::from(self.place.3)
    }
}

/// The connection's contexts.
pub(crate) struct Contexts {
    open: Video,
    list: Vec<Context>,
    /// Counts the rectangles with data: which context has gone longest without any.
    clock: u64,
    /// A context has stopped decoding since this was last taken, and why.
    broke: Option<String>,
}

impl Contexts {
    pub fn new(open: Video) -> Self {
        Self { open, list: Vec::new(), clock: 0, broke: None }
    }

    /// How many there are.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// Why a context that decoded has stopped, once: what it shows is wrong from here
    /// on, until the server sends it a picture that needs none before it.
    pub fn take_broke(&mut self) -> Option<String> {
        self.broke.take()
    }

    /// One rectangle at `place`: its flags are applied, then its data decoded in its
    /// context. The picture to draw there, where there is one.
    pub fn rectangle<S: Read>(&mut self, wire: &mut Wire<S>, place: Place) -> Result<Option<Frame>> {
        const WHAT: &str = "an H.264 rectangle";
        let length = wire.u32(WHAT)? as usize;
        let flags = wire.u32(WHAT)?;
        let (width, height) = (u32::from(place.2), u32::from(place.3));
        let limit = most(width as usize, height as usize);
        if length > limit {
            return protocol(format!("{length} bytes of H.264 for a rectangle of {width}×{height}, where rustytsc reads {limit} at the most"));
        }
        let data = wire.text(length, length, WHAT)?;
        // "All currently existing flags must be applied before decoding." (And the
        // others "should be ignored".)
        if flags & RESET_ALL != 0 {
            self.list.clear();
        } else if flags & RESET != 0 {
            self.list.retain(|c| c.place != place);
        }
        // No data: "a control message", which the flags were. (Nor is there anything
        // to draw in a rectangle without pixels.)
        if data.is_empty() || width == 0 || height == 0 {
            return Ok(None);
        }
        self.clock += 1;
        let at = match self.list.iter().position(|c| c.place == place) {
            Some(at) => at,
            None => {
                let new = Context { place, decoder: None, used: self.clock, broken: false };
                // "When trying to create a new context beyond 64, the client must
                // destroy the oldest context": the one longest without a frame.
                while self.list.len() >= CONTEXTS || (!self.list.is_empty() && self.list.iter().map(Context::pixels).sum::<u64>() + new.pixels() > CONTEXT_PIXELS) {
                    let oldest = self.list.iter().enumerate().min_by_key(|(_, c)| c.used).map(|(at, _)| at).expect("not empty");
                    self.list.remove(oldest);
                }
                self.list.push(new);
                let context = self.list.last_mut().expect("just pushed");
                match (self.open.0)(width, height) {
                    Ok(decoder) => context.decoder = Some(decoder),
                    Err(why) => {
                        context.broken = true;
                        self.broke = Some(format!("no H.264 decoder for a rectangle of {width}×{height}: {why}"));
                    }
                }
                self.list.len() - 1
            }
        };
        let context = &mut self.list[at];
        context.used = self.clock;
        let Some(decoder) = &mut context.decoder else { return Ok(None) };
        // What the decoder says is checked too: it is ours, and what it was given isn't.
        let decoded = decoder.decode(&data, width, height).and_then(|frame| match frame {
            Some(f) if f.width == 0 || f.height == 0 || f.width > width || f.height > height => Err(format!("a picture of {}×{} for a rectangle of {width}×{height}", f.width, f.height)),
            Some(f) if f.yuv.len() != planes(f.colours).bytes(f.width as usize, f.height as usize) => Err(format!("a picture of {}×{} in {} bytes", f.width, f.height, f.yuv.len())),
            frame => Ok(frame),
        });
        match decoded {
            Ok(frame) => {
                context.broken &= frame.is_none();
                Ok(frame)
            }
            // "The recommended processing method is to ignore and wait for the correct
            // frame from the server side." The caller is told once, to ask for one.
            Err(why) => {
                if !std::mem::replace(&mut context.broken, true) {
                    self.broke = Some(why);
                }
                Ok(None)
            }
        }
    }
}

/// How a frame's planes lie: H.264's colours are halved both ways.
pub(crate) fn planes(colours: remote::Colours) -> remote::Planes {
    remote::Planes { across: 2, down: 2, colours }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::video::fake::{FAKE, NONE};
    use crate::Error;

    /// A rectangle's body: the length, the flags, the data.
    pub(crate) fn body(flags: u32, data: &[u8]) -> Vec<u8> {
        [&(data.len() as u32).to_be_bytes()[..], &flags.to_be_bytes(), data].concat()
    }

    /// The rectangle read, all of its bytes: the picture's size and brightness.
    fn read(contexts: &mut Contexts, place: Place, flags: u32, data: &[u8]) -> Option<(u32, u32, u8)> {
        let bytes = [body(flags, data), vec![0xEE]].concat();
        let mut wire = Wire::new(&bytes[..]);
        let frame = contexts.rectangle(&mut wire, place).unwrap();
        assert_eq!(wire.u8("the byte after").unwrap(), 0xEE, "the rectangle's bytes, and no more");
        frame.map(|f| {
            assert_eq!(f.yuv.len(), planes(f.colours).bytes(f.width as usize, f.height as usize));
            (f.width, f.height, f.yuv[0])
        })
    }

    const A: Place = (0, 0, 20, 10);
    const B: Place = (20, 0, 20, 10);

    #[test]
    fn a_rectangle_is_decoded_in_the_context_of_its_place_and_size() {
        let mut c = Contexts::new(FAKE);
        assert_eq!(read(&mut c, A, 0, b"K\x64\x80\x80"), Some((20, 10, 100)));
        assert_eq!(read(&mut c, A, 0, b"D\x05\0\0"), Some((20, 10, 105)));
        // Another place, and the same place at another size: contexts of their own,
        // which know nothing of the first one's picture.
        assert_eq!(read(&mut c, B, 0, b"K\x10\x80\x80"), Some((20, 10, 16)));
        assert_eq!(read(&mut c, (0, 0, 20, 11), 0, b"D\x05\0\0"), None);
        assert!(c.take_broke().is_some_and(|why| why.contains("none came")));
        assert_eq!(c.len(), 3);
        // And each goes on from its own.
        assert_eq!(read(&mut c, A, 0, b"D\x05\0\0"), Some((20, 10, 110)));
        assert_eq!(read(&mut c, B, 0, b"D\x01\0\0"), Some((20, 10, 17)));
        assert_eq!(c.take_broke(), None);
        // Several frames in one rectangle: all are decoded, the last picture is shown.
        assert_eq!(read(&mut c, A, 0, b"K\x01\x80\x80D\x01\0\0D\x01\0\0"), Some((20, 10, 3)));
        // Frames that give no picture give none; the context keeps what it had.
        assert_eq!(read(&mut c, A, 0, b"N\0\0\0"), None);
        assert_eq!(read(&mut c, A, 0, b"D\x01\0\0"), Some((20, 10, 4)));
        assert_eq!(c.take_broke(), None);
    }

    #[test]
    fn the_flags_delete_contexts_before_the_data_is_decoded() {
        let mut c = Contexts::new(FAKE);
        for place in [A, B] {
            assert!(read(&mut c, place, 0, b"K\x64\x80\x80").is_some());
        }
        // "ResetContext": this one is new, and needs a key frame; the other is as it was.
        assert_eq!(read(&mut c, A, RESET, b"D\x05\0\0"), None);
        assert!(c.take_broke().is_some());
        assert_eq!(read(&mut c, B, 0, b"D\x05\0\0"), Some((20, 10, 105)));
        assert_eq!(read(&mut c, A, RESET, b"K\x07\x80\x80"), Some((20, 10, 7)));
        // With no data it is "a control message": the flags, and nothing to draw.
        assert_eq!((read(&mut c, A, RESET, b""), c.len()), (None, 1));
        assert_eq!((read(&mut c, A, 0, b""), c.len()), (None, 1));
        assert!(read(&mut c, A, 0, b"K\x07\x80\x80").is_some());
        // "ResetAllContexts", with data for a new one and without.
        assert_eq!((read(&mut c, B, RESET_ALL, b"K\x09\x80\x80"), c.len()), (Some((20, 10, 9)), 1));
        assert_eq!(read(&mut c, A, 0, b"D\x05\0\0"), None);
        assert_eq!((read(&mut c, A, RESET_ALL | RESET, b""), c.len()), (None, 0));
        // Flags there aren't are ignored.
        c.take_broke();
        assert_eq!(read(&mut c, A, 0xffff_fffc, b"K\x09\x80\x80"), Some((20, 10, 9)));
        assert_eq!(read(&mut c, A, 0x8000_0000, b"D\x01\0\0"), Some((20, 10, 10)));
        assert_eq!(c.take_broke(), None);
    }

    #[test]
    fn the_oldest_context_goes_for_the_sixty_fifth() {
        let mut c = Contexts::new(FAKE);
        let place = |i: u16| (i, 0, 4, 4);
        for i in 0..64 {
            assert!(read(&mut c, place(i), 0, b"K\x64\x80\x80").is_some());
        }
        // The first one has a frame again: the second is the oldest now.
        assert!(read(&mut c, place(0), 0, b"D\x01\0\0").is_some());
        assert!(read(&mut c, place(64), 0, b"K\x64\x80\x80").is_some());
        assert_eq!(c.len(), 64);
        assert_eq!((read(&mut c, place(0), 0, b"D\x01\0\0"), c.take_broke()), (Some((4, 4, 102)), None));
        // The second is gone: its next frame is a new context's first, and that one's
        // making took the third.
        assert_eq!(read(&mut c, place(1), 0, b"D\x01\0\0"), None);
        assert!(c.take_broke().is_some());
        assert_eq!(c.len(), 64);
        assert_eq!(read(&mut c, place(2), 0, b"D\x01\0\0"), None);
        assert!(read(&mut c, place(63), 0, b"D\x01\0\0").is_some());
    }

    #[test]
    fn contexts_for_more_pixels_than_two_of_the_largest_desktops_make_the_oldest_go() {
        let mut c = Contexts::new(FAKE);
        // Three of 8192×4096, half the largest desktop each, and a small one.
        let half = |x: u16| (x, 0, 8192, 4096);
        let key = vec![b'K', 1, 128, 128];
        let frame = |c: &mut Contexts, place: Place, data: &[u8]| {
            let bytes = body(0, data);
            c.rectangle(&mut Wire::new(&bytes[..]), place).unwrap().map(|f| f.yuv[0])
        };
        for x in 0..4 {
            assert_eq!(frame(&mut c, half(x), &key), Some(1));
        }
        assert_eq!(frame(&mut c, A, &key), Some(1));
        // The fifth made the first go, the oldest; the others are there.
        assert_eq!(c.len(), 4);
        assert_eq!(frame(&mut c, half(1), b"D\x01\0\0"), Some(2));
        assert_eq!(frame(&mut c, half(0), b"D\x01\0\0"), None);
    }

    #[test]
    fn what_cant_be_decoded_isnt_drawn_and_is_said_once() {
        let mut c = Contexts::new(FAKE);
        assert!(read(&mut c, A, 0, b"K\x64\x80\x80").is_some());
        // An error, half a frame, more errors: said once, until a picture comes again.
        assert_eq!((read(&mut c, A, 0, b"X\0\0\0"), c.take_broke().is_some()), (None, true));
        assert_eq!((read(&mut c, A, 0, b"K\x64\x80"), c.take_broke()), (None, None));
        assert_eq!((read(&mut c, A, 0, b"N\0\0\0"), c.take_broke()), (None, None));
        assert_eq!((read(&mut c, A, 0, b"X\0\0\0"), c.take_broke()), (None, None));
        assert_eq!((read(&mut c, A, 0, b"D\x01\0\0"), c.take_broke()), (Some((20, 10, 101)), None));
        assert_eq!((read(&mut c, A, 0, b"X\0\0\0"), c.take_broke().is_some()), (None, true));
        // A picture smaller than its rectangle (a server shouldn't) is drawn as far as
        // it goes; one larger (a decoder mustn't hand on) isn't.
        assert_eq!(read(&mut c, A, 0, b"K\x64\x80\x80S\0\0\0"), Some((10, 5, 100)));
        assert_eq!((read(&mut c, A, 0, b"B\0\0\0"), c.take_broke().is_some_and(|why| why.contains("32×16"))), (None, true));
        // No decoder at all: said once for the context, and its rectangles are read.
        let mut c = Contexts::new(NONE);
        assert_eq!((read(&mut c, A, 0, b"K\x64\x80\x80"), c.take_broke().is_some_and(|why| why.contains("no decoder at all"))), (None, true));
        assert_eq!((read(&mut c, A, 0, b"K\x64\x80\x80"), c.take_broke()), (None, None));
        assert_eq!((read(&mut c, B, 0, b"K\x64\x80\x80"), c.take_broke().is_some()), (None, true));
    }

    #[test]
    fn a_rectangle_is_read_no_further_than_its_limit_and_its_end() {
        let mut c = Contexts::new(FAKE);
        // A megabyte for a small rectangle, its pixels' bytes for a large one.
        assert_eq!((most(20, 10), most(1920, 1080)), (1 << 20, 1920 * 1080 * 4));
        let over = [&((1u32 << 20) + 1).to_be_bytes()[..], &[0; 4], b"K\x64\x80\x80"].concat();
        let wrong = c.rectangle(&mut Wire::new(&over[..]), A).expect_err("too long");
        assert!(matches!(&wrong, Error::Protocol(text) if text.contains("1048577 bytes of H.264")), "{wrong}");
        // A megabyte of it is read, and decoded as any other.
        let data = b"N\0\0\0".repeat(1 << 18);
        assert_eq!((read(&mut c, A, 0, &data), c.take_broke()), (None, None));
        // The stream ends in the length, the flags, the data.
        let whole = body(0, b"K\x64\x80\x80");
        for cut in [0, 3, 4, 7, 8, 11] {
            let wrong = c.rectangle(&mut Wire::new(&whole[..cut]), A).expect_err("cut short");
            assert!(matches!(wrong, Error::Closed(_) | Error::Io(_)), "{cut}: {wrong}");
        }
        // A rectangle without pixels has its data read, and no context.
        let mut c = Contexts::new(FAKE);
        assert_eq!((read(&mut c, (5, 5, 0, 9), 0, b"K\x64\x80\x80"), c.len()), (None, 0));
    }
}
