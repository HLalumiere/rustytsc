//! The GPU side of our graphics pipeline: runs each [`GfxFrame`]'s ops on GL. Every GFX
//! surface and cache slot is an RGBA8 texture holding BGRA bytes (as uploads arrive; the
//! final draw swaps red and blue). Fills are scissored clears, copies and cache traffic
//! are framebuffer blits, and after each frame the damaged parts of mapped surfaces are
//! blitted into the desktop texture, which the windows draw from.
//!
//! Every op was validated on the channel thread; rectangles are clipped here again only
//! so that a bug can't make GL read or write outside a texture.

use std::collections::{HashMap, HashSet};

use remote::{GfxFrame, GfxOp, Rect};
use glow::HasContext;

use super::{clear_errors, clip_rect, gl_error, texture_fits, video, Gpu};

/// A GFX surface on the GPU.
struct Surface {
    tex: glow::Texture,
    size: (u32, u32),
    /// Where it shows on the desktop, once mapped.
    map: Option<Mapping>,
    /// Changed since the last composite (surface coordinates).
    damage: Vec<Rect>,
    /// RemoteApp: the remote window it shows, once mapped to one.
    window: Option<u64>,
    /// When it was mapped to that window (later mappings win), and whether the server
    /// has drawn into it since it was created.
    mapped_at: u64,
    painted: bool,
    /// How much of it shows the window, and whether that is still a copy of the window's
    /// picture before it, the server not having drawn here yet.
    shows: (u32, u32),
    copied: bool,
    /// The graphics frame that last drew into it (see `Compositor::frames`).
    painted_in: u64,
    /// ARGB: its alpha counts (else it is opaque, whatever the bytes say).
    alpha: bool,
    /// The YUV 4:4:4 planes its video is combined in, once it has some.
    planes: Option<video::Planes>,
}

impl Surface {
    unsafe fn delete(self, gl: &glow::Context) {
        gl.delete_texture(self.tex);
        if let Some(p) = self.planes {
            p.delete(gl);
        }
    }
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

/// Video with a colour for each two by two pixels, as [`video::Video::halve`] gives it.
const SCREEN: remote::Planes = remote::Planes { across: 2, down: 2, colours: remote::Colours::Screen };

/// One cache slot's contents.
struct Slot {
    tex: glow::Texture,
    /// The texture's size: a store of the same size reuses it.
    size: (u32, u32),
}

/// Full-viewport quad for the video passes.
pub(super) const YUV_VERTEX: &str = "#version 300 es
void main() {
    vec2 p = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1));
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}";

/// A picture's own planes to BGRA bytes ([`GfxOp::UploadPlanes`]): the brightness of
/// each pixel as it is, the two colour values from planes that may hold one for every
/// second pixel, filled in by the sampler (a colour between two samples is their mean
/// by distance; past the plane's last sample, that sample's; `shift` is where video's
/// samples stand, [`remote::Planes::shift`]), then
/// [`remote::Planes::conversion`]'s matrix. The same arithmetic as
/// [`remote::Planes::to_bgra`], which the tests and a session without a GPU use.
/// With `guide` (not 0), the brightness guides the colours as in
/// [`remote::Planes::to_bgra_guided`]: the four samples around the pixel are read one
/// by one, and each counts by its distance times 1 / (1 + (d / guide)²), d being the
/// pixel's brightness less the brightness where the sample stands (read between the
/// pixels by the sampler; `edge` is the middle of the picture's last pixel, `pixel`
/// one pixel of the brightness texture).
const PLANES_FRAGMENT: &str = "#version 300 es
precision highp float;
uniform sampler2D ytex;
uniform sampler2D utex;
uniform sampler2D vtex;
uniform ivec2 origin;
uniform vec2 samples;
uniform vec2 shift;
uniform vec2 last;
uniform vec2 texel;
uniform vec2 edge;
uniform vec2 pixel;
uniform float guide;
uniform mat3 matrix;
uniform vec3 offset;
out vec4 color;
vec3 weighed(ivec2 s, float near, float y) {
    vec2 stands = clamp((vec2(s) + 0.5 - shift) / samples, vec2(0.5), edge);
    float d = (y - texture(ytex, stands * pixel).r) / guide;
    return near / (1.0 + d * d) * vec3(texelFetch(utex, s, 0).r, texelFetch(vtex, s, 0).r, 1.0);
}
void main() {
    vec2 p = gl_FragCoord.xy - vec2(origin);
    float y = texelFetch(ytex, ivec2(p), 0).r;
    vec2 c = clamp(p * samples + shift, vec2(0.5), last);
    vec2 uv;
    if (guide > 0.0) {
        vec2 f = fract(c - 0.5);
        ivec2 a = ivec2(c - 0.5);
        ivec2 b = min(a + 1, ivec2(last));
        vec3 sum = weighed(a, (1.0 - f.x) * (1.0 - f.y), y) + weighed(ivec2(b.x, a.y), f.x * (1.0 - f.y), y)
            + weighed(ivec2(a.x, b.y), (1.0 - f.x) * f.y, y) + weighed(b, f.x * f.y, y);
        uv = sum.xy / sum.z;
    } else {
        uv = vec2(texture(utex, c * texel).r, texture(vtex, c * texel).r);
    }
    vec3 rgb = clamp(matrix * (vec3(y, uv) - offset), 0.0, 1.0);
    color = vec4(rgb.b, rgb.g, rgb.r, 1.0);
}";

/// Writes alpha only (with the colour mask), from a single-channel texture holding
/// the values of the rectangle drawn.
const ALPHA_FRAGMENT: &str = "#version 300 es
precision highp float;
uniform sampler2D atex;
uniform ivec2 origin;
out vec4 color;
void main() {
    color = vec4(0.0, 0.0, 0.0, texelFetch(atex, ivec2(gl_FragCoord.xy) - origin, 0).r);
}";

/// `--debug=frames`: how long the GPU takes to make a picture's colours, the draw alone
/// (everything before it finished first, which a session otherwise never waits for).
struct Timed(Option<std::time::Instant>);

impl Timed {
    unsafe fn start(gl: &glow::Context) -> Self {
        Self(crate::flags::debug("frames").then(|| {
            gl.finish();
            std::time::Instant::now()
        }))
    }

    unsafe fn end(self, gl: &glow::Context, r: Rect, how: &str) {
        if let Some(began) = self.0 {
            gl.finish();
            eprintln!("frames: colours of {}x{} made in {} us, {how}", r.width, r.height, began.elapsed().as_micros());
        }
    }
}

/// The alpha pass: its program and a scratch texture for the values.
struct AlphaPass {
    program: glow::Program,
    origin: Option<glow::UniformLocation>,
    values: glow::Texture,
    size: (u32, u32),
}

/// The planes pass: its program, a scratch texture for the brightness and two for the
/// colour values (read between their samples, or one by one with the brightness
/// between its own as a guide), each as large as the largest picture so far.
struct PlanesPass {
    program: glow::Program,
    origin: Option<glow::UniformLocation>,
    samples: Option<glow::UniformLocation>,
    shift: Option<glow::UniformLocation>,
    last: Option<glow::UniformLocation>,
    texel: Option<glow::UniformLocation>,
    edge: Option<glow::UniformLocation>,
    pixel: Option<glow::UniformLocation>,
    guide: Option<glow::UniformLocation>,
    matrix: Option<glow::UniformLocation>,
    offset: Option<glow::UniformLocation>,
    luma: glow::Texture,
    chroma: [glow::Texture; 2],
    luma_size: (u32, u32),
    chroma_size: (u32, u32),
}

/// What [`Compositor::draw_video`] draws with.
struct With<'a> {
    gl: &'a glow::Context,
    vao: glow::VertexArray,
    import: Option<&'a video::Import>,
    /// The largest texture.
    max: u32,
}

/// Surfaces, cache slots and the framebuffers used to blit between them.
pub struct Compositor {
    /// Video's halved colours are made full size with the brightness as a guide
    /// ([`Gpu::set_guided`]).
    guided: bool,
    video: Option<video::Video>,
    planes: Option<PlanesPass>,
    alpha: Option<AlphaPass>,
    surfaces: HashMap<u16, Surface>,
    cache: HashMap<u16, Slot>,
    /// Scratch framebuffers: textures are attached as needed.
    read: glow::Framebuffer,
    draw: glow::Framebuffer,
    /// Scratch texture for copies within one surface (blits must not overlap).
    temp: Option<(glow::Texture, (u32, u32))>,
    /// Counts window mappings, to order them.
    mappings: u64,
    /// Counts graphics frames run.
    frames: u64,
    /// RemoteApp: the windows whose picture the last graphics frame changed (drew into
    /// a surface of theirs, mapped another, deleted one, reset).
    window_changed: HashSet<u64>,
    /// Of those, the ones that changed whole (a surface mapped, deleted or replaced, a
    /// reset); the others changed only in `window_damage`.
    window_whole: HashSet<u64>,
    /// RemoteApp: what the last graphics frame drew into each window's surfaces
    /// (surface pixels).
    window_damage: HashMap<u64, Vec<Rect>>,
}

/// A texture of `w`×`h` RGBA8 (at most `max` each way). Err if the GPU can't make it
/// (too large, out of memory): drawn into, it would only show black.
unsafe fn texture(gl: &glow::Context, w: u32, h: u32, max: u32) -> Result<glow::Texture, String> {
    texture_fits(w, h, max, "a graphics surface")?;
    let t = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_2D, Some(t));
    clear_errors(gl);
    gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, w as i32, h as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
    if let Some(e) = gl_error(gl) {
        gl.delete_texture(t);
        return Err(format!("a {w}x{h} texture: {e}"));
    }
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

/// Give `t` a plane of `size` (one byte a pixel) to put a picture's in, and bind it. One
/// the GPU couldn't make is an error, not a plane that shows black.
unsafe fn scratch_plane(gl: &glow::Context, t: glow::Texture, size: (u32, u32)) -> Result<(), String> {
    gl.bind_texture(glow::TEXTURE_2D, Some(t));
    clear_errors(gl);
    gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::R8 as i32, size.0 as i32, size.1 as i32, 0, glow::RED, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
    gl_error(gl).map_or(Ok(()), |e| Err(format!("a {}x{} plane: {e}", size.0, size.1)))
}

impl Compositor {
    pub(super) unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        Ok(Self { surfaces: HashMap::new(), cache: HashMap::new(), read: gl.create_framebuffer()?, draw: gl.create_framebuffer()?, temp: None, guided: false, video: None, planes: None, alpha: None, mappings: 0, frames: 0, window_changed: HashSet::new(), window_whole: HashSet::new(), window_damage: HashMap::new() })
    }

    pub(super) fn set_guided(&mut self, on: bool) {
        self.guided = on;
    }

    /// Free every GL object.
    pub(super) unsafe fn destroy(&mut self, gl: &glow::Context) {
        for (_, s) in self.surfaces.drain() {
            s.delete(gl);
        }
        for (_, s) in self.cache.drain() {
            gl.delete_texture(s.tex);
        }
        if let Some((t, _)) = self.temp.take() {
            gl.delete_texture(t);
        }
        if let Some(a) = self.alpha.take() {
            gl.delete_program(a.program);
            gl.delete_texture(a.values);
        }
        if let Some(v) = self.video.take() {
            v.destroy(gl);
        }
        if let Some(p) = self.planes.take() {
            gl.delete_program(p.program);
            for t in [p.luma, p.chroma[0], p.chroma[1]] {
                gl.delete_texture(t);
            }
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

    /// Decoded pictures into surface `id`'s planes, and `rects` of those into its pixels
    /// ([`GfxOp::Video`]).
    unsafe fn draw_video(&mut self, with: &With<'_>, id: u16, parts: &[remote::VideoPart], rects: &[Rect], filter: bool) -> Result<(), String> {
        let &With { gl, vao, import, max } = with;
        let Some(s) = self.surfaces.get_mut(&id) else { return Ok(()) };
        let (dst, size) = (s.tex, s.size);
        let inside = |r: &Rect| r.width > 0 && r.height > 0 && clip_rect(*r, size.0, size.1) == *r;
        if !parts.iter().flat_map(|p| &p.rects).chain(rects).all(inside) {
            return Ok(());
        }
        // Taken out while they are drawn into.
        let planes = match s.planes.take() {
            Some(p) => p,
            None => {
                let p = video::Planes::new(gl, size, max)?;
                for t in [p.luma, p.colours] {
                    self.clear(gl, t, [0; 4]);
                }
                p
            }
        };
        let mut v = match self.video.take() {
            Some(v) => v,
            None => video::Video::new(gl)?,
        };
        let mut done = v.combine(gl, vao, import, &planes, parts);
        for r in rects {
            if done.is_err() {
                break;
            }
            // Video with halved colours, for the brightness to guide them. (A rectangle
            // from an odd pixel on doesn't begin with a whole square.)
            if self.guided && !filter && parts.iter().all(|p| p.part == remote::Part::Luma) && r.x % 2 == 0 && r.y % 2 == 0 {
                done = self.planes_for(gl, (r.width as u32, r.height as u32), SCREEN).and_then(|(luma, chroma)| v.halve(gl, vao, &planes, *r, luma, chroma));
                if done.is_ok() {
                    self.run_planes(gl, vao, dst, *r, SCREEN);
                }
            } else {
                self.bind_draw(gl, dst);
                let timed = Timed::start(gl);
                v.convert(gl, vao, &planes, *r, filter);
                timed.end(gl, *r, if filter { "all there, the mean of four undone" } else { "as they came" });
            }
        }
        self.video = Some(v);
        if let Some(s) = self.surfaces.get_mut(&id) {
            s.planes = Some(planes);
            s.damage.extend_from_slice(rects);
        }
        done
    }

    /// Make pixels of a picture's planes (`yuv`: `r`'s brightness, then its two colour
    /// planes at `kind`'s size, rows packed; checked by the caller) in `r` of `dst`,
    /// guided by the brightness where that is asked for and they are video's, halved.
    unsafe fn draw_planes(&mut self, gl: &glow::Context, vao: glow::VertexArray, dst: glow::Texture, r: Rect, yuv: &[u8], kind: remote::Planes) -> Result<(), String> {
        let (w, h) = (r.width as u32, r.height as u32);
        let (cw, ch) = kind.chroma(w as usize, h as usize);
        let (cw, ch) = (cw as u32, ch as u32);
        let (brightness, chroma) = self.planes_for(gl, (w, h), kind)?;
        let (luma, colour) = ((w * h) as usize, (cw * ch) as usize);
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
        let parts = [(brightness, (w, h), &yuv[..luma]), (chroma[0], (cw, ch), &yuv[luma..luma + colour]), (chroma[1], (cw, ch), &yuv[luma + colour..])];
        for (i, (t, size, bytes)) in parts.into_iter().enumerate() {
            gl.active_texture(glow::TEXTURE0 + i as u32);
            gl.bind_texture(glow::TEXTURE_2D, Some(t));
            gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, size.0 as i32, size.1 as i32, glow::RED, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(bytes)));
        }
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
        self.run_planes(gl, vao, dst, r, kind);
        Ok(())
    }

    /// The planes pass, made if it isn't yet: its textures for the brightness of a picture
    /// of `size` and for its two colour planes at `kind`'s size, large enough.
    unsafe fn planes_for(&mut self, gl: &glow::Context, size: (u32, u32), kind: remote::Planes) -> Result<(glow::Texture, [glow::Texture; 2]), String> {
        let (w, h) = size;
        let (cw, ch) = kind.chroma(w as usize, h as usize);
        let (cw, ch) = (cw as u32, ch as u32);
        if self.planes.is_none() {
            let program = super::program(gl, YUV_VERTEX, PLANES_FRAGMENT)?;
            gl.use_program(Some(program));
            for (i, name) in ["ytex", "utex", "vtex"].iter().enumerate() {
                if let Some(loc) = gl.get_uniform_location(program, name) {
                    gl.uniform_1_i32(Some(&loc), i as i32);
                }
            }
            let at = |name: &str| gl.get_uniform_location(program, name);
            let (origin, samples, shift, last, texel, matrix, offset) = (at("origin"), at("samples"), at("shift"), at("last"), at("texel"), at("matrix"), at("offset"));
            let (edge, pixel, guide) = (at("edge"), at("pixel"), at("guide"));
            let (luma, chroma) = (gl.create_texture()?, [gl.create_texture()?, gl.create_texture()?]);
            self.planes = Some(PlanesPass { program, origin, samples, shift, last, texel, edge, pixel, guide, matrix, offset, luma, chroma, luma_size: (0, 0), chroma_size: (0, 0) });
        }
        let p = self.planes.as_mut().expect("just set");
        // Scratch planes big enough for this picture (they only grow). The brightness
        // is read a pixel at a time, and for the guide between its pixels; the colours
        // between their samples, or one at a time.
        let grow = |gl: &glow::Context, textures: &[glow::Texture], size: &mut (u32, u32), need: (u32, u32), filter: u32| -> Result<(), String> {
            if size.0 >= need.0 && size.1 >= need.1 {
                return Ok(());
            }
            let grown = (need.0.max(size.0).max(256), need.1.max(size.1).max(256));
            for t in textures {
                scratch_plane(gl, *t, grown)?;
                for (name, v) in [(glow::TEXTURE_MIN_FILTER, filter), (glow::TEXTURE_MAG_FILTER, filter), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
                    gl.tex_parameter_i32(glow::TEXTURE_2D, name, v as i32);
                }
            }
            *size = grown;
            Ok(())
        };
        grow(gl, &[p.luma], &mut p.luma_size, (w, h), glow::LINEAR)?;
        grow(gl, &p.chroma, &mut p.chroma_size, (cw, ch), glow::LINEAR)?;
        Ok((p.luma, p.chroma))
    }

    /// Make pixels of the planes in the textures of [`planes_for`](Self::planes_for).
    unsafe fn run_planes(&mut self, gl: &glow::Context, vao: glow::VertexArray, dst: glow::Texture, r: Rect, kind: remote::Planes) {
        let Some(p) = &self.planes else { return };
        let guided = self.guided && kind.video_halved();
        let (w, h) = (r.width as u32, r.height as u32);
        let (cw, ch) = kind.chroma(w as usize, h as usize);
        for (i, t) in [p.luma, p.chroma[0], p.chroma[1]].into_iter().enumerate() {
            gl.active_texture(glow::TEXTURE0 + i as u32);
            gl.bind_texture(glow::TEXTURE_2D, Some(t));
        }
        let (m, off) = kind.conversion();
        let (program, chroma_size, luma_size) = (p.program, p.chroma_size, p.luma_size);
        let (origin, samples, shift, last, texel, matrix, offset) = (p.origin, p.samples, p.shift, p.last, p.texel, p.matrix, p.offset);
        let (edge, pixel, guide) = (p.edge, p.pixel, p.guide);
        self.bind_draw(gl, dst);
        gl.viewport(r.x, r.y, r.width, r.height);
        gl.use_program(Some(program));
        gl.uniform_2_i32(origin.as_ref(), r.x, r.y);
        gl.uniform_2_f32(samples.as_ref(), 1.0 / f32::from(kind.across), 1.0 / f32::from(kind.down));
        gl.uniform_2_f32(shift.as_ref(), kind.shift(), 0.0);
        gl.uniform_2_f32(last.as_ref(), cw as f32 - 0.5, ch as f32 - 0.5);
        gl.uniform_2_f32(texel.as_ref(), 1.0 / chroma_size.0 as f32, 1.0 / chroma_size.1 as f32);
        gl.uniform_2_f32(edge.as_ref(), w as f32 - 0.5, h as f32 - 0.5);
        gl.uniform_2_f32(pixel.as_ref(), 1.0 / luma_size.0 as f32, 1.0 / luma_size.1 as f32);
        gl.uniform_1_f32(guide.as_ref(), if guided { remote::GUIDE } else { 0.0 });
        gl.uniform_matrix_3_f32_slice(matrix.as_ref(), false, &m);
        gl.uniform_3_f32(offset.as_ref(), off[0], off[1], off[2]);
        gl.bind_vertex_array(Some(vao));
        let timed = Timed::start(gl);
        gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
        timed.end(gl, r, if guided { "with the brightness as a guide" } else { "between their samples" });
        gl.active_texture(glow::TEXTURE0);
    }

    /// Replace the alpha of `r` of `dst` with `alpha` (`r`'s values, rows packed).
    unsafe fn draw_alpha(&mut self, gl: &glow::Context, vao: glow::VertexArray, dst: glow::Texture, r: Rect, alpha: &[u8]) -> Result<(), String> {
        let (w, h) = (r.width as u32, r.height as u32);
        if self.alpha.is_none() {
            let program = super::program(gl, YUV_VERTEX, ALPHA_FRAGMENT)?;
            gl.use_program(Some(program));
            if let Some(loc) = gl.get_uniform_location(program, "atex") {
                gl.uniform_1_i32(Some(&loc), 0);
            }
            let origin = gl.get_uniform_location(program, "origin");
            self.alpha = Some(AlphaPass { program, origin, values: gl.create_texture()?, size: (0, 0) });
        }
        let a = self.alpha.as_mut().expect("just set");
        gl.bind_texture(glow::TEXTURE_2D, Some(a.values));
        if a.size.0 < w || a.size.1 < h {
            let size = (w.max(a.size.0).max(256), h.max(a.size.1).max(256));
            scratch_plane(gl, a.values, size)?;
            for (p, v) in [(glow::TEXTURE_MIN_FILTER, glow::NEAREST), (glow::TEXTURE_MAG_FILTER, glow::NEAREST)] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, p, v as i32);
            }
            a.size = size;
        }
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
        gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, w as i32, h as i32, glow::RED, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(alpha)));
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
        let (program, origin) = (a.program, a.origin);
        self.bind_draw(gl, dst);
        gl.viewport(r.x, r.y, r.width, r.height);
        gl.use_program(Some(program));
        gl.uniform_2_i32(origin.as_ref(), r.x, r.y);
        gl.color_mask(false, false, false, true);
        gl.bind_vertex_array(Some(vao));
        gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
        gl.color_mask(true, true, true, true);
        Ok(())
    }

    /// Copy `r` of `src` to (`x`, `y`) of `dst`, 1:1.
    unsafe fn blit(&self, gl: &glow::Context, src: glow::Texture, r: Rect, dst: glow::Texture, x: i32, y: i32) {
        self.bind_read(gl, src);
        self.bind_draw(gl, dst);
        blit_bound(gl, r, x, y);
    }
}

impl Gpu {
    /// RemoteApp: the texture and size of the surface that shows remote window
    /// `window`, if one is mapped to it, and whether its alpha counts.
    pub(super) fn window_texture(&self, window: u64) -> Option<(glow::Texture, (u32, u32), bool)> {
        let c = self.compositor.as_ref()?;
        // When a window changes size, Windows maps a new surface to it before drawing into
        // it, and the old one may stay mapped a while: the newest drawn-into one shows.
        let mapped = || c.surfaces.values().filter(|s| s.window == Some(window));
        let s = mapped().filter(|s| s.painted).max_by_key(|s| s.mapped_at).or_else(|| mapped().max_by_key(|s| s.mapped_at))?;
        Some((s.tex, s.size, s.alpha))
    }

    /// RemoteApp: whether the picture of window `window` is about `size` at most (a surface may
    /// be a little larger than its window), not one from when it was larger.
    pub fn window_within(&self, window: u64, size: (u32, u32)) -> bool {
        const SPARE: u32 = 64;
        self.window_texture(window).is_some_and(|(_, (w, h), _)| w <= size.0.saturating_add(SPARE) && h <= size.1.saturating_add(SPARE))
    }

    /// RemoteApp: whether window `window` shows a picture that the server drew at exactly
    /// `size` (not the one before it, which a new surface starts with).
    pub fn window_drawn_at(&self, window: u64, size: (u32, u32)) -> bool {
        let newest = self.compositor.as_ref().and_then(|c| c.surfaces.values().filter(|s| s.window == Some(window)).max_by_key(|s| s.mapped_at));
        newest.is_some_and(|s| s.painted && !s.copied && s.shows == size)
    }

    /// The number of graphics frames run so far (for [`painted_since`](Self::painted_since)).
    pub fn frames_run(&self) -> u64 {
        self.compositor.as_ref().map_or(0, |c| c.frames)
    }

    /// RemoteApp: whether the server drew into a surface of window `window` in a
    /// graphics frame after frame number `frame`.
    pub fn painted_since(&self, window: u64, frame: u64) -> bool {
        self.compositor.as_ref().is_some_and(|c| c.surfaces.values().any(|s| s.window == Some(window) && s.painted_in > frame))
    }

    /// RemoteApp: whether what remote window `window` shows changed in the last graphics frame run.
    pub fn window_changed(&self, window: u64) -> bool {
        self.compositor.as_ref().is_some_and(|c| c.window_changed.contains(&window))
    }

    /// RemoteApp: what the last graphics frame run changed of window `window`'s picture
    /// (surface pixels), if it [changed](Self::window_changed) only in part; `None` if
    /// it changed whole.
    pub fn window_damage(&self, window: u64) -> Option<&[Rect]> {
        let c = self.compositor.as_ref()?;
        if c.window_whole.contains(&window) {
            return None;
        }
        Some(c.window_damage.get(&window).map_or(&[], Vec::as_slice))
    }

    /// RemoteApp: whether remote window `window` (of `size`) is pure black, judged at
    /// its middle and four points around it. Windows fills a menu's surface black from
    /// its cache each time the menu opens, its picture coming a frame later.
    pub fn window_black(&mut self, window: u64, size: (u32, u32)) -> bool {
        let Some((tex, (w, h), _)) = self.window_texture(window) else { return true };
        if self.make_current().is_err() {
            return false;
        }
        let Some(c) = self.compositor.as_ref() else { return false };
        let (w, h) = (size.0.min(w) as i32, size.1.min(h) as i32);
        let points = [(w / 2, h / 2), (w / 4, h / 4), (3 * w / 4, h / 4), (w / 4, 3 * h / 4), (3 * w / 4, 3 * h / 4)];
        let mut black = true;
        let mut seen = Vec::new();
        unsafe {
            c.bind_read(&self.gl, tex);
            for (x, y) in points {
                let mut px = [0u8; 4];
                self.gl.read_pixels(x, y, 1, 1, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut px)));
                black &= px[..3].iter().all(|&v| v < 10);
                seen.push(px);
            }
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
        if crate::flags::debug("rail") {
            // Every surface mapped to it: id, painted, when mapped (the newest painted shows).
            let mapped: Vec<_> = c.surfaces.iter().filter(|(_, s)| s.window == Some(window)).map(|(id, s)| (*id, s.painted, s.mapped_at)).collect();
            rail_log!("black check of window {window} at {w}x{h}, surfaces {mapped:?}: {:?} -> {black}", seen.iter().map(|p| [p[0], p[1], p[2]]).collect::<Vec<_>>());
        }
        black
    }

    /// Whether decoded pictures are drawn from where the decoder left them, in the GPU's
    /// memory (`None`: there were none yet).
    pub fn video_in_place(&self) -> Option<bool> {
        self.compositor.as_ref()?.video.as_ref()?.in_place
    }

    /// Whether `r` of surface `id` is one colour, judged by a grid of its pixels, each
    /// channel within ±3 of the first one's. True for a surface that is gone. (Waits for
    /// the GPU: for the few frames that need it.)
    pub fn plain(&mut self, id: u16, r: Rect) -> bool {
        const GRID: i32 = 256;
        if self.make_current().is_err() {
            return false;
        }
        let gl = &self.gl;
        let Some(c) = self.compositor.as_mut() else { return false };
        let Some(s) = c.surfaces.get(&id) else { return true };
        let (from, r) = (s.tex, clip_rect(r, s.size.0, s.size.1));
        let (w, h) = (r.width.min(GRID), r.height.min(GRID));
        if w <= 0 || h <= 0 {
            return true;
        }
        let mut px = vec![0u8; (w * h * 4) as usize];
        unsafe {
            let Ok(to) = texture(gl, w as u32, h as u32, self.max_texture) else { return false };
            c.bind_read(gl, from);
            c.bind_draw(gl, to);
            gl.blit_framebuffer(r.x, r.y, r.x + r.width, r.y + r.height, 0, 0, w, h, glow::COLOR_BUFFER_BIT, glow::NEAREST);
            c.bind_read(gl, to);
            gl.read_pixels(0, 0, w, h, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut px)));
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.delete_texture(to);
        }
        let first = [px[0], px[1], px[2]];
        px.as_chunks::<4>().0.iter().all(|p| p.iter().zip(first).all(|(a, b)| a.abs_diff(b) <= 3))
    }

    /// Run one frame of graphics-pipeline ops and composite what changed into the
    /// desktop texture. Returns the desktop regions that changed. The first frame turns
    /// the GPU pipeline on: from then on [`upload`](Gpu::upload) is ignored.
    pub fn run_gfx(&mut self, frame: &GfxFrame) -> Result<Vec<Rect>, String> {
        self.make_current()?;
        let gl = &self.gl;
        if self.compositor.is_none() {
            let mut c = unsafe { Compositor::new(gl)? };
            c.set_guided(self.guided);
            self.compositor = Some(c);
        }
        let max = self.max_texture;
        let c = self.compositor.as_mut().expect("just set");
        let mut desktop_damage = Vec::new();
        c.frames += 1;
        let this_frame = c.frames;
        c.window_changed.clear();
        c.window_whole.clear();
        c.window_damage.clear();
        unsafe {
            for op in &frame.ops {
                // A surface drawn into: a window's newer surface shows from then on.
                let written = match op {
                    GfxOp::Upload { id, .. } | GfxOp::Video { id, .. } | GfxOp::UploadPlanes { id, .. } | GfxOp::UploadAlpha { id, .. } | GfxOp::Fill { id, .. } | GfxOp::FromCache { id, .. } => Some(*id),
                    GfxOp::Copy { dst, .. } => Some(*dst),
                    _ => None,
                };
                if let Some(s) = written.and_then(|id| c.surfaces.get_mut(&id)) {
                    s.painted = true;
                    s.copied = false;
                    s.painted_in = this_frame;
                    if let Some(w) = s.window {
                        c.window_changed.insert(w);
                    }
                }
                match op {
                    GfxOp::Reset { width, height } => {
                        // A new desktop texture, black; every surface starts over white.
                        // One the GPU can't make would show black: the session ends with
                        // the reason instead (the caller loses the GPU).
                        texture_fits(*width, *height, max, "the desktop")?;
                        gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
                        clear_errors(gl);
                        gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, *width as i32, *height as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
                        if let Some(e) = gl_error(gl) {
                            return Err(format!("the {width}x{height} desktop texture: {e}"));
                        }
                        self.size = (*width, *height);
                        c.clear(gl, self.texture, [0, 0, 0, 0xFF]);
                        for s in c.surfaces.values_mut() {
                            s.damage = vec![Rect { x: 0, y: 0, width: s.size.0 as i32, height: s.size.1 as i32 }];
                            if let Some(w) = s.window {
                                c.window_changed.insert(w);
                                c.window_whole.insert(w);
                            }
                        }
                        let ids: Vec<glow::Texture> = c.surfaces.values().map(|s| s.tex).collect();
                        for t in ids {
                            c.clear(gl, t, [0xFF; 4]);
                        }
                        desktop_damage.push(Rect { x: 0, y: 0, width: *width as i32, height: *height as i32 });
                    }
                    GfxOp::Create { id, width, height, alpha } => {
                        let tex = texture(gl, *width, *height, max)?;
                        c.clear(gl, tex, [0xFF; 4]);
                        if let Some(old) = c.surfaces.insert(*id, Surface { tex, size: (*width, *height), map: None, damage: Vec::new(), window: None, mapped_at: 0, painted: false, shows: (0, 0), copied: false, painted_in: 0, alpha: *alpha, planes: None }) {
                            let window = old.window;
                            old.delete(gl);
                            if let Some(w) = window {
                                c.window_changed.insert(w);
                                c.window_whole.insert(w);
                            }
                        }
                    }
                    GfxOp::Delete { id } => {
                        if let Some(s) = c.surfaces.remove(id) {
                            let window = s.window;
                            s.delete(gl);
                            if let Some(w) = window {
                                c.window_changed.insert(w);
                                c.window_whole.insert(w);
                            }
                        }
                    }
                    GfxOp::Map { id, x, y, width, height, target } => {
                        if let Some(s) = c.surfaces.get_mut(id) {
                            s.map = Some(Mapping { x: *x, y: *y, width: *width, height: *height, target: *target });
                            s.damage = vec![Rect { x: 0, y: 0, width: *width as i32, height: *height as i32 }];
                        }
                    }
                    GfxOp::MapWindow { id, window, width, height, target, surface } => {
                        if crate::flags::debug("rail") {
                            rail_log!("window {window}: surface {id} of {surface:?} shows {width}x{height} of it, as {target:?}");
                        }
                        c.mappings += 1;
                        let at = c.mappings;
                        // A window that changes size gets a new surface, which the server
                        // fills over several frames: it starts as the window's current
                        // picture, not blank (a flash otherwise).
                        let current = c.surfaces.iter().filter(|(k, s)| *k != id && s.window == Some(*window)).max_by_key(|(_, s)| s.mapped_at).map(|(_, s)| (s.tex, s.size));
                        // Not yet drawn into: black (transparent with alpha), not GDI's
                        // white, for what Windows leaves unpainted (menus' shadow edges)
                        // and so that an unpainted menu is held back (see `window_black`).
                        // One drawn into before it is mapped has its picture: the old one
                        // copied over it would stay until the server drew there again.
                        let blank = c.surfaces.get(id).is_some_and(|s| !s.painted);
                        if let Some(s) = c.surfaces.get(id).filter(|_| blank) {
                            let tex = s.tex;
                            let a = if s.alpha { 0 } else { 0xFF };
                            c.clear(gl, tex, [0, 0, 0, a]);
                        }
                        if let (true, Some((from, fsize)), Some(s)) = (blank, current, c.surfaces.get(id)) {
                            let r = Rect { x: 0, y: 0, width: fsize.0.min(s.size.0) as i32, height: fsize.1.min(s.size.1) as i32 };
                            if r.width > 0 && r.height > 0 {
                                c.blit(gl, from, r, s.tex, 0, 0);
                            }
                        }
                        if let Some(s) = c.surfaces.get_mut(id) {
                            s.map = None;
                            if let Some(w) = s.window.replace(*window) {
                                c.window_changed.insert(w);
                                c.window_whole.insert(w);
                            }
                            s.mapped_at = at;
                            s.shows = (*width, *height);
                            // Mapped again before the server drew here, it is a copy still.
                            if blank {
                                s.copied = current.is_some();
                            }
                            s.painted |= current.is_some();
                            c.window_changed.insert(*window);
                            c.window_whole.insert(*window);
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
                        gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, r.x, r.y, r.width, r.height, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(bgra)));
                        s.damage.push(r);
                    }
                    GfxOp::Video { id, parts, rects, filter } => c.draw_video(&With { gl, vao: self.vao, import: self.import.as_ref(), max }, *id, parts, rects, *filter)?,
                    GfxOp::UploadPlanes { id, rect, yuv, planes } => {
                        let Some(s) = c.surfaces.get(id) else { continue };
                        let r = clip_rect(*rect, s.size.0, s.size.1);
                        if r != *rect || r.width == 0 || r.height == 0 || !planes.valid() || yuv.len() != planes.bytes(r.width as usize, r.height as usize) {
                            continue;
                        }
                        let tex = s.tex;
                        c.draw_planes(gl, self.vao, tex, r, yuv, *planes)?;
                        if let Some(s) = c.surfaces.get_mut(id) {
                            s.damage.push(r);
                        }
                    }
                    GfxOp::UploadAlpha { id, rect, alpha } => {
                        let Some(s) = c.surfaces.get(id) else { continue };
                        let r = clip_rect(*rect, s.size.0, s.size.1);
                        if r != *rect || r.width == 0 || r.height == 0 || alpha.len() != r.width as usize * r.height as usize {
                            continue;
                        }
                        let tex = s.tex;
                        c.draw_alpha(gl, self.vao, tex, r, alpha)?;
                        if let Some(s) = c.surfaces.get_mut(id) {
                            s.damage.push(r);
                        }
                    }
                    GfxOp::Fill { id, rects, bgra } => {
                        let Some(s) = c.surfaces.get(id) else { continue };
                        let (tex, size) = (s.tex, s.size);
                        c.bind_draw(gl, tex);
                        gl.enable(glow::SCISSOR_TEST);
                        let f = |v: u8| f32::from(v) / 255.0;
                        gl.clear_color(f(bgra[0]), f(bgra[1]), f(bgra[2]), f(bgra[3]));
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
                                c.temp = Some((texture(gl, sz.0, sz.1, max)?, sz));
                            }
                            let tmp = c.temp.expect("just set").0;
                            c.blit(gl, stex, r, tmp, 0, 0);
                            (tmp, Rect { x: 0, y: 0, width: r.width, height: r.height })
                        } else {
                            (stex, r)
                        };
                        // Attached once for all the points.
                        c.bind_read(gl, from);
                        c.bind_draw(gl, dtex);
                        let mut done = Vec::new();
                        for &(x, y) in to {
                            let d = clip_rect(Rect { x, y, width: r.width, height: r.height }, dsize.0, dsize.1);
                            if d.width != r.width || d.height != r.height {
                                continue;
                            }
                            blit_bound(gl, at, x, y);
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
                        let size = (r.width as u32, r.height as u32);
                        // A slot stored again at the same size keeps its texture.
                        let tex = match c.cache.get(slot) {
                            Some(e) if e.size == size => e.tex,
                            _ => {
                                let tex = texture(gl, size.0, size.1, max)?;
                                if let Some(old) = c.cache.insert(*slot, Slot { tex, size }) {
                                    gl.delete_texture(old.tex);
                                }
                                tex
                            }
                        };
                        c.blit(gl, stex, r, tex, 0, 0);
                    }
                    GfxOp::FromCache { slot, id, width, height, to } => {
                        let (Some(e), Some(s)) = (c.cache.get(slot), c.surfaces.get(id)) else { continue };
                        let (etex, stex, size) = (e.tex, s.tex, s.size);
                        let src = Rect { x: 0, y: 0, width: *width as i32, height: *height as i32 };
                        c.bind_read(gl, etex);
                        c.bind_draw(gl, stex);
                        let mut done = Vec::new();
                        for &(x, y) in to {
                            let d = clip_rect(Rect { x, y, width: src.width, height: src.height }, size.0, size.1);
                            if d.width != src.width || d.height != src.height {
                                continue;
                            }
                            blit_bound(gl, src, x, y);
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
                // A RemoteApp window's surface: what changed of its picture.
                if let (Some(w), false) = (s.window, damage.is_empty()) {
                    c.window_damage.entry(w).or_default().extend_from_slice(&damage);
                }
                let Some(m) = s.map else { continue };
                if dw == 0 || dh == 0 {
                    continue;
                }
                let (sx, sy) = (m.target.0 as f64 / m.width as f64, m.target.1 as f64 / m.height as f64);
                for r in once(damage, m.width, m.height) {
                    let d = Rect {
                        x: m.x + (r.x as f64 * sx).floor() as i32,
                        y: m.y + (r.y as f64 * sy).floor() as i32,
                        width: (r.width as f64 * sx).ceil() as i32,
                        height: (r.height as f64 * sy).ceil() as i32,
                    };
                    blits.push((s.tex, r, d, m.target != (m.width, m.height)));
                }
            }
            // The desktop attached once; each surface's texture once for its rectangles
            // (they come grouped by surface).
            if !blits.is_empty() {
                c.bind_draw(gl, self.texture);
            }
            let mut reading = None;
            for (tex, r, d, scaled) in blits {
                if reading != Some(tex) {
                    c.bind_read(gl, tex);
                    reading = Some(tex);
                }
                let filter = if scaled { glow::LINEAR } else { glow::NEAREST };
                gl.blit_framebuffer(r.x, r.y, r.x + r.width, r.y + r.height, d.x, d.y, d.x + d.width, d.y + d.height, glow::COLOR_BUFFER_BIT, filter);
                let d = clip_rect(d, dw, dh);
                if d.width > 0 && d.height > 0 {
                    desktop_damage.push(d);
                }
            }
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            // A frame (a part of one) that draws as much as one may: the GPU is let finish
            // it, so that the server waits for the drawing and not only for our asking.
            if frame.cover() >= remote::MAX_BATCH_COVER {
                gl.finish();
            }
        }
        if !desktop_damage.is_empty() {
            self.mips_stale = true;
        }
        Ok(desktop_damage)
    }
}

/// `damage` inside a picture of `width`×`height`, to be drawn once: rectangles that
/// together cover more than the whole picture (it was drawn over again and again) become
/// the one around them all.
fn once(mut damage: Vec<Rect>, width: u32, height: u32) -> Vec<Rect> {
    damage.iter_mut().for_each(|r| *r = clip_rect(*r, width, height));
    damage.retain(|r| r.width > 0 && r.height > 0);
    let area = |r: &Rect| r.width as u64 * r.height as u64;
    if damage.len() < 2 || damage.iter().map(area).sum::<u64>() <= u64::from(width) * u64::from(height) {
        return damage;
    }
    let (mut left, mut top, mut right, mut bottom) = (i32::MAX, i32::MAX, 0, 0);
    for r in &damage {
        (left, top) = (left.min(r.x), top.min(r.y));
        (right, bottom) = (right.max(r.x + r.width), bottom.max(r.y + r.height));
    }
    vec![Rect { x: left, y: top, width: right - left, height: bottom - top }]
}

/// Copy `r` of the read framebuffer's texture to (`x`, `y`) of the draw framebuffer's,
/// 1:1, both already attached.
unsafe fn blit_bound(gl: &glow::Context, r: Rect, x: i32, y: i32) {
    gl.blit_framebuffer(r.x, r.y, r.x + r.width, r.y + r.height, x, y, x + r.width, y + r.height, glow::COLOR_BUFFER_BIT, glow::NEAREST);
}

#[cfg(test)]
mod tests {
    #[test]
    fn what_was_drawn_over_and_over_is_shown_once() {
        use super::{once, Rect};
        let r = |x, y, width, height| Rect { x, y, width, height };
        // As they are, but clipped, while together they are no more than the picture.
        assert_eq!(once(vec![r(0, 0, 10, 10), r(30, 5, 20, 10), r(50, 0, 9, 9)], 40, 20), [r(0, 0, 10, 10), r(30, 5, 10, 10)]);
        assert_eq!(once(vec![r(0, 0, 40, 20)], 40, 20), [r(0, 0, 40, 20)]);
        // Past it, the one around them.
        assert_eq!(once(vec![r(2, 3, 30, 10); 1000], 40, 20), [r(2, 3, 30, 10)]);
        assert_eq!(once(vec![r(0, 0, 40, 20), r(4, 4, 1, 1)], 40, 20), [r(0, 0, 40, 20)]);
    }
}
