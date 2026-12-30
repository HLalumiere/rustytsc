//! The library's surface, read as BGRA pixels.

use remote::Rect;
use spice_sys::surface;

/// How a surface holds a pixel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// 32 bits: B, G, R and a byte that says nothing (a desktop isn't see-through).
    Bgrx,
    /// 16 bits: 5 each of red, green and blue.
    Rgb555,
    /// 16 bits: 5 of red, 6 of green, 5 of blue.
    Rgb565,
}

impl Format {
    /// `SpiceSurfaceFmt`'s; `None` for one no desktop has (masks).
    pub fn of(format: i32) -> Option<Self> {
        match format {
            surface::XRGB32 | surface::ARGB32 => Some(Self::Bgrx),
            surface::RGB555 => Some(Self::Rgb555),
            surface::RGB565 => Some(Self::Rgb565),
            _ => None,
        }
    }

    pub fn bytes(self) -> usize {
        if self == Self::Bgrx { 4 } else { 2 }
    }
}

/// `rect` of a surface whose rows are `stride` bytes apart in `data`: BGRA, rows packed.
/// `None` where it isn't all in there.
pub fn copy(data: &[u8], format: Format, stride: usize, rect: &Rect) -> Option<Vec<u8>> {
    let [x, y, width, height] = [rect.x, rect.y, rect.width, rect.height].map(|v| usize::try_from(v).ok());
    let (x, y, width, height) = (x?, y?, width?, height?);
    let (from, row) = (x.checked_mul(format.bytes())?, width.checked_mul(format.bytes())?);
    if from.checked_add(row)? > stride {
        return None;
    }
    let mut out = Vec::with_capacity(width.checked_mul(height)?.checked_mul(4)?);
    for line in y..y.checked_add(height)? {
        let start = line.checked_mul(stride)?.checked_add(from)?;
        let row = data.get(start..start.checked_add(row)?)?;
        match format {
            Format::Bgrx => out.extend(row.as_chunks::<4>().0.iter().flat_map(|&[b, g, r, _]| [b, g, r, 255])),
            Format::Rgb555 => out.extend(row.as_chunks::<2>().0.iter().flat_map(|p| {
                let p = u16::from_ne_bytes(*p);
                [five(p), five(p >> 5), five(p >> 10), 255]
            })),
            Format::Rgb565 => out.extend(row.as_chunks::<2>().0.iter().flat_map(|p| {
                let p = u16::from_ne_bytes(*p);
                let green = (p >> 5 & 0x3f) as u8;
                [five(p), green << 2 | green >> 4, five(p >> 11), 255]
            })),
        }
    }
    Some(out)
}

/// The low five bits as eight, 31 being 255.
fn five(v: u16) -> u8 {
    let v = (v & 0x1f) as u8;
    v << 3 | v >> 2
}

/// A pointer's shape from the library's R, G, B, A to B, G, R, A.
pub fn swapped(rgba: &[u8]) -> Vec<u8> {
    rgba.as_chunks::<4>().0.iter().flat_map(|&[r, g, b, a]| [b, g, r, a]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_of_a_surface_is_copied_opaque_and_packed() {
        // 3×2 pixels, with 4 bytes at each row's end that are no pixel.
        let mut data = Vec::new();
        for y in 0..2u8 {
            for x in 0..3u8 {
                data.extend([x, y, 7, 0]);
            }
            data.extend([0xee; 4]);
        }
        let rect = Rect { x: 1, y: 0, width: 2, height: 2 };
        assert_eq!(copy(&data, Format::Bgrx, 16, &rect).unwrap(), [1, 0, 7, 255, 2, 0, 7, 255, 1, 1, 7, 255, 2, 1, 7, 255]);
        // Outside, in any direction, is nothing and no panic.
        for (x, y, width, height) in [(3, 0, 2, 1), (0, 1, 1, 2), (-1, 0, 1, 1), (0, -1, 1, 1), (0, 0, i32::MAX, 1), (0, 0, 1, i32::MAX), (0, i32::MAX, 1, 1)] {
            assert_eq!(copy(&data, Format::Bgrx, 16, &Rect { x, y, width, height }), None, "{x},{y} {width}x{height}");
        }
    }

    #[test]
    fn pixels_of_16_bits_keep_black_and_white() {
        let px = |format, v: u16| copy(&v.to_ne_bytes(), format, 2, &Rect { x: 0, y: 0, width: 1, height: 1 }).unwrap();
        assert_eq!((px(Format::Rgb555, 0), px(Format::Rgb555, 0x7fff)), (vec![0, 0, 0, 255], vec![255; 4]));
        assert_eq!((px(Format::Rgb565, 0), px(Format::Rgb565, 0xffff)), (vec![0, 0, 0, 255], vec![255; 4]));
        assert_eq!((px(Format::Rgb555, 0x1f << 10), px(Format::Rgb555, 0x1f << 5)), (vec![0, 0, 255, 255], vec![0, 255, 0, 255]));
        assert_eq!((px(Format::Rgb565, 0x1f << 11), px(Format::Rgb565, 0x3f << 5)), (vec![0, 0, 255, 255], vec![0, 255, 0, 255]));
        assert_eq!((Format::of(32), Format::of(96), Format::of(16), Format::of(80), Format::of(8)), (Some(Format::Bgrx), Some(Format::Bgrx), Some(Format::Rgb555), Some(Format::Rgb565), None));
    }

    #[test]
    fn a_shape_has_its_red_and_blue_put_right() {
        assert_eq!(swapped(&[1, 2, 3, 4, 5, 6, 7, 8]), [3, 2, 1, 4, 7, 6, 5, 8]);
    }
}
