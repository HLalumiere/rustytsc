//! FreeRDP's file helper (`client_cliprdr_file`), several of them on one clipboard channel.
//!
//! The helper shows the files copied on the server under a FUSE mount and fetches what is
//! read of them, and it answers the server's reads of ours. As it is, it can't keep a copy
//! of the server's once something else is copied, whatever locks there are: it forgets
//! all its files then ("TODO: assign timeouts to old locks instead",
//! `cliprdr_file_context_notify_new_server_format_list`), which is why FreeRDP doesn't
//! announce CB_CAN_LOCK_CLIPDATA. Nor does it find our files by the server's locks in
//! every case: not when the same files are copied twice (it takes the second list for
//! known, and the new lock keeps nothing), and not when a server asks without a lock
//! while it has one.
//!
//! So each helper here shows one copy, and a copy that is held keeps its helper. A helper
//! expects a clipboard channel to itself: it gets a [`sys::CliprdrClientContext`] made up
//! for it, whose calls come here. Its requests go out with a stream id and a lock of ours
//! ([`Wire`]), and its own locks go nowhere: `clipheld` keeps those.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::clipheld::Copied;
use crate::session::guard;
use crate::sys;

/// How many helpers there may be: one for each copy held and one for the server's
/// clipboard. Before FreeRDP 3.34 two helpers of a process took the same folder for their
/// mount, so there is one alone, and files pasted while a copy held has it are copied here
/// first, as where nothing can be mounted.
pub(crate) const SLOTS: usize = if cfg!(freerdp_3_34) { crate::clipheld::MOST_HELD + 1 } else { 1 };

/// Who waits for the server's answer to a FileContents request.
enum Waiter {
    /// A copy of ours ([`crate::clipcopy`]): `None` if the server said no.
    Us(SyncSender<Option<Vec<u8>>>),
    /// The helper in that place, which knows the request by this stream id.
    Helper(usize, u32),
}

/// What is asked of the server about one file.
pub(crate) struct Part {
    pub index: u32,
    /// FILECONTENTS_SIZE or FILECONTENTS_RANGE.
    pub flags: u32,
    pub at: u64,
    pub len: u32,
}

/// The clipboard's channel, as the helpers and our own copies use it: the requests for the
/// server's files, and the locks on its copies.
pub(crate) struct Wire {
    cliprdr: *mut sys::CliprdrClientContext,
    /// The channel is closed: nothing is sent.
    closed: AtomicBool,
    /// Requests the server hasn't answered, by our stream id.
    waiting: Mutex<HashMap<u32, (Waiter, Arc<Copied>)>>,
    next_stream: AtomicU32,
    next_lock: AtomicU32,
}

// The channel's calls may come from any thread (FreeRDP queues what they send), and it
// outlives the wire (see `Files::detach`).
unsafe impl Send for Wire {}
unsafe impl Sync for Wire {}

impl Wire {
    pub(crate) fn new(cliprdr: *mut sys::CliprdrClientContext) -> Arc<Self> {
        Arc::new(Self { cliprdr, closed: AtomicBool::new(false), waiting: Mutex::default(), next_stream: AtomicU32::new(1), next_lock: AtomicU32::new(1) })
    }

    fn waiting(&self) -> MutexGuard<'_, HashMap<u32, (Waiter, Arc<Copied>)>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// The channel is closing: requests get no answer, and nothing is sent any more (the
    /// locks went with the channel; FreeRDP could only log an error for each, U17).
    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.waiting().clear();
    }

    /// Lock what the server's clipboard holds: the lock's number, if it could be sent.
    pub(crate) fn lock(&self) -> Option<u32> {
        if self.closed() {
            return None;
        }
        let id = self.next_lock.fetch_add(1, Ordering::Relaxed);
        unsafe {
            let mut l: sys::CLIPRDR_LOCK_CLIPBOARD_DATA = std::mem::zeroed();
            l.common.msgType = sys::CliprdrMsgType::CB_LOCK_CLIPDATA as u16;
            l.clipDataId = id;
            let send = (*self.cliprdr).ClientLockClipboardData?;
            (send(self.cliprdr, &l) == sys::CHANNEL_RC_OK).then_some(id)
        }
    }

    /// Give a lock back.
    pub(crate) fn unlock(&self, id: u32) {
        if self.closed() {
            return;
        }
        unsafe {
            let mut l: sys::CLIPRDR_UNLOCK_CLIPBOARD_DATA = std::mem::zeroed();
            l.common.msgType = sys::CliprdrMsgType::CB_UNLOCK_CLIPDATA as u16;
            l.clipDataId = id;
            if let Some(send) = (*self.cliprdr).ClientUnlockClipboardData {
                let _ = send(self.cliprdr, &l);
            }
        }
    }

    /// Ask for part of a file of `copied`, for a copy of ours: the answer comes on `to`.
    /// The request's stream id, or `None` if it couldn't be sent.
    pub(crate) fn ask(&self, copied: &Arc<Copied>, part: &Part, to: SyncSender<Option<Vec<u8>>>) -> Option<u32> {
        self.request(copied, part, Waiter::Us(to))
    }

    fn request(&self, copied: &Arc<Copied>, part: &Part, waiter: Waiter) -> Option<u32> {
        copied.touch();
        let id = {
            let mut waiting = self.waiting();
            let mut id = self.next_stream.fetch_add(1, Ordering::Relaxed);
            while waiting.contains_key(&id) {
                id = self.next_stream.fetch_add(1, Ordering::Relaxed);
            }
            // (Registered before it is sent, and closed after: the closing takes those
            // that it finds, and one that comes later sees it closed here.)
            waiting.insert(id, (waiter, copied.clone()));
            id
        };
        let sent = !self.closed() && unsafe {
            let mut r: sys::CLIPRDR_FILE_CONTENTS_REQUEST = std::mem::zeroed();
            r.common.msgType = sys::CliprdrMsgType::CB_FILECONTENTS_REQUEST as u16;
            r.streamId = id;
            r.listIndex = part.index;
            r.dwFlags = part.flags;
            r.nPositionLow = part.at as u32;
            r.nPositionHigh = (part.at >> 32) as u32;
            r.cbRequested = part.len;
            if let Some(lock) = copied.lock {
                r.haveClipDataId = 1;
                r.clipDataId = lock;
            }
            (*self.cliprdr).ClientFileContentsRequest.is_some_and(|f| f(self.cliprdr, &r) == sys::CHANNEL_RC_OK)
        };
        if sent {
            return Some(id);
        }
        self.waiting().remove(&id);
        None
    }

    /// The server answered: a request of ours is told here, and for a helper's its place
    /// comes back, with the stream id it knows the request by. An answer nobody waits for
    /// is dropped.
    ///
    /// # Safety
    /// `r` is a response as FreeRDP gives it, its data `cbRequested` bytes.
    pub(crate) unsafe fn answer(&self, r: &sys::CLIPRDR_FILE_CONTENTS_RESPONSE) -> Option<(usize, u32)> {
        let (waiter, copied) = self.waiting().remove(&r.streamId)?;
        copied.touch();
        match waiter {
            Waiter::Us(to) => {
                let ok = u32::from(r.common.msgFlags) & sys::CB_RESPONSE_OK != 0;
                let data = ok.then(|| if r.requestedData.is_null() || r.cbRequested == 0 { Vec::new() } else { std::slice::from_raw_parts(r.requestedData, r.cbRequested as usize).to_vec() });
                let _ = to.try_send(data);
                None
            }
            Waiter::Helper(slot, stream) => Some((slot, stream)),
        }
    }

    /// Nobody waits for the answer to request `id` any more.
    pub(crate) fn forget(&self, id: u32) {
        self.waiting().remove(&id);
    }

    /// Drop the requests for files that can't be asked for any more, the server's list
    /// being `list`.
    pub(crate) fn forget_gone(&self, list: u64) {
        self.waiting().retain(|_, (_, copied)| copied.there(list));
    }
}

/// What a helper's channel leads to.
struct Link {
    wire: Arc<Wire>,
    slot: usize,
    /// The copy whose files it shows.
    shows: Mutex<Option<Arc<Copied>>>,
}

/// One of FreeRDP's helpers, its channel, and a WinPR clipboard for its lists.
pub(crate) struct Helper {
    file: *mut sys::CliprdrFileContext,
    clip: *mut sys::wClipboard,
    /// Its channel, made by `Box` (its `handle` is the [`Link`], made so too).
    channel: *mut sys::CliprdrClientContext,
}

// Its calls on the server's files and the WinPR clipboard are made one at a time (under
// `Files::theirs`), as FreeRDP's own clients make them on one thread, its local walks
// under `Files::local`; the two touch different tables of the helper, each locked by
// FreeRDP itself (and FreeRDP's own threads lock what they share). It is freed once
// nothing else has it.
unsafe impl Send for Helper {}
unsafe impl Sync for Helper {}

impl Helper {
    /// A helper for the place `slot`. Its mount is made by a thread of its own, and may
    /// come a moment later ([`Files::shown`](crate::clipfiles)).
    pub(crate) fn new(wire: &Arc<Wire>, slot: usize) -> Option<Self> {
        unsafe {
            let link = Box::new(Link { wire: wire.clone(), slot, shows: Mutex::default() });
            let mut channel: Box<sys::CliprdrClientContext> = Box::new(std::mem::zeroed());
            channel.handle = Box::into_raw(link).cast();
            channel.ClientLockClipboardData = Some(helper_locks);
            channel.ClientUnlockClipboardData = Some(helper_unlocks);
            channel.ClientFileContentsRequest = Some(helper_requests);
            channel.ClientFileContentsResponse = Some(helper_responds);
            // From here on its end is `drop`'s.
            let mut h = Self { file: std::ptr::null_mut(), clip: std::ptr::null_mut(), channel: Box::into_raw(channel) };
            h.clip = sys::ClipboardCreate();
            h.file = sys::cliprdr_file_context_new(std::ptr::null_mut());
            let made = !h.clip.is_null() && !h.file.is_null();
            (made && sys::cliprdr_file_context_set_locally_available(h.file, 1) != 0 && sys::cliprdr_file_context_init(h.file, h.channel) != 0).then_some(h)
        }
    }

    fn link(&self) -> &Link {
        unsafe { &*(*self.channel).handle.cast::<Link>() }
    }

    fn set_shows(&self, copied: Option<Arc<Copied>>) {
        *self.link().shows.lock().unwrap_or_else(PoisonError::into_inner) = copied;
    }

    /// Whether it shows the files of `copied` still.
    pub(crate) fn shows(&self, copied: &Arc<Copied>) -> bool {
        self.link().shows.lock().unwrap_or_else(PoisonError::into_inner).as_ref().is_some_and(|c| Arc::ptr_eq(c, copied))
    }

    /// The server's general capability flags.
    pub(crate) fn set_remote_flags(&self, flags: u32) {
        unsafe {
            let _ = sys::cliprdr_file_context_remote_set_flags(self.file, flags);
        }
    }

    /// The capability flags for a server with those it was told of.
    pub(crate) fn flags(&self) -> u32 {
        unsafe { sys::cliprdr_file_context_current_flags(self.file) }
    }

    /// Whether files can be shown in its mount: not once mounting failed.
    pub(crate) fn mounts(&self) -> bool {
        unsafe { sys::cliprdr_file_context_has_local_support(self.file) != 0 }
    }

    /// Show the files of `copied` (`list`, its checked FileGroupDescriptorW): WinPR's list
    /// of them, and the folder in front of each name. Call under `Files::theirs`.
    pub(crate) fn show(&self, copied: &Arc<Copied>, list: &[u8]) -> Option<(Vec<u8>, Option<Vec<u8>>)> {
        unsafe {
            // The helper makes a place for a list's files as the list comes. (Without one
            // it fails an assertion on the files, which ends the process.)
            if sys::cliprdr_file_context_notify_new_server_format_list(self.file) != sys::CHANNEL_RC_OK {
                return None;
            }
            self.set_shows(Some(copied.clone()));
            sys::ClipboardLock(self.clip);
            let out = (|| {
                if sys::cliprdr_file_context_update_server_data(self.file, self.clip, list.as_ptr().cast(), list.len()) == 0 {
                    return None;
                }
                let from = sys::ClipboardRegisterFormat(self.clip, c"FileGroupDescriptorW".as_ptr());
                let to = sys::ClipboardRegisterFormat(self.clip, c"text/uri-list".as_ptr());
                if sys::ClipboardSetData(self.clip, from, list.as_ptr().cast(), list.len() as u32) == 0 {
                    return None;
                }
                let winpr = crate::clipfiles::take(self.clip, to)?;
                // The folder WinPR put in front of each name, as long as the lock is held.
                let delegate = sys::ClipboardGetDelegate(self.clip);
                let base = if delegate.is_null() || (*delegate).basePath.is_null() {
                    None
                } else {
                    Some(std::ffi::CStr::from_ptr((*delegate).basePath).to_bytes().to_vec())
                };
                Some((winpr, base))
            })();
            sys::ClipboardEmpty(self.clip);
            sys::ClipboardUnlock(self.clip);
            out
        }
    }

    /// Show nothing any more: reads under way fail. Call under `Files::theirs`.
    pub(crate) fn hide(&self) {
        self.set_shows(None);
        unsafe {
            let _ = sys::cliprdr_file_context_notify_new_client_format_list(self.file);
        }
    }

    /// The server answered the helper's request `stream`.
    ///
    /// # Safety
    /// As for [`Wire::answer`].
    pub(crate) unsafe fn answer(&self, stream: u32, r: &sys::CLIPRDR_FILE_CONTENTS_RESPONSE) -> u32 {
        let mut r = *r;
        r.streamId = stream;
        (*self.channel).ServerFileContentsResponse.map_or(sys::CHANNEL_RC_OK, |f| f(self.channel, &r))
    }

    /// Keep the files of a local `text/uri-list` by `key`, for the server's reads. It
    /// walks the folders listed. Call under `Files::local`.
    pub(crate) fn keep_ours(&self, key: u32, uris: &[u8]) -> bool {
        unsafe {
            let mut l: sys::CLIPRDR_LOCK_CLIPBOARD_DATA = std::mem::zeroed();
            l.clipDataId = key;
            // To the helper our key is the server's lock: the next list goes by it. Its
            // memory of the last list is emptied, or it would take the same one for known.
            let locked = (*self.channel).ServerLockClipboardData.is_some_and(|f| f(self.channel, &l) == sys::CHANNEL_RC_OK);
            let _ = sys::cliprdr_file_context_clear(self.file);
            locked && sys::cliprdr_file_context_update_client_data(self.file, uris.as_ptr().cast(), uris.len()) != 0
        }
    }

    /// Forget the files kept by `key`. Call under `Files::local`.
    pub(crate) fn forget_ours(&self, key: u32) {
        unsafe {
            let mut l: sys::CLIPRDR_UNLOCK_CLIPBOARD_DATA = std::mem::zeroed();
            l.clipDataId = key;
            if let Some(f) = (*self.channel).ServerUnlockClipboardData {
                let _ = f(self.channel, &l);
            }
        }
    }

    /// The server reads one of our files, of those kept by `key`: the helper answers it.
    pub(crate) fn read_ours(&self, key: u32, r: &sys::CLIPRDR_FILE_CONTENTS_REQUEST) -> u32 {
        let mut r = *r;
        r.haveClipDataId = 1;
        r.clipDataId = key;
        unsafe { (*self.channel).ServerFileContentsRequest.map_or(sys::CHANNEL_RC_OK, |f| f(self.channel, &r)) }
    }
}

impl Drop for Helper {
    /// The mount goes, and its thread, which this waits for: without a lock that one
    /// needs ([`Wire`]'s are held for a moment only).
    fn drop(&mut self) {
        unsafe {
            if !self.file.is_null() {
                sys::cliprdr_file_context_uninit(self.file, self.channel);
                sys::cliprdr_file_context_free(self.file);
            }
            if !self.clip.is_null() {
                sys::ClipboardDestroy(self.clip);
            }
            let channel = Box::from_raw(self.channel);
            drop(Box::from_raw(channel.handle.cast::<Link>()));
        }
    }
}

/// The helper locks what it shows: that is done already, by our own number.
unsafe extern "C" fn helper_locks(_: *mut sys::CliprdrClientContext, _: *const sys::CLIPRDR_LOCK_CLIPBOARD_DATA) -> u32 {
    sys::CHANNEL_RC_OK
}

/// The helper lets go of what it showed: our lock goes with the copy (`clipheld`).
unsafe extern "C" fn helper_unlocks(_: *mut sys::CliprdrClientContext, _: *const sys::CLIPRDR_UNLOCK_CLIPBOARD_DATA) -> u32 {
    sys::CHANNEL_RC_OK
}

/// A local program reads a file under the helper's mount (the mount's thread, which holds
/// the helper's table of files).
unsafe extern "C" fn helper_requests(c: *mut sys::CliprdrClientContext, r: *const sys::CLIPRDR_FILE_CONTENTS_REQUEST) -> u32 {
    guard(sys::ERROR_INTERNAL_ERROR, || {
        let (link, r) = (&*(*c).handle.cast::<Link>(), &*r);
        let shows = link.shows.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let Some(copied) = shows else { return sys::ERROR_INTERNAL_ERROR };
        let part = Part { index: r.listIndex, flags: r.dwFlags, at: (u64::from(r.nPositionHigh) << 32) | u64::from(r.nPositionLow), len: r.cbRequested };
        match link.wire.request(&copied, &part, Waiter::Helper(link.slot, r.streamId)) {
            Some(_) => sys::CHANNEL_RC_OK,
            None => sys::ERROR_INTERNAL_ERROR,
        }
    })
}

/// The helper answers the server's read of one of our files.
unsafe extern "C" fn helper_responds(c: *mut sys::CliprdrClientContext, r: *const sys::CLIPRDR_FILE_CONTENTS_RESPONSE) -> u32 {
    guard(sys::ERROR_INTERNAL_ERROR, || {
        let wire = &(*(*c).handle.cast::<Link>()).wire;
        if wire.closed() {
            return sys::ERROR_INTERNAL_ERROR;
        }
        (*wire.cliprdr).ClientFileContentsResponse.map_or(sys::ERROR_INTERNAL_ERROR, |f| f(wire.cliprdr, r))
    })
}
