//! Server pointer shapes in the form Wayland wants: premultiplied ARGB8888 (B, G, R, A
//! bytes in memory), plus which shape is showing.

use std::sync::Arc;

use freerdp::PointerImage;

/// One decoded server cursor.
#[derive(Debug, PartialEq, Eq)]
pub struct CursorImage {
    pub width: u32,
    pub height: u32,
    pub hotspot_x: u32,
    pub hotspot_y: u32,
    /// `width * height * 4` bytes, premultiplied alpha.
    pub argb: Vec<u8>,
}

impl CursorImage {
    /// The image `k` times smaller each way (each pixel the average of a k x k block;
    /// premultiplied, so averaging is right), hotspot included. `k` of 0 or 1: a copy.
    pub fn shrunk(&self, k: u32) -> CursorImage {
        if k <= 1 {
            return CursorImage { width: self.width, height: self.height, hotspot_x: self.hotspot_x, hotspot_y: self.hotspot_y, argb: self.argb.clone() };
        }
        let (w, h) = (self.width.div_ceil(k).max(1), self.height.div_ceil(k).max(1));
        let mut argb = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let (mut sum, mut n) = ([0u32; 4], 0u32);
                for sy in y * k..((y + 1) * k).min(self.height) {
                    for sx in x * k..((x + 1) * k).min(self.width) {
                        let i = ((sy * self.width + sx) * 4) as usize;
                        for c in 0..4 {
                            sum[c] += u32::from(self.argb[i + c]);
                        }
                        n += 1;
                    }
                }
                let o = ((y * w + x) * 4) as usize;
                for c in 0..4 {
                    argb[o + c] = (sum[c] / n.max(1)) as u8;
                }
            }
        }
        CursorImage { width: w, height: h, hotspot_x: self.hotspot_x / k, hotspot_y: self.hotspot_y / k, argb }
    }

    /// Premultiply a FreeRDP shape. `None` for an empty (undecodable) shape or one whose
    /// buffer doesn't match its size.
    pub fn from_pointer(img: &PointerImage<'_>) -> Option<Self> {
        let len = img.width as usize * img.height as usize * 4;
        if len == 0 || img.bgra.len() != len {
            return None;
        }
        let mut argb = img.bgra.to_vec();
        for px in argb.chunks_exact_mut(4) {
            let a = px[3] as u32;
            for c in &mut px[..3] {
                *c = ((*c as u32 * a + 127) / 255) as u8;
            }
        }
        Some(Self { width: img.width, height: img.height, hotspot_x: img.hotspot_x, hotspot_y: img.hotspot_y, argb })
    }

    /// For `--debug=cursor`: the pixels by kind (transparent, opaque black, opaque white,
    /// other opaque, partly transparent), and the shape drawn in characters (`.`, `#`,
    /// `o`, `+`, `:` in that order), at most 32 × 32.
    pub fn describe(&self) -> String {
        let kind = |px: &[u8]| match (px[3], px[0].max(px[1]).max(px[2]), px[0].min(px[1]).min(px[2])) {
            (0, _, _) => 0,
            (255, 0, _) => 1,
            (255, _, 255) => 2,
            (255, _, _) => 3,
            _ => 4,
        };
        let mut counts = [0usize; 5];
        for px in self.argb.chunks_exact(4) {
            counts[kind(px)] += 1;
        }
        let mut out = format!("{}x{} hotspot {},{}; transparent {}, black {}, white {}, other {}, partial {}", self.width, self.height, self.hotspot_x, self.hotspot_y, counts[0], counts[1], counts[2], counts[3], counts[4]);
        for y in 0..self.height.min(32) {
            out.push_str("
  ");
            for x in 0..self.width.min(32) {
                let i = ((y * self.width + x) * 4) as usize;
                out.push(['.', '#', 'o', '+', ':'][kind(&self.argb[i..i + 4])]);
            }
        }
        out
    }

    /// Every pixel is fully transparent (web pages hide the cursor this way, e.g. a
    /// video player when idle). Shown as no cursor: WSLg turns a fully transparent cursor
    /// into a black square.
    pub fn is_invisible(&self) -> bool {
        self.argb.chunks_exact(4).all(|px| px[3] == 0)
    }
}

/// What the local pointer should look like over the session window.
#[derive(Debug, Clone, Default)]
pub enum CursorShape {
    /// The compositor's default arrow.
    #[default]
    Default,
    Hidden,
    Image(Arc<CursorImage>),
}

#[cfg(test)]
mod tests {
    #[test]
    fn cursors_shrink_by_whole_blocks() {
        let img = super::CursorImage { width: 4, height: 2, hotspot_x: 3, hotspot_y: 1, argb: [[0u8, 0, 0, 0], [255; 4], [255; 4], [255; 4], [0; 4], [255; 4], [255; 4], [255; 4]].concat() };
        let s = img.shrunk(2);
        assert_eq!((s.width, s.height, s.hotspot_x, s.hotspot_y), (2, 1, 1, 0));
        assert_eq!(s.argb, [[127u8, 127, 127, 127], [255; 4]].concat());
        assert_eq!(img.shrunk(1), img);
    }

    use super::*;

    #[test]
    fn premultiplies_and_rejects_bad_sizes() {
        let bgra = [200, 100, 50, 128, 10, 20, 30, 255, 99, 99, 99, 0, 0, 0, 0, 0];
        let img = PointerImage { width: 2, height: 2, hotspot_x: 1, hotspot_y: 0, bgra: &bgra, source: Default::default() };
        let c = CursorImage::from_pointer(&img).unwrap();
        assert_eq!(&c.argb[..4], &[100, 50, 25, 128]);
        assert_eq!(&c.argb[4..8], &[10, 20, 30, 255]);
        assert_eq!(&c.argb[8..12], &[0, 0, 0, 0]);
        assert_eq!((c.hotspot_x, c.hotspot_y), (1, 0));
        assert!(CursorImage::from_pointer(&PointerImage { width: 3, ..img }).is_none());
        assert!(CursorImage::from_pointer(&PointerImage { width: 0, height: 0, bgra: &[], ..img }).is_none());
        assert!(!c.is_invisible());
        let clear = [0u8; 16];
        assert!(CursorImage::from_pointer(&PointerImage { bgra: &clear, ..img }).unwrap().is_invisible());
        // Premultiplied: half-transparent, opaque other, transparent, transparent.
        assert_eq!(c.describe(), "2x2 hotspot 1,0; transparent 2, black 0, white 0, other 1, partial 1
  :+
  ..");
    }
}
