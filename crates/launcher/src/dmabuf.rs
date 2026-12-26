//! Drawing from the session's own GPU memory (PLAN.md, "The app" §5.2, path 2): a dmabuf
//! becomes an EGL image (`EGL_EXT_image_dma_buf_import`), and that a texture of the
//! area's context.
//!
//! Who uses the memory when is told over the host socket, once the GPU is really done:
//! NVIDIA's driver orders nothing between two programs by itself. The session sends a
//! frame when its drawing has finished, and the area sends the buffer back when its own
//! has (see [`Viewport`](crate::viewport::Viewport)).

use std::ffi::c_void;
use std::os::fd::{AsRawFd, OwnedFd};
use std::rc::Rc;

use glow::HasContext;
use hostproto::BufferInfo;
use khronos_egl as egl;

use crate::viewport::Egl;

type EglImage = *mut c_void;
type CreateImage = unsafe extern "system" fn(*mut c_void, *mut c_void, egl::Enum, *mut c_void, *const egl::Int) -> EglImage;
type DestroyImage = unsafe extern "system" fn(*mut c_void, EglImage) -> egl::Boolean;
type TargetTexture = unsafe extern "system" fn(egl::Enum, EglImage);

const LINUX_DMA_BUF_EXT: egl::Enum = 0x3270;
const LINUX_DRM_FOURCC_EXT: egl::Int = 0x3271;
const PLANE0_FD: egl::Int = 0x3272;
const PLANE0_OFFSET: egl::Int = 0x3273;
const PLANE0_PITCH: egl::Int = 0x3274;
const PLANE0_MODIFIER_LO: egl::Int = 0x3443;
const PLANE0_MODIFIER_HI: egl::Int = 0x3444;

/// What imports a dmabuf into the context it was loaded on.
pub struct Import {
    display: egl::Display,
    create: CreateImage,
    destroy: DestroyImage,
    target: TargetTexture,
    /// `EGL_EXT_image_dma_buf_import_modifiers`: memory laid out some way of its own.
    modifiers: bool,
    /// `RUSTYTSC_TAB_SHARE=broken`: every import fails, for the tests.
    broken: bool,
}

/// An imported buffer.
pub struct Texture {
    pub texture: glow::Texture,
}

impl Import {
    /// For the current context, if its driver has what it takes. (GTK on X11 may draw with
    /// GLX: no EGL display then.)
    pub fn load(egl: &Rc<Egl>, gl: &glow::Context) -> Option<Self> {
        let display = egl.get_current_display()?;
        let exts = egl.query_string(Some(display), egl::EXTENSIONS).ok()?.to_string_lossy().into_owned();
        let has = |name: &str| exts.split(' ').any(|e| e == name);
        if !has("EGL_KHR_image_base") || !has("EGL_EXT_image_dma_buf_import") || !gl.supported_extensions().contains("GL_OES_EGL_image") {
            return None;
        }
        let at = |name: &str| egl.get_proc_address(name);
        // SAFETY: the extensions' entry points, with the signatures they define.
        unsafe {
            Some(Self {
                display,
                create: std::mem::transmute::<extern "system" fn(), CreateImage>(at("eglCreateImageKHR")?),
                destroy: std::mem::transmute::<extern "system" fn(), DestroyImage>(at("eglDestroyImageKHR")?),
                target: std::mem::transmute::<extern "system" fn(), TargetTexture>(at("glEGLImageTargetTexture2DOES")?),
                modifiers: has("EGL_EXT_image_dma_buf_import_modifiers"),
                broken: std::env::var_os("RUSTYTSC_TAB_SHARE").is_some_and(|s| s == "broken"),
            })
        }
    }

    /// A texture of the buffer `info` describes, in `fd` (still the caller's).
    pub unsafe fn texture(&self, gl: &glow::Context, info: &BufferInfo, fd: &OwnedFd) -> Result<Texture, String> {
        let attrs = attributes(info, fd.as_raw_fd(), self.modifiers)?;
        let image = (self.create)(self.display.as_ptr(), std::ptr::null_mut(), LINUX_DMA_BUF_EXT, std::ptr::null_mut(), attrs.as_ptr());
        if image.is_null() || self.broken {
            if !image.is_null() {
                (self.destroy)(self.display.as_ptr(), image);
            }
            return Err("the session's GPU buffer can't be drawn here".into());
        }
        // Errors of calls before this one aren't its own.
        for _ in 0..16 {
            if gl.get_error() == glow::NO_ERROR {
                break;
            }
        }
        let texture = gl.create_texture();
        if let Ok(t) = texture {
            gl.bind_texture(glow::TEXTURE_2D, Some(t));
            for (p, v) in [
                (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            ] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, p, v as i32);
            }
            (self.target)(glow::TEXTURE_2D, image);
        }
        // The texture keeps the memory.
        (self.destroy)(self.display.as_ptr(), image);
        let texture = texture.map_err(|e| format!("a texture: {e}"))?;
        match gl.get_error() {
            glow::NO_ERROR => Ok(Texture { texture }),
            e => {
                gl.delete_texture(texture);
                Err(format!("the session's GPU buffer can't be a texture here (GL error 0x{e:x})"))
            }
        }
    }
}

impl Texture {
    /// Free it, its context current; the session's own hold on the memory stays.
    pub unsafe fn delete(self, gl: &glow::Context) {
        gl.delete_texture(self.texture);
    }
}

/// What `eglCreateImageKHR` is told of the buffer. One laid out its own way can't be
/// imported where that can't be said: it would show as noise.
fn attributes(info: &BufferInfo, fd: i32, modifiers: bool) -> Result<Vec<egl::Int>, String> {
    let int = |v: u32| egl::Int::try_from(v).map_err(|_| "a GPU buffer out of range".to_string());
    let mut a = vec![egl::WIDTH, int(info.width)?, egl::HEIGHT, int(info.height)?];
    a.extend([LINUX_DRM_FOURCC_EXT, info.format as egl::Int, PLANE0_FD, fd, PLANE0_OFFSET, int(info.offset)?, PLANE0_PITCH, int(info.stride)?]);
    if info.modifier != hostproto::MODIFIER_UNKNOWN {
        if modifiers {
            a.extend([PLANE0_MODIFIER_LO, info.modifier as u32 as egl::Int, PLANE0_MODIFIER_HI, (info.modifier >> 32) as u32 as egl::Int]);
        } else if info.modifier != 0 {
            return Err("the session's GPU buffer is laid out in a way that can't be said here".into());
        }
    }
    a.push(egl::NONE);
    Ok(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_buffers_layout_is_told_whole_or_refused() {
        let info = BufferInfo { width: 1558, height: 1021, stride: 6272, format: u32::from_le_bytes(*b"AB24"), offset: 64, modifier: 0x0300_0000_0e08_0014 };
        let a = attributes(&info, 7, true).unwrap();
        let get = |k: egl::Int| a.chunks(2).find(|c| c[0] == k).map(|c| c[1]);
        assert_eq!((get(egl::WIDTH), get(egl::HEIGHT), get(PLANE0_FD)), (Some(1558), Some(1021), Some(7)));
        assert_eq!((get(PLANE0_PITCH), get(PLANE0_OFFSET)), (Some(6272), Some(64)));
        assert_eq!((get(PLANE0_MODIFIER_LO), get(PLANE0_MODIFIER_HI)), (Some(0x0e08_0014), Some(0x0300_0000)));
        assert_eq!((a.len() % 2, a.last()), (1, Some(&egl::NONE)));
        assert!(attributes(&info, 7, false).is_err(), "a layout that can't be said");
        for (modifier, modifiers) in [(hostproto::MODIFIER_UNKNOWN, true), (hostproto::MODIFIER_UNKNOWN, false), (0, false)] {
            let a = attributes(&BufferInfo { modifier, ..info }, 7, modifiers).unwrap();
            assert!(!a.contains(&PLANE0_MODIFIER_LO), "{modifier:x}");
        }
        assert!(attributes(&BufferInfo { stride: u32::MAX, ..info }, 7, true).is_err());
    }
}
