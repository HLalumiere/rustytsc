//! File copy over the clipboard, through FreeRDP's file helper (`client_cliprdr_file`).
//!
//! * **Remote to local:** the server offers "FileGroupDescriptorW" (a packed list of file
//!   descriptors). FreeRDP's helper turns the list into files under its FUSE mount, whose
//!   contents it fetches from the server (FileContents requests) only when a local app
//!   reads them; a WinPR clipboard converts the list into a `text/uri-list` of those
//!   paths, which local file managers paste. Where the mount can't be made (the Flatpak
//!   sandbox), the files are copied from the server when pasted instead
//!   ([`crate::clipcopy`]): our FileContents requests share the channel's response
//!   callback with the helper's, told apart by stream id.
//! * **Local to remote:** a local `text/uri-list` becomes the packed list the server asks
//!   for; the helper then answers the server's FileContents requests from the local files.
//!
//! One [`Files`] lives in the session state; it holds the helper and a WinPR clipboard
//! while the channel is connected. [`ClipFiles`] is a cloneable handle for the front end's
//! helper threads; every use takes the lock, so the channel can't go away mid-call.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::clipcopy::{self, Ask};
use crate::session::guard;
use crate::sys;

/// The registered name Windows uses for a list of files on the clipboard.
pub const FILE_LIST_FORMAT: &str = "FileGroupDescriptorW";

/// Largest file list accepted (descriptors are 592 bytes; that is over 100,000 files).
const MAX_LIST: usize = 64 << 20;

struct Inner {
    file: *mut sys::CliprdrFileContext,
    clip: *mut sys::wClipboard,
    cliprdr: *mut sys::CliprdrClientContext,
}

/// Our FileContents requests waiting for the server, by stream id (`None` back: the
/// server said no).
type Waiting = HashMap<u32, SyncSender<Option<Vec<u8>>>>;
static PENDING: Mutex<Option<Waiting>> = Mutex::new(None);
/// Our stream ids, far from the helper's (which count from 0).
static NEXT_STREAM: AtomicU32 = AtomicU32::new(0x4000_0000);
/// The helper's FileContents response callback, for the responses that aren't ours.
static HELPER_RESPONSE: Mutex<sys::pcCliprdrServerFileContentsResponse> = Mutex::new(None);
/// How long one request may wait for the server.
const ANSWER_WAIT: Duration = Duration::from_secs(60);
/// A paste folder without its lock file is taken for one being made this long.
const MAKING: Duration = Duration::from_secs(3600);

fn pending<T>(f: impl FnOnce(&mut Waiting) -> T) -> T {
    f(PENDING.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_with(HashMap::new))
}

// Both are used only under the Files mutex (and by FreeRDP's own threads, which lock
// what they share themselves).
unsafe impl Send for Inner {}

/// The file helper for one session (see the module docs).
#[derive(Default)]
pub(crate) struct Files {
    inner: Mutex<Option<Inner>>,
    /// The folder of the last paste copied here (removed at the next, and when the
    /// channel goes).
    last_paste: Mutex<Option<clipcopy::Folder>>,
    /// Counts the server's format lists: a copy under way stops when it moves on.
    lists: AtomicU64,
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
        // The helper's response callback, behind ours (see the module docs).
        *HELPER_RESPONSE.lock().unwrap_or_else(PoisonError::into_inner) = (*cliprdr).ServerFileContentsResponse;
        (*cliprdr).ServerFileContentsResponse = Some(file_contents_response);
        *self.lock() = Some(Inner { file, clip, cliprdr });
        true
    }

    /// The channel is going away: unhook and free the helper.
    ///
    /// # Safety
    /// `cliprdr` is the channel [`attach`](Self::attach) hooked.
    pub(crate) unsafe fn detach(&self, cliprdr: *mut sys::CliprdrClientContext) {
        // A copy under way stops at once (its requests fail), then the helper goes; the
        // copy's thread holds the last copy's folder until it stops, and takes the
        // helper's lock for each request, so neither lock is held while waiting for it.
        self.lists.fetch_add(1, Ordering::AcqRel);
        pending(|p| p.clear());
        let taken = self.lock().take();
        if let Some(i) = taken {
            sys::cliprdr_file_context_uninit(i.file, cliprdr);
            sys::cliprdr_file_context_free(i.file);
            sys::ClipboardDestroy(i.clip);
        }
        // The last copy goes.
        self.last_paste.lock().unwrap_or_else(PoisonError::into_inner).take();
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

    /// The server sent a new format list (forget the old remote files; a copy of them
    /// under way stops).
    pub(crate) fn server_list_changed(&self) {
        self.lists.fetch_add(1, Ordering::AcqRel);
        pending(|p| p.clear());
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

/// How a paste that copies files from the server is going (see
/// [`ClipFiles::uris_from_server`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Copying {
    /// Starting: `files` files (folders not counted), `bytes` in all, the first named `first`.
    Started { files: usize, bytes: u64, first: String },
    /// `done` bytes copied so far.
    Progress { done: u64 },
    /// All there; the paste goes ahead.
    Done,
    /// Stopped: the remote clipboard changed (or the session ended) first.
    Stopped,
    /// It failed: why.
    Failed(String),
}

/// The session's file helper, for the front end (any thread).
#[derive(Clone)]
pub struct ClipFiles(pub(crate) Arc<Files>);

impl ClipFiles {
    /// Files can be pasted locally: the channel is up and both sides do file copy
    /// (through FreeRDP's FUSE mount, or copied when pasted where it can't be made).
    pub fn available(&self) -> bool {
        self.0.lock().as_ref().is_some_and(|i| unsafe { sys::cliprdr_file_context_current_flags(i.file) != 0 })
    }

    /// The server's file list (its "FileGroupDescriptorW" data) as a local
    /// `text/uri-list`: of files under FreeRDP's FUSE mount, or, where it can't be made,
    /// of copies fetched now (this waits for them, telling `progress` how it goes).
    /// `None` if it isn't a valid list or the files can't be had.
    pub fn uris_from_server(&self, list: &[u8], progress: &mut dyn FnMut(Copying)) -> Option<Vec<u8>> {
        if list.len() < 4 || list.len() > MAX_LIST {
            return None;
        }
        let fuse = self.0.lock().as_ref().is_some_and(|i| unsafe { sys::cliprdr_file_context_has_local_support(i.file) != 0 });
        if !fuse {
            return self.copy_from_server(list, progress);
        }
        let g = self.0.lock();
        let i = g.as_ref()?;
        unsafe {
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
                let winpr = take(i.clip, to)?;
                // The folder WinPR put in front of each name, as long as the lock is held.
                let delegate = sys::ClipboardGetDelegate(i.clip);
                let base = if delegate.is_null() || (*delegate).basePath.is_null() {
                    None
                } else {
                    Some(std::ffi::CStr::from_ptr((*delegate).basePath).to_bytes().to_vec())
                };
                Some(clean_fuse_list(&winpr, base.as_deref()))
            })();
            sys::ClipboardEmpty(i.clip);
            sys::ClipboardUnlock(i.clip);
            out
        }
    }

    /// Copy the listed files from the server into a new folder and name them (see
    /// [`crate::clipcopy`]).
    fn copy_from_server(&self, list: &[u8], progress: &mut dyn FnMut(Copying)) -> Option<Vec<u8>> {
        let entries = parse_list(list)?;
        let root = clipcopy::root()?;
        let list_now = self.0.lists.load(Ordering::Acquire);
        let mut last = self.0.last_paste.lock().unwrap_or_else(PoisonError::into_inner);
        // The last copy goes (its folder with it), and those of sessions that are gone.
        last.take();
        clipcopy::clean(&root, MAKING);
        let dest = match clipcopy::new_folder(&root) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("clipboard: no folder for pasted files: {e}");
                progress(Copying::Failed(format!("no folder for them: {e}")));
                return None;
            }
        };
        // Sizes are the server's: any u64, so the sum saturates.
        let known: u64 = entries.iter().filter_map(|e| e.size).fold(0, u64::saturating_add);
        let files = entries.iter().filter(|e| !e.dir).count();
        let first = entries[0].parts.join("/");
        eprintln!("clipboard: copying {files} file(s), {:.1} MB, from the remote computer to paste them (no FUSE mount here)", known as f64 / 1e6);
        progress(Copying::Started { files, bytes: known, first });
        let started = Instant::now();
        let current = || self.0.lists.load(Ordering::Acquire) == list_now;
        let fetch = |i, ask| if current() { self.ask(i, ask, list_now) } else { None };
        let free = || clipcopy::free_space(&dest.path);
        match clipcopy::copy(&entries, &dest.path, fetch, free, |done| progress(Copying::Progress { done })) {
            Ok(top) => {
                eprintln!("clipboard: copied in {:.1} s", started.elapsed().as_secs_f64());
                *last = Some(dest);
                progress(Copying::Done);
                Some(clipcopy::uri_list(&top))
            }
            Err(_) if !current() => {
                eprintln!("clipboard: copying files stopped: the remote clipboard changed");
                progress(Copying::Stopped);
                None
            }
            Err(e) => {
                eprintln!("clipboard: pasting files failed: {}", crate::devices::printable(&e.to_string()));
                progress(Copying::Failed(e.to_string()));
                None
            }
        }
    }

    /// Ask the server for part of entry `index` of its file list (the format list
    /// `list_now` counted), and wait for it. None at once if the list moved on or the
    /// channel went: registered first, then checked, so a `detach` in between either is
    /// seen here or drops the request with the rest.
    fn ask(&self, index: u32, ask: Ask, list_now: u64) -> Option<Vec<u8>> {
        let id = NEXT_STREAM.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = sync_channel(1);
        pending(|p| p.insert(id, tx));
        if self.0.lists.load(Ordering::Acquire) != list_now {
            pending(|p| p.remove(&id));
            return None;
        }
        let (flags, at, len) = match ask {
            Ask::Size => (sys::FILECONTENTS_SIZE, 0, 8),
            Ask::Range { at, len } => (sys::FILECONTENTS_RANGE, at, len),
        };
        let sent = {
            let g = self.0.lock();
            g.as_ref().is_some_and(|i| unsafe {
                let mut r: sys::CLIPRDR_FILE_CONTENTS_REQUEST = std::mem::zeroed();
                r.streamId = id;
                r.listIndex = index;
                r.dwFlags = flags;
                r.nPositionLow = at as u32;
                r.nPositionHigh = (at >> 32) as u32;
                r.cbRequested = len;
                (*i.cliprdr).ClientFileContentsRequest.is_some_and(|f| f(i.cliprdr, &r) == sys::CHANNEL_RC_OK)
            })
        };
        let answer = if sent { rx.recv_timeout(ANSWER_WAIT).ok().flatten() } else { None };
        pending(|p| p.remove(&id));
        answer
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

/// The server's FileContents responses: ours to the request waiting for it, the rest
/// to FreeRDP's helper.
unsafe extern "C" fn file_contents_response(c: *mut sys::CliprdrClientContext, r: *const sys::CLIPRDR_FILE_CONTENTS_RESPONSE) -> u32 {
    guard(sys::ERROR_INTERNAL_ERROR, || {
        let Some(resp) = r.as_ref() else { return sys::ERROR_INVALID_PARAMETER };
        if let Some(tx) = pending(|p| p.remove(&resp.streamId)) {
            let ok = u32::from(resp.common.msgFlags) & sys::CB_RESPONSE_OK != 0;
            let data = ok.then(|| if resp.requestedData.is_null() || resp.cbRequested == 0 { Vec::new() } else { std::slice::from_raw_parts(resp.requestedData, resp.cbRequested as usize).to_vec() });
            let _ = tx.try_send(data);
            return sys::CHANNEL_RC_OK;
        }
        let helper = *HELPER_RESPONSE.lock().unwrap_or_else(PoisonError::into_inner);
        helper.map_or(sys::CHANNEL_RC_OK, |f| f(c, r))
    })
}

/// The entries of a server's file list; `None` if it doesn't parse or names a path
/// that isn't safe here.
fn parse_list(list: &[u8]) -> Option<Vec<clipcopy::Entry>> {
    let mut arr: *mut sys::FILEDESCRIPTORW = std::ptr::null_mut();
    let mut count = 0u32;
    unsafe {
        if sys::cliprdr_parse_file_list(list.as_ptr(), list.len() as u32, &mut arr, &mut count) != 0 || arr.is_null() {
            return None;
        }
        let all = std::slice::from_raw_parts(arr, count as usize);
        let entries: Option<Vec<_>> = all
            .iter()
            .map(|d| clipcopy::entry(&d.cFileName, d.dwFlags, d.dwFileAttributes, (d.nFileSizeHigh, d.nFileSizeLow), (d.ftLastWriteTime.dwLowDateTime, d.ftLastWriteTime.dwHighDateTime)))
            .collect();
        libc_free(arr.cast());
        entries.filter(|e| !e.is_empty())
    }
}

/// WinPR's `text/uri-list` of the files under the FUSE mount, made like the one of
/// copied files ([`clipcopy::uri_list`]), so both ways give the same clean list (issue
/// #29). WinPR writes each line as `file://`, its base folder `base` as it is, `/`, and
/// the file name with only `#`, `?`, `*`, `!` and `%` percent-encoded, ends each line
/// with CRLF, and counts its string's NUL in the size. A list that isn't of that shape
/// is handed on as WinPR made it, without that NUL.
fn clean_fuse_list(winpr: &[u8], base: Option<&[u8]>) -> Vec<u8> {
    let text = winpr.strip_suffix(b"\0").unwrap_or(winpr);
    match base.and_then(|b| fuse_paths(text, b)) {
        Some(paths) => clipcopy::uri_list(&paths),
        None => {
            eprintln!("clipboard: the file list from FreeRDP isn't of the expected shape; passed on as it is");
            text.to_vec()
        }
    }
}

/// The paths in WinPR's list `text` (see [`clean_fuse_list`]); `None` if a line isn't
/// one WinPR writes under `base`.
fn fuse_paths(text: &[u8], base: &[u8]) -> Option<Vec<std::path::PathBuf>> {
    use std::os::unix::ffi::OsStringExt;
    // Every line ends with CRLF, the last too.
    let body = text.strip_suffix(b"\n")?;
    let mut paths = Vec::new();
    for line in body.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r")?;
        let name = line.strip_prefix(b"file://")?.strip_prefix(base)?.strip_prefix(b"/")?;
        if name.is_empty() || name.contains(&b'\r') || name.contains(&0) {
            return None;
        }
        let mut path = base.to_vec();
        path.push(b'/');
        let mut at = 0;
        while at < name.len() {
            if name[at] == b'%' {
                // Only what WinPR encodes, as it writes it ("%%%x" of an ASCII byte).
                let hex = name.get(at + 1..at + 3)?;
                if !hex.iter().all(u8::is_ascii_hexdigit) {
                    return None;
                }
                let b = u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?;
                if !b"#?*!%".contains(&b) {
                    return None;
                }
                path.push(b);
                at += 3;
            } else {
                path.push(name[at]);
                at += 1;
            }
        }
        paths.push(std::path::PathBuf::from(std::ffi::OsString::from_vec(path)));
    }
    Some(paths)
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
        assert_eq!(f.uris_from_server(&[1, 0, 0, 0], &mut |_| {}), None);
        assert_eq!(f.files_for_server(b"file:///etc/hostname\r\n"), None);
        assert_eq!(f.0.flags(), 0);
    }

    /// Issue #29: WinPR's list of the files under the FUSE mount (names encoded only in
    /// `# ? * ! %`, the base folder as it is, a NUL after the last CRLF) comes out as the
    /// list of copied files would: everything outside the unreserved set encoded, no NUL.
    #[test]
    fn fuse_lists_come_out_like_copied_ones() {
        use std::path::PathBuf;
        let base = b"/tmp/FreeRDP.123.0x55d0/4294967296";
        let winpr = "file:///tmp/FreeRDP.123.0x55d0/4294967296/alpha.txt\r\n\
file:///tmp/FreeRDP.123.0x55d0/4294967296/beta \u{e9}.bin\r\n\
file:///tmp/FreeRDP.123.0x55d0/4294967296/50%25 off %23 1%3f%2a%21.txt\r\n\0";
        let want = clipcopy::uri_list(&[
            PathBuf::from("/tmp/FreeRDP.123.0x55d0/4294967296/alpha.txt"),
            PathBuf::from("/tmp/FreeRDP.123.0x55d0/4294967296/beta \u{e9}.bin"),
            PathBuf::from("/tmp/FreeRDP.123.0x55d0/4294967296/50% off # 1?*!.txt"),
        ]);
        let got = clean_fuse_list(winpr.as_bytes(), Some(base));
        assert_eq!(String::from_utf8_lossy(&got), String::from_utf8_lossy(&want));
        assert_eq!(
            String::from_utf8(got).unwrap(),
            "file:///tmp/FreeRDP.123.0x55d0/4294967296/alpha.txt\r\n\
file:///tmp/FreeRDP.123.0x55d0/4294967296/beta%20%C3%A9.bin\r\n\
file:///tmp/FreeRDP.123.0x55d0/4294967296/50%25%20off%20%23%201%3F%2A%21.txt\r\n"
        );
        // A TMPDIR with a space, '#' and '%' in it: WinPR leaves the base folder as it is,
        // so it is taken as it is, not decoded.
        let base = "/tmp/my dir#2%41/FreeRDP.1.0x1/4294967296";
        let winpr = format!("file://{base}/a%25b.txt\r\n\0");
        let got = clean_fuse_list(winpr.as_bytes(), Some(base.as_bytes()));
        assert_eq!(got, clipcopy::uri_list(&[PathBuf::from(format!("{base}/a%b.txt"))]));
        assert_eq!(String::from_utf8(got).unwrap(), "file:///tmp/my%20dir%232%2541/FreeRDP.1.0x1/4294967296/a%25b.txt\r\n");
        // Without the NUL (a WinPR that doesn't count it) the same.
        let winpr = "file:///b/c%23.txt\r\n";
        assert_eq!(clean_fuse_list(winpr.as_bytes(), Some(b"/b")), b"file:///b/c%23.txt\r\n");
    }

    /// Not WinPR's shape (another base, an encoding WinPR never writes, no CRLF, no base):
    /// handed on as it came, without the NUL.
    #[test]
    fn other_fuse_lists_pass_on_without_their_nul() {
        for (list, base) in [
            ("file:///elsewhere/a.txt\r\n\0", Some("/b")),
            ("file:///b/a%20b.txt\r\n\0", Some("/b")),
            ("file:///b/a%2\r\n\0", Some("/b")),
            ("file:///b/a%+1.txt\r\n\0", Some("/b")),
            ("file:///b/a.txt\0", Some("/b")),
            ("file:///b/a.txt\n\0", Some("/b")),
            ("file:///b/\r\n\0", Some("/b")),
            ("\0", Some("/b")),
            ("file:///b/a.txt\r\n\0", None),
        ] {
            let got = clean_fuse_list(list.as_bytes(), base.map(str::as_bytes));
            assert_eq!(got, list.strip_suffix('\0').unwrap().as_bytes(), "{list:?}");
        }
    }
}
