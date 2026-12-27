//! The local copy of the remote desktop, shared between FreeRDP's paint thread (which
//! writes damaged regions) and the Wayland thread (which copies them into shm buffers).
//!
//! A module that sends the picture as steps for the GPU has its desktop on the GPU, and
//! only a size here. Without the GPU, the steps a plain desktop is made of are run on
//! the pixels here instead ([`Desktop::draw`]), and shown as any picture is then.

use remote::Frame;
use remote::Rect;
use remote::{GfxFrame, GfxOp};

/// Above this many pending rectangles they collapse into their bounding box: copying a
/// few extra pixels is cheaper than tracking hundreds of tiny rects. The tab's frames
/// list as many at most, which the app holds them to.
const MAX_RECTS: usize = hostproto::MAX_DAMAGE;

/// Tightly packed BGRA pixels (stride = width * 4) plus the regions changed since the
/// Wayland side last took them.
#[derive(Default)]
pub struct Desktop {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    damage: Vec<Rect>,
    /// The surface whose steps are drawn on `pixels` ([`Desktop::draw`]).
    surface: Option<u16>,
    /// Video's halved colours are made full size with the brightness as a guide, as
    /// the GPU does on [`crate::render::Gpu::set_guided`].
    pub guided: bool,
}

impl Desktop {
    /// Copy a FreeRDP frame's damaged regions in. A size change reallocates and marks
    /// everything damaged. Rects are clipped to the frame; an empty damage list copies
    /// nothing. Returns true if anything is now pending.
    pub fn update(&mut self, f: &Frame<'_>) -> bool {
        let full = Rect { x: 0, y: 0, width: f.width as i32, height: f.height as i32 };
        if (f.width, f.height) != (self.width, self.height) || self.pixels.len() != f.width as usize * f.height as usize * 4 {
            self.width = f.width;
            self.height = f.height;
            self.pixels = vec![0; f.width as usize * f.height as usize * 4];
            self.damage.clear();
            copy_rect(f.data, f.stride, &mut self.pixels, f.width as usize * 4, full);
            add_damage(&mut self.damage, full);
            return true;
        }
        for r in f.damage {
            if let Some(r) = clip(*r, f.width, f.height) {
                copy_rect(f.data, f.stride, &mut self.pixels, f.width as usize * 4, r);
                add_damage(&mut self.damage, r);
            }
        }
        !self.damage.is_empty()
    }

    /// Before the first paint: make a black `width`×`height` desktop, all damaged, so a
    /// window can map at the right size. Does nothing once a frame has arrived.
    pub fn reset(&mut self, width: u32, height: u32) {
        if self.width == 0 || self.height == 0 {
            self.width = width;
            self.height = height;
            self.pixels = vec![0; width as usize * height as usize * 4];
            self.damage = vec![Rect { x: 0, y: 0, width: width as i32, height: height as i32 }];
        }
    }

    /// The graphics pipeline draws the desktop on the GPU: only its size is kept here
    /// (no pixels), for input mapping and window sizing.
    pub fn set_size(&mut self, width: u32, height: u32) {
        self.width = width;
        self.height = height;
        self.pixels = Vec::new();
        self.damage.clear();
    }

    /// Draw a frame of steps on the pixels here, for a session without the GPU: the
    /// steps a plain desktop is made of (one opaque surface as large as the desktop,
    /// shown whole and unscaled; pixels, fills and copies inside it), as our RFB crate
    /// sends them. Any other step is an error, and leaves a desktop drawn this way
    /// without pixels as the graphics pipeline's are ([`Desktop::gpu_only`]): only the
    /// GPU can show it. (Pixels that came as whole frames, [`Desktop::update`], are
    /// left as they are: they aren't these steps' to spoil.)
    pub fn draw(&mut self, frame: &GfxFrame) -> Result<(), String> {
        let drawn = frame.ops.iter().try_for_each(|op| self.step(op));
        if drawn.is_err() && self.surface.is_some() {
            self.pixels = Vec::new();
            self.damage.clear();
            self.surface = None;
        }
        drawn
    }

    fn step(&mut self, op: &GfxOp) -> Result<(), String> {
        let (w, h) = (self.width as usize, self.height as usize);
        let inside = |r: &Rect| -> Result<(usize, usize, usize, usize), String> {
            let ok = r.x >= 0 && r.y >= 0 && r.width > 0 && r.height > 0;
            if !ok || (r.x + r.width) as usize > w || (r.y + r.height) as usize > h {
                return Err(format!("a step outside the {w}x{h} desktop"));
            }
            Ok((r.x as usize, r.y as usize, r.width as usize, r.height as usize))
        };
        let ours = |id: &u16| self.surface == Some(*id);
        match op {
            GfxOp::Reset { width, height } => {
                self.set_size(*width, *height);
                self.surface = None;
            }
            // White, as a new surface is.
            GfxOp::Create { id, width, height, alpha: false } if self.surface.is_none() && w > 0 && h > 0 && (*width, *height) == (self.width, self.height) => {
                self.pixels = vec![0xff; w * h * 4];
                self.damage = vec![Rect { x: 0, y: 0, width: w as i32, height: h as i32 }];
                self.surface = Some(*id);
            }
            GfxOp::Map { id, x: 0, y: 0, width, height, target } if ours(id) && (*width, *height) == (self.width, self.height) && target == &(*width, *height) => {}
            GfxOp::Upload { id, rect, bgra } if ours(id) => {
                let (x, y, rw, rh) = inside(rect)?;
                if bgra.len() != rw * rh * 4 {
                    return Err(format!("{} bytes of pixels for {rw}x{rh}", bgra.len()));
                }
                for row in 0..rh {
                    let at = ((y + row) * w + x) * 4;
                    self.pixels[at..at + rw * 4].copy_from_slice(&bgra[row * rw * 4..(row + 1) * rw * 4]);
                }
                add_damage(&mut self.damage, *rect);
            }
            // A picture's planes, made pixels as the GPU would.
            GfxOp::UploadPlanes { id, rect, yuv, planes } if ours(id) => {
                let (x, y, rw, rh) = inside(rect)?;
                let made = if self.guided && planes.video_halved() { planes.to_bgra_guided(rw, rh, yuv) } else { planes.to_bgra(rw, rh, yuv) };
                let Some(bgra) = made else {
                    return Err(format!("{} bytes of planes for {rw}x{rh}", yuv.len()));
                };
                for row in 0..rh {
                    let at = ((y + row) * w + x) * 4;
                    self.pixels[at..at + rw * 4].copy_from_slice(&bgra[row * rw * 4..(row + 1) * rw * 4]);
                }
                add_damage(&mut self.damage, *rect);
            }
            GfxOp::Fill { id, rects, bgra } if ours(id) => {
                for rect in rects {
                    let (x, y, rw, rh) = inside(rect)?;
                    for row in y..y + rh {
                        let at = (row * w + x) * 4;
                        self.pixels[at..at + rw * 4].as_chunks_mut().0.fill(*bgra);
                    }
                    add_damage(&mut self.damage, *rect);
                }
            }
            GfxOp::Copy { src, dst, rect, to } if src == dst && ours(src) => {
                let (x, y, rw, rh) = inside(rect)?;
                for &(tx, ty) in to {
                    let target = Rect { x: tx, y: ty, ..*rect };
                    let (tx, ty, ..) = inside(&target)?;
                    // The two may overlap: in the order that reads each row before it is
                    // written over.
                    let mut row = |row: usize| {
                        let from = ((y + row) * w + x) * 4;
                        self.pixels.copy_within(from..from + rw * 4, ((ty + row) * w + tx) * 4);
                    };
                    if ty > y {
                        (0..rh).rev().for_each(&mut row);
                    } else {
                        (0..rh).for_each(&mut row);
                    }
                    add_damage(&mut self.damage, target);
                }
            }
            _ => return Err("a step only the GPU draws".into()),
        }
        Ok(())
    }

    /// True if `pixels` holds the whole desktop: not before the first frame, nor once
    /// the graphics pipeline has it ([`Desktop::set_size`]).
    pub fn has_pixels(&self) -> bool {
        self.width > 0 && self.height > 0 && self.pixels.len() == self.width as usize * self.height as usize * 4
    }

    /// True if the graphics pipeline has the desktop: there is a size but no pixels, so
    /// only the GPU can show it.
    pub fn gpu_only(&self) -> bool {
        self.width > 0 && self.height > 0 && self.pixels.is_empty()
    }

    /// True if graphics frames draw the desktop, here ([`Desktop::draw`]) or on the GPU,
    /// rather than pictures that come as they are ([`Desktop::update`]).
    pub fn by_steps(&self) -> bool {
        self.surface.is_some() || self.gpu_only()
    }

    /// Take the regions changed since the last call.
    pub fn take_damage(&mut self) -> Vec<Rect> {
        std::mem::take(&mut self.damage)
    }

    /// Copy `r` (already clipped to this desktop) into `dst`, which has the same size
    /// and stride `dst_stride`.
    pub fn copy_to(&self, dst: &mut [u8], dst_stride: usize, r: Rect) {
        copy_rect(&self.pixels, self.width as usize * 4, dst, dst_stride, r);
    }
}

/// Add `r` to a damage list, collapsing to the bounding box past [`MAX_RECTS`]. A
/// rectangle already covered by one listed adds nothing, and the listed ones it covers
/// go: the same rectangle damaged frame after frame (video, a scaled tab's whole view)
/// stays one entry, so what is read or copied for the list isn't counted many times.
pub fn add_damage(list: &mut Vec<Rect>, r: Rect) {
    if list.iter().any(|l| contains(*l, r)) {
        return;
    }
    list.retain(|l| !contains(r, *l));
    if list.len() >= MAX_RECTS {
        let b = list.iter().copied().fold(r, union);
        list.clear();
        list.push(b);
    } else {
        list.push(r);
    }
}

/// Whether any rectangle of `damage` reaches into `view`.
pub fn touches(damage: &[Rect], view: Rect) -> bool {
    damage.iter().any(|r| r.x < view.x + view.width && view.x < r.x + r.width && r.y < view.y + view.height && view.y < r.y + r.height)
}

/// Whether `outer` covers all of `inner` (an empty `inner` counts as covered).
fn contains(outer: Rect, inner: Rect) -> bool {
    inner.width <= 0
        || inner.height <= 0
        || (outer.x <= inner.x && outer.y <= inner.y && inner.x + inner.width <= outer.x + outer.width && inner.y + inner.height <= outer.y + outer.height)
}

/// Smallest rect containing both.
fn union(a: Rect, b: Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    let r = (a.x + a.width).max(b.x + b.width);
    let bt = (a.y + a.height).max(b.y + b.height);
    Rect { x, y, width: r - x, height: bt - y }
}

/// Intersect `r` with a `w`×`h` area; `None` if nothing is left.
pub fn clip(r: Rect, w: u32, h: u32) -> Option<Rect> {
    let x0 = r.x.max(0);
    let y0 = r.y.max(0);
    let x1 = r.x.saturating_add(r.width).min(w as i32);
    let y1 = r.y.saturating_add(r.height).min(h as i32);
    (x1 > x0 && y1 > y0).then(|| Rect { x: x0, y: y0, width: x1 - x0, height: y1 - y0 })
}

/// Copy a 32-bit-pixel rectangle between two buffers. `r` must lie inside both, which
/// the callers ensure by clipping; out-of-range rows panic rather than corrupt memory.
fn copy_rect(src: &[u8], src_stride: usize, dst: &mut [u8], dst_stride: usize, r: Rect) {
    let (x, w) = (r.x as usize * 4, r.width as usize * 4);
    for row in r.y as usize..(r.y + r.height) as usize {
        let s = row * src_stride + x;
        let d = row * dst_stride + x;
        dst[d..d + w].copy_from_slice(&src[s..s + w]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect { x, y, width, height }
    }

    /// A 4×3 frame whose pixel (x, y) has all bytes equal to 10*y + x, with stride padding.
    fn source(stride: usize) -> Vec<u8> {
        let mut v = vec![0xEE; stride * 3];
        for y in 0..3 {
            for x in 0..4 {
                v[y * stride + x * 4..][..4].fill((10 * y + x) as u8);
            }
        }
        v
    }

    #[test]
    fn damage_touches_a_view_only_by_overlapping_it() {
        let view = rect(1920, 0, 1920, 1080);
        assert!(touches(&[rect(0, 0, 10, 10), rect(3000, 500, 4, 4)], view));
        // Next to it, on either side, or nothing at all.
        assert!(!touches(&[rect(0, 0, 1920, 1080), rect(1920, 1080, 100, 100)], view));
        assert!(!touches(&[], view));
        assert!(touches(&[rect(1919, 1079, 2, 2)], view));
    }

    #[test]
    fn first_frame_copies_everything_then_only_damage() {
        let src = source(20);
        let mut d = Desktop::default();
        let f = Frame { data: &src, stride: 20, width: 4, height: 3, damage: &[], decode: None };
        assert!(d.update(&f));
        assert_eq!(d.take_damage(), vec![rect(0, 0, 4, 3)]);
        assert_eq!(d.pixels[(2 * 4 + 3) * 4], 23);

        let mut src2 = src.clone();
        src2[20 + 4] = 99; // pixel (1,1)
        src2[0] = 77; // pixel (0,0), not damaged
        let dmg = [rect(1, 1, 1, 1), rect(-5, -5, 2, 2), rect(3, 2, 10, 10)];
        let f = Frame { data: &src2, stride: 20, width: 4, height: 3, damage: &dmg, decode: None };
        assert!(d.update(&f));
        assert_eq!(d.take_damage(), vec![rect(1, 1, 1, 1), rect(3, 2, 1, 1)]);
        assert_eq!(d.pixels[(4 + 1) * 4], 99);
        assert_eq!(d.pixels[0], 0, "undamaged pixels stay");
        assert!(!d.update(&Frame { data: &src2, stride: 20, width: 4, height: 3, damage: &[], decode: None }));
    }

    fn steps(ops: Vec<GfxOp>) -> GfxFrame {
        GfxFrame { ops, ..GfxFrame::default() }
    }

    /// A 4×3 desktop made as a module makes it: the size, a surface, the surface shown.
    fn made() -> Desktop {
        let mut d = Desktop::default();
        let first = vec![GfxOp::Reset { width: 4, height: 3 }, GfxOp::Create { id: 7, width: 4, height: 3, alpha: false }, GfxOp::Map { id: 7, x: 0, y: 0, width: 4, height: 3, target: (4, 3) }];
        d.draw(&steps(first)).unwrap();
        d
    }

    #[test]
    fn steps_draw_on_the_pixels_without_the_gpu() {
        let mut d = made();
        // White, all of it to show.
        assert!(d.has_pixels() && d.pixels.iter().all(|b| *b == 0xff));
        assert_eq!(d.take_damage(), vec![rect(0, 0, 4, 3)]);
        // Pixels, a fill, and a copy that overlaps its source: each marks what it drew.
        let row: Vec<u8> = (1..=3u8).flat_map(|v| [v, v, v, 0xff]).collect();
        d.draw(&steps(vec![GfxOp::Upload { id: 7, rect: rect(0, 0, 3, 1), bgra: row }])).unwrap();
        assert_eq!(d.take_damage(), vec![rect(0, 0, 3, 1)]);
        d.draw(&steps(vec![GfxOp::Fill { id: 7, rects: vec![rect(1, 2, 2, 1)], bgra: [9, 9, 9, 0xff] }, GfxOp::Copy { src: 7, dst: 7, rect: rect(0, 0, 3, 1), to: vec![(1, 0)] }])).unwrap();
        assert_eq!(d.take_damage(), vec![rect(1, 2, 2, 1), rect(1, 0, 3, 1)]);
        let firsts: Vec<u8> = d.pixels.as_chunks::<4>().0.iter().map(|p| p[0]).collect();
        assert_eq!(firsts, [1, 1, 2, 3, 0xff, 0xff, 0xff, 0xff, 0xff, 9, 9, 0xff]);
        // A new size: no pixels until its surface is made.
        d.draw(&steps(vec![GfxOp::Reset { width: 2, height: 2 }])).unwrap();
        assert!(d.gpu_only());
        d.draw(&steps(vec![GfxOp::Create { id: 1, width: 2, height: 2, alpha: false }])).unwrap();
        assert!(d.has_pixels() && d.pixels.len() == 16);
    }

    /// Review 2026-12-26 #12: which desktops a picture is held for.
    #[test]
    fn frames_draw_a_desktop_or_pictures_do() {
        let mut d = Desktop::default();
        d.reset(4, 3);
        assert!(!d.by_steps(), "black, before the first picture");
        assert!(d.update(&Frame { data: &source(16), stride: 16, width: 4, height: 3, damage: &[rect(0, 0, 4, 3)], decode: None }));
        assert!(!d.by_steps());
        let mut d = made();
        assert!(d.by_steps());
        // Between a new size and its surface, too.
        d.draw(&steps(vec![GfxOp::Reset { width: 2, height: 2 }])).unwrap();
        assert!(d.by_steps());
    }

    #[test]
    fn a_copy_over_itself_takes_the_picture_as_it_was() {
        let (w, h) = (9i32, 8i32);
        let mut d = Desktop::default();
        d.draw(&steps(vec![GfxOp::Reset { width: 9, height: 8 }, GfxOp::Create { id: 7, width: 9, height: 8, alpha: false }])).unwrap();
        let start: Vec<u8> = (0..w * h).flat_map(|i| [i as u8, 1, 2, 0xff]).collect();
        let r = rect(2, 2, 4, 3);
        // Every place it fits, those over it among them; then on from there to another.
        for (x, y) in (0..=h - r.height).flat_map(|y| (0..=w - r.width).map(move |x| (x, y))) {
            let to = vec![(x, y), (3, 1)];
            let mut want = start.clone();
            for &(tx, ty) in &to {
                let was = want.clone();
                for (cx, cy) in (0..r.height).flat_map(|cy| (0..r.width).map(move |cx| (cx, cy))) {
                    let at = |x: i32, y: i32| ((y * w + x) * 4) as usize;
                    want[at(tx + cx, ty + cy)..][..4].copy_from_slice(&was[at(r.x + cx, r.y + cy)..][..4]);
                }
            }
            d.draw(&steps(vec![GfxOp::Upload { id: 7, rect: rect(0, 0, w, h), bgra: start.clone() }, GfxOp::Copy { src: 7, dst: 7, rect: r, to }])).unwrap();
            assert!(d.pixels == want, "to {x},{y}");
        }
    }

    #[test]
    fn a_pictures_planes_are_made_pixels_without_the_gpu() {
        // Two by two, one colour sample for all four: grey, then towards blue.
        let planes = remote::Planes { across: 2, down: 2, colours: remote::Colours::Jpeg };
        let mut d = made();
        d.take_damage();
        d.draw(&steps(vec![GfxOp::UploadPlanes { id: 7, rect: rect(1, 1, 2, 2), yuv: vec![100, 100, 100, 100, 128, 128], planes }])).unwrap();
        assert_eq!(d.take_damage(), vec![rect(1, 1, 2, 2)]);
        let at = |d: &Desktop, x: usize, y: usize| d.pixels[(y * 4 + x) * 4..][..4].to_vec();
        assert_eq!((at(&d, 1, 1), at(&d, 2, 2), at(&d, 0, 0), at(&d, 3, 1)), (vec![100, 100, 100, 255], vec![100, 100, 100, 255], vec![255; 4], vec![255; 4]));
        d.draw(&steps(vec![GfxOp::UploadPlanes { id: 7, rect: rect(1, 1, 2, 2), yuv: vec![100, 100, 100, 100, 178, 128], planes }])).unwrap();
        assert_eq!(at(&d, 2, 1), remote::Planes::to_bgra(&planes, 1, 1, &[100, 178, 128]).unwrap());
        // Planes of another size than their rectangle's: the desktop is the GPU's.
        assert!(d.draw(&steps(vec![GfxOp::UploadPlanes { id: 7, rect: rect(1, 1, 2, 2), yuv: vec![0; 5], planes }])).is_err());
        assert!(d.gpu_only() && d.take_damage().is_empty());
    }

    #[test]
    fn videos_halved_colours_are_guided_by_the_brightness_when_asked() {
        // Four by two of video: dark on the left, bright on the right, a colour sample
        // to each side.
        let video = remote::Planes { across: 2, down: 2, colours: remote::Colours::Video { hd: true, full: true } };
        let yuv = [[30, 30, 220, 220].repeat(2).as_slice(), &[200, 90], &[90, 200]].concat();
        let drawn = |guided: bool, planes: remote::Planes| {
            let mut d = made();
            d.guided = guided;
            d.draw(&steps(vec![GfxOp::UploadPlanes { id: 7, rect: rect(0, 0, 4, 2), yuv: yuv.clone(), planes }])).unwrap();
            (0..2).flat_map(|y| d.pixels[y * 16..][..16].to_vec()).collect::<Vec<u8>>()
        };
        let (plain, guided) = (video.to_bgra(4, 2, &yuv).unwrap(), video.to_bgra_guided(4, 2, &yuv).unwrap());
        assert_ne!(plain, guided);
        assert_eq!((drawn(false, video), drawn(true, video)), (plain, guided));
        // A still picture's planes, and colours that are all there, are left alone.
        let jpeg = remote::Planes { colours: remote::Colours::Jpeg, ..video };
        assert_eq!(drawn(true, jpeg), jpeg.to_bgra(4, 2, &yuv).unwrap());
    }

    #[test]
    fn steps_only_the_gpu_draws_leave_the_desktop_to_it() {
        let outside = GfxOp::Fill { id: 7, rects: vec![rect(3, 2, 2, 1)], bgra: [0; 4] };
        let short = GfxOp::Upload { id: 7, rect: rect(0, 0, 2, 2), bgra: vec![0; 15] };
        let other = GfxOp::Fill { id: 8, rects: vec![rect(0, 0, 1, 1)], bgra: [0; 4] };
        let second = GfxOp::Create { id: 8, width: 4, height: 3, alpha: false };
        let scaled = GfxOp::Map { id: 7, x: 0, y: 0, width: 4, height: 3, target: (8, 6) };
        let video = GfxOp::Video { id: 7, parts: Vec::new(), rects: vec![rect(0, 0, 1, 1)], filter: false };
        let cached = GfxOp::ToCache { id: 7, rect: rect(0, 0, 1, 1), slot: 0 };
        let far = GfxOp::Copy { src: 7, dst: 7, rect: rect(0, 0, 2, 2), to: vec![(3, 2)] };
        for op in [outside, short, other, second, scaled, video, cached, far] {
            let mut d = made();
            assert!(d.draw(&steps(vec![op])).is_err());
            // As a desktop of the graphics pipeline: a size, and nothing to show here.
            assert!(d.gpu_only() && d.take_damage().is_empty());
        }
        // A surface that isn't the desktop's size, or before there is one.
        let mut d = Desktop::default();
        assert!(d.draw(&steps(vec![GfxOp::Create { id: 0, width: 4, height: 3, alpha: false }])).is_err());
        assert!(d.draw(&steps(vec![GfxOp::Reset { width: 4, height: 3 }, GfxOp::Create { id: 0, width: 16, height: 16, alpha: false }])).is_err());
        assert!(d.draw(&steps(vec![GfxOp::Reset { width: 4, height: 3 }, GfxOp::Create { id: 0, width: 4, height: 3, alpha: true }])).is_err());
        // Pixels that came as a whole frame aren't a surface's: a step for one draws
        // nothing on them, and takes nothing from them.
        let src = source(16);
        let mut d = Desktop::default();
        assert!(d.update(&Frame { data: &src, stride: 16, width: 4, height: 3, damage: &[], decode: None }));
        assert!(d.draw(&steps(vec![GfxOp::Fill { id: 0, rects: vec![rect(0, 0, 1, 1)], bgra: [0; 4] }])).is_err());
        assert!(d.has_pixels() && d.pixels[(2 * 4 + 3) * 4] == 23);
    }

    /// What real servers sent (the RFB crate's recorded streams), drawn here step by
    /// step: the picture the crate's own canvas ends on, to the byte.
    #[test]
    fn the_recorded_streams_draw_the_same_without_the_gpu() {
        let all = rfb::replay::recorded();
        assert!(all.len() >= 9, "{} streams", all.len());
        for r in &all {
            let mut d = Desktop::default();
            let (_, end) = rfb::replay::frames(&r.data, &r.opts, |frame| d.draw(frame));
            assert!(end.is_ok(), "{}: {end:?}", r.name);
            assert_eq!((d.width as usize, d.height as usize), r.size, "{}", r.name);
            let theirs = rfb::replay::replay(&r.data, &r.opts);
            assert_eq!(theirs.sha256(), r.sha256, "{}", r.name);
            assert!(d.pixels == theirs.canvas.bgra, "{}: another picture than the crate's canvas", r.name);
        }
    }

    #[test]
    fn pixels_only_until_the_graphics_pipeline_has_the_desktop() {
        let mut d = Desktop::default();
        assert!(!d.has_pixels() && !d.gpu_only());
        d.reset(4, 3);
        assert!(d.has_pixels() && !d.gpu_only());
        d.set_size(8, 6);
        assert!(!d.has_pixels() && d.gpu_only());
        let src = source(20);
        d.update(&Frame { data: &src, stride: 20, width: 4, height: 3, damage: &[], decode: None });
        assert!(d.has_pixels() && !d.gpu_only());
    }

    #[test]
    fn many_rects_collapse() {
        let mut l = Vec::new();
        for i in 0..MAX_RECTS as i32 + 1 {
            add_damage(&mut l, rect(i, 0, 1, 1));
        }
        assert_eq!(l, vec![rect(0, 0, MAX_RECTS as i32 + 1, 1)]);
    }

    #[test]
    fn covered_rects_are_listed_once() {
        let mut l = Vec::new();
        // The same rectangle frame after frame: one entry.
        for _ in 0..100 {
            add_damage(&mut l, rect(0, 0, 1280, 720));
        }
        assert_eq!(l, vec![rect(0, 0, 1280, 720)]);
        // Inside it: nothing new.
        add_damage(&mut l, rect(10, 10, 5, 5));
        assert_eq!(l, vec![rect(0, 0, 1280, 720)]);
        // Elsewhere: kept apart; one covering both replaces them.
        add_damage(&mut l, rect(2000, 0, 10, 10));
        assert_eq!(l, vec![rect(0, 0, 1280, 720), rect(2000, 0, 10, 10)]);
        add_damage(&mut l, rect(0, 0, 2010, 720));
        assert_eq!(l, vec![rect(0, 0, 2010, 720)]);
        // Overlapping without covering: both stay.
        add_damage(&mut l, rect(2000, 700, 100, 100));
        assert_eq!(l.len(), 2);
    }

    #[test]
    fn clip_edges() {
        assert_eq!(clip(rect(0, 0, 0, 5), 10, 10), None);
        assert_eq!(clip(rect(9, 9, 5, 5), 10, 10), Some(rect(9, 9, 1, 1)));
        assert_eq!(clip(rect(10, 0, 5, 5), 10, 10), None);
        assert_eq!(clip(rect(i32::MAX - 1, 0, i32::MAX, 1), 10, 10), None);
    }
}
