//! GPU presentation. One EGL context ([`Gpu`]) holds the whole desktop in one GLES
//! texture; damaged regions are uploaded with `glTexSubImage2D`. Each window has a
//! [`Target`] (its EGL surface), and drawing makes the context current on it and draws
//! the part of the desktop that window shows, at the window's size in device pixels.
//! Scaling (smart sizing, or until the server follows a resize) happens here: bilinear
//! when enlarging, trilinear from mipmaps when shrinking, so text stays smooth. At 1:1 it
//! is an exact copy.
//!
//! One context for every window means one upload per change however many monitors show
//! it, and textures shared between windows for free.
//!
//! libEGL is loaded at run time, so a system without it falls back to shm.

use std::ffi::c_void;
use std::rc::Rc;

use freerdp::Rect;
use glow::HasContext;
use khronos_egl as egl;
use wayland_client::{protocol::wl_surface::WlSurface, Connection, Proxy};
use wayland_egl::WlEglSurface;

use crate::desktop::Desktop;

mod compositor;

type Egl = egl::DynamicInstance<egl::EGL1_4>;

/// EGL_KHR_surfaceless_context: no surface needed to make the context current.
const NO_SURFACE: Option<egl::Surface> = None;

const VERTEX: &str = "#version 300 es
uniform vec4 src; // x, y, width, height of the shown region, in texture coordinates
out vec2 uv;
void main() {
    vec2 p = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1));
    uv = src.xy + p * src.zw;
    gl_Position = vec4(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
}";

// The texture holds BGRA bytes uploaded as RGBA, so swap red and blue here.
const FRAGMENT: &str = "#version 300 es
precision mediump float;
in vec2 uv;
uniform sampler2D tex;
out vec4 color;
void main() {
    color = vec4(texture(tex, uv).bgr, 1.0);
}";

/// Keep Mesa's driver probing quiet. While choosing a driver Mesa logs every attempt
/// that doesn't apply ("failed to get driver name for fd -1" when the compositor gives
/// no DRM device, a zink error without Vulkan), which reads like a failure but isn't:
/// a real failure is reported by [`Gpu::new`] and we fall back to shm.
///
/// * `EGL_LOG_LEVEL=fatal` hides libEGL's probing warnings.
/// * On WSL (`/dev/dxg` present), `GALLIUM_DRIVER=d3d12` goes straight to the
///   GPU-backed driver instead of trying zink first.
///
/// Variables the user already set are left alone, so `EGL_LOG_LEVEL=debug` still works.
/// Must run before any other thread starts (it changes the environment).
pub fn quiet_driver_probing() {
    if std::env::var_os("EGL_LOG_LEVEL").is_none() {
        std::env::set_var("EGL_LOG_LEVEL", "fatal");
    }
    if std::env::var_os("GALLIUM_DRIVER").is_none() && std::path::Path::new("/dev/dxg").exists() {
        std::env::set_var("GALLIUM_DRIVER", "d3d12");
    }
}

/// The EGL display and the one GLES context, with the desktop texture.
pub struct Gpu {
    egl: Rc<Egl>,
    display: egl::Display,
    config: egl::Config,
    context: egl::Context,
    gl: glow::Context,
    program: glow::Program,
    src_loc: Option<glow::UniformLocation>,
    vao: glow::VertexArray,
    texture: glow::Texture,
    /// Desktop (texture) size.
    size: (u32, u32),
    /// Uploads since mipmaps were last built.
    mips_stale: bool,
    /// Our graphics pipeline, once the server uses it (then the desktop texture is
    /// composited from GFX surfaces, not uploaded from the CPU desktop).
    compositor: Option<compositor::Compositor>,
}

/// One window's EGL surface. Dropped before its Wayland surface.
pub struct Target {
    egl: Rc<Egl>,
    display: egl::Display,
    surface: egl::Surface,
    // Dropped after the EGL surface that uses it (see Drop).
    window: Option<WlEglSurface>,
    /// EGL surface size: the window in device pixels.
    out: (u32, u32),
    /// Swap interval set (on the first draw, with the surface current).
    interval_set: bool,
}

impl Gpu {
    /// Set up EGL on the Wayland connection and a GLES 3 context, current without a
    /// surface. Errors say which step failed; the caller falls back to shm.
    pub fn new(conn: &Connection) -> Result<Self, String> {
        let egl = Rc::new(unsafe { Egl::load_required() }.map_err(|e| format!("libEGL: {e}"))?);
        let native = conn.backend().display_ptr() as *mut c_void;
        let display = unsafe { egl.get_display(native) }.ok_or("no EGL display")?;
        egl.initialize(display).map_err(|e| format!("eglInitialize: {e}"))?;
        let exts = egl.query_string(Some(display), egl::EXTENSIONS).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        if !exts.split(' ').any(|e| e == "EGL_KHR_surfaceless_context") {
            return Err("no EGL_KHR_surfaceless_context".into());
        }
        let attrs = [
            egl::SURFACE_TYPE,
            egl::WINDOW_BIT,
            egl::RENDERABLE_TYPE,
            egl::OPENGL_ES3_BIT,
            egl::RED_SIZE,
            8,
            egl::GREEN_SIZE,
            8,
            egl::BLUE_SIZE,
            8,
            egl::NONE,
        ];
        let config = egl
            .choose_first_config(display, &attrs)
            .map_err(|e| format!("eglChooseConfig: {e}"))?
            .ok_or("no GLES 3 EGL config")?;
        egl.bind_api(egl::OPENGL_ES_API).map_err(|e| format!("eglBindAPI: {e}"))?;
        let context = egl
            .create_context(display, config, None, &[egl::CONTEXT_CLIENT_VERSION, 3, egl::NONE])
            .map_err(|e| format!("eglCreateContext: {e}"))?;
        egl.make_current(display, NO_SURFACE, NO_SURFACE, Some(context))
            .map_err(|e| format!("eglMakeCurrent (no surface): {e}"))?;
        let gl = unsafe {
            glow::Context::from_loader_function(|name| {
                egl.get_proc_address(name).map_or(std::ptr::null(), |p| p as *const c_void)
            })
        };
        let (program, vao, texture) = unsafe { setup_gl(&gl)? };
        let src_loc = unsafe { gl.get_uniform_location(program, "src") };
        Ok(Self { egl, display, config, context, gl, program, src_loc, vao, texture, size: (0, 0), mips_stale: true, compositor: None })
    }

    /// The GL driver's name, e.g. "D3D12 (NVIDIA ...)" on WSLg or "llvmpipe" for software.
    pub fn renderer_name(&self) -> String {
        unsafe { self.gl.get_parameter_string(glow::RENDERER) }
    }

    /// Make the context current without a window (for uploads and offscreen drawing).
    pub fn make_current(&self) -> Result<(), String> {
        self.egl
            .make_current(self.display, NO_SURFACE, NO_SURFACE, Some(self.context))
            .map_err(|e| format!("eglMakeCurrent: {e}"))
    }

    /// True once the graphics pipeline draws the desktop on the GPU.
    pub fn pipeline_active(&self) -> bool {
        self.compositor.is_some()
    }

    /// An EGL surface for `surface`, `width`×`height` device pixels.
    pub fn target(&self, surface: &WlSurface, width: u32, height: u32) -> Result<Target, String> {
        let window = WlEglSurface::new(surface.id(), width.max(1) as i32, height.max(1) as i32)
            .map_err(|e| format!("wl_egl_window: {e}"))?;
        let esurface = unsafe { self.egl.create_window_surface(self.display, self.config, window.ptr() as egl::NativeWindowType, None) }
            .map_err(|e| format!("eglCreateWindowSurface: {e}"))?;
        Ok(Target {
            egl: self.egl.clone(),
            display: self.display,
            surface: esurface,
            window: Some(window),
            out: (width.max(1), height.max(1)),
            interval_set: false,
        })
    }

    /// Copy `damage` from the desktop into the texture (all of it after a size change).
    /// Does nothing once the graphics pipeline draws the desktop.
    pub fn upload(&mut self, desk: &Desktop, damage: &[Rect]) -> Result<(), String> {
        if self.compositor.is_some() {
            return Ok(()); // the desktop comes from the graphics pipeline
        }
        let (w, h) = (desk.width, desk.height);
        if w == 0 || h == 0 {
            return Ok(());
        }
        if damage.is_empty() && self.size == (w, h) {
            return Ok(());
        }
        self.make_current()?;
        let at = |x: i32, y: i32| (y as usize * w as usize + x as usize) * 4;
        let gl = &self.gl;
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, w as i32);
            if self.size != (w, h) {
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::RGBA8 as i32,
                    w as i32,
                    h as i32,
                    0,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    Some(&desk.pixels),
                );
                self.size = (w, h);
            } else {
                for r in damage {
                    let r = clip_rect(*r, w, h);
                    if r.width == 0 || r.height == 0 {
                        continue;
                    }
                    gl.tex_sub_image_2d(
                        glow::TEXTURE_2D,
                        0,
                        r.x,
                        r.y,
                        r.width,
                        r.height,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelUnpackData::Slice(&desk.pixels[at(r.x, r.y)..]),
                    );
                }
            }
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
        }
        self.mips_stale = true;
        Ok(())
    }

    /// Draw the `src` part of the desktop into `target`, scaled to `out` (the window in
    /// device pixels; the surface is resized to it first), and swap. The caller
    /// requests the frame callback first, since the swap commits the surface.
    pub fn draw(&mut self, target: &mut Target, src: Rect, out: (u32, u32)) -> Result<(), String> {
        self.draw_from(target, None, src, out, None)
    }

    /// As [`draw`](Self::draw), from the surface that shows RemoteApp window `window`
    /// (`src` in surface pixels). Call only once [`has_window`](Self::has_window).
    pub fn draw_window(&mut self, target: &mut Target, window: u64, src: Rect, out: (u32, u32)) -> Result<(), String> {
        self.draw_from(target, Some(window), src, out, None)
    }

    /// Draw RemoteApp window `window`, of remote size `size`, unscaled into an `out` that
    /// isn't that size (while the compositor resizes it), against the corners `anchor`
    /// names (right, bottom); the rest is filled with a plain colour. (Its surface may be
    /// larger than the window: only the window's part is drawn.)
    pub fn draw_window_unscaled(&mut self, target: &mut Target, window: u64, size: (u32, u32), out: (u32, u32), anchor: (bool, bool)) -> Result<(), String> {
        let Some((_, (dw, dh))) = self.window_texture(window) else { return Ok(()) };
        let src = Rect { x: 0, y: 0, width: size.0.min(dw) as i32, height: size.1.min(dh) as i32 };
        self.draw_from(target, Some(window), src, out, Some(anchor))
    }

    /// Whether a surface is mapped to RemoteApp window `window` (it has a picture).
    pub fn has_window(&self, window: u64) -> bool {
        self.window_texture(window).is_some()
    }

    fn draw_from(&mut self, target: &mut Target, window: Option<u64>, src: Rect, out: (u32, u32), unscaled: Option<(bool, bool)>) -> Result<(), String> {
        let (texture, (dw, dh)) = match window {
            Some(w) => match self.window_texture(w) {
                Some(t) => t,
                None => return Ok(()),
            },
            None => (self.texture, self.size),
        };
        if dw == 0 || dh == 0 {
            return Ok(());
        }
        let src = clip_rect(src, dw, dh);
        self.egl
            .make_current(self.display, Some(target.surface), Some(target.surface), Some(self.context))
            .map_err(|e| format!("eglMakeCurrent: {e}"))?;
        if !target.interval_set {
            // Pacing comes from our own frame callbacks; never block in eglSwapBuffers.
            let _ = self.egl.swap_interval(self.display, 0);
            target.interval_set = true;
        }
        let out = (out.0.max(1), out.1.max(1));
        if out != target.out {
            if let Some(win) = &target.window {
                win.resize(out.0 as i32, out.1 as i32, 0, 0);
            }
            target.out = out;
        }
        // Unscaled: the part of the picture that fits, at one texel per pixel.
        let (src, place) = match unscaled {
            Some((right, bottom)) => {
                let (pw, ph) = ((src.width.max(1) as u32).min(out.0), (src.height.max(1) as u32).min(out.1));
                let sx = if right { src.width - pw as i32 } else { 0 };
                let sy = if bottom { src.height - ph as i32 } else { 0 };
                // GL's origin is the bottom-left corner.
                let vx = if right { out.0 - pw } else { 0 };
                let vy = if bottom { 0 } else { out.1 - ph };
                (Rect { x: sx, y: sy, width: pw as i32, height: ph as i32 }, (vx as i32, vy as i32, pw as i32, ph as i32))
            }
            None => (src, (0, 0, out.0 as i32, out.1 as i32)),
        };
        let (w, h) = (src.width.max(1) as u32, src.height.max(1) as u32);
        let gl = &self.gl;
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            // Shrinking samples from mipmaps (trilinear), or fine detail such as text
            // aliases; they are rebuilt when the desktop changed since. (Not for a
            // RemoteApp window's surface, which shows at its own size.)
            let shrink = out.0 < w || out.1 < h;
            let mips = shrink && window.is_none();
            if mips && self.mips_stale {
                gl.generate_mipmap(glow::TEXTURE_2D);
                self.mips_stale = false;
            }
            let min = if mips { glow::LINEAR_MIPMAP_LINEAR } else { glow::LINEAR };
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, min as i32);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            if unscaled.is_some() {
                gl.viewport(0, 0, out.0 as i32, out.1 as i32);
                gl.clear_color(0.0, 0.0, 0.0, 1.0);
                gl.clear(glow::COLOR_BUFFER_BIT);
            }
            gl.viewport(place.0, place.1, place.2, place.3);
            gl.use_program(Some(self.program));
            gl.uniform_4_f32(
                self.src_loc.as_ref(),
                src.x as f32 / dw as f32,
                src.y as f32 / dh as f32,
                w as f32 / dw as f32,
                h as f32 / dh as f32,
            );
            gl.bind_vertex_array(Some(self.vao));
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
        }
        self.egl.swap_buffers(self.display, target.surface).map_err(|e| format!("eglSwapBuffers: {e}"))
    }
}

impl Target {
    /// The EGL surface size the last frame was drawn at.
    pub fn output_size(&self) -> (u32, u32) {
        self.out
    }
}

/// Compile the shaders and create the vertex array and the (empty) desktop texture.
unsafe fn setup_gl(gl: &glow::Context) -> Result<(glow::Program, glow::VertexArray, glow::Texture), String> {
    let program = program(gl, VERTEX, FRAGMENT)?;
    gl.use_program(Some(program));
    if let Some(loc) = gl.get_uniform_location(program, "tex") {
        gl.uniform_1_i32(Some(&loc), 0);
    }
    let vao = gl.create_vertex_array()?;
    let texture = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_2D, Some(texture));
    for (p, v) in [
        (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
        (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
        (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
        (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
    ] {
        gl.tex_parameter_i32(glow::TEXTURE_2D, p, v as i32);
    }
    Ok((program, vao, texture))
}

/// Compile and link a vertex and fragment shader pair.
pub unsafe fn program(gl: &glow::Context, vertex: &str, fragment: &str) -> Result<glow::Program, String> {
    let program = gl.create_program()?;
    for (kind, src) in [(glow::VERTEX_SHADER, vertex), (glow::FRAGMENT_SHADER, fragment)] {
        let s = gl.create_shader(kind)?;
        gl.shader_source(s, src);
        gl.compile_shader(s);
        if !gl.get_shader_compile_status(s) {
            return Err(format!("shader: {}", gl.get_shader_info_log(s)));
        }
        gl.attach_shader(program, s);
        gl.delete_shader(s);
    }
    gl.link_program(program);
    if !gl.get_program_link_status(program) {
        return Err(format!("link: {}", gl.get_program_info_log(program)));
    }
    Ok(program)
}

impl Drop for Gpu {
    /// Free GL objects, then the context. Every [`Target`] must be gone first.
    fn drop(&mut self) {
        let _ = self.make_current();
        unsafe {
            if let Some(mut c) = self.compositor.take() {
                c.destroy(&self.gl);
            }
            self.gl.delete_texture(self.texture);
            self.gl.delete_vertex_array(self.vao);
            self.gl.delete_program(self.program);
        }
        let _ = self.egl.make_current(self.display, None, None, None);
        let _ = self.egl.destroy_context(self.display, self.context);
    }
}

impl Drop for Target {
    /// Release the EGL surface, then the wl_egl_window (the Wayland surface itself
    /// belongs to the window and outlives this). The context stays.
    fn drop(&mut self) {
        // Not current on a destroyed surface: switch to no surface first.
        let current = self.egl.get_current_context();
        if let Some(ctx) = current {
            let _ = self.egl.make_current(self.display, None, None, Some(ctx));
        }
        let _ = self.egl.destroy_surface(self.display, self.surface);
        self.window.take();
    }
}

/// `r` clipped to a `w`×`h` desktop (empty rectangles stay empty, at the origin).
pub fn clip_rect(r: Rect, w: u32, h: u32) -> Rect {
    let (x0, y0) = (r.x.clamp(0, w as i32), r.y.clamp(0, h as i32));
    let (x1, y1) = ((r.x + r.width).clamp(x0, w as i32), (r.y + r.height).clamp(y0, h as i32));
    Rect { x: x0, y: y0, width: x1 - x0, height: y1 - y0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_keeps_regions_inside() {
        let r = |x, y, width, height| Rect { x, y, width, height };
        assert_eq!(clip_rect(r(0, 0, 100, 50), 80, 40), r(0, 0, 80, 40));
        assert_eq!(clip_rect(r(-10, 5, 30, 10), 80, 40), r(0, 5, 20, 10));
        assert_eq!(clip_rect(r(90, 50, 10, 10), 80, 40), r(80, 40, 0, 0));
    }
}
