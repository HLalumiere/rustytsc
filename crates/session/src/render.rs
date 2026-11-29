//! GPU presentation: the desktop lives in one GLES texture, damaged regions are
//! uploaded with `glTexSubImage2D`, and a full-surface quad draws it into an EGL surface
//! the size of the window in device pixels. Scaling (smart sizing, or until the server
//! follows a resize) happens here: bilinear when enlarging, trilinear from mipmaps when
//! shrinking, so text stays smooth. At 1:1 it is an exact copy.
//!
//! libEGL is loaded at run time, so a system without it falls back to shm.

use std::ffi::c_void;

use freerdp::Rect;
use glow::HasContext;
use khronos_egl as egl;
use wayland_client::{protocol::wl_surface::WlSurface, Connection, Proxy};
use wayland_egl::WlEglSurface;

use crate::desktop::Desktop;

type Egl = egl::DynamicInstance<egl::EGL1_4>;

const VERTEX: &str = "#version 300 es
out vec2 uv;
void main() {
    vec2 p = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1));
    uv = p;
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
/// a real failure is reported by [`Renderer::new`] and we fall back to shm.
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

/// An EGL context bound to one window surface.
pub struct Renderer {
    egl: Egl,
    display: egl::Display,
    context: egl::Context,
    surface: egl::Surface,
    // Dropped after the EGL surface that uses it (see Drop).
    window: Option<WlEglSurface>,
    gl: glow::Context,
    program: glow::Program,
    vao: glow::VertexArray,
    texture: glow::Texture,
    /// Desktop (texture) size.
    size: (u32, u32),
    /// EGL surface size: the window in device pixels.
    out: (u32, u32),
    /// The desktop region the texture holds.
    src: Rect,
    /// Mipmaps are kept up to date (the output is smaller than the desktop).
    mipmaps: bool,
}

impl Renderer {
    /// Set up EGL on the Wayland connection, a GLES 3 context and a `width`×`height`
    /// window surface for `surface`. Errors say which step failed; the caller falls
    /// back to shm.
    pub fn new(conn: &Connection, surface: &WlSurface, width: u32, height: u32) -> Result<Self, String> {
        let egl = unsafe { Egl::load_required() }.map_err(|e| format!("libEGL: {e}"))?;
        let native = conn.backend().display_ptr() as *mut c_void;
        let display = unsafe { egl.get_display(native) }.ok_or("no EGL display")?;
        egl.initialize(display).map_err(|e| format!("eglInitialize: {e}"))?;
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
        let window = WlEglSurface::new(surface.id(), width as i32, height as i32).map_err(|e| format!("wl_egl_window: {e}"))?;
        let esurface = unsafe { egl.create_window_surface(display, config, window.ptr() as egl::NativeWindowType, None) }
            .map_err(|e| format!("eglCreateWindowSurface: {e}"))?;
        egl.make_current(display, Some(esurface), Some(esurface), Some(context))
            .map_err(|e| format!("eglMakeCurrent: {e}"))?;
        // Pacing comes from our own frame callbacks; never block in eglSwapBuffers.
        let _ = egl.swap_interval(display, 0);
        let gl = unsafe {
            glow::Context::from_loader_function(|name| {
                egl.get_proc_address(name).map_or(std::ptr::null(), |p| p as *const c_void)
            })
        };
        let (program, vao, texture) = unsafe { setup_gl(&gl)? };
        Ok(Self {
            egl,
            display,
            context,
            surface: esurface,
            window: Some(window),
            gl,
            program,
            vao,
            texture,
            size: (0, 0),
            out: (width, height),
            mipmaps: false,
            src: Rect { x: 0, y: 0, width: 0, height: 0 },
        })
    }

    /// The GL driver's name, e.g. "D3D12 (NVIDIA ...)" on WSLg or "llvmpipe" for software.
    pub fn renderer_name(&self) -> String {
        unsafe { self.gl.get_parameter_string(glow::RENDERER) }
    }

    /// The EGL surface size the last frame was drawn at.
    pub fn output_size(&self) -> (u32, u32) {
        self.out
    }

    /// Copy `damage` from the desktop into the texture (all of it after a desktop size
    /// change), draw it scaled to `out` (the window in device pixels; the surface is
    /// resized to it first), and swap. The caller requests the frame callback first,
    /// since the swap commits the surface.
    pub fn present(&mut self, desk: &Desktop, damage: &[Rect], src: Rect, out: (u32, u32)) -> Result<(), String> {
        // `src` is the part of the desktop this surface shows (all of it for a window,
        // one monitor's area for a fullscreen output), clipped to the desktop.
        let src = clip_rect(src, desk.width, desk.height);
        // Each window has its own context (several in multi-monitor mode).
        self.egl
            .make_current(self.display, Some(self.surface), Some(self.surface), Some(self.context))
            .map_err(|e| format!("eglMakeCurrent: {e}"))?;
        let (w, h) = (src.width.max(1) as u32, src.height.max(1) as u32);
        let out = (out.0.max(1), out.1.max(1));
        if out != self.out {
            if let Some(win) = &self.window {
                win.resize(out.0 as i32, out.1 as i32, 0, 0);
            }
            self.out = out;
        }
        let at = |x: i32, y: i32| (y as usize * desk.width as usize + x as usize) * 4;
        let gl = &self.gl;
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, desk.width as i32);
            if self.size != (w, h) || self.src != src {
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::RGBA8 as i32,
                    w as i32,
                    h as i32,
                    0,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    Some(&desk.pixels[at(src.x, src.y)..]),
                );
                self.size = (w, h);
                self.src = src;
            } else {
                for r in damage {
                    // The part of the damage inside `src`, in texture coordinates.
                    let (x0, y0) = (r.x.max(src.x), r.y.max(src.y));
                    let (x1, y1) = ((r.x + r.width).min(src.x + src.width), (r.y + r.height).min(src.y + src.height));
                    if x1 <= x0 || y1 <= y0 {
                        continue;
                    }
                    gl.tex_sub_image_2d(
                        glow::TEXTURE_2D,
                        0,
                        x0 - src.x,
                        y0 - src.y,
                        x1 - x0,
                        y1 - y0,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelUnpackData::Slice(&desk.pixels[at(x0, y0)..]),
                    );
                }
            }
            // Shrinking samples from mipmaps (trilinear), or fine detail such as text
            // aliases; they are rebuilt after every upload while shrinking.
            let shrink = out.0 < w || out.1 < h;
            if shrink {
                gl.generate_mipmap(glow::TEXTURE_2D);
            }
            if shrink != self.mipmaps {
                let min = if shrink { glow::LINEAR_MIPMAP_LINEAR } else { glow::LINEAR };
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, min as i32);
                self.mipmaps = shrink;
            }
            gl.viewport(0, 0, out.0 as i32, out.1 as i32);
            gl.use_program(Some(self.program));
            gl.bind_vertex_array(Some(self.vao));
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
        }
        self.egl.swap_buffers(self.display, self.surface).map_err(|e| format!("eglSwapBuffers: {e}"))
    }
}

/// Compile the shaders and create the vertex array and the (empty) desktop texture.
unsafe fn setup_gl(gl: &glow::Context) -> Result<(glow::Program, glow::VertexArray, glow::Texture), String> {
    let program = gl.create_program()?;
    for (kind, src) in [(glow::VERTEX_SHADER, VERTEX), (glow::FRAGMENT_SHADER, FRAGMENT)] {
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

impl Drop for Renderer {
    /// Free GL objects, then the EGL surface, context and the wl_egl_window, in that
    /// order (the Wayland surface itself belongs to the window and outlives this).
    fn drop(&mut self) {
        unsafe {
            self.gl.delete_texture(self.texture);
            self.gl.delete_vertex_array(self.vao);
            self.gl.delete_program(self.program);
        }
        let _ = self.egl.make_current(self.display, None, None, None);
        let _ = self.egl.destroy_surface(self.display, self.surface);
        let _ = self.egl.destroy_context(self.display, self.context);
        self.window.take();
    }
}

/// `r` clipped to a `w`×`h` desktop (empty rectangles stay empty, at the origin).
fn clip_rect(r: Rect, w: u32, h: u32) -> Rect {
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
