//! PIXEL_FORMAT (RFC 6143, 7.4): how a pixel's bytes hold its colour.
use crate::error::{protocol, Result};

/// The 16 bytes of a PIXEL_FORMAT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelFormat {
    pub bits_per_pixel: u8,
    pub depth: u8,
    pub big_endian: bool,
    pub true_colour: bool,
    pub red_max: u16,
    pub green_max: u16,
    pub blue_max: u16,
    pub red_shift: u8,
    pub green_shift: u8,
    pub blue_shift: u8,
}

impl PixelFormat {
    /// The one format we ask for, whatever the server's own: 32 bits a pixel, little-endian,
    /// eight bits a colour with blue lowest, so a pixel's bytes are B, G, R and one unused:
    /// what the compositor takes (`remote::GfxOp::Upload`), with nothing to convert.
    pub const BGRX: PixelFormat = PixelFormat {
        bits_per_pixel: 32,
        depth: 24,
        big_endian: false,
        true_colour: true,
        red_max: 255,
        green_max: 255,
        blue_max: 255,
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };
    /// Bytes of one pixel of [`Self::BGRX`].
    pub const BYTES: usize = 4;

    /// From its 16 bytes. A server's own format is only read, never used (we set ours
    /// before the first update), but it must be one the protocol allows.
    pub fn parse(b: &[u8; 16]) -> Result<Self> {
        let f = PixelFormat {
            bits_per_pixel: b[0],
            depth: b[1],
            big_endian: b[2] != 0,
            true_colour: b[3] != 0,
            red_max: u16::from_be_bytes([b[4], b[5]]),
            green_max: u16::from_be_bytes([b[6], b[7]]),
            blue_max: u16::from_be_bytes([b[8], b[9]]),
            red_shift: b[10],
            green_shift: b[11],
            blue_shift: b[12],
        };
        if !matches!(f.bits_per_pixel, 8 | 16 | 32) {
            return protocol(format!("its pixel format has {} bits per pixel (8, 16 or 32 are allowed)", f.bits_per_pixel));
        }
        if f.depth == 0 || f.depth > f.bits_per_pixel {
            return protocol(format!("its pixel format has a depth of {} in {} bits per pixel", f.depth, f.bits_per_pixel));
        }
        Ok(f)
    }

    /// Its 16 bytes (the padding zero).
    pub fn bytes(&self) -> [u8; 16] {
        let mut b = [0; 16];
        b[0] = self.bits_per_pixel;
        b[1] = self.depth;
        b[2] = self.big_endian as u8;
        b[3] = self.true_colour as u8;
        b[4..6].copy_from_slice(&self.red_max.to_be_bytes());
        b[6..8].copy_from_slice(&self.green_max.to_be_bytes());
        b[8..10].copy_from_slice(&self.blue_max.to_be_bytes());
        b[10] = self.red_shift;
        b[11] = self.green_shift;
        b[12] = self.blue_shift;
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ours_is_bgrx_on_the_wire() {
        // RFC 6143, 7.4: bits-per-pixel, depth, big-endian-flag, true-colour-flag, the
        // three maxima, the three shifts, three bytes of padding.
        assert_eq!(PixelFormat::BGRX.bytes(), [32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
        assert_eq!(PixelFormat::parse(&PixelFormat::BGRX.bytes()).unwrap(), PixelFormat::BGRX);
    }

    #[test]
    fn a_servers_own_format_is_read() {
        // 16 bits, big-endian, 5-6-5.
        let f = PixelFormat::parse(&[16, 16, 1, 1, 0, 31, 0, 63, 0, 31, 11, 5, 0, 9, 9, 9]).unwrap();
        assert_eq!((f.bits_per_pixel, f.depth, f.big_endian, f.true_colour), (16, 16, true, true));
        assert_eq!((f.red_max, f.green_max, f.blue_max), (31, 63, 31));
        assert_eq!((f.red_shift, f.green_shift, f.blue_shift), (11, 5, 0));
    }

    #[test]
    fn sizes_the_protocol_doesnt_allow_are_refused() {
        for bad in [[24, 24, 0, 1], [0, 0, 0, 1], [32, 33, 0, 1], [8, 0, 0, 0]] {
            let mut b = PixelFormat::BGRX.bytes();
            b[..4].copy_from_slice(&bad);
            assert!(PixelFormat::parse(&b).is_err(), "{bad:?}");
        }
    }
}
