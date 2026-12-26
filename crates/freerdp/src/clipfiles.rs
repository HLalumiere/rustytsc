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
//! helper threads; every use holds the helper (a read lock), so the channel can't go away
//! mid-call, and only the channel's end waits for them all. The helper's calls on the
//! remote files are made one at a time, as FreeRDP's own clients make them on the channel
//! thread; a local folder walk (its tables are its own, locked by FreeRDP) runs beside
//! them, so a large paste to the server holds up neither the channel nor the session.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard};
use std::time::{Duration, Instant};

use crate::clipcopy::{self, Ask};
use crate::session::guard;
use crate::sys;

pub use remote::{Copying, FILE_LIST_FORMAT};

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

// Freed only under the write lock. Under the read lock, the helper's calls on the remote
// files and the WinPR clipboard are made under `remote` (one at a time, as FreeRDP's own
// clients make them on one thread), its local walks under `local`; the two touch
// different tables of the helper, each locked by FreeRDP itself (and FreeRDP's own
// threads lock what they share).
unsafe impl Send for Inner {}
unsafe impl Sync for Inner {}

/// The file helper for one session (see the module docs).
#[derive(Default)]
pub(crate) struct Files {
    inner: RwLock<Option<Inner>>,
    /// Held for the helper's calls on the server's files and lists (and its flags).
    remote: Mutex<()>,
    /// Held for the helper's calls on the local files (a walk of the folders copied).
    local: Mutex<()>,
    /// The capability flags to announce, 0 without the helper (read without a lock).
    flags: AtomicU32,
    /// The server's general capability flags.
    remote_flags: AtomicU32,
    /// The folder of the last paste copied here (removed at the next, and when the
    /// channel goes).
    last_paste: Mutex<Option<clipcopy::Folder>>,
    /// Counts the server's format lists: a copy under way stops when it moves on.
    lists: AtomicU64,
    /// The server's format list the helper holds a place for, the one a list of its files
    /// can go in: its count in `lists` plus one, 0 for none (before the first, and once we
    /// sent a list of ours, which drops it: FreeRDP's helper would then fail an assertion
    /// on the server's files, which ends the process). Changed and read under `remote`.
    ready: AtomicU64,
}

impl Files {
    /// The helper, held (shared) for a call.
    fn lock(&self) -> RwLockReadGuard<'_, Option<Inner>> {
        self.inner.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Held for a call of the helper on the server's files (see `remote`).
    fn remote(&self) -> MutexGuard<'_, ()> {
        self.remote.lock().unwrap_or_else(PoisonError::into_inner)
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
        let mut g = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        self.remote_flags.store(0, Ordering::Release);
        self.ready.store(0, Ordering::Release);
        self.flags.store(sys::cliprdr_file_context_current_flags(file), Ordering::Release);
        *g = Some(Inner { file, clip, cliprdr });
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
        self.flags.store(0, Ordering::Release);
        let taken = self.inner.write().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(i) = taken {
            // The helper tells the server to unlock each copy it still has. The channel is
            // closed already, and its locks went with it: FreeRDP could only log an error
            // at the end of any session a remote copy was made in (U17).
            let unlock = (*cliprdr).ClientUnlockClipboardData.replace(unlocked_with_the_channel);
            sys::cliprdr_file_context_uninit(i.file, cliprdr);
            (*cliprdr).ClientUnlockClipboardData = unlock;
            sys::cliprdr_file_context_free(i.file);
            sys::ClipboardDestroy(i.clip);
        }
        // The last copy goes.
        self.last_paste.lock().unwrap_or_else(PoisonError::into_inner).take();
    }

    /// Capability flags to announce (stream file clipping and friends), 0 without files.
    pub(crate) fn flags(&self) -> u32 {
        self.flags.load(Ordering::Acquire)
    }

    /// The server's general capability flags.
    pub(crate) fn set_remote_flags(&self, flags: u32) {
        if let Some(i) = self.lock().as_ref() {
            let _r = self.remote();
            unsafe {
                let _ = sys::cliprdr_file_context_remote_set_flags(i.file, flags);
                self.remote_flags.store(flags, Ordering::Release);
                self.flags.store(sys::cliprdr_file_context_current_flags(i.file), Ordering::Release);
            }
        }
    }

    /// The server sent a new format list (forget the old remote files; a copy of them
    /// under way stops).
    pub(crate) fn server_list_changed(&self) {
        self.lists.fetch_add(1, Ordering::AcqRel);
        pending(|p| p.clear());
        if let Some(i) = self.lock().as_ref() {
            let _r = self.remote();
            // Counted before the lock: the latest list, if two raced to it.
            let now = self.list();
            let made = unsafe { sys::cliprdr_file_context_notify_new_server_format_list(i.file) } == sys::CHANNEL_RC_OK;
            self.ready.store(if made { now + 1 } else { 0 }, Ordering::Release);
        }
    }

    /// The helper holds a place for the files of the server's list `of` (call under
    /// `remote`; see `ready`).
    fn ready_for(&self, of: u64) -> bool {
        self.ready.load(Ordering::Acquire) == of.wrapping_add(1)
    }

    /// The count of the server's format lists (see [`Files::server_list_changed`]): read
    /// on the channel thread as data comes, it names the list the data belongs to.
    pub(crate) fn list(&self) -> u64 {
        self.lists.load(Ordering::Acquire)
    }

    /// We sent a new format list (forget the old local files).
    pub(crate) fn client_list_changed(&self) {
        // It clears the helper's entries for the server's files (its remote side), not
        // the list of local files a walk may be filling. They aren't made again until the
        // server's next list, so its files can't go in them until then.
        let g = self.lock();
        let _r = self.remote();
        self.ready.store(0, Ordering::Release);
        if let Some(i) = g.as_ref() {
            unsafe {
                let _ = sys::cliprdr_file_context_notify_new_client_format_list(i.file);
            }
        }
    }
}

/// The session's file helper, for the front end (any thread).
#[derive(Clone)]
pub struct ClipFiles(pub(crate) Arc<Files>);

/// RDP's file copy as the session's shared code uses it.
impl remote::FileCopy for ClipFiles {
    fn available(&self) -> bool {
        ClipFiles::available(self)
    }

    fn uris_from_server(&self, list: &[u8], of: u64, progress: &mut dyn FnMut(Copying)) -> Option<Vec<u8>> {
        ClipFiles::uris_from_server(self, list, of, progress)
    }

    fn files_for_server(&self, uri_list: &[u8]) -> Option<Vec<u8>> {
        ClipFiles::files_for_server(self, uri_list)
    }
}

impl ClipFiles {
    /// Files can be pasted locally: the channel is up and both sides do file copy
    /// (through FreeRDP's FUSE mount, or copied when pasted where it can't be made).
    pub fn available(&self) -> bool {
        self.0.flags() != 0
    }

    /// The server's file list (its "FileGroupDescriptorW" data) as a local
    /// `text/uri-list`: of files under FreeRDP's FUSE mount, or, where it can't be made,
    /// of copies fetched now (this waits for them, telling `progress` how it goes).
    /// `None` if it isn't a valid list or the files can't be had.
    ///
    /// Every name is checked before FreeRDP sees the list, whichever way it is pasted:
    /// the server's names become local paths, and FreeRDP's FUSE path takes `..`, `/` and
    /// line breaks in them as they are (a path out of the mount to any local file, or a
    /// URI line of the server's choosing).
    ///
    /// `of` is the server's format list the data belongs to, as
    /// [`ClipboardEvent::RemoteData`](crate::ClipboardEvent::RemoteData) gave it: files
    /// are asked for by their place in that list, so once the remote clipboard has moved
    /// on, nothing is asked (another list's files would come under these names).
    pub fn uris_from_server(&self, list: &[u8], of: u64, progress: &mut dyn FnMut(Copying)) -> Option<Vec<u8>> {
        if list.len() < 4 || list.len() > MAX_LIST {
            return None;
        }
        let Some(listed) = parse_list(list) else {
            eprintln!("clipboard: the remote file list is malformed or names a path that isn't safe here; not pasted");
            return None;
        };
        if self.0.list() != of {
            return None; // the remote clipboard changed since
        }
        let fuse = self.0.lock().as_ref().is_some_and(|i| unsafe { sys::cliprdr_file_context_has_local_support(i.file) != 0 });
        if !fuse {
            return self.copy_from_server(listed.into_iter().map(|l| l.entry).collect(), of, progress);
        }
        if !fuse_tree_ok(&listed) {
            eprintln!("clipboard: the remote file list isn't a tree of folders and files; not pasted");
            return None;
        }
        // The names WinPR's list must give, in order: the top-level entries'.
        let names: Vec<&str> = listed.iter().filter(|l| l.entry.parts.len() == 1).map(|l| l.entry.parts[0].as_str()).collect();
        let g = self.0.lock();
        let i = g.as_ref()?;
        let _r = self.0.remote();
        // Checked again under the lock: a new list counted after this is told to the
        // helper only once the lock is free, and then drops what is set here. A list of
        // ours sent since the server's dropped the helper's place for its files.
        if self.0.list() != of || !self.0.ready_for(of) {
            return None;
        }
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
                clean_fuse_list(&winpr, base.as_deref(), &names)
            })();
            sys::ClipboardEmpty(i.clip);
            sys::ClipboardUnlock(i.clip);
            out
        }
    }

    /// Copy the listed files (of the server's format list `list_now`) from the server
    /// into a new folder and name them (see [`crate::clipcopy`]).
    fn copy_from_server(&self, entries: Vec<clipcopy::Entry>, list_now: u64, progress: &mut dyn FnMut(Copying)) -> Option<Vec<u8>> {
        let root = clipcopy::root()?;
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
        let send = |i, ask| if current() { self.ask(i, ask, list_now) } else { None };
        let free = || clipcopy::free_space(&dest.path);
        match clipcopy::copy(&entries, &dest.path, send, Asked::answer, free, |done| progress(Copying::Progress { done })) {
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
    /// `list_now` counted); [`Asked::answer`] waits for it. None at once if the list moved
    /// on or the channel went: registered first, then checked, so a `detach` in between
    /// either is seen here or drops the request with the rest.
    fn ask(&self, index: u32, ask: Ask, list_now: u64) -> Option<Asked> {
        let id = NEXT_STREAM.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = sync_channel(1);
        pending(|p| p.insert(id, tx));
        let asked = Asked { id, rx };
        if self.0.lists.load(Ordering::Acquire) != list_now {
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
        sent.then_some(asked)
    }

    /// A local `text/uri-list` as the packed file list the server asks for; the helper
    /// keeps the files to answer the server's reads. `None` if no local file converts.
    /// Both walk the folders listed, which can take long: neither holds up the helper's
    /// other calls (see the module docs).
    pub fn files_for_server(&self, uri_list: &[u8]) -> Option<Vec<u8>> {
        if uri_list.is_empty() || uri_list.len() > MAX_LIST {
            return None;
        }
        {
            let g = self.0.lock();
            let i = g.as_ref()?;
            let _l = self.0.local.lock().unwrap_or_else(PoisonError::into_inner);
            if unsafe { sys::cliprdr_file_context_update_client_data(i.file, uri_list.as_ptr().cast(), uri_list.len()) } == 0 {
                return None;
            }
        }
        packed_list(uri_list, self.0.remote_flags.load(Ordering::Acquire))
    }
}

/// A local `text/uri-list` as the packed file list for a server with general capability
/// flags `flags`, by a WinPR clipboard of this call's own (it needs nothing of the
/// helper, so no lock). `None` if no local file converts.
fn packed_list(uri_list: &[u8], flags: u32) -> Option<Vec<u8>> {
    unsafe {
        let clip = sys::ClipboardCreate();
        if clip.is_null() {
            return None;
        }
        let out = (|| {
            let from = sys::ClipboardRegisterFormat(clip, c"text/uri-list".as_ptr());
            let to = sys::ClipboardRegisterFormat(clip, c"FileGroupDescriptorW".as_ptr());
            if sys::ClipboardSetData(clip, from, uri_list.as_ptr().cast(), uri_list.len() as u32) == 0 {
                return None;
            }
            let descriptors = take(clip, to)?;
            let size = std::mem::size_of::<sys::FILEDESCRIPTORW>();
            let count = descriptors.len() / size;
            if count == 0 {
                return None;
            }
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
        sys::ClipboardDestroy(clip);
        out
    }
}

/// One of our FileContents requests, sent: its answer comes on `rx`. Dropped unanswered
/// (a copy that failed or stopped with requests in flight), it is forgotten, and a late
/// answer goes to the helper, which ignores a stream id it didn't ask for.
struct Asked {
    id: u32,
    rx: std::sync::mpsc::Receiver<Option<Vec<u8>>>,
}

impl Asked {
    /// Wait for the answer (`None`: the server said no, didn't answer in time, or the
    /// list moved on or the channel went, which drops every request).
    fn answer(self) -> Option<Vec<u8>> {
        self.rx.recv_timeout(ANSWER_WAIT).ok().flatten()
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        pending(|p| p.remove(&self.id));
    }
}

/// In place of the clipboard channel's unlock request once the channel is closed.
unsafe extern "C" fn unlocked_with_the_channel(_: *mut sys::CliprdrClientContext, _: *const sys::CLIPRDR_UNLOCK_CLIPBOARD_DATA) -> u32 {
    sys::CHANNEL_RC_OK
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

/// One entry of a server's file list, checked ([`clipcopy::entry`]).
struct Listed {
    entry: clipcopy::Entry,
    /// FreeRDP's helper takes it for a folder: by its attribute alone, whether or not the
    /// descriptor's flags say the attributes are valid.
    folder: bool,
}

/// The entries of a server's file list; `None` if it doesn't parse or names a path
/// that isn't safe here.
fn parse_list(list: &[u8]) -> Option<Vec<Listed>> {
    let mut arr: *mut sys::FILEDESCRIPTORW = std::ptr::null_mut();
    let mut count = 0u32;
    unsafe {
        if sys::cliprdr_parse_file_list(list.as_ptr(), list.len() as u32, &mut arr, &mut count) != 0 || arr.is_null() {
            return None;
        }
        let all = std::slice::from_raw_parts(arr, count as usize);
        let entries: Option<Vec<_>> = all
            .iter()
            .map(|d| {
                let entry = clipcopy::entry(&d.cFileName, d.dwFlags, d.dwFileAttributes, (d.nFileSizeHigh, d.nFileSizeLow), (d.ftLastWriteTime.dwLowDateTime, d.ftLastWriteTime.dwHighDateTime))?;
                Some(Listed { entry, folder: d.dwFileAttributes & sys::FILE_ATTRIBUTE_DIRECTORY != 0 })
            })
            .collect();
        libc_free(arr.cast());
        entries.filter(|e| !e.is_empty())
    }
}

/// Whether FreeRDP's FUSE helper can take every entry of a checked list: each entry's
/// folder came before it, as a folder (the helper finds it by name among the entries it
/// took for folders), and no path comes twice. An entry it can't place makes the helper
/// drop the list and then fail an assertion on the next entry, which ends the process.
fn fuse_tree_ok(listed: &[Listed]) -> bool {
    use std::collections::HashSet;
    let mut seen: HashSet<&[String]> = HashSet::new();
    let mut folders: HashSet<&[String]> = HashSet::new();
    for l in listed {
        let parts = l.entry.parts.as_slice();
        let placed = match parts.split_last() {
            Some((_, [])) => true,
            Some((_, parent)) => folders.contains(parent),
            None => false,
        };
        if !placed || !seen.insert(parts) {
            return false;
        }
        if l.folder {
            folders.insert(parts);
        }
    }
    true
}

/// WinPR's `text/uri-list` of the files under the FUSE mount, made like the one of
/// copied files ([`clipcopy::uri_list`]), so both ways give the same clean list (issue
/// #29). WinPR writes each line as `file://`, its base folder `base` as it is, `/`, and
/// the file name with only `#`, `?`, `*`, `!` and `%` percent-encoded, ends each line
/// with CRLF, and counts its string's NUL in the size. Its lines must name exactly
/// `names`, the list's checked top-level entries, in order: a list that doesn't (or
/// isn't of that shape) fails the paste rather than pass on paths nobody checked.
fn clean_fuse_list(winpr: &[u8], base: Option<&[u8]>, names: &[&str]) -> Option<Vec<u8>> {
    let text = winpr.strip_suffix(b"\0").unwrap_or(winpr);
    let paths = base.and_then(|b| fuse_paths(text, b, names));
    if paths.is_none() {
        eprintln!("clipboard: the file list from FreeRDP isn't the one of the files copied; not pasted");
    }
    paths.map(|p| clipcopy::uri_list(&p))
}

/// The paths in WinPR's list `text` (see [`clean_fuse_list`]); `None` if a line isn't
/// one WinPR writes under `base`, or its lines don't name `names` in order.
fn fuse_paths(text: &[u8], base: &[u8], names: &[&str]) -> Option<Vec<std::path::PathBuf>> {
    use std::os::unix::ffi::OsStringExt;
    // Every line ends with CRLF, the last too.
    let body = text.strip_suffix(b"\n")?;
    let lines: Vec<&[u8]> = body.split(|&b| b == b'\n').collect();
    if lines.len() != names.len() {
        return None;
    }
    let mut paths = Vec::new();
    for (line, want) in lines.into_iter().zip(names) {
        let line = line.strip_suffix(b"\r")?;
        let name = line.strip_prefix(b"file://")?.strip_prefix(base)?.strip_prefix(b"/")?;
        let mut path = base.to_vec();
        path.push(b'/');
        let start = path.len();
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
        // One name in the mount's folder, the one checked: never a path out of it.
        let decoded = &path[start..];
        let unsafe_name = decoded.is_empty() || decoded == b"." || decoded == b".." || decoded.contains(&b'/') || decoded.iter().any(|&b| b < 0x20);
        if unsafe_name || decoded != want.as_bytes() {
            return None;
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
        assert_eq!(f.uris_from_server(&[1, 0, 0, 0], 0, &mut |_| {}), None);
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
        let names = ["alpha.txt", "beta \u{e9}.bin", "50% off # 1?*!.txt"];
        let got = clean_fuse_list(winpr.as_bytes(), Some(base), &names).unwrap();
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
        let got = clean_fuse_list(winpr.as_bytes(), Some(base.as_bytes()), &["a%b.txt"]).unwrap();
        assert_eq!(got, clipcopy::uri_list(&[PathBuf::from(format!("{base}/a%b.txt"))]));
        assert_eq!(String::from_utf8(got).unwrap(), "file:///tmp/my%20dir%232%2541/FreeRDP.1.0x1/4294967296/a%25b.txt\r\n");
        // Without the NUL (a WinPR that doesn't count it) the same.
        let winpr = "file:///b/c%23.txt\r\n";
        assert_eq!(clean_fuse_list(winpr.as_bytes(), Some(b"/b"), &["c#.txt"]).unwrap(), b"file:///b/c%23.txt\r\n");
    }

    /// Not WinPR's shape (another base, an encoding WinPR never writes, no CRLF, no base),
    /// or not the names checked (a path out of the mount, a line the server added): the
    /// paste fails, nothing is passed on (review 2026-12-20 #17).
    #[test]
    fn other_fuse_lists_are_refused() {
        for (list, base, names) in [
            ("file:///elsewhere/a.txt\r\n\0", Some("/b"), &["a.txt"][..]),
            ("file:///b/a%20b.txt\r\n\0", Some("/b"), &["a b.txt"]),
            ("file:///b/a%2\r\n\0", Some("/b"), &["a%2"]),
            ("file:///b/a%+1.txt\r\n\0", Some("/b"), &["a%+1.txt"]),
            ("file:///b/a.txt\0", Some("/b"), &["a.txt"]),
            ("file:///b/a.txt\n\0", Some("/b"), &["a.txt"]),
            ("file:///b/\r\n\0", Some("/b"), &[""]),
            ("\0", Some("/b"), &[]),
            ("file:///b/a.txt\r\n\0", None, &["a.txt"]),
            // Paths out of the mount, whatever the names were said to be.
            ("file:///b/../../home/u/.ssh/id_ed25519\r\n\0", Some("/b"), &["../../home/u/.ssh/id_ed25519"]),
            ("file:///b/..\r\n\0", Some("/b"), &[".."]),
            ("file:///b/.\r\n\0", Some("/b"), &["."]),
            ("file:///b/x/y\r\n\0", Some("/b"), &["x/y"]),
            ("file:///b/a\tb\r\n\0", Some("/b"), &["a\tb"]),
            // A name with a line break: a URI line of the server's choosing.
            ("file:///b/x\nfile:///etc/passwd\r\n\0", Some("/b"), &["x\nfile:///etc/passwd"]),
            ("file:///b/x\r\nfile:///etc/passwd\r\n\0", Some("/b"), &["x"]),
            // Another name, or another count, than the list checked.
            ("file:///b/a.txt\r\n\0", Some("/b"), &["b.txt"]),
            ("file:///b/a.txt\r\nfile:///b/b.txt\r\n\0", Some("/b"), &["a.txt"]),
            ("file:///b/a.txt\r\n\0", Some("/b"), &["a.txt", "b.txt"]),
        ] {
            assert_eq!(clean_fuse_list(list.as_bytes(), base.map(str::as_bytes), names), None, "{list:?}");
        }
    }

    /// A server's list, packed as on the wire: (name, attributes) of each entry.
    fn packed(entries: &[(&str, u32)]) -> Vec<u8> {
        let ds: Vec<sys::FILEDESCRIPTORW> = entries
            .iter()
            .map(|(name, attributes)| {
                let mut d: sys::FILEDESCRIPTORW = unsafe { std::mem::zeroed() };
                d.dwFlags = sys::FD_FLAGS::FD_ATTRIBUTES | sys::FD_FLAGS::FD_FILESIZE;
                d.dwFileAttributes = *attributes;
                for (to, c) in d.cFileName.iter_mut().zip(name.encode_utf16()) {
                    *to = c;
                }
                d
            })
            .collect();
        let mut data: *mut u8 = std::ptr::null_mut();
        let mut len = 0u32;
        unsafe {
            assert_eq!(sys::cliprdr_serialize_file_list_ex(sys::CB_STREAM_FILECLIP_ENABLED, ds.as_ptr(), ds.len() as u32, &mut data, &mut len), 0);
            let v = std::slice::from_raw_parts(data, len as usize).to_vec();
            libc_free(data.cast());
            v
        }
    }

    const DIR: u32 = sys::FILE_ATTRIBUTE_DIRECTORY;

    /// Review 2026-12-20 #17: a hostile server's names are refused before FreeRDP sees
    /// the list, for both ways of pasting (FUSE or copied).
    #[test]
    fn hostile_remote_names_are_refused() {
        let good = packed(&[("dir", DIR), ("dir\\a.txt", 0), ("b.txt", 0)]);
        let listed = parse_list(&good).unwrap();
        assert!(fuse_tree_ok(&listed));
        let parts: Vec<_> = listed.iter().map(|l| l.entry.parts.join("/")).collect();
        assert_eq!(parts, ["dir", "dir/a.txt", "b.txt"]);
        for bad in [
            "../../../../home/u/.ssh/id_ed25519",
            "..",
            "..\\..\\etc",
            "a\\..\\..\\b",
            "a/b",
            "/etc/passwd",
            "x\nfile:///etc/passwd",
            "x\r",
            "\\x",
            "C:\\x",
            "",
        ] {
            for attributes in [0, DIR] {
                assert!(parse_list(&packed(&[("ok.txt", 0), (bad, attributes)])).is_none(), "{bad:?}");
            }
        }
        // Without a channel nothing converts either way.
        let f = ClipFiles(Arc::default());
        assert_eq!(f.uris_from_server(&packed(&[("..", DIR)]), 0, &mut |_| {}), None);
    }

    /// Review 2026-12-20 #17 (fix review): names Linux allows and Windows doesn't (from a
    /// server that isn't Windows) paste either way: the list is taken, the FUSE helper can
    /// place it, WinPR's list of it is read back to the same names, and the copied files'
    /// list encodes them. Paths out of the folder stay refused with them in.
    #[test]
    fn names_linux_allows_are_pasted() {
        let list = packed(&[("what?.txt", 0), ("a:b", DIR), ("a:b\\<x> \"y\" | *.md", 0), ("notes: v2.txt", 0)]);
        let listed = parse_list(&list).unwrap();
        assert!(fuse_tree_ok(&listed));
        let parts: Vec<_> = listed.iter().map(|l| l.entry.parts.join("/")).collect();
        assert_eq!(parts, ["what?.txt", "a:b", "a:b/<x> \"y\" | *.md", "notes: v2.txt"]);
        // WinPR's list of the top-level entries, as it writes it ("%%%x").
        let winpr = "file:///b/what%3f.txt\r\nfile:///b/a:b\r\nfile:///b/notes: v2.txt\r\n\0";
        let got = clean_fuse_list(winpr.as_bytes(), Some(b"/b"), &["what?.txt", "a:b", "notes: v2.txt"]).unwrap();
        assert_eq!(got, b"file:///b/what%3F.txt\r\nfile:///b/a%3Ab\r\nfile:///b/notes%3A%20v2.txt\r\n");
        for bad in ["a:b\\..\\..\\x", "what?\\.\\x", "a:b/../x", "a?\nfile:///etc/passwd", "C:\\x"] {
            assert!(parse_list(&packed(&[("ok.txt", 0), (bad, 0)])).is_none(), "{bad:?}");
        }
    }

    /// Review 2026-12-20 #62: a local list converts for the server without the helper or
    /// its locks (folders walked), and the flags are read without them.
    #[test]
    fn local_lists_convert_without_the_helper() {
        let dir = std::env::temp_dir().join(format!("rustytsc-packed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/b.txt"), b"bee").unwrap();
        let uris = clipcopy::uri_list(&[dir.join("sub")]);
        let packed = packed_list(&uris, sys::CB_STREAM_FILECLIP_ENABLED).unwrap();
        let listed = parse_list(&packed).unwrap();
        let parts: Vec<_> = listed.iter().map(|l| (l.entry.parts.join("/"), l.folder, l.entry.size)).collect();
        assert_eq!(parts, [("sub".to_string(), true, Some(0)), ("sub/b.txt".to_string(), false, Some(3))]);
        assert!(fuse_tree_ok(&listed));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(packed_list(b"file:///nonexistent-rustytsc/x\r\n", sys::CB_STREAM_FILECLIP_ENABLED), None);
        // Flags come from what the helper said last, not from it.
        let f = ClipFiles(Arc::default());
        let _r = f.0.remote();
        let _l = f.0.local.lock().unwrap();
        assert!(!f.available());
        assert_eq!(f.0.flags(), 0);
    }

    /// Review 2026-12-20 #65: a file list whose remote clipboard has moved on starts no
    /// copy (it would ask the new clipboard for its files by the old list's places).
    #[test]
    fn a_list_of_an_older_clipboard_copies_nothing() {
        let f = ClipFiles(Arc::default());
        let of = f.0.list();
        f.0.server_list_changed();
        assert_eq!(f.0.list(), of + 1);
        let mut told = Vec::new();
        assert_eq!(f.uris_from_server(&packed(&[("a.txt", 0)]), of, &mut |c| told.push(c)), None);
        assert_eq!(told, []);
    }

    /// Review 2026-12-20 #65 (fix review): a list of ours, sent after the server's, drops
    /// the helper's place for the server's files until its next list; the server's list
    /// isn't handed to the helper meanwhile (FreeRDP would end the process on an assertion).
    #[test]
    fn a_list_of_ours_stops_the_servers_files_going_to_the_helper() {
        let f = ClipFiles(Arc::default());
        assert!(!f.0.ready_for(f.0.list()), "nothing before the server's first list");
        // As the server's list sets it with the helper there.
        let of = f.0.list();
        f.0.ready.store(of + 1, Ordering::Release);
        assert!(f.0.ready_for(of) && !f.0.ready_for(of + 1));
        f.0.client_list_changed();
        assert_eq!(f.0.list(), of, "the server's list is still the same");
        assert!(!f.0.ready_for(of));
    }

    /// Review 2026-12-20 #17: lists FreeRDP's FUSE helper can't place every entry of
    /// (which ends the process on an assertion) are refused before it sees them; the
    /// copy that is pasted without FUSE makes the folders it needs.
    #[test]
    fn fuse_lists_must_be_trees() {
        let tree = |entries: &[(&str, u32)]| fuse_tree_ok(&parse_list(&packed(entries)).unwrap());
        assert!(tree(&[("a", DIR), ("a\\b", DIR), ("a\\b\\c.txt", 0), ("d.txt", 0)]));
        // A folder that isn't listed, or comes after what it holds, or is a file.
        assert!(!tree(&[("x\\y", 0), ("z", 0)]));
        assert!(!tree(&[("a\\b.txt", 0), ("a", DIR)]));
        assert!(!tree(&[("a", 0), ("a\\b.txt", 0)]));
        // A path twice.
        assert!(!tree(&[("a", DIR), ("a", DIR)]));
        assert!(!tree(&[("a.txt", 0), ("a.txt", 0)]));
        // The helper takes the attribute alone for a folder, flags or not.
        let mut d = packed(&[("a", DIR), ("a\\b.txt", 0)]);
        d[4..8].copy_from_slice(&0u32.to_le_bytes());
        let listed = parse_list(&d).unwrap();
        assert!(!listed[0].entry.dir && listed[0].folder);
        assert!(fuse_tree_ok(&listed));
    }
}
