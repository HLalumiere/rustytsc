//! What the pseudo-encodings bring (the community specification): the pointer's shape,
//! the desktop's size and screens, the keyboard's lights, and the table of what the
//! server has confirmed, which every message of an extension is checked against before
//! it is sent.
use crate::client::encoding;
use crate::error::{protocol, Result};

/// The pseudo-encodings we ask for, after the encodings. The pointer's two
/// ([`encoding::CURSOR_ALPHA`], [`encoding::CURSOR`]) go before these, unless the
/// pointer is left to the server to draw (`Options::cursor`).
pub const PSEUDO: &[i32] = &[
    encoding::LAST_RECT,
    encoding::DESKTOP_SIZE,
    encoding::EXTENDED_DESKTOP_SIZE,
    encoding::QEMU_KEY,
    encoding::LED_STATE,
    encoding::EXTENDED_CLIPBOARD,
    encoding::FENCE,
    encoding::CONTINUOUS_UPDATES,
    encoding::POINTER_MOTION,
    encoding::EXTENDED_MOUSE_BUTTONS,
];

/// The longest side of a pointer's shape we take (the protocol's own limit, 65535, is
/// 16 GiB of shape).
pub const MAX_CURSOR_SIDE: u16 = 1024;

/// The pointer's shape: BGRA with straight (not premultiplied) alpha, rows packed, and
/// the pixel of it that points. A shape of no pixels is no pointer: the server hides it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    pub width: u16,
    pub height: u16,
    pub hot_x: u16,
    pub hot_y: u16,
    pub bgra: Vec<u8>,
}

impl Cursor {
    fn new(width: u16, height: u16, hot: (u16, u16), bgra: Vec<u8>) -> Self {
        // The text doesn't say the pointing pixel is one of the shape's: it is made one.
        Self { width, height, hot_x: hot.0.min(width.saturating_sub(1)), hot_y: hot.1.min(height.saturating_sub(1)), bgra }
    }

    /// "Cursor Pseudo-encoding": pixels in our format, then a bit for each, rows from
    /// the top, each row from a new byte, the leftmost pixel in the highest bit: 1 for
    /// a pixel that is part of the shape.
    pub(crate) fn classic(width: u16, height: u16, hot: (u16, u16), pixels: &[u8], mask: &[u8]) -> Self {
        let (w, row) = (usize::from(width), usize::from(width).div_ceil(8));
        let mut bgra = pixels.to_vec();
        for (i, [.., a]) in bgra.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i % w, i / w);
            *a = if mask[y * row + x / 8] >> (7 - x % 8) & 1 == 1 { 0xff } else { 0 };
        }
        Self::new(width, height, hot, bgra)
    }

    /// "Cursor With Alpha Pseudo-encoding": red, green, blue and alpha, the colours
    /// already multiplied by the alpha.
    pub(crate) fn alpha(width: u16, height: u16, hot: (u16, u16), rgba: &[u8]) -> Self {
        let mut bgra = Vec::with_capacity(rgba.len());
        for &[r, g, b, alpha] in rgba.as_chunks().0 {
            let a = u32::from(alpha);
            let straight = |c: u8| (u32::from(c) * 255 + a / 2).checked_div(a).map_or(0, |v| v.min(255) as u8);
            bgra.extend_from_slice(&[straight(b), straight(g), straight(r), alpha]);
        }
        Self::new(width, height, hot, bgra)
    }

    /// The bytes a mask of this size has.
    pub(crate) fn mask_bytes(width: u16, height: u16) -> usize {
        usize::from(width).div_ceil(8) * usize::from(height)
    }
}

/// A shape of this size is one we take.
pub(crate) fn check_cursor(width: u16, height: u16) -> Result<()> {
    if width > MAX_CURSOR_SIDE || height > MAX_CURSOR_SIDE {
        return protocol(format!("a pointer shape of {width}×{height} pixels, where {MAX_CURSOR_SIDE} a side is the most we take"));
    }
    Ok(())
}

/// One screen of the desktop ("ExtendedDesktopSize Pseudo-encoding"): a part of the
/// framebuffer that the server shows, or would have the client show, as a monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Screen {
    /// The screen's number: the same for as long as the screen exists, given by the
    /// side that made it.
    pub id: u32,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    /// Bits no text gives a meaning yet: kept as they came, zero for a new screen.
    pub flags: u32,
}

/// Who changed the desktop's size or screens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// The server, or it answers a request for the whole picture.
    Server,
    /// We, with SetDesktopSize.
    Us,
    /// Another client of the same server.
    Other,
}

/// What became of our SetDesktopSize.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// The server's settings don't allow it.
    Prohibited,
    OutOfResources,
    /// The screens we asked for aren't a layout the server can have.
    InvalidLayout,
    /// Passed on (to a guest system, say): another layout follows if it took.
    Forwarded,
    /// A status no text describes.
    Failed(u16),
}

/// The desktop's size and screens, as the server reports them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub cause: Cause,
    /// `Done` unless `cause` is `Us`. Anything else: our request didn't take, and the
    /// size and the screens below aren't taken for the desktop's.
    pub outcome: Outcome,
    pub width: u16,
    pub height: u16,
    pub screens: Vec<Screen>,
}

/// The keyboard's lights on the server ("LED State Pseudo-encoding").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Leds {
    pub scroll: bool,
    pub num: bool,
    pub caps: bool,
}

/// What the server has confirmed. A server ignores what it doesn't know, so an
/// extension's messages go out only once the server has shown it has the extension;
/// each of them checks here first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Confirmed {
    /// An ExtendedDesktopSize rectangle came: SetDesktopSize may be sent.
    pub desktop_size: bool,
    /// QEMU's extended key event: keys may go out by their scancodes.
    pub key_codes: bool,
    /// The Extended Clipboard, and what the server takes of it.
    pub clipboard: Option<crate::clipboard::Caps>,
    /// A ServerFence came: fences of ours may be sent.
    pub fence: bool,
    /// An EndOfContinuousUpdates came: EnableContinuousUpdates may be sent.
    pub continuous: bool,
    /// The server takes PointerEvents with a second mask: "forward" may be sent.
    pub extended_buttons: bool,
    /// The server has sound (QEMU's audio), and was asked for it.
    pub audio: bool,
}

/// Screens a desktop of this size can have: each inside it, each number once.
pub(crate) fn check_screens(width: u16, height: u16, screens: &[Screen]) -> std::result::Result<(), String> {
    if screens.len() > 255 {
        return Err(format!("{} screens, where 255 are the most", screens.len()));
    }
    for (i, s) in screens.iter().enumerate() {
        if u32::from(s.x) + u32::from(s.width) > u32::from(width) || u32::from(s.y) + u32::from(s.height) > u32::from(height) {
            return Err(format!("a screen of {}×{} at {},{}, outside its {width}×{height} desktop", s.width, s.height, s.x, s.y));
        }
        if screens[..i].iter().any(|other| other.id == s.id) {
            return Err(format!("two screens numbered {}", s.id));
        }
    }
    Ok(())
}

impl Screen {
    pub(crate) fn parse(b: &[u8; 16]) -> Self {
        let be16 = |at: usize| u16::from_be_bytes([b[at], b[at + 1]]);
        let be32 = |at: usize| u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
        Self { id: be32(0), x: be16(4), y: be16(6), width: be16(8), height: be16(10), flags: be32(12) }
    }
    pub(crate) fn bytes(&self) -> [u8; 16] {
        let mut b = [0; 16];
        b[..4].copy_from_slice(&self.id.to_be_bytes());
        for (i, v) in [self.x, self.y, self.width, self.height].into_iter().enumerate() {
            b[4 + i * 2..6 + i * 2].copy_from_slice(&v.to_be_bytes());
        }
        b[12..].copy_from_slice(&self.flags.to_be_bytes());
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_classic_shape_is_its_pixels_where_the_mask_has_a_one() {
        // 9×2: two bytes of mask a row, the leftmost pixel in the highest bit.
        let pixels: Vec<u8> = (0..18).flat_map(|i| [i, 100 + i, 200 + i, 0]).collect();
        let mask = [0b1010_0000, 0b1000_0000, 0b0000_0001, 0b0000_0000];
        let c = Cursor::classic(9, 2, (3, 1), &pixels, &mask);
        assert_eq!((c.width, c.height, c.hot_x, c.hot_y), (9, 2, 3, 1));
        let shown: Vec<usize> = c.bgra.as_chunks::<4>().0.iter().enumerate().filter(|(_, p)| p[3] == 0xff).map(|(i, _)| i).collect();
        assert_eq!(shown, [0, 2, 8, 9 + 7]);
        assert!(c.bgra.as_chunks::<4>().0.iter().enumerate().all(|(i, p)| p[..3] == [i as u8, 100 + i as u8, 200 + i as u8] && (p[3] == 0 || p[3] == 0xff)));
        assert_eq!(Cursor::mask_bytes(9, 2), 4);
        assert_eq!(Cursor::mask_bytes(8, 3), 3);
    }

    #[test]
    fn an_alpha_shape_gets_its_colours_back_from_under_the_alpha() {
        // Red, green, blue, alpha on the wire; opaque, half, a quarter and none.
        let rgba = [10, 20, 30, 255, 100, 50, 0, 128, 64, 64, 64, 64, 9, 9, 9, 0];
        let c = Cursor::alpha(2, 2, (0, 0), &rgba);
        assert_eq!(c.bgra, [30, 20, 10, 255, 0, 100, 199, 128, 255, 255, 255, 64, 0, 0, 0, 0]);
        // A colour above its alpha (not a premultiplied one) stays within a byte.
        assert_eq!(Cursor::alpha(1, 1, (0, 0), &[200, 0, 0, 100]).bgra, [0, 0, 255, 100]);
    }

    #[test]
    fn the_pointing_pixel_is_one_of_the_shape() {
        let c = Cursor::alpha(2, 1, (7, 7), &[0; 8]);
        assert_eq!((c.hot_x, c.hot_y), (1, 0));
        // No shape: no pointer.
        let none = Cursor::classic(0, 0, (5, 5), &[], &[]);
        assert_eq!((none.width, none.hot_x, none.hot_y, none.bgra.len()), (0, 0, 0, 0));
        assert!(check_cursor(1024, 1024).is_ok());
        assert!(check_cursor(1025, 1).is_err());
    }

    #[test]
    fn a_screen_is_sixteen_bytes() {
        let s = Screen { id: 0x0102_0304, x: 5, y: 6, width: 0x0708, height: 9, flags: 0x8000_0001 };
        assert_eq!(s.bytes(), [1, 2, 3, 4, 0, 5, 0, 6, 7, 8, 0, 9, 0x80, 0, 0, 1]);
        assert_eq!(Screen::parse(&s.bytes()), s);
    }

    #[test]
    fn screens_lie_inside_their_desktop_each_with_its_own_number() {
        let s = |id, x, width| Screen { id, x, y: 0, width, height: 10, flags: 0 };
        assert!(check_screens(30, 10, &[s(1, 0, 10), s(2, 10, 20), s(3, 5, 10)]).is_ok());
        assert_eq!(check_screens(30, 10, &[s(1, 11, 20)]).unwrap_err(), "a screen of 20×10 at 11,0, outside its 30×10 desktop");
        assert_eq!(check_screens(30, 9, &[s(1, 0, 20)]).unwrap_err(), "a screen of 20×10 at 0,0, outside its 30×9 desktop");
        assert_eq!(check_screens(30, 10, &[s(4, 0, 10), s(4, 10, 10)]).unwrap_err(), "two screens numbered 4");
        assert!(check_screens(30, 10, &[]).is_ok());
    }
}
