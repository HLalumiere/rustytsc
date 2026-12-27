//! Server pointer shapes in the form Wayland wants: premultiplied ARGB8888 (B, G, R, A
//! bytes in memory), plus which shape is showing.

use std::collections::HashMap;
use std::sync::Arc;

use remote::{PointerImage, PointerUpdate};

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
        for [colour @ .., a] in argb.as_chunks_mut::<4>().0 {
            let a = *a as u32;
            for c in colour {
                *c = ((*c as u32 * a + 127) / 255) as u8;
            }
        }
        Some(Self { width: img.width, height: img.height, hotspot_x: img.hotspot_x, hotspot_y: img.hotspot_y, argb })
    }

    /// For `--debug=cursor`: the pixels by kind (transparent, opaque black, opaque white,
    /// other opaque, partly transparent), and the shape drawn in characters (`.`, `#`,
    /// `o`, `+`, `:` in that order), at most 32 × 32.
    pub fn describe(&self) -> String {
        let kind = |&[b, g, r, a]: &[u8; 4]| match (a, b.max(g).max(r), b.min(g).min(r)) {
            (0, _, _) => 0,
            (255, 0, _) => 1,
            (255, _, 255) => 2,
            (255, _, _) => 3,
            _ => 4,
        };
        let mut counts = [0usize; 5];
        let pixels = self.argb.as_chunks().0;
        for px in pixels {
            counts[kind(px)] += 1;
        }
        let mut out = format!("{}x{} hotspot {},{}; transparent {}, black {}, white {}, other {}, partial {}", self.width, self.height, self.hotspot_x, self.hotspot_y, counts[0], counts[1], counts[2], counts[3], counts[4]);
        for y in 0..self.height.min(32) {
            out.push_str("
  ");
            for x in 0..self.width.min(32) {
                let i = (y * self.width + x) as usize;
                out.push(['.', '#', 'o', '+', ':'][kind(&pixels[i])]);
            }
        }
        out
    }

    /// Every pixel is fully transparent (web pages hide the cursor this way, e.g. a
    /// video player when idle). Shown as no cursor: WSLg turns a fully transparent cursor
    /// into a black square.
    pub fn is_invisible(&self) -> bool {
        self.argb.as_chunks::<4>().0.iter().all(|px| px[3] == 0)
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

/// Most server cursor shapes kept. A module's own cache bounds them already (FreeRDP's
/// pointer cache does); this only guards against a server that never frees.
const MAX_CURSORS: usize = 512;

/// The server's pointer shapes by the module's ids, ready to show: a module's glue
/// hands it every pointer update and forwards what comes back.
#[derive(Default)]
pub struct Shapes {
    by_id: HashMap<u64, Arc<CursorImage>>,
}

impl Shapes {
    /// Cache new shapes; the shape to show, when the update changes it. A shape that
    /// failed to decode shows the default arrow rather than nothing. Server-side moves
    /// are ignored: Wayland clients can't warp the pointer.
    pub fn update(&mut self, update: PointerUpdate<'_>) -> Option<CursorShape> {
        let shape = match update {
            PointerUpdate::New { id, image } => {
                let room = self.by_id.len() < MAX_CURSORS;
                let decoded = CursorImage::from_pointer(&image);
                if crate::flags::debug("cursor") {
                    let s = image.source;
                    let what = match &decoded {
                        Some(c) => c.describe(),
                        None => "not decoded: the default arrow shows for it".to_string(),
                    };
                    eprintln!("cursor: {:.1} s: new {id}: sent {}x{}, {} bpp, masks {} + {} bytes{}; {what}", crate::flags::elapsed(), s.width, s.height, s.xor_bpp, s.xor_len, s.and_len, if room { "" } else { ", no room left (default arrow)" });
                }
                if let Some(c) = decoded.filter(|_| room) {
                    self.by_id.insert(id, Arc::new(c));
                }
                return None;
            }
            PointerUpdate::Free { id } => {
                self.by_id.remove(&id);
                return None;
            }
            PointerUpdate::Set { id } => {
                let shape = match self.by_id.get(&id) {
                    Some(c) if c.is_invisible() => CursorShape::Hidden,
                    Some(c) => CursorShape::Image(c.clone()),
                    None => CursorShape::Default,
                };
                if crate::flags::debug("cursor") {
                    let what = match &shape {
                        CursorShape::Hidden => "fully transparent: hidden",
                        CursorShape::Image(_) => "shown",
                        CursorShape::Default => "not cached: the default arrow",
                    };
                    eprintln!("cursor: {:.1} s: show {id}, {what}", crate::flags::elapsed());
                }
                shape
            }
            PointerUpdate::Hidden => {
                if crate::flags::debug("cursor") {
                    eprintln!("cursor: {:.1} s: the server hides the pointer", crate::flags::elapsed());
                }
                CursorShape::Hidden
            }
            PointerUpdate::Default => {
                if crate::flags::debug("cursor") {
                    eprintln!("cursor: {:.1} s: the server's default pointer (the local arrow)", crate::flags::elapsed());
                }
                CursorShape::Default
            }
            PointerUpdate::Position { .. } => return None,
        };
        Some(shape)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn shapes_are_kept_shown_and_freed() {
        let bgra = [255u8; 16];
        let image = PointerImage { width: 2, height: 2, hotspot_x: 1, hotspot_y: 0, bgra: &bgra, source: Default::default() };
        let mut shapes = Shapes::default();
        // A new shape shows nothing by itself; showing it does.
        assert!(shapes.update(PointerUpdate::New { id: 7, image }).is_none());
        assert!(matches!(shapes.update(PointerUpdate::Set { id: 7 }), Some(CursorShape::Image(c)) if c.hotspot_x == 1));
        assert!(matches!(shapes.update(PointerUpdate::Hidden), Some(CursorShape::Hidden)));
        assert!(matches!(shapes.update(PointerUpdate::Default), Some(CursorShape::Default)));
        assert!(shapes.update(PointerUpdate::Position { x: 1, y: 2 }).is_none());
        // A shape that is all transparent hides the pointer; one never sent, or freed,
        // shows the arrow.
        let clear = [0u8; 16];
        assert!(shapes.update(PointerUpdate::New { id: 8, image: PointerImage { bgra: &clear, ..image } }).is_none());
        assert!(matches!(shapes.update(PointerUpdate::Set { id: 8 }), Some(CursorShape::Hidden)));
        assert!(shapes.update(PointerUpdate::Free { id: 7 }).is_none());
        assert!(matches!(shapes.update(PointerUpdate::Set { id: 7 }), Some(CursorShape::Default)));
        assert!(matches!(shapes.update(PointerUpdate::Set { id: 99 }), Some(CursorShape::Default)));
        // One that doesn't decode isn't kept.
        assert!(shapes.update(PointerUpdate::New { id: 9, image: PointerImage { width: 3, ..image } }).is_none());
        assert!(matches!(shapes.update(PointerUpdate::Set { id: 9 }), Some(CursorShape::Default)));
    }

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
