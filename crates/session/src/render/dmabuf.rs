//! The tab's pictures as dmabufs (PLAN.md, "The app" §5.2, path 2): GL textures whose
//! memory the app draws from itself, so that nothing is read back and uploaded again.
//! `EGL_MESA_image_dma_buf_export` gives a texture's memory as a descriptor (Mesa and
//! NVIDIA have it). `EGL_ANDROID_native_fence_sync` gives one that becomes readable once
//! the GPU is done: NVIDIA orders nothing between two programs by itself, so the app is
//! told of a picture only then.

use std::ffi::c_void;
use std::os::fd::{FromRawFd, OwnedFd};

use glow::HasContext;
use khronos_egl as egl;

use super::{clear_errors, gl_error, Egl};

type EglImage = *mut c_void;
type EglSync = *mut c_void;
type CreateImage = unsafe extern "system" fn(*mut c_void, *mut c_void, egl::Enum, *mut c_void, *const egl::Int) -> EglImage;
type DestroyImage = unsafe extern "system" fn(*mut c_void, EglImage) -> egl::Boolean;
type ExportQuery = unsafe extern "system" fn(*mut c_void, EglImage, *mut egl::Int, *mut egl::Int, *mut u64) -> egl::Boolean;
type ExportImage = unsafe extern "system" fn(*mut c_void, EglImage, *mut egl::Int, *mut egl::Int, *mut egl::Int) -> egl::Boolean;
type CreateSync = unsafe extern "system" fn(*mut c_void, egl::Enum, *const egl::Int) -> EglSync;
type DestroySync = unsafe extern "system" fn(*mut c_void, EglSync) -> egl::Boolean;
type DupFence = unsafe extern "system" fn(*mut c_void, EglSync) -> egl::Int;

const GL_TEXTURE_2D_KHR: egl::Enum = 0x30B1;
const SYNC_NATIVE_FENCE_ANDROID: egl::Enum = 0x3144;

/// The entry point `name`, as the type its extension defines.
macro_rules! entry {
    ($egl:expr, $name:literal, $t:ty) => {
        // SAFETY: the extension's entry point, with the signature it defines.
        $egl.get_proc_address($name).map(|f| unsafe { std::mem::transmute::<extern "system" fn(), $t>(f) })
    };
}

fn has(exts: &str, names: &[&str]) -> bool {
    names.iter().all(|n| exts.split(' ').any(|e| e == *n))
}

/// What gives a texture's memory away.
#[derive(Clone, Copy)]
pub struct Export {
    create: CreateImage,
    destroy: DestroyImage,
    query: ExportQuery,
    export: ExportImage,
}

impl Export {
    /// The entry points, if the display's extensions `exts` have them all.
    pub fn load(egl: &Egl, exts: &str) -> Option<Self> {
        if !has(exts, &["EGL_KHR_image_base", "EGL_KHR_gl_texture_2D_image", "EGL_MESA_image_dma_buf_export"]) {
            return None;
        }
        Some(Self {
            create: entry!(egl, "eglCreateImageKHR", CreateImage)?,
            destroy: entry!(egl, "eglDestroyImageKHR", DestroyImage)?,
            query: entry!(egl, "eglExportDMABUFImageQueryMESA", ExportQuery)?,
            export: entry!(egl, "eglExportDMABUFImageMESA", ExportImage)?,
        })
    }
}

/// What makes a descriptor of the GPU's work so far.
pub struct Fences {
    create: CreateSync,
    destroy: DestroySync,
    dup: DupFence,
}

impl Fences {
    pub fn load(egl: &Egl, exts: &str) -> Option<Self> {
        if !has(exts, &["EGL_KHR_fence_sync", "EGL_ANDROID_native_fence_sync"]) {
            return None;
        }
        Some(Self {
            create: entry!(egl, "eglCreateSyncKHR", CreateSync)?,
            destroy: entry!(egl, "eglDestroySyncKHR", DestroySync)?,
            dup: entry!(egl, "eglDupNativeFenceFDANDROID", DupFence)?,
        })
    }

    /// Readable once the GPU has done everything asked of the current context so far
    /// (which this flushes: the descriptor exists only then).
    pub fn descriptor(&self, gl: &glow::Context, display: egl::Display) -> Option<OwnedFd> {
        // SAFETY: a live display with its context current; the sync is ours to destroy,
        // and the descriptor a new one of ours.
        unsafe {
            let sync = (self.create)(display.as_ptr(), SYNC_NATIVE_FENCE_ANDROID, std::ptr::null());
            if sync.is_null() {
                return None;
            }
            gl.flush();
            let fd = (self.dup)(display.as_ptr(), sync);
            (self.destroy)(display.as_ptr(), sync);
            (fd >= 0).then(|| OwnedFd::from_raw_fd(fd))
        }
    }
}

/// One picture shared with the app: its texture, and a framebuffer to draw into it.
pub struct Picture {
    pub fbo: glow::Framebuffer,
    pub size: (u32, u32),
    texture: glow::Texture,
}

impl Picture {
    /// A `size` picture on the current `context`, with what the app needs to draw from it.
    pub unsafe fn new(gl: &glow::Context, export: &Export, display: egl::Display, context: egl::Context, size: (u32, u32)) -> Result<(Self, hostproto::BufferInfo, OwnedFd), String> {
        let picture = Picture { texture: gl.create_texture()?, fbo: gl.create_framebuffer()?, size };
        match picture.make(gl, export, display, context) {
            Ok((info, fd)) => Ok((picture, info, fd)),
            Err(e) => {
                picture.delete(gl);
                Err(format!("a shared picture, {}x{}: {e}", size.0, size.1))
            }
        }
    }

    unsafe fn make(&self, gl: &glow::Context, export: &Export, display: egl::Display, context: egl::Context) -> Result<(hostproto::BufferInfo, OwnedFd), String> {
        let (w, h) = self.size;
        clear_errors(gl);
        gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
        // No mipmaps: the image is the one level there is.
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
        gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, w as i32, h as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
        if let Some(e) = gl_error(gl) {
            return Err(e);
        }
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
        gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(self.texture), 0);
        let complete = gl.check_framebuffer_status(glow::FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE;
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        if !complete {
            return Err("its framebuffer is incomplete".into());
        }
        let name = self.texture.0.get() as usize as *mut c_void;
        let image = (export.create)(display.as_ptr(), context.as_ptr(), GL_TEXTURE_2D_KHR, name, [egl::NONE].as_ptr());
        if image.is_null() {
            return Err("no EGL image of it".into());
        }
        let (mut format, mut planes, mut modifier) = (0, 0, hostproto::MODIFIER_UNKNOWN);
        let (mut fds, mut strides, mut offsets) = ([-1; 4], [0; 4], [0; 4]);
        // Asked how many planes first: the other call fills as many of each array.
        let known = (export.query)(display.as_ptr(), image, &mut format, &mut planes, &mut modifier) == egl::TRUE;
        let exported = known && planes == 1 && (export.export)(display.as_ptr(), image, fds.as_mut_ptr(), strides.as_mut_ptr(), offsets.as_mut_ptr()) == egl::TRUE;
        // The memory lives on with the texture and the descriptor.
        (export.destroy)(display.as_ptr(), image);
        let fds: Vec<OwnedFd> = fds.into_iter().filter(|fd| *fd >= 0).map(|fd| OwnedFd::from_raw_fd(fd)).collect();
        if known && planes != 1 {
            return Err(format!("its memory has {planes} parts"));
        }
        match (exported, fds.into_iter().next(), u32::try_from(strides[0]), u32::try_from(offsets[0])) {
            (true, Some(fd), Ok(stride), Ok(offset)) => Ok((hostproto::BufferInfo { width: w, height: h, stride, format: format as u32, offset, modifier }, fd)),
            _ => Err("the driver didn't export it".into()),
        }
    }

    /// Free it (its context current); the app's own hold on the memory stays.
    pub unsafe fn delete(self, gl: &glow::Context) {
        gl.delete_framebuffer(self.fbo);
        gl.delete_texture(self.texture);
    }
}
