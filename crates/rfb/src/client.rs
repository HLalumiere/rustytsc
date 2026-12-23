//! The client's messages (RFC 6143, 7.5), as their bytes.
use crate::pixel::PixelFormat;

/// Encodings (RFC 6143, 7.7).
pub mod encoding {
    pub const RAW: i32 = 0;
    pub const COPY_RECT: i32 = 1;
    pub const RRE: i32 = 2;
    pub const HEXTILE: i32 = 5;
    pub const TIGHT: i32 = 7;
    pub const ZRLE: i32 = 16;
    /// Open H.264 (the community specification): asked for only where the caller
    /// brought a decoder ([`crate::Options::video`]).
    pub const OPEN_H264: i32 = 50;
    /// Tight with PNG pictures in place of its zlib streams.
    pub const TIGHT_PNG: i32 = -260;
    /// The lowest of the ten JPEG quality levels (a pseudo-encoding: a wish, not an
    /// encoding); the highest is nine above it.
    pub const JPEG_QUALITY_0: i32 = -32;
    /// The lowest of the ten compression levels (a wish too); the highest is nine above.
    pub const COMPRESS_LEVEL_0: i32 = -256;

    // Pseudo-encodings (the community specification): each says we have an extension.
    /// The desktop's size changed.
    pub const DESKTOP_SIZE: i32 = -223;
    /// An update may end at a rectangle of this encoding, whatever its count said.
    pub const LAST_RECT: i32 = -224;
    /// The pointer's shape, to draw here: pixels and a mask.
    pub const CURSOR: i32 = -239;
    /// QEMU's pointer motion change: the server says whether it takes the pointer's
    /// place, or how far it moved.
    pub const POINTER_MOTION: i32 = -257;
    /// QEMU's extended key event: keys by their scancodes.
    pub const QEMU_KEY: i32 = -258;
    /// QEMU's audio: we can take the server's sound. Asked for only where the caller
    /// wants it ([`crate::Options::audio`]).
    pub const QEMU_AUDIO: i32 = -259;
    /// The keyboard's lights.
    pub const LED_STATE: i32 = -261;
    /// The desktop's size and its screens, and SetDesktopSize to change them.
    pub const EXTENDED_DESKTOP_SIZE: i32 = -308;
    /// Fences: messages that order the stream, and whose answers tell how long the way
    /// there and back takes.
    pub const FENCE: i32 = -312;
    /// Updates as they come, with no request for each.
    pub const CONTINUOUS_UPDATES: i32 = -313;
    /// The pointer's shape with alpha.
    pub const CURSOR_ALPHA: i32 = -314;
    /// More mouse buttons than PointerEvent's eight: "forward".
    pub const EXTENDED_MOUSE_BUTTONS: i32 = -316;
    /// The Extended Clipboard.
    pub const EXTENDED_CLIPBOARD: i32 = 0xc0a1_e5ce_u32 as i32;
}

/// SetPixelFormat (7.5.1).
pub fn set_pixel_format(format: &PixelFormat) -> [u8; 20] {
    let mut m = [0; 20];
    m[4..].copy_from_slice(&format.bytes());
    m
}

/// SetEncodings (7.5.2): the encodings we decode, the ones we would rather have first.
pub fn set_encodings(encodings: &[i32]) -> Vec<u8> {
    let count = u16::try_from(encodings.len()).expect("fewer than 65536 encodings");
    let mut m = vec![2, 0];
    m.extend_from_slice(&count.to_be_bytes());
    for e in encodings {
        m.extend_from_slice(&e.to_be_bytes());
    }
    m
}

/// FramebufferUpdateRequest (7.5.3).
pub fn update_request(incremental: bool, x: u16, y: u16, width: u16, height: u16) -> [u8; 10] {
    let mut m = [3, u8::from(incremental), 0, 0, 0, 0, 0, 0, 0, 0];
    m[2..4].copy_from_slice(&x.to_be_bytes());
    m[4..6].copy_from_slice(&y.to_be_bytes());
    m[6..8].copy_from_slice(&width.to_be_bytes());
    m[8..10].copy_from_slice(&height.to_be_bytes());
    m
}

/// KeyEvent (7.5.4): a key by its X keysym.
pub fn key(keysym: u32, down: bool) -> [u8; 8] {
    let k = keysym.to_be_bytes();
    [4, u8::from(down), 0, 0, k[0], k[1], k[2], k[3]]
}

/// PointerEvent (7.5.5). `buttons`: bit 0 left, 1 middle, 2 right, 3 and 4 the wheel up
/// and down, 5 and 6 left and right.
pub fn pointer(buttons: u8, x: u16, y: u16) -> [u8; 6] {
    let (x, y) = (x.to_be_bytes(), y.to_be_bytes());
    [5, buttons, x[0], x[1], y[0], y[1]]
}

/// PointerEvent with a second mask ("ExtendedMouseButtons Pseudo-encoding"): the top
/// bit of the first says that one more byte follows, and is no button there. `buttons`
/// are the first seven of [`pointer`]'s; of `more`, bit 0 is "back" and bit 1
/// "forward", the rest reserved.
pub fn pointer_extended(buttons: u8, more: u8, x: u16, y: u16) -> [u8; 7] {
    let (x, y) = (x.to_be_bytes(), y.to_be_bytes());
    [5, 0x80 | (buttons & 0x7f), x[0], x[1], y[0], y[1], more & 0b11]
}

/// How far the pointer moved, as a PointerEvent's coordinate for a server that takes
/// motion ("QEMU Pointer Motion Change Pseudo-encoding"): 0x7fff is no motion.
pub fn motion(delta: i32) -> u16 {
    (0x7fff + delta.clamp(-0x7fff, 0x7fff)) as u16
}

/// SetDesktopSize ("ExtendedDesktopSize Pseudo-encoding"): the desktop's size and its
/// screens, as we would have them.
pub fn set_desktop_size(width: u16, height: u16, screens: &[crate::pseudo::Screen]) -> Vec<u8> {
    let count = u8::try_from(screens.len()).expect("at most 255 screens");
    let (w, h) = (width.to_be_bytes(), height.to_be_bytes());
    let mut m = vec![251, 0, w[0], w[1], h[0], h[1], count, 0];
    screens.iter().for_each(|s| m.extend_from_slice(&s.bytes()));
    m
}

/// A fence's flags ("ClientFence").
pub mod fence {
    /// What came before the fence is done before the fence is answered.
    pub const BLOCK_BEFORE: u32 = 1;
    /// Nothing that comes after the fence is begun before the fence is answered.
    pub const BLOCK_AFTER: u32 = 2;
    /// The message after the fence is done in one piece: nothing before the answer has
    /// it, everything after the answer does.
    pub const SYNC_NEXT: u32 = 4;
    /// A fence that wants its answer; without it, the answer to one.
    pub const REQUEST: u32 = 0x8000_0000;
    /// The flags that have a meaning: an answer keeps those of its fence, and no other.
    pub const KNOWN: u32 = BLOCK_BEFORE | BLOCK_AFTER | SYNC_NEXT;
    /// The most bytes a fence carries.
    pub const MAX_PAYLOAD: usize = 64;
}

/// ClientFence ("ClientFence"): the flags, and up to 64 bytes that come back with the
/// answer as they went.
pub fn fence(flags: u32, payload: &[u8]) -> Vec<u8> {
    assert!(payload.len() <= fence::MAX_PAYLOAD, "at most 64 bytes with a fence");
    let mut m = vec![248, 0, 0, 0];
    m.extend_from_slice(&flags.to_be_bytes());
    m.push(payload.len() as u8);
    m.extend_from_slice(payload);
    m
}

/// EnableContinuousUpdates ("EnableContinuousUpdates"): updates of this part of the
/// desktop as they come, or (`enable` false) for each request alone again.
pub fn continuous_updates(enable: bool, x: u16, y: u16, width: u16, height: u16) -> [u8; 10] {
    let mut m = update_request(enable, x, y, width, height);
    m[0] = 150;
    m
}

/// QEMU's audio message, to have the server's sound sent (operation 0) or no longer
/// (1): "QEMU Audio Client Message".
pub fn qemu_audio(enable: bool) -> [u8; 4] {
    [255, 1, 0, u8::from(!enable)]
}

/// QEMU's audio message that names the samples' format (operation 2): `format` as the
/// text numbers them (3 is 16 bits, signed), 1 or 2 channels, samples a second.
pub fn qemu_audio_format(format: u8, channels: u8, rate: u32) -> [u8; 10] {
    let r = rate.to_be_bytes();
    [255, 1, 0, 2, format, channels, r[0], r[1], r[2], r[3]]
}

/// QEMU's extended key event ("QEMU Extended Key Event Message"): a key by its XT
/// scancode, one byte, a key of the extended set (the 0xe0 ones) with its high bit set;
/// and its keysym, 0 when unknown. The down flag has two bytes here.
pub fn qemu_key(keysym: u32, keycode: u8, down: bool) -> [u8; 12] {
    let k = keysym.to_be_bytes();
    [255, 0, 0, u8::from(down), k[0], k[1], k[2], k[3], 0, 0, 0, keycode]
}

/// ClientCutText (7.5.6): Latin-1 text, the only kind this message carries.
pub fn cut_text(latin1: &[u8]) -> Vec<u8> {
    let len = u32::try_from(latin1.len()).expect("less than 4 GiB of text");
    let mut m = vec![6, 0, 0, 0];
    m.extend_from_slice(&len.to_be_bytes());
    m.extend_from_slice(latin1);
    m
}

/// `text` as Latin-1, and whether all of it could be: a character Latin-1 lacks becomes
/// "?". (Anything else goes through the Extended Clipboard, where the server has it.)
pub fn latin1(text: &str) -> (Vec<u8>, bool) {
    let mut whole = true;
    let bytes = text
        .chars()
        .map(|c| {
            u8::try_from(u32::from(c)).unwrap_or_else(|_| {
                whole = false;
                b'?'
            })
        })
        .collect();
    (bytes, whole)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Each message against the RFC's layout, byte for byte.

    #[test]
    fn set_pixel_format() {
        let m = super::set_pixel_format(&PixelFormat::BGRX);
        assert_eq!(m, [0, 0, 0, 0, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
    }

    #[test]
    fn set_encodings() {
        assert_eq!(super::set_encodings(&[1, 0]), [2, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 0]);
        // Pseudo-encodings are negative: two's complement.
        assert_eq!(super::set_encodings(&[-239]), [2, 0, 0, 1, 0xff, 0xff, 0xff, 0x11]);
        assert_eq!(super::set_encodings(&[]), [2, 0, 0, 0]);
    }

    #[test]
    fn update_request() {
        assert_eq!(super::update_request(false, 0, 0, 1024, 768), [3, 0, 0, 0, 0, 0, 4, 0, 3, 0]);
        assert_eq!(super::update_request(true, 258, 3, 65535, 1), [3, 1, 1, 2, 0, 3, 0xff, 0xff, 0, 1]);
    }

    #[test]
    fn key_event() {
        // XK_Return, pressed; XK_a, released.
        assert_eq!(key(0xff0d, true), [4, 1, 0, 0, 0, 0, 0xff, 0x0d]);
        assert_eq!(key(0x61, false), [4, 0, 0, 0, 0, 0, 0, 0x61]);
    }

    #[test]
    fn the_extensions_messages() {
        use crate::pseudo::Screen;
        // 1280×720 with two screens side by side.
        let screens = [Screen { id: 1, x: 0, y: 0, width: 640, height: 720, flags: 0 }, Screen { id: 7, x: 640, y: 0, width: 640, height: 720, flags: 0 }];
        let m = set_desktop_size(1280, 720, &screens);
        assert_eq!(m[..8], [251, 0, 5, 0, 2, 0xd0, 2, 0]);
        assert_eq!(m[8..24], [0, 0, 0, 1, 0, 0, 0, 0, 2, 0x80, 2, 0xd0, 0, 0, 0, 0]);
        assert_eq!(m[24..], [0, 0, 0, 7, 2, 0x80, 0, 0, 2, 0x80, 2, 0xd0, 0, 0, 0, 0]);
        assert_eq!(set_desktop_size(800, 600, &[]), [251, 0, 3, 0x20, 2, 0x58, 0, 0]);
        // The specification's own examples: "a" pressed, and the right arrow (0xe0 0x4d).
        assert_eq!(qemu_key(0x61, 0x1e, true), [255, 0, 0, 1, 0, 0, 0, 0x61, 0, 0, 0, 0x1e]);
        assert_eq!((qemu_audio(true), qemu_audio(false)), ([255, 1, 0, 0], [255, 1, 0, 1]));
        assert_eq!(qemu_audio_format(3, 2, 48_000), [255, 1, 0, 2, 3, 2, 0, 0, 0xbb, 0x80]);
        assert_eq!(qemu_key(0xff53, 0xcd, false), [255, 0, 0, 0, 0, 0, 0xff, 0x53, 0, 0, 0, 0xcd]);
        assert_eq!(encoding::EXTENDED_CLIPBOARD.to_be_bytes(), [0xc0, 0xa1, 0xe5, 0xce]);
        // A fence: the type, three bytes of padding, the flags, the length, the bytes.
        assert_eq!(super::fence(fence::REQUEST | fence::BLOCK_BEFORE, b"ab"), [248, 0, 0, 0, 0x80, 0, 0, 1, 2, b'a', b'b']);
        assert_eq!(super::fence(0, &[]), [248, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(super::fence(fence::KNOWN, &[7; 64]).len(), 9 + 64);
        // Continuous updates on for 800×600 at 16,8, and off.
        assert_eq!(continuous_updates(true, 16, 8, 800, 600), [150, 1, 0, 16, 0, 8, 3, 0x20, 2, 0x58]);
        assert_eq!(continuous_updates(false, 0, 0, 1, 1), [150, 0, 0, 0, 0, 0, 0, 1, 0, 1]);
    }

    #[test]
    fn pointer_event() {
        assert_eq!(pointer(0b101, 300, 2), [5, 5, 1, 44, 0, 2]);
        // The second mask: "forward" alone, and both with the left button. The first
        // mask's top bit is the marker, whatever came in it.
        assert_eq!(pointer_extended(0, 2, 300, 2), [5, 0x80, 1, 44, 0, 2, 2]);
        assert_eq!(pointer_extended(0x81, 0xff, 1, 2), [5, 0x81, 0, 1, 0, 2, 3]);
        // Motion: nothing, a step each way, and more than the message can say.
        assert_eq!([motion(0), motion(1), motion(-1), motion(40_000), motion(-40_000)], [0x7fff, 0x8000, 0x7ffe, 0xfffe, 0]);
    }

    #[test]
    fn cut_text_is_latin1() {
        assert_eq!(cut_text(b"hi"), [6, 0, 0, 0, 0, 0, 0, 2, b'h', b'i']);
        assert_eq!(latin1("café"), (vec![b'c', b'a', b'f', 0xE9], true));
        assert_eq!(latin1("a€b"), (vec![b'a', b'?', b'b'], false));
    }
}
