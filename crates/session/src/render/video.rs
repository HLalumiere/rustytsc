//! Decoded video on the GPU ([`remote::GfxOp::Video`]): its pictures are combined into the
//! YUV 4:4:4 planes kept for their surface, as FreeRDP combines AVC420's and AVC444's
//! (`prim_YUV.c`; HEVC's 4:4:4 are those planes already), then converted to pixels.
//!
//! A picture is drawn from where its decoder left it where that can be done, so that no
//! pixel passes through the processor: NVDEC's from CUDA's memory (copied within the GPU
//! into textures registered with CUDA), VA-API's by importing its memory as textures. What
//! can't be is uploaded from our memory. The steps after are the same ones, so the way may
//! change from one picture to the next, and does for good when an import fails.

use std::ffi::c_void;

use glow::HasContext;
use khronos_egl as egl;
use media::{Backend, Colours, Kept, Layer, Memory};
use remote::{Held, Part, Rect, VideoPart};

use super::{clear_errors, compositor::YUV_VERTEX, gl_error, texture_fits, Egl};

/// A picture into the planes of its surface: MS-RDPEGFX 3.3.8.3's B1 to B9, as
/// `general_YUV420CombineToYUV444` lays them out for the rectangle at `origin` of `size`.
/// `how`: the brightness and first colours (0), AVC444's other colours, U (1) or V (2), or
/// AVC444v2's (3), for a surface `wide` pixels wide; or everything (4), of a picture whose
/// colours are as large as its brightness. What a picture doesn't hold stays.
/// `most`: the picture's last pixel (nothing is read past it).
const COMBINE: &str = "#version 300 es
precision highp float;
precision highp int;
uniform sampler2D ytex;
uniform sampler2D utex;
uniform sampler2D vtex;
uniform bool paired;
uniform int how;
uniform int wide;
uniform ivec2 origin;
uniform ivec2 size;
uniform ivec2 most;
layout(location = 0) out vec4 colours;
layout(location = 1) out vec4 luma;
float bright(ivec2 p) {
    return texelFetch(ytex, min(p, most), 0).r;
}
vec2 pair(ivec2 p) {
    ivec2 q = min(p, most / 2);
    return paired ? texelFetch(utex, q, 0).rg : vec2(texelFetch(utex, q, 0).r, texelFetch(vtex, q, 0).r);
}
void main() {
    ivec2 at = ivec2(gl_FragCoord.xy);
    ivec2 p = at - origin;
    luma = vec4(0.0);
    if (how == 0) {
        colours = vec4(pair(origin / 2 + p / 2), 0.0, 1.0);
        luma = vec4(bright(at), 0.0, 0.0, 1.0);
    } else if (how == 4) {
        ivec2 q = min(at, most);
        colours = vec4(texelFetch(utex, q, 0).r, texelFetch(vtex, q, 0).r, 0.0, 1.0);
        luma = vec4(bright(at), 0.0, 0.0, 1.0);
    } else if (how == 3) {
        if ((p.x & 1) == 1) {
            int x = origin.x / 2 + p.x / 2;
            colours = vec4(bright(ivec2(x, at.y)), bright(ivec2(x + wide / 2, at.y)), 0.0, 1.0);
        } else if ((p.y & 1) == 1) {
            ivec2 q = ivec2(origin.x / 4 + p.x / 4, origin.y / 2 + p.y / 2);
            vec2 u = pair(q);
            vec2 v = pair(q + ivec2(wide / 4, 0));
            colours = vec4((p.x & 3) == 0 ? vec2(u.x, v.x) : vec2(u.y, v.y), 0.0, 1.0);
        } else {
            discard;
        }
    } else if ((p.y & 1) == 0 && (p.x & 1) == 1 && p.y / 2 < size.y / 2) {
        colours = vec4(pair(origin / 2 + p / 2), 0.0, 1.0);
    } else if ((at.y & 1) == 1) {
        int k = (at.y - 1) / 2;
        int row = 16 * (k / 8) + k % 8 + (how == 2 ? 8 : 0);
        if (row >= origin.y + size.y) discard;
        colours = vec4(vec2(bright(ivec2(at.x, row))), 0.0, 1.0);
    } else {
        discard;
    }
}";

/// The planes to RGB with FreeRDP's integer formula (prim_internal.h YUV2R/G/B):
/// 256·Y + 403·(V−128) and so on, shifted right by 8 (floor) and clipped, so the result
/// matches its CPU conversion. With `chroma_filter` (AVC444), FreeRDP's reverse chroma
/// filter first: in each 2×2 block from the rectangle's corner, the top-left U and V become
/// 4·c − (the other three) when that differs from c by 30 or more. Written as BGRA
/// bytes, like every surface.
const CONVERT: &str = "#version 300 es
precision highp float;
precision highp int;
uniform sampler2D ytex;
uniform sampler2D utex;
uniform ivec2 origin;
uniform ivec2 size;
uniform bool chroma_filter;
out vec4 color;
vec2 at(ivec2 p) {
    return floor(texelFetch(utex, p, 0).rg * 255.0 + 0.5);
}
void main() {
    ivec2 at0 = ivec2(gl_FragCoord.xy);
    ivec2 p = at0 - origin;
    float y = floor(texelFetch(ytex, at0, 0).r * 255.0 + 0.5);
    vec2 c = at(at0);
    if (chroma_filter && (p.x & 1) == 0 && (p.y & 1) == 0 && p.x + 1 < size.x && p.y + 1 < size.y) {
        vec2 whole = clamp(4.0 * c - at(at0 + ivec2(1, 0)) - at(at0 + ivec2(0, 1)) - at(at0 + ivec2(1, 1)), 0.0, 255.0);
        c = mix(whole, c, vec2(lessThan(abs(whole - c), vec2(30.0))));
    }
    float d = c.x - 128.0;
    float e = c.y - 128.0;
    float r = clamp(floor((256.0 * y + 403.0 * e) / 256.0), 0.0, 255.0);
    float g = clamp(floor((256.0 * y - 48.0 * d - 120.0 * e) / 256.0), 0.0, 255.0);
    float b = clamp(floor((256.0 * y + 475.0 * d) / 256.0), 0.0, 255.0);
    color = vec4(b, g, r, 255.0) / 255.0;
}";

/// The rectangle at `origin`'s first colours of each two by two pixels, U and V apart (as
/// [`remote::Planes`] of halved colours has them).
const HALVE: &str = "#version 300 es
precision highp float;
uniform sampler2D utex;
uniform ivec2 origin;
layout(location = 0) out vec4 u;
layout(location = 1) out vec4 v;
void main() {
    vec2 c = texelFetch(utex, origin + 2 * ivec2(gl_FragCoord.xy), 0).rg;
    u = vec4(c.x, 0.0, 0.0, 1.0);
    v = vec4(c.y, 0.0, 0.0, 1.0);
}";

/// A program and the places of its uniforms.
struct Pass {
    program: glow::Program,
    origin: Option<glow::UniformLocation>,
    size: Option<glow::UniformLocation>,
    most: Option<glow::UniformLocation>,
    how: Option<glow::UniformLocation>,
    wide: Option<glow::UniformLocation>,
    paired: Option<glow::UniformLocation>,
    filter: Option<glow::UniformLocation>,
}

impl Pass {
    unsafe fn new(gl: &glow::Context, fragment: &str) -> Result<Self, String> {
        let program = super::program(gl, YUV_VERTEX, fragment)?;
        gl.use_program(Some(program));
        let at = |name: &str| gl.get_uniform_location(program, name);
        for (i, name) in ["ytex", "utex", "vtex"].iter().enumerate() {
            if let Some(loc) = at(name) {
                gl.uniform_1_i32(Some(&loc), i as i32);
            }
        }
        Ok(Self { program, origin: at("origin"), size: at("size"), most: at("most"), how: at("how"), wide: at("wide"), paired: at("paired"), filter: at("chroma_filter") })
    }
}

/// A texture of `size` in `format` (R8 or RG8), read a texel at a time. Err if the GPU
/// can't make it.
unsafe fn plane(gl: &glow::Context, format: u32, size: (u32, u32)) -> Result<glow::Texture, String> {
    let t = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_2D, Some(t));
    clear_errors(gl);
    let layout = if format == glow::RG8 { glow::RG } else { glow::RED };
    gl.tex_image_2d(glow::TEXTURE_2D, 0, format as i32, size.0 as i32, size.1 as i32, 0, layout, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
    if let Some(e) = gl_error(gl) {
        gl.delete_texture(t);
        return Err(format!("a {}x{} plane: {e}", size.0, size.1));
    }
    exact(gl);
    Ok(t)
}

/// The bound texture is read a texel at a time.
unsafe fn exact(gl: &glow::Context) {
    for (p, v) in [(glow::TEXTURE_MIN_FILTER, glow::NEAREST), (glow::TEXTURE_MAG_FILTER, glow::NEAREST), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
        gl.tex_parameter_i32(glow::TEXTURE_2D, p, v as i32);
    }
}

/// A surface's YUV 4:4:4 planes: the brightness, and U and V in one.
pub(super) struct Planes {
    pub luma: glow::Texture,
    pub colours: glow::Texture,
}

impl Planes {
    /// Of a surface of `size`, all 0.
    pub unsafe fn new(gl: &glow::Context, size: (u32, u32), max: u32) -> Result<Self, String> {
        texture_fits(size.0, size.1, max, "a surface's video")?;
        let luma = plane(gl, glow::R8, size)?;
        let colours = plane(gl, glow::RG8, size).inspect_err(|_| gl.delete_texture(luma))?;
        Ok(Self { luma, colours })
    }

    pub unsafe fn delete(self, gl: &glow::Context) {
        gl.delete_texture(self.luma);
        gl.delete_texture(self.colours);
    }
}

/// A picture as textures: brightness and colours, in one or two.
#[derive(Clone, Copy)]
struct Source {
    luma: glow::Texture,
    colours: [glow::Texture; 2],
    paired: bool,
    /// Its pixels that may be read.
    size: (u32, u32),
}

/// The textures pictures are put into, as large as the largest so far.
#[derive(Default)]
struct Store {
    size: (u32, u32),
    luma: Option<glow::Texture>,
    /// Pairs of U and V, or each alone (made when a picture comes that way).
    pairs: Option<glow::Texture>,
    apart: Option<[glow::Texture; 2]>,
    /// U and V for every pixel.
    full: Option<[glow::Texture; 2]>,
    /// The brightness and the pairs as CUDA knows them, and the context they are for; and
    /// the brightness with the full U and V.
    registered: [Option<Registered>; 2],
}

/// Textures known to CUDA, for a context of its.
type Registered = (*mut c_void, Vec<Resource>);

/// What draws video.
pub(super) struct Video {
    combine: Pass,
    convert: Pass,
    halve: Option<Pass>,
    fbo: glow::Framebuffer,
    store: Store,
    /// Textures that show memory imported for one picture.
    imported: Option<[glow::Texture; 2]>,
    cuda: Option<Result<Cuda, String>>,
    /// Pictures the GPU may still be reading, each until its fence is passed.
    reading: Vec<(glow::Fence, Held)>,
    /// Whether the latest picture was drawn from where its decoder left it.
    pub in_place: Option<bool>,
}

impl Video {
    pub unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        Ok(Self {
            combine: Pass::new(gl, COMBINE)?,
            convert: Pass::new(gl, CONVERT)?,
            halve: None,
            fbo: gl.create_framebuffer()?,
            store: Store::default(),
            imported: None,
            cuda: None,
            reading: Vec::new(),
            in_place: None,
        })
    }

    pub unsafe fn destroy(mut self, gl: &glow::Context) {
        for (fence, _) in self.reading.drain(..) {
            gl.delete_sync(fence);
        }
        self.forget_store(gl);
        for t in self.imported.take().into_iter().flatten() {
            gl.delete_texture(t);
        }
        for p in [Some(self.combine), Some(self.convert), self.halve].into_iter().flatten() {
            gl.delete_program(p.program);
        }
        gl.delete_framebuffer(self.fbo);
    }

    /// Give back the pictures the GPU is done with (their decoder has only so many).
    unsafe fn release(&mut self, gl: &glow::Context) {
        self.reading.retain(|(fence, _)| {
            let waiting = gl.client_wait_sync(*fence, glow::SYNC_FLUSH_COMMANDS_BIT, 0) == glow::TIMEOUT_EXPIRED;
            if !waiting {
                gl.delete_sync(*fence);
            }
            waiting
        });
    }

    /// Put each of `parts` into `planes`. A picture that can be read neither where it is
    /// nor copied is left out.
    pub unsafe fn combine(&mut self, gl: &glow::Context, vao: glow::VertexArray, import: Option<&Import>, planes: &Planes, parts: &[VideoPart]) -> Result<(), String> {
        self.release(gl);
        for p in parts {
            let Some(kept) = p.held.picture.downcast_ref::<Kept>() else { continue };
            // (Its maker sees to it. Read as the other kind it would be nonsense.)
            if (kept.colours() == Colours::Full) != (p.part == Part::Full) {
                continue;
            }
            let found = match kept.on() {
                Some(_) => self.in_place(gl, import, kept),
                None => self.upload(gl, &kept.memory(), kept.colours(), kept.coded().0, kept.size().1, p.part, &p.rects),
            };
            let source = match (found, kept.on()) {
                (Ok(source), on) => {
                    self.in_place = Some(on.is_some());
                    source
                }
                (Err(e), None) => return Err(e),
                (Err(e), Some(backend)) => {
                    eprintln!("video: the {}'s pictures can't be drawn from its memory ({e}); they are copied from now on", backend.name());
                    media::keep(backend, false);
                    self.in_place = Some(false);
                    match kept.copied() {
                        Ok(copy) => self.upload(gl, &copy.memory(), copy.colours(), copy.coded().0, copy.size().1, p.part, &p.rects)?,
                        Err(e) => {
                            eprintln!("video: a picture is lost ({e})");
                            continue;
                        }
                    }
                }
            };
            self.put(gl, vao, planes, source, p.part, &p.rects);
            if self.in_place == Some(true) {
                if let Ok(fence) = gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0) {
                    self.reading.push((fence, p.held.clone()));
                } else {
                    gl.finish();
                }
            }
        }
        Ok(())
    }

    /// Draw `rects` of `source` into `planes`, as what `part` says it holds.
    unsafe fn put(&self, gl: &glow::Context, vao: glow::VertexArray, planes: &Planes, source: Source, part: Part, rects: &[Rect]) {
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(self.fbo));
        self.attach(gl, planes.colours, matches!(part, Part::Luma | Part::Full).then_some(planes.luma));
        for (i, t) in [source.luma, source.colours[0], source.colours[1]].into_iter().enumerate() {
            gl.active_texture(glow::TEXTURE0 + i as u32);
            gl.bind_texture(glow::TEXTURE_2D, Some(t));
        }
        let c = &self.combine;
        gl.use_program(Some(c.program));
        gl.uniform_1_i32(c.paired.as_ref(), i32::from(source.paired));
        gl.uniform_2_i32(c.most.as_ref(), source.size.0 as i32 - 1, source.size.1 as i32 - 1);
        gl.bind_vertex_array(Some(vao));
        // U and V lie in different rows of AVC444's first layout, and one may be there
        // without the other: one at a time.
        let passes: &[(i32, bool, bool)] = match part {
            Part::Luma => &[(0, true, true)],
            Part::Full => &[(4, true, true)],
            Part::ChromaV1 => &[(1, true, false), (2, false, true)],
            Part::ChromaV2 { wide } => {
                gl.uniform_1_i32(c.wide.as_ref(), wide as i32);
                &[(3, true, true)]
            }
        };
        for &(how, u, v) in passes {
            gl.uniform_1_i32(c.how.as_ref(), how);
            gl.color_mask(u, v, true, true);
            for r in rects {
                gl.viewport(r.x, r.y, r.width, r.height);
                gl.uniform_2_i32(c.origin.as_ref(), r.x, r.y);
                gl.uniform_2_i32(c.size.as_ref(), r.width, r.height);
                gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
            }
        }
        gl.color_mask(true, true, true, true);
        self.attach(gl, planes.colours, None);
        gl.active_texture(glow::TEXTURE0);
    }

    /// Draw into `first`, and into `second` if there is one (our framebuffer bound).
    unsafe fn attach(&self, gl: &glow::Context, first: glow::Texture, second: Option<glow::Texture>) {
        gl.framebuffer_texture_2d(glow::DRAW_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(first), 0);
        gl.framebuffer_texture_2d(glow::DRAW_FRAMEBUFFER, glow::COLOR_ATTACHMENT1, glow::TEXTURE_2D, second, 0);
        gl.draw_buffers(&[glow::COLOR_ATTACHMENT0, if second.is_some() { glow::COLOR_ATTACHMENT1 } else { glow::NONE }]);
    }

    /// `r` of `planes` as pixels, into the framebuffer bound for drawing.
    pub unsafe fn convert(&self, gl: &glow::Context, vao: glow::VertexArray, planes: &Planes, r: Rect, filter: bool) {
        for (i, t) in [planes.luma, planes.colours].into_iter().enumerate() {
            gl.active_texture(glow::TEXTURE0 + i as u32);
            gl.bind_texture(glow::TEXTURE_2D, Some(t));
        }
        let c = &self.convert;
        gl.viewport(r.x, r.y, r.width, r.height);
        gl.use_program(Some(c.program));
        gl.uniform_2_i32(c.origin.as_ref(), r.x, r.y);
        gl.uniform_2_i32(c.size.as_ref(), r.width, r.height);
        gl.uniform_1_i32(c.filter.as_ref(), i32::from(filter));
        gl.bind_vertex_array(Some(vao));
        gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
        gl.active_texture(glow::TEXTURE0);
    }

    /// `r` of `planes`, from an even pixel on, as a picture with halved colours again: its
    /// brightness to `luma` and the first colours of each two by two to `chroma`, each from
    /// its corner on.
    pub unsafe fn halve(&mut self, gl: &glow::Context, vao: glow::VertexArray, planes: &Planes, r: Rect, luma: glow::Texture, chroma: [glow::Texture; 2]) -> Result<(), String> {
        if self.halve.is_none() {
            self.halve = Some(Pass::new(gl, HALVE)?);
        }
        let Some(h) = &self.halve else { return Ok(()) };
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(self.fbo));
        self.attach(gl, chroma[0], Some(chroma[1]));
        gl.active_texture(glow::TEXTURE1);
        gl.bind_texture(glow::TEXTURE_2D, Some(planes.colours));
        gl.active_texture(glow::TEXTURE0);
        gl.viewport(0, 0, (r.width + 1) / 2, (r.height + 1) / 2);
        gl.use_program(Some(h.program));
        gl.uniform_2_i32(h.origin.as_ref(), r.x, r.y);
        gl.bind_vertex_array(Some(vao));
        gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
        // The brightness as it is.
        self.attach(gl, planes.luma, None);
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.fbo));
        gl.bind_texture(glow::TEXTURE_2D, Some(luma));
        gl.copy_tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, r.x, r.y, r.width, r.height);
        Ok(())
    }

    /// The store's textures at least `size` large.
    unsafe fn grow(&mut self, gl: &glow::Context, size: (u32, u32)) {
        let s = &self.store;
        if s.size.0 < size.0 || s.size.1 < size.1 {
            // (Even, for the colours' half.)
            let grown = (size.0.max(s.size.0).max(256).next_multiple_of(2), size.1.max(s.size.1).max(256).next_multiple_of(2));
            self.forget_store(gl);
            self.store.size = grown;
        }
    }

    unsafe fn forget_store(&mut self, gl: &glow::Context) {
        let s = std::mem::take(&mut self.store);
        if let Some(Ok(cuda)) = &self.cuda {
            s.registered.into_iter().flatten().for_each(|(context, r)| cuda.unregister(context, &r));
        }
        for t in s.luma.into_iter().chain(s.pairs).chain(s.apart.into_iter().flatten()).chain(s.full.into_iter().flatten()) {
            gl.delete_texture(t);
        }
    }

    /// The store's brightness and its U and V as `colours` are (the same one twice if they
    /// are pairs), made if they aren't yet.
    unsafe fn stored(&mut self, gl: &glow::Context, colours: Colours) -> Result<[glow::Texture; 3], String> {
        let size = self.store.size;
        let half = (size.0 / 2, size.1 / 2);
        let luma = match self.store.luma {
            Some(t) => t,
            None => *self.store.luma.insert(plane(gl, glow::R8, size)?),
        };
        if colours == Colours::Paired {
            let pairs = match self.store.pairs {
                Some(t) => t,
                None => *self.store.pairs.insert(plane(gl, glow::RG8, half)?),
            };
            return Ok([luma, pairs, pairs]);
        }
        let (two, size) = if colours == Colours::Full { (&mut self.store.full, size) } else { (&mut self.store.apart, half) };
        let [u, v] = match *two {
            Some(t) => t,
            None => {
                let u = plane(gl, glow::R8, size)?;
                let v = plane(gl, glow::R8, size).inspect_err(|_| gl.delete_texture(u))?;
                *two.insert([u, v])
            }
        };
        Ok([luma, u, v])
    }

    /// Upload what `rects` need of a picture in our memory, with colours as `kind` says,
    /// `wide` pixels wide in all, with `rows` rows.
    #[allow(clippy::too_many_arguments)]
    unsafe fn upload(&mut self, gl: &glow::Context, memory: &Memory<'_>, kind: Colours, wide: u32, rows: u32, part: Part, rects: &[Rect]) -> Result<Source, String> {
        let Memory::System { planes } = memory else { return Err("it isn't in memory".into()) };
        let size = ((planes[0].1 as u32).min(wide), rows);
        self.grow(gl, size);
        let [luma, u, v] = self.stored(gl, kind)?;
        let colours = [u, v];
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        let mut short = false;
        for r in needed(part, rects, size) {
            // (Texture, plane, channels, its part of the plane.)
            let half = Rect { x: r.x / 2, y: r.y / 2, width: (r.width + 1) / 2, height: (r.height + 1) / 2 };
            let mut put = |t: glow::Texture, (bytes, stride): (&[u8], usize), channels: usize, r: Rect| {
                let from = r.y as usize * stride + r.x as usize * channels;
                let len = (r.height as usize - 1) * stride + r.width as usize * channels;
                let Some(bytes) = bytes.get(from..from + len).filter(|_| (r.x + r.width) as usize * channels <= stride && stride % channels == 0) else {
                    short = true;
                    return;
                };
                gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, (stride / channels) as i32);
                gl.bind_texture(glow::TEXTURE_2D, Some(t));
                let layout = if channels == 2 { glow::RG } else { glow::RED };
                gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, r.x, r.y, r.width, r.height, layout, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(bytes)));
            };
            put(luma, planes[0], 1, r);
            match kind {
                Colours::Paired => put(u, planes[1], 2, half),
                Colours::Halved => {
                    put(u, planes[1], 1, half);
                    put(v, planes[2], 1, half);
                }
                Colours::Full => {
                    put(u, planes[1], 1, r);
                    put(v, planes[2], 1, r);
                }
            }
        }
        gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
        if short {
            return Err("a picture's planes are too small for it".into());
        }
        Ok(Source { luma, colours, paired: kind == Colours::Paired, size })
    }

    /// A picture in the GPU's memory as textures.
    unsafe fn in_place(&mut self, gl: &glow::Context, import: Option<&Import>, kept: &Kept) -> Result<Source, String> {
        let size = kept.coded();
        match kept.memory() {
            Memory::System { .. } => Err("it isn't on the GPU".into()),
            Memory::DmaBuf { layers } => {
                let import = import.ok_or("EGL doesn't import it")?;
                let textures = match self.imported {
                    Some(t) => t,
                    None => {
                        let t = [gl.create_texture()?, gl.create_texture()?];
                        *self.imported.insert(t)
                    }
                };
                for ((t, layer), size) in textures.into_iter().zip(&layers).zip([size, (size.0.div_ceil(2), size.1.div_ceil(2))]) {
                    import.texture(gl, t, layer, size)?;
                }
                Ok(Source { luma: textures[0], colours: [textures[1]; 2], paired: true, size })
            }
            Memory::Cuda { context, stream, planes } => {
                self.grow(gl, size);
                let paired = kept.colours() == Colours::Paired;
                let [luma, u, v] = self.stored(gl, kept.colours())?;
                let half = (size.0, size.1 / 2);
                // (Texture, where its pixels are, how many bytes a row and rows.)
                let parts = if paired { vec![(luma, planes[0], size), (u, planes[1], half)] } else { vec![(luma, planes[0], size), (u, planes[1], size), (v, planes[2], size)] };
                let cuda = self.cuda.get_or_insert_with(Cuda::load).as_ref().map_err(|e| e.clone())?;
                // The brightness is registered with both kinds: either is mapped alone.
                let place = &mut self.store.registered[usize::from(!paired)];
                if let Some((c, r)) = place.take_if(|(c, _)| *c != context) {
                    cuda.unregister(c, &r);
                }
                let registered = match place {
                    Some((_, r)) => r,
                    None => &mut place.insert((context, cuda.register(context, &parts.iter().map(|p| p.0).collect::<Vec<_>>())?)).1,
                };
                cuda.copy(context, stream, &parts.iter().map(|p| (p.1, p.2)).collect::<Vec<_>>(), registered)?;
                Ok(Source { luma, colours: [u, v], paired, size })
            }
        }
    }
}

/// The parts of a picture of `size` that combining `rects` of it reads, in pixels of its
/// brightness, on whole two by twos (the colours there are at half of each). Many become
/// the one around them all.
fn needed(part: Part, rects: &[Rect], size: (u32, u32)) -> Vec<Rect> {
    const MOST: usize = 64;
    // Left, top, right, bottom.
    let mut all: Vec<[i32; 4]> = Vec::new();
    for r in rects {
        let (left, top, right, bottom) = (r.x, r.y, r.x + r.width, r.y + r.height);
        match part {
            Part::Luma | Part::Full => all.push([left, top, right, bottom]),
            Part::ChromaV1 => all.push([left, top & !15, right, (bottom + 15) & !15]),
            Part::ChromaV2 { wide } => {
                let (left, right) = (left / 2, (right + 1) / 2 + 2);
                let other = wide as i32 / 2;
                all.extend([[left, top, right, bottom], [left + other, top, right + other, bottom]]);
            }
        }
    }
    if all.len() > MOST {
        all = vec![all.iter().fold([i32::MAX, i32::MAX, 0, 0], |a, r| [a[0].min(r[0]), a[1].min(r[1]), a[2].max(r[2]), a[3].max(r[3])])];
    }
    let (w, h) = (size.0 as i32, size.1 as i32);
    all.into_iter()
        .map(|[left, top, right, bottom]| {
            let (x, y) = ((left & !1).clamp(0, w), (top & !1).clamp(0, h));
            Rect { x, y, width: ((right + 1) & !1).min(w) - x, height: ((bottom + 1) & !1).min(h) - y }
        })
        .filter(|r| r.width > 0 && r.height > 0)
        .collect()
}

type CreateImage = unsafe extern "system" fn(*mut c_void, *mut c_void, egl::Enum, *mut c_void, *const egl::Int) -> *mut c_void;
type DestroyImage = unsafe extern "system" fn(*mut c_void, *mut c_void) -> egl::Boolean;
type TargetTexture = unsafe extern "system" fn(u32, *mut c_void);

/// What makes a texture of memory shared as descriptors (`EGL_EXT_image_dma_buf_import`).
pub(super) struct Import {
    display: egl::Display,
    create: CreateImage,
    destroy: DestroyImage,
    target: TargetTexture,
    modifiers: bool,
}

const LINUX_DMA_BUF: egl::Enum = 0x3270;
const FOURCC: egl::Int = 0x3271;
/// EGL_DMA_BUF_PLANEi_FD, _OFFSET, _PITCH, _MODIFIER_LO and _MODIFIER_HI for each plane.
const PARTS: [[egl::Int; 5]; 4] = [
    [0x3272, 0x3273, 0x3274, 0x3443, 0x3444],
    [0x3275, 0x3276, 0x3277, 0x3445, 0x3446],
    [0x3278, 0x3279, 0x327A, 0x3447, 0x3448],
    [0x3440, 0x3441, 0x3442, 0x3449, 0x344A],
];
/// DRM_FORMAT_MOD_INVALID: how the memory is laid out isn't said.
const MODIFIER_UNSAID: u64 = 0x00ff_ffff_ffff_ffff;

impl Import {
    /// If the display's extensions `exts` and the context's have it.
    pub fn load(egl: &Egl, display: egl::Display, exts: &str, gl: &glow::Context) -> Option<Self> {
        let has = |name: &str| exts.split(' ').any(|e| e == name);
        if !has("EGL_KHR_image_base") || !has("EGL_EXT_image_dma_buf_import") || !gl.supported_extensions().contains("GL_OES_EGL_image") {
            return None;
        }
        // SAFETY: the extensions' entry points, with the signatures they define.
        unsafe {
            Some(Self {
                display,
                create: egl.get_proc_address("eglCreateImageKHR").map(|f| std::mem::transmute::<extern "system" fn(), CreateImage>(f))?,
                destroy: egl.get_proc_address("eglDestroyImageKHR").map(|f| std::mem::transmute::<extern "system" fn(), DestroyImage>(f))?,
                target: egl.get_proc_address("glEGLImageTargetTexture2DOES").map(|f| std::mem::transmute::<extern "system" fn(), TargetTexture>(f))?,
                modifiers: has("EGL_EXT_image_dma_buf_import_modifiers"),
            })
        }
    }

    /// Have `t` show `layer`, of `size`.
    unsafe fn texture(&self, gl: &glow::Context, t: glow::Texture, layer: &Layer, size: (u32, u32)) -> Result<(), String> {
        let named = layer.modifier != MODIFIER_UNSAID;
        if named && layer.modifier != 0 && !self.modifiers {
            return Err("EGL takes no memory laid out as this is".into());
        }
        let mut attrs = vec![egl::WIDTH, size.0 as egl::Int, egl::HEIGHT, size.1 as egl::Int, FOURCC, layer.fourcc as egl::Int];
        for ((fd, offset, pitch), names) in layer.parts.iter().zip(PARTS) {
            attrs.extend([names[0], *fd, names[1], *offset as egl::Int, names[2], *pitch as egl::Int]);
            if named && self.modifiers {
                attrs.extend([names[3], layer.modifier as u32 as egl::Int, names[4], (layer.modifier >> 32) as egl::Int]);
            }
        }
        attrs.push(egl::NONE);
        // The descriptors stay the picture's: EGL takes its own hold on the memory.
        let image = (self.create)(self.display.as_ptr(), egl::NO_CONTEXT, LINUX_DMA_BUF, std::ptr::null_mut(), attrs.as_ptr());
        if image.is_null() {
            return Err("EGL doesn't import it".into());
        }
        clear_errors(gl);
        gl.bind_texture(glow::TEXTURE_2D, Some(t));
        (self.target)(glow::TEXTURE_2D, image);
        let failed = gl_error(gl);
        exact(gl);
        // (The texture has its own hold on the image.)
        (self.destroy)(self.display.as_ptr(), image);
        failed.map_or(Ok(()), |e| Err(format!("GL doesn't take it: {e}")))
    }
}

type Resource = *mut c_void;
/// Where a plane is in CUDA's memory, and its bytes a row.
type Plane = (u64, usize);

/// `CUDA_MEMCPY2D`.
#[repr(C)]
struct Copy2d {
    src_x: usize,
    src_y: usize,
    src_type: u32,
    src_host: *const c_void,
    src_device: u64,
    src_array: *mut c_void,
    src_pitch: usize,
    dst_x: usize,
    dst_y: usize,
    dst_type: u32,
    dst_host: *mut c_void,
    dst_device: u64,
    dst_array: *mut c_void,
    dst_pitch: usize,
    width: usize,
    height: usize,
}

const MEMORY_DEVICE: u32 = 2;
const MEMORY_ARRAY: u32 = 3;
const REGISTER_WRITE_DISCARD: u32 = 2;

/// The few of CUDA's calls that put its memory into GL's textures, loaded where a picture
/// is in it (libavcodec has the library open then).
struct Cuda {
    push: unsafe extern "C" fn(*mut c_void) -> i32,
    pop: unsafe extern "C" fn(*mut *mut c_void) -> i32,
    register: unsafe extern "C" fn(*mut Resource, u32, u32, u32) -> i32,
    unregister: unsafe extern "C" fn(Resource) -> i32,
    map: unsafe extern "C" fn(u32, *mut Resource, *mut c_void) -> i32,
    unmap: unsafe extern "C" fn(u32, *mut Resource, *mut c_void) -> i32,
    array: unsafe extern "C" fn(*mut *mut c_void, Resource, u32, u32) -> i32,
    copy: unsafe extern "C" fn(*const Copy2d, *mut c_void) -> i32,
    /// What the calls above are in.
    _library: libloading::Library,
}

fn done(what: &str, rc: i32) -> Result<(), String> {
    if rc == 0 { Ok(()) } else { Err(format!("{what}: CUDA error {rc}")) }
}

impl Cuda {
    fn load() -> Result<Self, String> {
        // SAFETY: NVIDIA's library, already loaded by the decoder; each call has the
        // signature cuda.h and cudaGL.h give it.
        unsafe {
            let l = libloading::Library::new("libcuda.so.1").map_err(|e| e.to_string())?;
            macro_rules! call {
                ($name:literal) => {
                    *l.get(concat!($name, "\0").as_bytes()).map_err(|e| e.to_string())?
                };
            }
            Ok(Self {
                push: call!("cuCtxPushCurrent_v2"),
                pop: call!("cuCtxPopCurrent_v2"),
                register: call!("cuGraphicsGLRegisterImage"),
                unregister: call!("cuGraphicsUnregisterResource"),
                map: call!("cuGraphicsMapResources"),
                unmap: call!("cuGraphicsUnmapResources"),
                array: call!("cuGraphicsSubResourceGetMappedArray"),
                copy: call!("cuMemcpy2DAsync_v2"),
                _library: l,
            })
        }
    }

    /// Run `f` with `context` current.
    unsafe fn within<T>(&self, context: *mut c_void, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        done("cuCtxPushCurrent", (self.push)(context))?;
        let result = f();
        (self.pop)(&mut std::ptr::null_mut());
        result
    }

    unsafe fn register(&self, context: *mut c_void, textures: &[glow::Texture]) -> Result<Vec<Resource>, String> {
        self.within(context, || {
            let mut all = Vec::new();
            for t in textures {
                let mut r = std::ptr::null_mut();
                if let Err(e) = done("cuGraphicsGLRegisterImage", (self.register)(&mut r, t.0.get(), glow::TEXTURE_2D, REGISTER_WRITE_DISCARD)) {
                    all.into_iter().for_each(|r| {
                        (self.unregister)(r);
                    });
                    return Err(e);
                }
                all.push(r);
            }
            Ok(all)
        })
    }

    unsafe fn unregister(&self, context: *mut c_void, resources: &[Resource]) {
        let _ = self.within(context, || {
            resources.iter().for_each(|r| {
                (self.unregister)(*r);
            });
            Ok(())
        });
    }

    /// Copy a picture's `planes` (address and bytes a row; its bytes a row and rows that
    /// count) into the textures registered as `into`, one for each. What GL does from then
    /// on waits for it, on the GPU.
    unsafe fn copy(&self, context: *mut c_void, stream: *mut c_void, planes: &[(Plane, (u32, u32))], into: &mut [Resource]) -> Result<(), String> {
        let count = into.len() as u32;
        self.within(context, || {
            done("cuGraphicsMapResources", (self.map)(count, into.as_mut_ptr(), stream))?;
            let copied = planes.iter().zip(into.iter()).try_for_each(|(((from, pitch), (wide, rows)), into)| {
                let mut array = std::ptr::null_mut();
                done("cuGraphicsSubResourceGetMappedArray", (self.array)(&mut array, *into, 0, 0))?;
                let c = Copy2d {
                    src_x: 0,
                    src_y: 0,
                    src_type: MEMORY_DEVICE,
                    src_host: std::ptr::null(),
                    src_device: *from,
                    src_array: std::ptr::null_mut(),
                    src_pitch: *pitch,
                    dst_x: 0,
                    dst_y: 0,
                    dst_type: MEMORY_ARRAY,
                    dst_host: std::ptr::null_mut(),
                    dst_device: 0,
                    dst_array: array,
                    dst_pitch: 0,
                    width: (*wide as usize).min(*pitch),
                    height: *rows as usize,
                };
                done("cuMemcpy2DAsync", (self.copy)(&c, stream))
            });
            let unmapped = done("cuGraphicsUnmapResources", (self.unmap)(count, into.as_mut_ptr(), stream));
            copied.and(unmapped)
        })
    }
}

/// Tell the decoders whose pictures this GPU can draw from: NVDEC's where NVIDIA's own
/// driver draws, VA-API's where memory can be imported. (Whether it can for good, the
/// first picture shows.)
pub(super) fn offer(gl: &glow::Context, import: bool) {
    let vendor = unsafe { gl.get_parameter_string(glow::VENDOR) };
    let nvidia = vendor.starts_with("NVIDIA");
    media::keep(Backend::Cuda, nvidia);
    media::keep(Backend::Vaapi, import && !nvidia);
}

#[cfg(test)]
mod tests {
    use super::*;
    use freerdp::sys;
    use media::Codec;

    /// GL without a window, on whatever EGL gives there, or why not.
    fn gl() -> Result<(Egl, egl::Display, glow::Context), String> {
        const SURFACELESS: egl::Enum = 0x31DD;
        type GetDisplay = unsafe extern "system" fn(egl::Enum, *mut c_void, *const egl::Int) -> *mut c_void;
        unsafe {
            let egl = Egl::load_required().map_err(|e| e.to_string())?;
            let get = egl.get_proc_address("eglGetPlatformDisplayEXT").map(|f| std::mem::transmute::<extern "system" fn(), GetDisplay>(f)).ok_or("no platforms")?;
            let d = get(SURFACELESS, std::ptr::null_mut(), std::ptr::null());
            if d.is_null() {
                return Err("no surfaceless display".into());
            }
            let d = egl::Display::from_ptr(d);
            egl.initialize(d).map_err(|e| e.to_string())?;
            egl.bind_api(egl::OPENGL_ES_API).map_err(|e| e.to_string())?;
            let config = egl.choose_first_config(d, &[egl::SURFACE_TYPE, 0, egl::RENDERABLE_TYPE, egl::OPENGL_ES3_BIT, egl::NONE]).map_err(|e| e.to_string())?.ok_or("no config")?;
            let c = egl.create_context(d, config, None, &[egl::CONTEXT_CLIENT_VERSION, 3, egl::NONE]).map_err(|e| e.to_string())?;
            egl.make_current(d, None, None, Some(c)).map_err(|e| e.to_string())?;
            let gl = glow::Context::from_loader_function(|n| egl.get_proc_address(n).map_or(std::ptr::null(), |f| f as *const c_void));
            Ok((egl, d, gl))
        }
    }

    unsafe fn read(gl: &glow::Context, fbo: glow::Framebuffer, t: glow::Texture, size: (u32, u32)) -> Vec<[u8; 4]> {
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fbo));
        gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(t), 0);
        let mut px = vec![0u8; (size.0 * size.1 * 4) as usize];
        gl.read_pixels(0, 0, size.0 as i32, size.1 as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut px)));
        px.as_chunks::<4>().0.iter().map(|p| [p[0], p[1], p[2], p[3]]).collect()
    }

    /// The GPU's combine and conversion against FreeRDP's own, on the same pictures: every
    /// part, each over what the ones before left, in both layouts of the colours.
    #[test]
    fn the_gpu_combines_and_converts_as_freerdp_does() {
        let (_egl, _, gl) = match gl() {
            Ok(g) => g,
            Err(e) => {
                assert!(std::env::var_os("SMOKE_REQUIRE_GPU").is_none(), "no GL: {e}");
                return eprintln!("skipped: no GL here ({e})");
            }
        };
        let gl = &gl;
        // As wide as 32 divides, and not.
        for (w, h) in [(256usize, 96usize), (208, 64)] {
            let wide = w.div_ceil(32) * 32;
            let mut seed = 0x9E37_79B9u32;
            let mut noise = |smooth: bool, n: usize, across: usize| -> Vec<u8> {
                (0..n)
                    .map(|i| {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        if smooth { 90 + ((i % across) / 4) as u8 + (seed >> 30) as u8 } else { (seed >> 24) as u8 }
                    })
                    .collect()
            };
            let rect = |x, y, width, height| Rect { x, y, width, height };
            let all = rect(0, 0, w as i32, h as i32);
            let some = vec![rect(16, 16, 64, 32), rect(96, 2, 50, 38), rect(100, 50, 6, 14)];
            let steps = [
                (Part::Luma, vec![all]),
                (Part::ChromaV2 { wide: wide as u32 }, vec![all]),
                (Part::Luma, some.clone()),
                (Part::ChromaV2 { wide: wide as u32 }, some.clone()),
                (Part::ChromaV1, vec![all]),
                (Part::Luma, vec![rect(32, 0, 32, 64)]),
                (Part::ChromaV1, vec![rect(16, 16, 96, 32), rect(128, 48, 64, 16)]),
            ];
            unsafe {
                let vao = gl.create_vertex_array().unwrap();
                let fbo = gl.create_framebuffer().unwrap();
                let planes = Planes::new(gl, (w as u32, h as u32), 4096).unwrap();
                let shown = gl.create_texture().unwrap();
                gl.bind_texture(glow::TEXTURE_2D, Some(shown));
                gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, w as i32, h as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
                let mut v = Video::new(gl).unwrap();
                v.fbo = fbo;
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(fbo));
                v.attach(gl, planes.colours, Some(planes.luma));
                gl.clear_color(0.0, 0.0, 0.0, 0.0);
                gl.clear(glow::COLOR_BUFFER_BIT);
                // FreeRDP's planes, with room for what it writes past a rectangle.
                let (stride, rows) = (w + 32, h + 16);
                let mut theirs = vec![0u8; stride * rows * 3];
                let p = &*sys::primitives_get();
                let (combine, convert) = (p.YUV420CombineToYUV444.unwrap(), p.YUV444ToRGB_8u_P3AC4R.unwrap());
                for (n, (part, rects)) in steps.iter().enumerate() {
                    let smooth = n % 2 == 0;
                    // The decoder's picture: whole macroblocks, `wide` of them, and padding.
                    let (ls, cs) = (wide + 64, wide / 2 + 32);
                    let (y, u, c) = (noise(smooth, ls * h, ls), noise(smooth, cs * h / 2, cs), noise(smooth, cs * h / 2, cs));
                    let pairs: Vec<u8> = u.iter().zip(&c).flat_map(|(a, b)| [*a, *b]).collect();
                    let paired = n % 3 != 1;
                    let memory = Memory::System { planes: if paired { [(&y, ls), (&pairs, 2 * cs), (&[], 0)] } else { [(&y, ls), (&u, cs), (&c, cs)] } };
                    let kind = if paired { Colours::Paired } else { Colours::Halved };
                    let source = v.upload(gl, &memory, kind, wide as u32, h as u32, *part, rects).unwrap();
                    v.put(gl, vao, &planes, source, *part, rects);
                    assert_eq!(gl.get_error(), glow::NO_ERROR);
                    let ty = match part {
                        Part::Luma => sys::avc444_frame_type::AVC444_LUMA,
                        Part::ChromaV1 => sys::avc444_frame_type::AVC444_CHROMAv1,
                        Part::ChromaV2 { .. } => sys::avc444_frame_type::AVC444_CHROMAv2,
                        Part::Full => unreachable!("FreeRDP combines none"),
                    };
                    let before = theirs.clone();
                    let base = theirs.as_mut_ptr();
                    for r in rects {
                        let mut src = [y.as_ptr(), u.as_ptr(), c.as_ptr()];
                        let mut dst = [base, base.add(stride * rows), base.add(2 * stride * rows)];
                        let roi = sys::RECTANGLE_16 { left: r.x as u16, top: r.y as u16, right: (r.x + r.width) as u16, bottom: (r.y + r.height) as u16 };
                        assert_eq!(combine(ty, src.as_mut_ptr(), [ls as u32, cs as u32, cs as u32].as_ptr(), wide as u32, h as u32, dst.as_mut_ptr(), [stride as u32; 3].as_ptr(), &roi), 0);
                    }
                    // (FreeRDP writes up to two pixels past a rectangle whose sides four
                    // doesn't divide; ours keeps to it.)
                    for (i, (now, was)) in theirs.iter_mut().zip(&before).enumerate() {
                        let (x, y) = ((i % stride) as i32, (i / stride % rows) as i32);
                        if !rects.iter().any(|r| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height) {
                            *now = *was;
                        }
                    }
                    let (luma, colours) = (read(gl, fbo, planes.luma, (w as u32, h as u32)), read(gl, fbo, planes.colours, (w as u32, h as u32)));
                    for i in 0..w * h {
                        let at = i / w * stride + i % w;
                        let want = [0, 1, 2].map(|k| theirs[k * stride * rows + at]);
                        assert_eq!([luma[i][0], colours[i][0], colours[i][1]], want, "{w}x{h}, step {n} ({part:?}), pixel {},{}", i % w, i / w);
                    }
                    // And as pixels, with the filter and without.
                    for filter in [true, false] {
                        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(fbo));
                        v.attach(gl, shown, None);
                        v.convert(gl, vao, &planes, all, filter);
                        let ours = read(gl, fbo, shown, (w as u32, h as u32));
                        if !filter {
                            continue; // (FreeRDP's own has the filter in.)
                        }
                        let mut out = vec![0u8; w * h * 4];
                        let bgra32 = (32 << 24) | (4 << 16) | (8 << 12) | (8 << 8) | (8 << 4) | 8;
                        let mut src = [theirs.as_ptr(), theirs.as_ptr().add(stride * rows), theirs.as_ptr().add(2 * stride * rows)];
                        assert_eq!(convert(src.as_mut_ptr(), [stride as u32; 3].as_ptr(), out.as_mut_ptr(), (w * 4) as u32, bgra32, &sys::prim_size_t { width: w as u32, height: h as u32 }), 0);
                        for (i, (a, b)) in ours.iter().zip(out.as_chunks::<4>().0.iter()).enumerate() {
                            assert!((0..3).all(|k| a[k].abs_diff(b[k]) <= 1), "{w}x{h}, step {n}: pixel {},{} is {a:?}, FreeRDP's {b:?}", i % w, i / w);
                        }
                    }
                    // The colours halved again are the first of each two by two.
                    if *part == Part::Luma {
                        let half = (w as u32 / 2, h as u32 / 2);
                        let (y, uv) = (plane(gl, glow::R8, (w as u32, h as u32)).unwrap(), [plane(gl, glow::R8, half).unwrap(), plane(gl, glow::R8, half).unwrap()]);
                        v.halve(gl, vao, &planes, all, y, uv).unwrap();
                        let got = [read(gl, fbo, uv[0], half), read(gl, fbo, uv[1], half)];
                        for i in 0..w * h / 4 {
                            let at = i / (w / 2) * 2 * w + i % (w / 2) * 2;
                            assert_eq!([got[0][i][0], got[1][i][0]], [colours[at][0], colours[at][1]]);
                        }
                        assert!(read(gl, fbo, y, (w as u32, h as u32)) == luma);
                        [y, uv[0], uv[1]].into_iter().for_each(|t| gl.delete_texture(t));
                    }
                }
                planes.delete(gl);
                v.destroy(gl);
            }
        }
    }

    /// A picture drawn from its decoder's memory gives the planes its copy gives. Skipped
    /// where this machine's GL and decoders aren't one GPU's (what the session does then is
    /// copy). `H264` names a stream to use in place of the small one of that kind.
    #[test]
    fn pictures_in_the_decoders_memory_are_the_ones_copied() {
        let Ok((egl, d, gl)) = gl() else { return eprintln!("skipped: no GL here") };
        let gl = &gl;
        let exts = egl.query_string(Some(d), egl::EXTENSIONS).unwrap().to_string_lossy().into_owned();
        let import = Import::load(&egl, d, &exts, gl);
        let given = std::env::var_os("H264").map(|f| std::fs::read(f).unwrap());
        let h264 = media::access_units(given.as_deref().unwrap_or(include_bytes!("../../../media/testdata/idr-then-p.h264")));
        // (As they come from a file: the decoder takes the first picture's unit whole.)
        let halved = media::hevc_pictures(include_bytes!("../../../media/testdata/halved.hevc"));
        let full = media::hevc_pictures(include_bytes!("../../../media/testdata/full.hevc"));
        let mut counted = Vec::new();
        for backend in [Backend::Cuda, Backend::Vaapi] {
            unsafe {
                // One for all of them, as in a session: what it keeps has to do for each kind.
                let vao = gl.create_vertex_array().unwrap();
                let mut v = Video::new(gl).unwrap();
                for (codec, units) in [(Codec::H264, &h264), (Codec::Hevc, &halved), (Codec::Hevc, &full), (Codec::Hevc, &halved)] {
                    media::keep(backend, true);
                    let Ok(mut decoder) = media::VideoDecoder::open_keeping(codec, backend) else { continue };
                    let mut same = 0;
                    for unit in units.iter().take(40) {
                        let Some(kept) = decoder.decode_kept(unit).unwrap() else { continue };
                        if kept.on().is_none() {
                            continue;
                        }
                        let (w, h) = kept.size();
                        let all = [Rect { x: 0, y: 0, width: w as i32, height: h as i32 }];
                        let part = if kept.colours() == Colours::Full { Part::Full } else { Part::Luma };
                        let fbo = v.fbo;
                        let mut seen = Vec::new();
                        for copied in [false, true] {
                            let planes = Planes::new(gl, (w, h), 16384).unwrap();
                            let source = if copied {
                                let copy = kept.copied().unwrap();
                                let source = v.upload(gl, &copy.memory(), copy.colours(), copy.coded().0, h, part, &all);
                                source
                            } else {
                                v.in_place(gl, import.as_ref(), &kept)
                            };
                            match source {
                                Ok(source) => v.put(gl, vao, &planes, source, part, &all),
                                Err(e) => {
                                    eprintln!("skipped: {} here: {e}", backend.name());
                                    planes.delete(gl);
                                    break;
                                }
                            }
                            seen.push((read(gl, fbo, planes.luma, (w, h)), read(gl, fbo, planes.colours, (w, h))));
                            planes.delete(gl);
                        }
                        let [a, b] = &seen[..] else { break };
                        assert!(a == b, "{}: {} picture {same} differs from its copy", backend.name(), codec.name());
                        assert!(a.0.iter().any(|p| p[0] != a.0[0][0]) || given.is_none(), "all one colour");
                        if let (Part::Full, Memory::System { planes: [y, u, c] }) = (part, kept.copied().unwrap().memory()) {
                            // And those are the decoder's own, each in its place.
                            for (i, (luma, colours)) in a.0.iter().zip(&a.1).enumerate() {
                                let at = |(bytes, stride): (&[u8], usize)| bytes[i / w as usize * stride + i % w as usize];
                                assert_eq!([luma[0], colours[0], colours[1]], [at(y), at(u), at(c)]);
                            }
                        }
                        same += 1;
                    }
                    counted.push(format!("{} {}: {same}", backend.name(), codec.name()));
                }
                v.destroy(gl);
            }
        }
        eprintln!("the same on {}: {}", unsafe { gl.get_parameter_string(glow::RENDERER) }, counted.join(", "));
    }

    /// Only what the combine reads is uploaded, and all of it.
    #[test]
    fn what_is_uploaded_covers_what_is_read() {
        let r = |x, y, width, height| Rect { x, y, width, height };
        let size = (1920, 1080);
        assert_eq!(needed(Part::Luma, &[r(3, 5, 10, 11)], size), [r(2, 4, 12, 12)]);
        assert_eq!(needed(Part::ChromaV1, &[r(16, 20, 32, 8)], size), [r(16, 16, 32, 16)]);
        // The second layout: at half the place, and again half the surface on.
        assert_eq!(needed(Part::ChromaV2 { wide: 1920 }, &[r(64, 8, 64, 16)], size), [r(32, 8, 34, 16), r(992, 8, 34, 16)]);
        // Never past the picture, and none for nothing.
        assert_eq!(needed(Part::ChromaV1, &[r(1904, 1072, 16, 8)], size), [r(1904, 1072, 16, 8)]);
        assert_eq!(needed(Part::Luma, &[r(1920, 0, 16, 16)], size), []);
        // Many: the one around them.
        let many: Vec<Rect> = (0..100).map(|i| r(i * 10, 100, 4, 4)).collect();
        assert_eq!(needed(Part::Luma, &many, size), [r(0, 100, 994, 4)]);
    }
}
