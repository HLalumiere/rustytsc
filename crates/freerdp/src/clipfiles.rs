//! File copy over the clipboard, through FreeRDP's file helper (`client_cliprdr_file`).
//!
//! * **Remote to local:** the server offers "FileGroupDescriptorW" (a packed list of file
//!   descriptors). FreeRDP's helper turns the list into files under its FUSE mount, whose
//!   contents it fetches from the server (FileContents requests) only when a local app
//!   reads them; a WinPR clipboard converts the list into a `text/uri-list` of those
//!   paths, which local file managers paste. Where the mount can't be made (the Flatpak
//!   sandbox), the files are copied from the server when pasted instead
//!   ([`crate::clipcopy`]), by FileContents requests of our own.
//! * **Local to remote:** a local `text/uri-list` becomes the packed list the server asks
//!   for; the helper then answers the server's FileContents requests from the local files.
//! * **Both at once, and after something else is copied:** where the server has the
//!   clipboard's locks, a paste under way goes on, either way ([`crate::clipheld`]): each
//!   copy that is held has a helper of its own ([`crate::cliphelper`]), or its copying
//!   goes on. Where it has none, the server's next list ends it.
//!
//! One [`Files`] lives in the session state; it holds the helpers while the channel is
//! connected. [`ClipFiles`] is a cloneable handle for the front end's helper threads;
//! every use holds them (a read lock), so the channel can't go away mid-call, and only the
//! channel's end waits for them all. The helpers' calls on the remote files are made one
//! at a time, as FreeRDP's own clients make them on the channel thread; a local folder
//! walk (its tables are its own, locked by FreeRDP) runs beside them, so a large paste to
//! the server holds up neither the channel nor the session.

use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, RwLockReadGuard};
use std::time::{Duration, Instant};

use crate::clipcopy::{self, Ask};
use crate::clipheld::{Copied, Made, Ours, Place, Theirs, KEEP, KEEP_OURS, MOST_HELD};
use crate::cliphelper::{Helper, Part, Wire, SLOTS};
use crate::sys;

pub use remote::{Copying, FILE_LIST_FORMAT};

/// Largest file list accepted (descriptors are 592 bytes; that is over 100,000 files).
const MAX_LIST: usize = 64 << 20;
/// How long one request may wait for the server.
const ANSWER_WAIT: Duration = Duration::from_secs(60);
/// A paste folder without its lock file is taken for one being made this long.
const MAKING: Duration = Duration::from_secs(3600);
/// How often what is held is looked at ([`Files::look_later`]).
const LOOK: Duration = Duration::from_secs(5);
/// How long a new helper's mount may take.
const MOUNTING: Duration = Duration::from_secs(3);
/// How long the channel's end waits for copies under way to stop and take their folders
/// away.
const STOPPING: Duration = Duration::from_secs(3);

/// The channel, while it is connected.
struct Inner {
    wire: Arc<Wire>,
    /// Made as they are needed, and kept. The first is there from the start, and answers
    /// the server's reads of our files.
    helpers: [OnceLock<Helper>; SLOTS],
}

impl Inner {
    /// The helper in that place, made if there is none.
    fn helper(&self, slot: usize, flags: u32) -> Option<&Helper> {
        let place = self.helpers.get(slot)?;
        if place.get().is_none() {
            let h = Helper::new(&self.wire, slot)?;
            h.set_remote_flags(flags);
            let _ = place.set(h);
        }
        place.get()
    }

    fn first(&self) -> Option<&Helper> {
        self.helpers[0].get()
    }

    /// The places whose helpers can show files. New ones aren't tried once a mount
    /// couldn't be made.
    fn usable(&self) -> impl Iterator<Item = usize> {
        // (Each is asked once: a mount that fails between two looks would have a new one tried.)
        let mounts: [Option<bool>; SLOTS] = std::array::from_fn(|slot| self.helpers[slot].get().map(Helper::mounts));
        let more = !mounts.contains(&Some(false));
        (0..SLOTS).filter(move |&slot| mounts[slot].unwrap_or(more))
    }
}

/// Files that a helper shows in its mount: its place, whose they are, WinPR's list of them,
/// and the folder in front of each name there.
struct Shown {
    slot: usize,
    copied: Arc<Copied>,
    winpr: Vec<u8>,
    base: Option<Vec<u8>>,
}

/// A folder of files copied here for a paste, and how long it stays once other files are
/// copied (a local program may still be at it); `None` until then.
struct Pasted {
    _folder: clipcopy::Folder,
    until: Option<Instant>,
}

/// The copies under way that are made here first ([`ClipFiles::copy_from_server`]).
#[derive(Default)]
struct UnderWay {
    count: Mutex<usize>,
    fewer: Condvar,
}

/// One of them, until this goes.
struct Counted<'a>(&'a UnderWay);

impl UnderWay {
    fn one_more(&self) -> Counted<'_> {
        *held(&self.count) += 1;
        Counted(self)
    }

    /// Wait until there are none, for `limit` at the most.
    fn wait(&self, limit: Duration) {
        let _ = self.fewer.wait_timeout_while(held(&self.count), limit, |n| *n > 0);
    }
}

impl Drop for Counted<'_> {
    fn drop(&mut self) {
        *held(&self.0.count) -= 1;
        self.0.fewer.notify_all();
    }
}

/// The file copy of one session (see the module docs).
#[derive(Default)]
pub(crate) struct Files {
    inner: RwLock<Option<Inner>>,
    /// The server's copies. Held for the helpers' calls on the server's files and lists.
    theirs: Mutex<Theirs>,
    /// Our copies, as the server may ask for them (held for a moment only).
    ours: Mutex<Ours>,
    /// Keys of ours the first helper may forget, once `local` is free.
    loose: Mutex<Vec<u32>>,
    /// Held for the first helper's calls on the local files (a walk of the folders copied).
    local: Mutex<()>,
    /// The capability flags to announce, 0 without the helper (read without a lock).
    flags: AtomicU32,
    /// The server's general capability flags.
    remote_flags: AtomicU32,
    /// The flags it was told of ours.
    announced: AtomicU32,
    /// The folders of pastes copied here, the newest last (they go a while after the next,
    /// and with the channel).
    pasted: Mutex<Vec<Pasted>>,
    copying: UnderWay,
    /// Held while files are shown, until their mount is there: libfuse tells `fusermount3`
    /// where to send a mount by the process's environment, and two made at once could each
    /// get the other's, and so the other copy's files.
    mounting: Mutex<()>,
    /// The id our last format list gave a list of files (0: it has none).
    list_format: AtomicU32,
    /// Counts the server's format lists: without a lock, a copy under way stops when it
    /// moves on.
    lists: AtomicU64,
    /// A thread looks at what is held now and then.
    looking: AtomicBool,
    /// Where a test has its pastes copied to.
    #[cfg(test)]
    root: Mutex<Option<std::path::PathBuf>>,
}

/// `time` ([`KEEP`], [`KEEP_OURS`]), or what a test sets for both
/// (`RUSTYTSC_TEST_CLIP_KEEP`, in seconds).
fn keep(time: Duration) -> Duration {
    static SET: OnceLock<Option<Duration>> = OnceLock::new();
    SET.get_or_init(|| std::env::var("RUSTYTSC_TEST_CLIP_KEEP").ok().and_then(|s| s.parse().ok()).map(Duration::from_secs)).unwrap_or(time)
}

/// Take out the folders whose time is up at `now`. They are deleted as they are dropped,
/// which is for after the lock on `pasted`.
fn take_old(pasted: &mut Vec<Pasted>, now: Instant) -> Vec<Pasted> {
    let (old, kept) = std::mem::take(pasted).into_iter().partition(|p| p.until.is_some_and(|until| now >= until));
    *pasted = kept;
    old
}

fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Files {
    /// The channel, held (shared) for a call.
    fn lock(&self) -> RwLockReadGuard<'_, Option<Inner>> {
        self.inner.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// The channel connected: make the first helper. False if FreeRDP couldn't.
    ///
    /// # Safety
    /// `cliprdr` is a connected clipboard channel, which stays until [`detach`](Self::detach).
    pub(crate) unsafe fn attach(&self, cliprdr: *mut sys::CliprdrClientContext) -> bool {
        let inner = Inner { wire: Wire::new(cliprdr), helpers: [const { OnceLock::new() }; SLOTS] };
        let Some(first) = inner.helper(0, 0) else { return false };
        let flags = first.flags();
        let mut g = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        self.remote_flags.store(0, Ordering::Release);
        self.announced.store(0, Ordering::Release);
        self.flags.store(flags, Ordering::Release);
        *held(&self.ours) = Ours::default();
        held(&self.loose).clear();
        *g = Some(inner);
        true
    }

    /// The channel is going away: what is under way stops, and the helpers go.
    pub(crate) fn detach(&self) {
        // A copy under way stops at once (its requests fail), then the helpers go; the
        // copy's thread takes the channel's lock for each request only, and the mounts'
        // threads, which the helpers' end waits for, take none of ours.
        self.lists.fetch_add(1, Ordering::AcqRel);
        for p in held(&self.theirs).end() {
            p.copied.end();
        }
        if let Some(i) = self.lock().as_ref() {
            i.wire.close();
        }
        self.flags.store(0, Ordering::Release);
        let taken = self.inner.write().unwrap_or_else(PoisonError::into_inner).take();
        drop(taken);
        // The copies go, those under way by their own threads: the process may end next.
        self.copying.wait(STOPPING);
        let pasted = std::mem::take(&mut *held(&self.pasted));
        drop(pasted);
    }

    /// Capability flags for the server (stream file clipping and friends), 0 without files.
    pub(crate) fn flags(&self) -> u32 {
        self.flags.load(Ordering::Acquire)
    }

    /// The server is ready, for the first time or anew: the flags to announce. What it had
    /// asked for isn't answered any more.
    pub(crate) fn announces(&self) -> u32 {
        let flags = self.flags();
        self.announced.store(flags, Ordering::Release);
        let gone = held(&self.ours).starts();
        if let Some(i) = self.lock().as_ref() {
            self.forget_ours(i, gone);
        }
        flags
    }

    /// Both sides do the clipboard's locks: the server says so, and was told that we do (it
    /// may say what it can again, and isn't told again then).
    fn locks(&self) -> bool {
        self.flags() & self.announced.load(Ordering::Acquire) & sys::CB_CAN_LOCK_CLIPDATA != 0
    }

    /// The server's general capability flags.
    pub(crate) fn set_remote_flags(&self, flags: u32) {
        if let Some(i) = self.lock().as_ref() {
            // (Not while a helper takes a list: it asks for them more than once.)
            let _t = held(&self.theirs);
            self.remote_flags.store(flags, Ordering::Release);
            for h in i.helpers.iter().filter_map(OnceLock::get) {
                h.set_remote_flags(flags);
            }
            let ours = i.first().map_or(0, Helper::flags);
            // FreeRDP leaves the locks out, as its helper can't keep what they keep; what
            // is missing there is in `clipheld` and `cliphelper`. No files, no locks.
            let locks = if ours != 0 { flags & sys::CB_CAN_LOCK_CLIPDATA } else { 0 };
            self.flags.store(ours | locks, Ordering::Release);
        }
    }

    /// The server sent a new format list, with files in it or not. Files of its last copy
    /// that are being pasted are held by their lock; without one they are forgotten, and a
    /// copy of them under way stops.
    pub(crate) fn server_list_changed(self: &Arc<Self>, files: bool) {
        let list = self.lists.fetch_add(1, Ordering::AcqRel) + 1;
        let g = self.lock();
        let Some(i) = g.as_ref() else { return };
        // Locked as soon as it is known, as Windows' client does: the server's clipboard
        // may move on before anything is pasted of it. A copy that can't be locked is
        // taken as from a server without locks.
        let next = files.then(|| Copied::new(list, self.locks().then(|| i.wire.lock()).flatten()));
        let mut t = held(&self.theirs);
        for p in t.turn(next) {
            self.let_go(i, p);
        }
        i.wire.forget_gone(list);
        self.look_later(&t);
    }

    /// The count of the server's format lists (see [`Files::server_list_changed`]): read
    /// on the channel thread as data comes, it names the list the data belongs to.
    pub(crate) fn list(&self) -> u64 {
        self.lists.load(Ordering::Acquire)
    }

    /// We send a new format list (told before, as the server may lock what is in it at
    /// once), which gives a list of files the id `files`, if it has one: the server's
    /// clipboard is ours then, and its last copy held or forgotten as when something is
    /// copied there.
    pub(crate) fn client_list_changed(self: &Arc<Self>, files: Option<u32>) {
        let g = self.lock();
        let Some(i) = g.as_ref() else { return };
        self.list_format.store(files.unwrap_or(0), Ordering::Release);
        let mut t = held(&self.theirs);
        for p in t.turn(None) {
            self.let_go(i, p);
        }
        let gone = held(&self.ours).turn(Instant::now());
        self.look_later(&t);
        drop(t);
        self.forget_ours(i, gone);
    }

    /// The server asks for our clipboard's data in the format `format`.
    pub(crate) fn server_asks(&self, format: u32) {
        let list = self.list_format.load(Ordering::Acquire);
        held(&self.ours).asks(list != 0 && format == list);
    }

    /// The session answers the oldest of the server's requests for data.
    pub(crate) fn server_answered(&self) {
        let gone = held(&self.ours).answered();
        if let Some(i) = self.lock().as_ref() {
            self.forget_ours(i, gone);
        }
    }

    /// Let go of a copy of the server's (`theirs` is held): what reads it fails, and its
    /// lock is given back.
    fn let_go(&self, i: &Inner, p: Place) {
        if let Some(h) = p.slot.and_then(|s| i.helpers[s].get()) {
            h.hide();
        }
        let Some(lock) = p.copied.lock else { return };
        p.copied.end();
        i.wire.forget_gone(self.list());
        i.wire.unlock(lock);
    }

    /// Where files go that are copied here for a paste.
    fn root(&self) -> Option<std::path::PathBuf> {
        #[cfg(test)]
        if let Some(root) = held(&self.root).clone() {
            return Some(root);
        }
        clipcopy::root()
    }

    /// Whether anything is kept that goes with time.
    fn holds(&self, theirs: &Theirs) -> bool {
        theirs.holds() || held(&self.pasted).iter().any(|p| p.until.is_some()) || held(&self.ours).holds()
    }

    /// See that what is held goes once it has been quiet for long enough, by a thread that
    /// runs as long as anything is.
    fn look_later(self: &Arc<Self>, theirs: &Theirs) {
        if !self.holds(theirs) || self.looking.swap(true, Ordering::AcqRel) {
            return;
        }
        let files = Arc::downgrade(self);
        let looks = std::thread::Builder::new().name("clip-held".into()).spawn(move || loop {
            std::thread::sleep(LOOK.min(keep(KEEP)));
            let Some(files) = files.upgrade() else { return };
            if !files.look() {
                return;
            }
        });
        if looks.is_err() {
            self.looking.store(false, Ordering::Release);
        }
    }

    /// Let go of what has been quiet for long enough. False once nothing is held.
    fn look(&self) -> bool {
        let g = self.lock();
        let Some(i) = g.as_ref() else {
            // (A channel that comes starts a thread again when it holds something.)
            self.looking.store(false, Ordering::Release);
            return false;
        };
        // (The channel's end waits for the folders that go here, as the process may end next.)
        let _one = self.copying.one_more();
        let now = Instant::now();
        let mut t = held(&self.theirs);
        for p in t.quiet(now, keep(KEEP)) {
            self.let_go(i, p);
        }
        let old = take_old(&mut held(&self.pasted), now);
        let gone = held(&self.ours).quiet(now, keep(KEEP_OURS));
        let any = self.holds(&t);
        if !any {
            // (With `theirs` held, as where a thread is started.)
            self.looking.store(false, Ordering::Release);
        }
        drop(t);
        self.forget_ours(i, gone);
        // (Deleting a folder can take long: nobody waits for it.)
        drop((g, old));
        any
    }

    /// The server locks what we hold on the clipboard, or is done with what it locked.
    pub(crate) fn server_locks(&self, id: u32, on: bool) {
        if let Some(i) = self.lock().as_ref().filter(|_| self.locks()) {
            let gone = {
                let mut ours = held(&self.ours);
                if on { ours.lock(id) } else { ours.unlock(id) }
            };
            self.forget_ours(i, gone);
        }
    }

    /// Have the first helper forget our files kept by these keys: now, or when the walk
    /// under way is done (the channel's thread doesn't wait for it).
    fn forget_ours(&self, i: &Inner, keys: Vec<u32>) {
        held(&self.loose).extend(keys);
        loop {
            {
                let Ok(_l) = self.local.try_lock() else { return };
                let loose = std::mem::take(&mut *held(&self.loose));
                for key in loose {
                    if let Some(h) = i.first() {
                        h.forget_ours(key);
                    }
                }
            }
            // One that came while `local` was held here is this thread's too.
            if held(&self.loose).is_empty() {
                return;
            }
        }
    }

    /// The server reads one of our files: of the copy it names by its lock, or of those it
    /// last asked for.
    ///
    /// # Safety
    /// `r` is a request of the channel attached, on its thread.
    pub(crate) unsafe fn server_reads(&self, c: *mut sys::CliprdrClientContext, r: &sys::CLIPRDR_FILE_CONTENTS_REQUEST) -> u32 {
        let g = self.lock();
        let Some(i) = g.as_ref() else { return sys::CHANNEL_RC_OK };
        // (A lock means nothing where there are none.)
        let lock = (r.haveClipDataId != 0 && self.locks()).then_some(r.clipDataId);
        let key = held(&self.ours).read(lock, Instant::now());
        if let (Some(key), Some(h)) = (key, i.first()) {
            return h.read_ours(key, r);
        }
        let mut no: sys::CLIPRDR_FILE_CONTENTS_RESPONSE = std::mem::zeroed();
        no.common.msgType = sys::CliprdrMsgType::CB_FILECONTENTS_RESPONSE as u16;
        no.common.msgFlags = sys::CB_RESPONSE_FAIL as u16;
        no.streamId = r.streamId;
        (*c).ClientFileContentsResponse.map_or(sys::CHANNEL_RC_OK, |f| f(c, &no))
    }

    /// The server's FileContents response: to the request waiting for it, ours or a
    /// helper's.
    ///
    /// # Safety
    /// `r` is a response as FreeRDP gives it, its data `cbRequested` bytes.
    pub(crate) unsafe fn server_answers(&self, r: &sys::CLIPRDR_FILE_CONTENTS_RESPONSE) -> u32 {
        let g = self.lock();
        let Some(i) = g.as_ref() else { return sys::CHANNEL_RC_OK };
        match i.wire.answer(r) {
            Some((slot, stream)) => i.helpers[slot].get().map_or(sys::CHANNEL_RC_OK, |h| h.answer(stream, r)),
            None => sys::CHANNEL_RC_OK,
        }
    }
}

/// The session's file helper, for the front end (any thread).
#[derive(Clone)]
pub struct ClipFiles(pub(crate) Arc<Files>, Option<u64>);

/// RDP's file copy as the session's shared code uses it.
impl remote::FileCopy for ClipFiles {
    fn available(&self) -> bool {
        ClipFiles::available(self)
    }

    fn uris_from_server(&self, list: &[u8], of: u64, progress: &mut dyn FnMut(Copying) -> bool) -> Option<Vec<u8>> {
        ClipFiles::uris_from_server(self, list, of, progress)
    }

    fn files_for_server(&self, uri_list: &[u8]) -> Option<Vec<u8>> {
        ClipFiles::files_for_server(self, uri_list)
    }
}

impl ClipFiles {
    /// To be had as one of the server's requests is served: a list made with it
    /// ([`files_for_server`](Self::files_for_server)) is for that one, the oldest that
    /// waits for its answer.
    pub(crate) fn new(files: &Arc<Files>) -> Self {
        let request = held(&files.ours).next_request();
        Self(files.clone(), request)
    }

    /// Files can be pasted locally: the channel is up and both sides do file copy
    /// (through FreeRDP's FUSE mount, or copied when pasted where it can't be made).
    pub fn available(&self) -> bool {
        self.0.flags() != 0
    }

    /// The server's file list (its "FileGroupDescriptorW" data) as a local
    /// `text/uri-list`: of files under FreeRDP's FUSE mount, or, where it can't be made,
    /// of copies fetched now (this waits for them, telling `progress` how it goes, which
    /// says whether to go on). `None` if it isn't a valid list or the files can't be had.
    ///
    /// Every name is checked before FreeRDP sees the list, whichever way it is pasted:
    /// the server's names become local paths, and FreeRDP's FUSE path takes `..`, `/` and
    /// line breaks in them as they are (a path out of the mount to any local file, or a
    /// URI line of the server's choosing).
    ///
    /// `of` is the server's format list the data belongs to, as
    /// [`ClipboardEvent::RemoteData`](crate::ClipboardEvent::RemoteData) gave it: files
    /// are asked for by their place in that list, so once the remote clipboard has moved
    /// on, nothing is begun (another list's files would come under these names). What was
    /// begun before goes on if the server has locks.
    pub fn uris_from_server(&self, list: &[u8], of: u64, progress: &mut dyn FnMut(Copying) -> bool) -> Option<Vec<u8>> {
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
        let fuse = self.0.lock().as_ref().and_then(Inner::first).is_some_and(Helper::mounts);
        if fuse && !fuse_tree_ok(&listed) {
            eprintln!("clipboard: the remote file list isn't a tree of folders and files; not pasted");
            return None;
        }
        if fuse {
            // The names WinPR's list must give, in order: the top-level entries'.
            let names: Vec<&str> = listed.iter().filter(|l| l.entry.parts.len() == 1).map(|l| l.entry.parts[0].as_str()).collect();
            let _alone = held(&self.0.mounting);
            if let Some(shown) = self.show(list, of)? {
                let uris = clean_fuse_list(&shown.winpr, shown.base.as_deref(), &names)?;
                if self.appears(&shown)? {
                    return Some(uris);
                }
                eprintln!("clipboard: one more FUSE mount can't be made; copying the files instead");
                self.hide(shown.slot, of);
            }
        }
        self.copy_from_server(listed.into_iter().map(|l| l.entry).collect(), of, progress)
    }

    /// Have a helper show the files of the server's list `of` (`list`, checked).
    /// `Some(None)` if no helper is free that could: others may show copies that are held,
    /// and more may not be had.
    fn show(&self, list: &[u8], of: u64) -> Option<Option<Shown>> {
        let f = &self.0;
        let g = f.lock();
        let i = g.as_ref()?;
        let mut t = held(&f.theirs);
        // Looked up under the lock: a list counted after this finds these files in their
        // place. There is none once the server's clipboard moved on, or a list of ours
        // was sent.
        if f.list() != of {
            return None;
        }
        let last = t.of(of)?.slot.filter(|slot| i.usable().any(|s| s == *slot));
        let Some(slot) = last.or_else(|| t.free_slot(i.usable())) else { return Some(None) };
        let Some(h) = i.helper(slot, f.remote_flags.load(Ordering::Acquire)) else { return Some(None) };
        let place = t.of(of)?;
        let Some((winpr, base)) = h.show(&place.copied, list) else {
            // (A new helper's mount may fail before it has the list.)
            place.slot = None;
            h.hide();
            return if h.mounts() { None } else { Some(None) };
        };
        place.slot = Some(slot);
        place.copied.set_pasted(true);
        Some(Some(Shown { slot, copied: place.copied.clone(), winpr, base }))
    }

    /// The helper at `slot` shows nothing of the server's list `of` after all.
    fn hide(&self, slot: usize, of: u64) {
        let g = self.0.lock();
        let mut t = held(&self.0.theirs);
        if let (Some(i), Some(place)) = (g.as_ref(), t.of(of).filter(|p| p.slot == Some(slot))) {
            place.slot = None;
            if let Some(h) = i.helpers[slot].get() {
                h.hide();
            }
        }
    }

    /// Wait until the files `shown` can be seen: a new helper's mount takes a moment. False
    /// if it can't be made, `None` if they aren't shown any more.
    fn appears(&self, shown: &Shown) -> Option<bool> {
        use std::os::unix::ffi::OsStrExt;
        let base = Path::new(std::ffi::OsStr::from_bytes(shown.base.as_deref()?));
        let started = Instant::now();
        loop {
            // (A folder of the mount: asking for it asks the server nothing.)
            if base.symlink_metadata().is_ok() {
                return Some(true);
            }
            {
                let g = self.0.lock();
                let helper = g.as_ref()?.helpers[shown.slot].get()?;
                if !helper.shows(&shown.copied) {
                    return None;
                }
                if !helper.mounts() || started.elapsed() > MOUNTING {
                    return Some(false);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Copy the listed files (of the server's format list `of`) from the server into a
    /// new folder and name them (see [`crate::clipcopy`]).
    fn copy_from_server(&self, entries: Vec<clipcopy::Entry>, of: u64, progress: &mut dyn FnMut(Copying) -> bool) -> Option<Vec<u8>> {
        let copied = {
            let mut t = held(&self.0.theirs);
            let copied = t.of(of)?.copied.clone();
            copied.set_pasted(true);
            copied
        };
        let _one = self.0.copying.one_more();
        let uris = self.copy_files(&copied, entries, progress);
        // Nothing more will be asked of it: if something else was copied meanwhile, its
        // lock goes back now.
        if let Some(i) = self.0.lock().as_ref() {
            let mut t = held(&self.0.theirs);
            if let Some(p) = t.done(&copied) {
                self.0.let_go(i, p);
            }
        }
        uris
    }

    fn copy_files(&self, copied: &Arc<Copied>, entries: Vec<clipcopy::Entry>, progress: &mut dyn FnMut(Copying) -> bool) -> Option<Vec<u8>> {
        let root = self.0.root()?;
        // Sizes are the server's: any u64, so the sum saturates.
        let known: u64 = entries.iter().filter_map(|e| e.size).fold(0, u64::saturating_add);
        self.make_room(&root, known);
        let dest = match clipcopy::new_folder(&root) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("clipboard: no folder for pasted files: {e}");
                progress(Copying::Failed(format!("no folder for them: {e}")));
                return None;
            }
        };
        let files = entries.iter().filter(|e| !e.dir).count();
        let first = entries[0].parts.join("/");
        eprintln!("clipboard: copying {files} file(s), {:.1} MB, from the remote computer to paste them (no FUSE mount here)", known as f64 / 1e6);
        progress(Copying::Started { files, bytes: known, first });
        let started = Instant::now();
        let wanted = std::cell::Cell::new(true);
        let there = || copied.there(self.0.list());
        let send = |i, ask| if wanted.get() && there() { self.ask(copied, i, ask) } else { None };
        let free = || clipcopy::free_space(&dest.path);
        match clipcopy::copy(&entries, &dest.path, send, Asked::answer, free, |done| wanted.set(wanted.get() && progress(Copying::Progress { done }))) {
            Ok(top) => {
                eprintln!("clipboard: copied in {:.1} s", started.elapsed().as_secs_f64());
                let mut pasted = held(&self.0.pasted);
                pasted.push(Pasted { _folder: dest, until: None });
                // (As many as copies are held beside the newest: each is an open file, and
                // what it holds.)
                let most = pasted.len().saturating_sub(MOST_HELD + 1);
                let old: Vec<_> = pasted.drain(..most).collect();
                drop(pasted);
                drop(old);
                progress(Copying::Done);
                Some(clipcopy::uri_list(&top))
            }
            Err(_) if !wanted.get() || !there() => {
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

    /// Before `bytes` more are copied under `root`: the last copies go after a while (a
    /// local program may be at them still), or now where there isn't room for both; those
    /// of sessions that are gone go too.
    fn make_room(&self, root: &Path, bytes: u64) {
        let now = Instant::now();
        let old = take_old(&mut held(&self.0.pasted), now);
        drop(old);
        for p in held(&self.0.pasted).iter_mut() {
            p.until.get_or_insert(now + keep(KEEP));
        }
        // (Before the first paste the folder isn't there: nothing to make room of.)
        if clipcopy::free_space(root).is_some_and(|free| free < bytes.saturating_add(clipcopy::RESERVE)) {
            let all = std::mem::take(&mut *held(&self.0.pasted));
            drop(all);
        }
        self.0.look_later(&held(&self.0.theirs));
        clipcopy::clean(root, MAKING);
    }

    /// Ask the server for part of entry `index` of the files `copied`; [`Asked::answer`]
    /// waits for it. None at once if they can't be asked for any more or the channel went:
    /// registered first, then checked, so that their end in between either is seen here
    /// or drops the request with the rest.
    fn ask(&self, copied: &Arc<Copied>, index: u32, ask: Ask) -> Option<Asked> {
        let (flags, at, len) = match ask {
            Ask::Size => (sys::FILECONTENTS_SIZE, 0, 8),
            Ask::Range { at, len } => (sys::FILECONTENTS_RANGE, at, len),
        };
        let (tx, rx) = sync_channel(1);
        let g = self.0.lock();
        let wire = &g.as_ref()?.wire;
        let id = wire.ask(copied, &Part { index, flags, at, len }, tx)?;
        let asked = Asked { wire: wire.clone(), id, rx };
        copied.there(self.0.list()).then_some(asked)
    }

    /// A local `text/uri-list` as the packed file list the server asks for; the helper
    /// keeps the files to answer the server's reads. `None` if no local file converts, or
    /// the server's request it is for was answered without it (another copy since): then
    /// it must not take the place of the next one's. Both walk the folders listed, which
    /// can take long: neither holds up the helper's other calls (see the module docs).
    pub fn files_for_server(&self, uri_list: &[u8]) -> Option<Vec<u8>> {
        if uri_list.is_empty() || uri_list.len() > MAX_LIST {
            return None;
        }
        {
            let g = self.0.lock();
            let i = g.as_ref()?;
            let helper = i.first()?;
            // The keys to forget, and whether the list is wanted.
            let (gone, wanted) = {
                let _l = held(&self.0.local);
                let made = held(&self.0.ours).begin(self.1?, uri_list);
                match made {
                    Made::Known => (Vec::new(), true),
                    Made::Late => (Vec::new(), false),
                    Made::New(asked) if !helper.keep_ours(asked.key, uri_list) => (vec![asked.key], false),
                    Made::New(asked) => match held(&self.0.ours).known(asked, uri_list, Instant::now()) {
                        Ok(gone) => (gone, true),
                        Err(key) => (vec![key], false),
                    },
                }
            };
            // (They may be of a copy that something took the place of meanwhile.)
            self.0.look_later(&held(&self.0.theirs));
            self.0.forget_ours(i, gone);
            if !wanted {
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
/// answer goes nowhere.
struct Asked {
    wire: Arc<Wire>,
    id: u32,
    rx: std::sync::mpsc::Receiver<Option<Vec<u8>>>,
}

impl Asked {
    /// Wait for the answer (`None`: the server said no, didn't answer in time, or the
    /// files were let go of or the channel went, which drops every request).
    fn answer(self) -> Option<Vec<u8>> {
        self.rx.recv_timeout(ANSWER_WAIT).ok().flatten()
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        self.wire.forget(self.id);
    }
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
pub(crate) unsafe fn take(clip: *mut sys::wClipboard, id: u32) -> Option<Vec<u8>> {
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

/// With a clipboard channel made up, and FreeRDP's helper on it.
#[cfg(test)]
#[path = "clipfiles_tests.rs"]
mod on_a_channel;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_channel_nothing_converts() {
        let f = ClipFiles::new(&Arc::default());
        assert!(!f.available());
        assert_eq!(f.uris_from_server(&[1, 0, 0, 0], 0, &mut |_| true), None);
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
    pub(super) fn packed(entries: &[(&str, u32)]) -> Vec<u8> {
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
        let f = ClipFiles::new(&Arc::default());
        assert_eq!(f.uris_from_server(&packed(&[("..", DIR)]), 0, &mut |_| true), None);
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
        let f = ClipFiles::new(&Arc::default());
        let _t = f.0.theirs.lock().unwrap();
        let _l = f.0.local.lock().unwrap();
        assert!(!f.available());
        assert_eq!(f.0.flags(), 0);
    }

    /// Review 2026-12-20 #65: a file list whose remote clipboard has moved on starts no
    /// copy (it would ask the new clipboard for its files by the old list's places).
    #[test]
    fn a_list_of_an_older_clipboard_copies_nothing() {
        let f = ClipFiles::new(&Arc::default());
        let of = f.0.list();
        f.0.server_list_changed(true);
        assert_eq!(f.0.list(), of + 1);
        let mut told = Vec::new();
        let mut tell = |c| {
            told.push(c);
            true
        };
        assert_eq!(f.uris_from_server(&packed(&[("a.txt", 0)]), of, &mut tell), None);
        assert_eq!(told, []);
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
