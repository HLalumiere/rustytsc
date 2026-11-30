//! File copy over the clipboard, through FreeRDP's file helper (`client_cliprdr_file`).
//!
//! * **Remote to local:** the server offers "FileGroupDescriptorW" (a packed list of file
//!   descriptors). FreeRDP's helper turns the list into files under its FUSE mount, whose
//!   contents it fetches from the server (FileContents requests) only when a local app
//!   reads them; a WinPR clipboard converts the list into a `text/uri-list` of those
//!   paths, which local file managers paste.
//! * **Local to remote:** a local `text/uri-list` becomes the packed list the server asks
//!   for; the helper then answers the server's FileContents requests from the local files.
//!
//! One [`Files`] lives in the session state; it holds the helper and a WinPR clipboard
//! while the channel is connected. [`ClipFiles`] is a cloneable handle for the front end's
//! helper threads; every use takes the lock, so the channel can't go away mid-call.

use std::ffi::c_void;
use std::sync::{Arc, Mutex, PoisonError};

use crate::sys;

/// The registered name Windows uses for a list of files on the clipboard.
pub const FILE_LIST_FORMAT: &str = "FileGroupDescriptorW";

/// Largest file list accepted (descriptors are 592 bytes; that is over 100,000 files).
const MAX_LIST: usize = 64 << 20;

struct Inner {
    file: *mut sys::CliprdrFileContext,
    clip: *mut sys::wClipboard,
}

// Both are used only under the Files mutex (and by FreeRDP's own threads, which lock
// what they share themselves).
unsafe impl Send for Inner {}

/// The file helper for one session (see the module docs).
#[derive(Default)]
pub(crate) struct Files {
    inner: Mutex<Option<Inner>>,
}

impl Files {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Inner>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The channel connected: make the helper and hook it into `cliprdr` (which takes
    /// `custom` and the file-contents and lock callbacks). False if FreeRDP couldn't, and
    /// then `custom` is untouched.
    ///
    /// # Safety
    /// `ctx` is the live context, `cliprdr` its connected clipboard channel.
    pub(crate) unsafe fn attach(&self, ctx: *mut sys::rdpContext, cliprdr: *mut sys::CliprdrClientContext) -> bool {
        let file = sys::cliprdr_file_context_new(ctx.cast());
        if file.is_null() {
            return false;
        }
        let clip = sys::ClipboardCreate();
        if clip.is_null() || sys::cliprdr_file_context_set_locally_available(file, 1) == 0 || sys::cliprdr_file_context_init(file, cliprdr) == 0 {
            if !clip.is_null() {
                sys::ClipboardDestroy(clip);
            }
            sys::cliprdr_file_context_free(file);
            return false;
        }
        *self.lock() = Some(Inner { file, clip });
        true
    }

    /// The channel is going away: unhook and free the helper.
    ///
    /// # Safety
    /// `cliprdr` is the channel [`attach`](Self::attach) hooked.
    pub(crate) unsafe fn detach(&self, cliprdr: *mut sys::CliprdrClientContext) {
        if let Some(i) = self.lock().take() {
            sys::cliprdr_file_context_uninit(i.file, cliprdr);
            sys::cliprdr_file_context_free(i.file);
            sys::ClipboardDestroy(i.clip);
        }
    }

    /// Capability flags to announce (stream file clipping and friends), 0 without files.
    pub(crate) fn flags(&self) -> u32 {
        self.lock().as_ref().map_or(0, |i| unsafe { sys::cliprdr_file_context_current_flags(i.file) })
    }

    /// The server's general capability flags.
    pub(crate) fn set_remote_flags(&self, flags: u32) {
        if let Some(i) = self.lock().as_ref() {
            unsafe {
                let _ = sys::cliprdr_file_context_remote_set_flags(i.file, flags);
            }
        }
    }

    /// The server sent a new format list (forget the old remote files).
    pub(crate) fn server_list_changed(&self) {
        if let Some(i) = self.lock().as_ref() {
            unsafe {
                let _ = sys::cliprdr_file_context_notify_new_server_format_list(i.file);
            }
        }
    }

    /// We sent a new format list (forget the old local files).
    pub(crate) fn client_list_changed(&self) {
        if let Some(i) = self.lock().as_ref() {
            unsafe {
                let _ = sys::cliprdr_file_context_notify_new_client_format_list(i.file);
            }
        }
    }
}

/// The session's file helper, for the front end (any thread).
#[derive(Clone)]
pub struct ClipFiles(pub(crate) Arc<Files>);

impl ClipFiles {
    /// Files can be pasted locally (FreeRDP's FUSE mount works) and the channel is up.
    pub fn available(&self) -> bool {
        self.0.lock().as_ref().is_some_and(|i| unsafe { sys::cliprdr_file_context_has_local_support(i.file) != 0 })
    }

    /// The server's file list (its "FileGroupDescriptorW" data) as a local
    /// `text/uri-list` of files under FreeRDP's FUSE mount. `None` if it isn't a valid
    /// list or files can't be pasted here.
    pub fn uris_from_server(&self, list: &[u8]) -> Option<Vec<u8>> {
        if list.len() < 4 || list.len() > MAX_LIST {
            return None;
        }
        let g = self.0.lock();
        let i = g.as_ref()?;
        unsafe {
            if sys::cliprdr_file_context_has_local_support(i.file) == 0 {
                return None;
            }
            sys::ClipboardLock(i.clip);
            let out = (|| {
                if sys::cliprdr_file_context_update_server_data(i.file, i.clip, list.as_ptr().cast(), list.len()) == 0 {
                    return None;
                }
                let from = sys::ClipboardRegisterFormat(i.clip, c"FileGroupDescriptorW".as_ptr());
                let to = sys::ClipboardRegisterFormat(i.clip, c"text/uri-list".as_ptr());
                if sys::ClipboardSetData(i.clip, from, list.as_ptr().cast(), list.len() as u32) == 0 {
                    return None;
                }
                take(i.clip, to)
            })();
            sys::ClipboardEmpty(i.clip);
            sys::ClipboardUnlock(i.clip);
            out
        }
    }

    /// A local `text/uri-list` as the packed file list the server asks for; the helper
    /// keeps the files to answer the server's reads. `None` if no local file converts.
    pub fn files_for_server(&self, uri_list: &[u8]) -> Option<Vec<u8>> {
        if uri_list.is_empty() || uri_list.len() > MAX_LIST {
            return None;
        }
        let g = self.0.lock();
        let i = g.as_ref()?;
        unsafe {
            sys::ClipboardLock(i.clip);
            let out = (|| {
                if sys::cliprdr_file_context_update_client_data(i.file, uri_list.as_ptr().cast(), uri_list.len()) == 0 {
                    return None;
                }
                let from = sys::ClipboardRegisterFormat(i.clip, c"text/uri-list".as_ptr());
                let to = sys::ClipboardRegisterFormat(i.clip, c"FileGroupDescriptorW".as_ptr());
                if sys::ClipboardSetData(i.clip, from, uri_list.as_ptr().cast(), uri_list.len() as u32) == 0 {
                    return None;
                }
                let descriptors = take(i.clip, to)?;
                let size = std::mem::size_of::<sys::FILEDESCRIPTORW>();
                let count = descriptors.len() / size;
                if count == 0 {
                    return None;
                }
                let flags = sys::cliprdr_file_context_remote_get_flags(i.file);
                let mut data: *mut u8 = std::ptr::null_mut();
                let mut len = 0u32;
                // The descriptors are copied out of WinPR's buffer, so they may be unaligned.
                let aligned: Vec<sys::FILEDESCRIPTORW> =
                    descriptors.chunks_exact(size).map(|c| std::ptr::read_unaligned(c.as_ptr().cast())).collect();
                if sys::cliprdr_serialize_file_list_ex(flags, aligned.as_ptr(), count as u32, &mut data, &mut len) != 0 || data.is_null() {
                    return None;
                }
                let v = std::slice::from_raw_parts(data, len as usize).to_vec();
                libc_free(data.cast());
                Some(v)
            })();
            sys::ClipboardEmpty(i.clip);
            sys::ClipboardUnlock(i.clip);
            out
        }
    }
}

/// `clip`'s data in format `id`, copied out (and WinPR's buffer freed).
unsafe fn take(clip: *mut sys::wClipboard, id: u32) -> Option<Vec<u8>> {
    let mut len = 0u32;
    let p = sys::ClipboardGetData(clip, id, &mut len) as *mut u8;
    if p.is_null() {
        return None;
    }
    let v = std::slice::from_raw_parts(p, len as usize).to_vec();
    libc_free(p.cast());
    Some(v)
}

extern "C" {
    #[link_name = "free"]
    fn libc_free(p: *mut c_void);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_channel_nothing_converts() {
        let f = ClipFiles(Arc::default());
        assert!(!f.available());
        assert_eq!(f.uris_from_server(&[1, 0, 0, 0]), None);
        assert_eq!(f.files_for_server(b"file:///etc/hostname\r\n"), None);
        assert_eq!(f.0.flags(), 0);
    }
}
