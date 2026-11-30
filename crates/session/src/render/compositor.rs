//! The GPU side of our graphics pipeline: runs each [`GfxFrame`]'s ops on GL. Every GFX
//! surface and cache slot is an RGBA8 texture holding BGRA bytes (as uploads arrive; the
//! final draw swaps red and blue). Fills are scissored clears, copies and cache traffic
//! are framebuffer blits, and after each frame the damaged parts of mapped surfaces are
//! blitted into the desktop texture, which the windows draw from.
//!
//! Every op was validated on the channel thread; rectangles are clipped here again only
//! so that a bug can't make GL read or write outside a texture.

use std::collections::HashMap;

use freerdp::{GfxFrame, GfxOp, Rect};
use glow::HasContext;

use super::{clip_rect, Gpu};

/// A GFX surface on the GPU.
struct Surface {
    tex: glow::Texture,
    size: (u32, u32),
    /// Where it shows on the desktop, once mapped.
    map: Option<Mapping>,
    /// Changed since the last composite (surface coordinates).
    damage: Vec<Rect>,
}

/// A surface's place on the desktop: its top-left `width`×`height` at (`x`, `y`),
/// scaled to `target`.
#[derive(Clone, Copy)]
struct Mapping {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    target: (u32, u32),
}

/// One cache slot's contents.
struct Slot {
    tex: glow::Texture,
}

/// Surfaces, cache slots and the framebuffers used to blit between them.
pub struct Compositor {
    surfaces: HashMap<u16, Surface>,
    cache: HashMap<u16, Slot>,
    /// Scratch framebuffers: textures are attached as needed.
    read: glow::Framebuffer,
    draw: glow::Framebuffer,
    /// Scratch texture for copies within one surface (blits must not overlap).
    temp: Option<(glow::Texture, (u32, u32))>,
}

/// A texture of `w`×`h` RGBA8, filled with `fill` (BGRA bytes as stored).
unsafe fn texture(gl: &glow::Context, w: u32, h: u32) -> Result<glow::Texture, String> {
    let t = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_2D, Some(t));
    gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, w as i32, h as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, None);
    for (p, v) in [
        (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
        (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
        (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
        (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
    ] {
        gl.tex_parameter_i32(glow::TEXTURE_2D, p, v as i32);
    }
    Ok(t)
}

impl Compositor {
    pub(super) unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        Ok(Self { surfaces: HashMap::new(), cache: HashMap::new(), read: gl.create_framebuffer()?, draw: gl.create_framebuffer()?, temp: None })
    }

    /// Free every GL object.
    pub(super) unsafe fn destroy(&mut self, gl: &glow::Context) {
        for (_, s) in self.surfaces.drain() {
            gl.delete_texture(s.tex);
        }
        for (_, s) in self.cache.drain() {
            gl.delete_texture(s.tex);
        }
        if let Some((t, _)) = self.temp.take() {
            gl.delete_texture(t);
        }
        gl.delete_framebuffer(self.read);
        gl.delete_framebuffer(self.draw);
    }

    /// Attach `tex` to the draw framebuffer.
    unsafe fn bind_draw(&self, gl: &glow::Context, tex: glow::Texture) {
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(self.draw));
        gl.framebuffer_texture_2d(glow::DRAW_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
    }

    /// Attach `tex` to the read framebuffer.
    unsafe fn bind_read(&self, gl: &glow::Context, tex: glow::Texture) {
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.read));
        gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
    }

    /// Fill all of `tex` (`w`×`h`) with BGRA bytes `bgra`.
    unsafe fn clear(&self, gl: &glow::Context, tex: glow::Texture, bgra: [u8; 4]) {
        self.bind_draw(gl, tex);
        gl.disable(glow::SCISSOR_TEST);
        let c = |v: u8| f32::from(v) / 255.0;
        gl.clear_color(c(bgra[0]), c(bgra[1]), c(bgra[2]), c(bgra[3]));
        gl.clear(glow::COLOR_BUFFER_BIT);
    }

    /// Copy `r` of `src` to (`x`, `y`) of `dst`, 1:1.
    unsafe fn blit(&self, gl: &glow::Context, src: glow::Texture, r: Rect, dst: glow::Texture, x: i32, y: i32) {
        self.bind_read(gl, src);
        self.bind_draw(gl, dst);
        gl.blit_framebuffer(r.x, r.y, r.x + r.width, r.y + r.height, x, y, x + r.width, y + r.height, glow::COLOR_BUFFER_BIT, glow::NEAREST);
    }
}

impl Gpu {
    /// Run one frame of graphics-pipeline ops and composite what changed into the
    /// desktop texture. Returns the desktop regions that changed. The first frame turns
    /// the GPU pipeline on: from then on [`upload`](Gpu::upload) is ignored.
    pub fn run_gfx(&mut self, frame: &GfxFrame) -> Result<Vec<Rect>, String> {
        self.make_current()?;
        let gl = &self.gl;
        if self.compositor.is_none() {
            self.compositor = Some(unsafe { Compositor::new(gl)? });
        }
        let c = self.compositor.as_mut().expect("just set");
        let mut desktop_damage = Vec::new();
        unsafe {
            for op in &frame.ops {
                match op {
                    GfxOp::Reset { width, height } => {
                        // A new desktop texture, black; every surface starts over white.
                        gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
                        gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, *width as i32, *height as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, None);
                        self.size = (*width, *height);
                        c.clear(gl, self.texture, [0, 0, 0, 0xFF]);
                        for s in c.surfaces.values_mut() {
                            s.damage = vec![Rect { x: 0, y: 0, width: s.size.0 as i32, height: s.size.1 as i32 }];
                        }
                        let ids: Vec<glow::Texture> = c.surfaces.values().map(|s| s.tex).collect();
                        for t in ids {
                            c.clear(gl, t, [0xFF; 4]);
                        }
                        desktop_damage.push(Rect { x: 0, y: 0, width: *width as i32, height: *height as i32 });
                    }
                    GfxOp::Create { id, width, height } => {
                        let tex = texture(gl, *width, *height)?;
                        c.clear(gl, tex, [0xFF; 4]);
                        if let Some(old) = c.surfaces.insert(*id, Surface { tex, size: (*width, *height), map: None, damage: Vec::new() }) {
                            gl.delete_texture(old.tex);
                        }
                    }
                    GfxOp::Delete { id } => {
                        if let Some(s) = c.surfaces.remove(id) {
                            gl.delete_texture(s.tex);
                        }
                    }
                    GfxOp::Map { id, x, y, width, height, target } => {
                        if let Some(s) = c.surfaces.get_mut(id) {
                            s.map = Some(Mapping { x: *x, y: *y, width: *width, height: *height, target: *target });
                            s.damage = vec![Rect { x: 0, y: 0, width: *width as i32, height: *height as i32 }];
                        }
                    }
                    GfxOp::Upload { id, rect, bgra } => {
                        let Some(s) = c.surfaces.get_mut(id) else { continue };
                        let r = clip_rect(*rect, s.size.0, s.size.1);
                        if r != *rect || bgra.len() != r.width as usize * r.height as usize * 4 || r.width == 0 {
                            continue;
                        }
                        gl.bind_texture(glow::TEXTURE_2D, Some(s.tex));
                        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
                        gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
                        gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, r.x, r.y, r.width, r.height, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(bgra));
                        s.damage.push(r);
                    }
                    GfxOp::Fill { id, rects, bgr } => {
                        let Some(s) = c.surfaces.get(id) else { continue };
                        let (tex, size) = (s.tex, s.size);
                        c.bind_draw(gl, tex);
                        gl.enable(glow::SCISSOR_TEST);
                        let f = |v: u8| f32::from(v) / 255.0;
                        gl.clear_color(f(bgr[0]), f(bgr[1]), f(bgr[2]), 1.0);
                        let mut done = Vec::new();
                        for r in rects {
                            let r = clip_rect(*r, size.0, size.1);
                            if r.width == 0 || r.height == 0 {
                                continue;
                            }
                            gl.scissor(r.x, r.y, r.width, r.height);
                            gl.clear(glow::COLOR_BUFFER_BIT);
                            done.push(r);
                        }
                        gl.disable(glow::SCISSOR_TEST);
                        if let Some(s) = c.surfaces.get_mut(id) {
                            s.damage.extend(done);
                        }
                    }
                    GfxOp::Copy { src, dst, rect, to } => {
                        let (Some(s), Some(d)) = (c.surfaces.get(src), c.surfaces.get(dst)) else { continue };
                        let (stex, dtex, ssize, dsize) = (s.tex, d.tex, s.size, d.size);
                        let r = clip_rect(*rect, ssize.0, ssize.1);
                        if r.width == 0 || r.height == 0 {
                            continue;
                        }
                        // Within one surface, go through a scratch texture: blits whose
                        // source and destination overlap are undefined.
                        let (from, at) = if src == dst {
                            let need = (r.width as u32, r.height as u32);
                            if c.temp.is_none_or(|(_, sz)| sz.0 < need.0 || sz.1 < need.1) {
                                if let Some((t, _)) = c.temp.take() {
                                    gl.delete_texture(t);
                                }
                                let sz = (need.0.max(256), need.1.max(256));
                                c.temp = Some((texture(gl, sz.0, sz.1)?, sz));
                            }
                            let tmp = c.temp.expect("just set").0;
                            c.blit(gl, stex, r, tmp, 0, 0);
                            (tmp, Rect { x: 0, y: 0, width: r.width, height: r.height })
                        } else {
                            (stex, r)
                        };
                        let mut done = Vec::new();
                        for &(x, y) in to {
                            let d = clip_rect(Rect { x, y, width: r.width, height: r.height }, dsize.0, dsize.1);
                            if d.width != r.width || d.height != r.height {
                                continue;
                            }
                            c.blit(gl, from, at, dtex, x, y);
                            done.push(d);
                        }
                        if let Some(d) = c.surfaces.get_mut(dst) {
                            d.damage.extend(done);
                        }
                    }
                    GfxOp::ToCache { id, rect, slot } => {
                        let Some(s) = c.surfaces.get(id) else { continue };
                        let r = clip_rect(*rect, s.size.0, s.size.1);
                        if r != *rect || r.width == 0 || r.height == 0 {
                            continue;
                        }
                        let stex = s.tex;
                        let tex = texture(gl, r.width as u32, r.height as u32)?;
                        c.blit(gl, stex, r, tex, 0, 0);
                        if let Some(old) = c.cache.insert(*slot, Slot { tex }) {
                            gl.delete_texture(old.tex);
                        }
                    }
                    GfxOp::FromCache { slot, id, width, height, to } => {
                        let (Some(e), Some(s)) = (c.cache.get(slot), c.surfaces.get(id)) else { continue };
                        let (etex, stex, size) = (e.tex, s.tex, s.size);
                        let src = Rect { x: 0, y: 0, width: *width as i32, height: *height as i32 };
                        let mut done = Vec::new();
                        for &(x, y) in to {
                            let d = clip_rect(Rect { x, y, width: src.width, height: src.height }, size.0, size.1);
                            if d.width != src.width || d.height != src.height {
                                continue;
                            }
                            c.blit(gl, etex, src, stex, x, y);
                            done.push(d);
                        }
                        if let Some(s) = c.surfaces.get_mut(id) {
                            s.damage.extend(done);
                        }
                    }
                    GfxOp::Evict { slot } => {
                        if let Some(e) = c.cache.remove(slot) {
                            gl.delete_texture(e.tex);
                        }
                    }
                }
            }

            // Composite: what changed in mapped surfaces goes to the desktop.
            let (dw, dh) = self.size;
            let mut blits = Vec::new();
            for s in c.surfaces.values_mut() {
                let damage = std::mem::take(&mut s.damage);
                let Some(m) = s.map else { continue };
                if dw == 0 || dh == 0 {
                    continue;
                }
                let (sx, sy) = (m.target.0 as f64 / m.width as f64, m.target.1 as f64 / m.height as f64);
                for r in damage {
                    let r = clip_rect(r, m.width, m.height);
                    if r.width == 0 || r.height == 0 {
                        continue;
                    }
                    let d = Rect {
                        x: m.x + (r.x as f64 * sx).floor() as i32,
                        y: m.y + (r.y as f64 * sy).floor() as i32,
                        width: (r.width as f64 * sx).ceil() as i32,
                        height: (r.height as f64 * sy).ceil() as i32,
                    };
                    blits.push((s.tex, r, d, m.target != (m.width, m.height)));
                }
            }
            for (tex, r, d, scaled) in blits {
                c.bind_read(gl, tex);
                c.bind_draw(gl, self.texture);
                let filter = if scaled { glow::LINEAR } else { glow::NEAREST };
                gl.blit_framebuffer(r.x, r.y, r.x + r.width, r.y + r.height, d.x, d.y, d.x + d.width, d.y + d.height, glow::COLOR_BUFFER_BIT, filter);
                let d = clip_rect(d, dw, dh);
                if d.width > 0 && d.height > 0 {
                    desktop_damage.push(d);
                }
            }
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
        if !desktop_damage.is_empty() {
            self.mips_stale = true;
        }
        Ok(desktop_damage)
    }
}
