//! The file copy on a clipboard channel made up for the test, which notes what is sent. The
//! helper is FreeRDP's own. Where nothing can be mounted here (no `fusermount3`, as in
//! CI), what needs a mount isn't checked; where a mount is not to be made, its thread has
//! no new privileges, as in the Flatpak's sandbox.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use super::tests::packed;
use super::*;

/// What a server with files and no locks says it can, and one with them.
const PLAIN: u32 = sys::CB_STREAM_FILECLIP_ENABLED | sys::CB_FILECLIP_NO_FILE_PATHS | sys::CB_HUGE_FILE_SUPPORT_ENABLED;
const LOCKS: u32 = PLAIN | sys::CB_CAN_LOCK_CLIPDATA;
/// The id a list of files has in our offers here.
const FILES: u32 = 0xC0F3;
const DIR: u32 = sys::FILE_ATTRIBUTE_DIRECTORY;

/// What the client sent.
#[derive(Debug, PartialEq)]
enum Sent {
    Lock(u32),
    Unlock(u32),
    /// It asks for part of a file, by this lock.
    Asks(Option<u32>),
    /// Part of one of our files; `None`: it has none.
    Gives(Option<Vec<u8>>),
}

type Log = Mutex<Vec<Sent>>;

/// One test at a time: two mounts made at once may get each other's (see
/// `Files::mounting`).
static ALONE: Mutex<()> = Mutex::new(());

unsafe fn note(c: *mut sys::CliprdrClientContext, sent: Sent) -> u32 {
    held(&*(*c).handle.cast::<Log>()).push(sent);
    sys::CHANNEL_RC_OK
}

unsafe extern "C" fn locks(c: *mut sys::CliprdrClientContext, l: *const sys::CLIPRDR_LOCK_CLIPBOARD_DATA) -> u32 {
    note(c, Sent::Lock((*l).clipDataId))
}

unsafe extern "C" fn unlocks(c: *mut sys::CliprdrClientContext, l: *const sys::CLIPRDR_UNLOCK_CLIPBOARD_DATA) -> u32 {
    note(c, Sent::Unlock((*l).clipDataId))
}

unsafe extern "C" fn asks(c: *mut sys::CliprdrClientContext, r: *const sys::CLIPRDR_FILE_CONTENTS_REQUEST) -> u32 {
    note(c, Sent::Asks(((*r).haveClipDataId != 0).then_some((*r).clipDataId)))
}

unsafe extern "C" fn gives(c: *mut sys::CliprdrClientContext, r: *const sys::CLIPRDR_FILE_CONTENTS_RESPONSE) -> u32 {
    let r = &*r;
    let ok = u32::from(r.common.msgFlags) & sys::CB_RESPONSE_OK != 0;
    note(c, Sent::Gives(ok.then(|| std::slice::from_raw_parts(r.requestedData, r.cbRequested as usize).to_vec())))
}

/// A session's file copy on such a channel, and a folder of the test's own.
struct Test {
    clip: ClipFiles,
    channel: *mut sys::CliprdrClientContext,
    folder: PathBuf,
    _alone: MutexGuard<'static, ()>,
}

// (The channel's part is a log behind a lock.)
unsafe impl Sync for Test {}

impl Test {
    /// With a server that can `flags`, and the first helper as it comes.
    fn new(name: &str, flags: u32) -> Self {
        Self::made(name, flags, true)
    }

    /// The same, where the first helper's files are to be shown in a mount (`mounts`), or
    /// not to be. `None` where that can't be had here.
    fn with_mount(name: &str, flags: u32, mounts: bool) -> Option<Self> {
        let t = Self::made(name, flags, mounts);
        // The mount is made, or fails, on a thread of its own.
        let there = (0..300).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            let helper_mounts = t.clip.0.lock().as_ref().and_then(Inner::first).is_some_and(Helper::mounts);
            if mounts { helper_mounts && t.mounted() } else { !helper_mounts }
        });
        if !there {
            eprintln!("{name}: {} here, so this isn't checked", if mounts { "nothing can be mounted" } else { "everything mounts" });
        }
        there.then_some(t)
    }

    fn made(name: &str, flags: u32, may_mount: bool) -> Self {
        let alone = held(&ALONE);
        let folder = std::env::temp_dir().join(format!("rustytsc-clipfiles-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let mut channel: Box<sys::CliprdrClientContext> = Box::new(unsafe { std::mem::zeroed() });
        channel.handle = Box::into_raw(Box::<Log>::default()).cast();
        channel.ClientLockClipboardData = Some(locks);
        channel.ClientUnlockClipboardData = Some(unlocks);
        channel.ClientFileContentsRequest = Some(asks);
        channel.ClientFileContentsResponse = Some(gives);
        let t = Self { clip: ClipFiles::new(&Arc::default()), channel: Box::into_raw(channel), folder, _alone: alone };
        *held(&t.clip.0.root) = Some(t.folder.join("pasted"));
        if may_mount { t.attach() } else { t.without_privileges(|| t.attach()) }
        t.clip.0.set_remote_flags(flags);
        t.clip.0.announces();
        t
    }

    fn attach(&self) {
        assert!(unsafe { self.clip.0.attach(self.channel) });
    }

    /// Whether the first helper's mount is there: it has files to show in it.
    fn mounted(&self) -> bool {
        let f = &self.clip.0;
        f.server_list_changed(true);
        let list = packed(&[("x", 0)]);
        let Some(Some(shown)) = self.clip.show(&list, f.list()) else { return false };
        let there = path(&shown.base.unwrap()).exists();
        self.lets_go();
        self.sent();
        there
    }

    /// Every copy of the server's is let go of, pasted or not.
    fn lets_go(&self) {
        let f = &self.clip.0;
        let g = f.lock();
        let mut t = held(&f.theirs);
        for p in t.end() {
            f.let_go(g.as_ref().unwrap(), p);
        }
    }

    /// Run `what` on a thread that can't mount anything, and no helper it makes either.
    fn without_privileges(&self, what: impl FnOnce() + Send) {
        std::thread::scope(|s| {
            s.spawn(|| {
                // SAFETY: only this thread's own attribute, and that of those it starts.
                unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) };
                what();
            });
        });
    }

    fn log(&self) -> MutexGuard<'_, Vec<Sent>> {
        held(unsafe { &*(*self.channel).handle.cast::<Log>() })
    }

    /// What was sent since this was last asked.
    fn sent(&self) -> Vec<Sent> {
        std::mem::take(&mut *self.log())
    }

    /// The file `name` of our own, which holds `what`, copied: the server is offered it,
    /// and asks for the list, by then having the lock `lock` on it.
    fn copies(&self, name: &str, what: &str, lock: Option<u32>) {
        let f = &self.clip.0;
        f.client_list_changed(Some(FILES));
        if let Some(id) = lock {
            f.server_locks(id, true);
        }
        f.server_asks(FILES);
        assert!(self.next().files_for_server(&self.file(name, what)).is_some());
        f.server_answered();
    }

    /// What the session makes the list with that the server asked for first.
    fn next(&self) -> ClipFiles {
        ClipFiles::new(&self.clip.0)
    }

    /// The `text/uri-list` of a file that holds `what`.
    fn file(&self, name: &str, what: &str) -> Vec<u8> {
        let path = self.folder.join(name);
        std::fs::write(&path, what).unwrap();
        clipcopy::uri_list(&[path])
    }

    /// What the server reads of the first of our files, by its lock on them or without one.
    fn reads(&self, lock: Option<u32>) -> Option<String> {
        self.sent();
        let mut r: sys::CLIPRDR_FILE_CONTENTS_REQUEST = unsafe { std::mem::zeroed() };
        r.streamId = 5;
        r.dwFlags = sys::FILECONTENTS_RANGE;
        r.cbRequested = 100;
        if let Some(id) = lock {
            (r.haveClipDataId, r.clipDataId) = (1, id);
        }
        unsafe { self.clip.0.server_reads(self.channel, &r) };
        match self.sent().pop() {
            Some(Sent::Gives(data)) => data.map(|d| String::from_utf8(d).unwrap()),
            other => panic!("no answer: {other:?}"),
        }
    }

    /// The server copies the files `entries` (empty ones: nothing is asked of it for a
    /// copy), and they are pasted: the path of the first, and whether they were copied
    /// here for it.
    fn pastes(&self, entries: &[(&str, u32)]) -> Option<(PathBuf, bool)> {
        self.clip.0.server_list_changed(true);
        let mut copied = false;
        let list = self.clip.uris_from_server(&packed(entries), self.clip.0.list(), &mut |c| {
            copied |= c == Copying::Done;
            true
        })?;
        let first = list.split(|b| *b == b'\r').next()?.strip_prefix(b"file://")?;
        Some((path(first), copied))
    }

    /// The folders of pastes copied here.
    fn folders(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.folder.join("pasted")).map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default()
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        self.clip.0.detach();
        unsafe {
            let channel = Box::from_raw(self.channel);
            drop(Box::from_raw(channel.handle.cast::<Log>()));
        }
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn path(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    Path::new(std::ffi::OsStr::from_bytes(bytes)).to_path_buf()
}

/// A server without locks reads one of our files on while text is copied here, or the same
/// offered again (the focus came back), until it has the list of others.
#[test]
fn without_locks_our_file_is_read_on() {
    let t = Test::new("read-on", PLAIN);
    t.copies("a", "alpha", None);
    assert_eq!(t.reads(None).as_deref(), Some("alpha"));
    for files in [None, Some(FILES), Some(FILES)] {
        t.clip.0.client_list_changed(files);
        assert_eq!(t.reads(None).as_deref(), Some("alpha"), "{files:?} offered since");
    }
    // (A lock means nothing to a server that has none.)
    assert_eq!(t.reads(Some(9)).as_deref(), Some("alpha"));
    t.copies("b", "beta", None);
    assert_eq!(t.reads(None).as_deref(), Some("beta"));
}

/// The server's locks find the copies they were put on, also when the same is offered again
/// before the list it asked for is made.
#[test]
fn the_servers_locks_keep_our_files() {
    let t = Test::new("their-locks", LOCKS);
    t.copies("a", "alpha", Some(1));
    t.clip.0.client_list_changed(None);
    t.copies("b", "beta", Some(2));
    assert_eq!([t.reads(Some(1)), t.reads(Some(2)), t.reads(Some(3)), t.reads(None)], [Some("alpha".into()), Some("beta".into()), None, Some("beta".into())]);
    t.clip.0.server_locks(1, false);
    assert_eq!([t.reads(Some(1)), t.reads(Some(2))], [None, Some("beta".into())]);
    let f = &t.clip.0;
    f.client_list_changed(Some(FILES));
    f.server_locks(7, true);
    f.server_asks(FILES);
    f.client_list_changed(Some(FILES));
    assert!(t.next().files_for_server(&t.file("c", "gamma")).is_some());
    f.server_answered();
    assert_eq!([t.reads(Some(7)), t.reads(Some(2))], [Some("gamma".into()), Some("beta".into())]);
}

/// The server says again that it is ready, and the session doesn't answer what it had
/// asked: the lists after that are for the copies they are of.
#[test]
fn a_server_that_starts_anew_gets_the_right_lists() {
    let t = Test::new("anew", LOCKS);
    t.copies("a", "alpha", Some(1));
    t.clip.0.client_list_changed(Some(FILES));
    t.clip.0.server_asks(FILES);
    t.clip.0.announces();
    for (id, what) in [(2, "beta"), (3, "gamma")] {
        t.copies(what, what, Some(id));
        assert_eq!([t.reads(Some(id)), t.reads(None)], [Some(what.into()), Some(what.into())]);
    }
    assert_eq!(t.reads(Some(1)).as_deref(), Some("alpha"));
}

/// A list that nobody wants any more, as its request was answered when something else was
/// copied, doesn't take the place of the next one's, whenever it comes.
#[test]
fn a_late_list_is_nobodys() {
    for (flags, lock) in [(LOCKS, Some(2)), (PLAIN, None)] {
        let t = Test::new("late", flags);
        let f = &t.clip.0;
        f.client_list_changed(Some(FILES));
        f.server_asks(FILES);
        let late = (t.next(), t.file("b", "the last one's"));
        f.server_answered();
        f.client_list_changed(Some(FILES));
        if let Some(id) = lock {
            f.server_locks(id, true);
        }
        assert_eq!(late.0.files_for_server(&late.1), None, "before the server asks again");
        f.server_asks(FILES);
        assert_eq!(late.0.files_for_server(&late.1), None, "before the next list");
        assert!(t.next().files_for_server(&t.file("c", "this one's")).is_some());
        assert_eq!(late.0.files_for_server(&late.1), None, "after it");
        f.server_answered();
        assert_eq!(late.0.files_for_server(&late.1), None, "and once it was given");
        assert_eq!(t.reads(lock).as_deref(), Some("this one's"), "{lock:?}");
        // Nor is a list made that wasn't asked for.
        assert_eq!(t.next().files_for_server(&late.1), None);
    }
}

/// Copies one after the other as the session has them, with the focus coming and going,
/// and the server holding several by its locks: it reads what it locked, all along.
#[test]
fn each_lock_reads_its_own_copy() {
    let t = Test::new("each", LOCKS);
    let f = &t.clip.0;
    let mut locked: VecDeque<u32> = VecDeque::new();
    for id in 1..=120u32 {
        f.client_list_changed(Some(FILES));
        f.server_locks(id, true);
        f.server_asks(FILES);
        for _ in 0..id % 3 {
            f.client_list_changed(Some(FILES));
        }
        assert!(t.next().files_for_server(&t.file(&format!("f{id}"), &id.to_string())).is_some());
        f.server_answered();
        locked.push_back(id);
        if locked.len() > 6 {
            let old = locked.remove((id % 7) as usize).unwrap();
            f.server_locks(old, false);
            assert_eq!(t.reads(Some(old)), None);
        }
        for id in &locked {
            assert_eq!(t.reads(Some(*id)), Some(id.to_string()));
        }
    }
}

/// A server that has locks only after we told it what we can: it isn't sent any.
#[test]
fn no_lock_is_sent_that_wasnt_announced() {
    let t = Test::new("unannounced", PLAIN);
    t.clip.0.set_remote_flags(LOCKS);
    t.clip.0.server_list_changed(true);
    assert_eq!(t.sent(), []);
    // Told again, it is.
    t.clip.0.announces();
    t.clip.0.server_list_changed(true);
    assert_eq!(t.sent(), [Sent::Lock(1)]);
}

/// A server that says again what it can, now with locks and now without, while lists are
/// shown: each list is shown one way or the other, and is gone once it was let go of.
#[test]
fn capabilities_dont_change_while_files_are_shown() {
    let Some(t) = Test::with_mount("flips", LOCKS, true) else { return };
    /// Ends the other thread, also where a check fails.
    struct Stop<'a>(&'a AtomicBool);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        let _stop = Stop(&stop);
        s.spawn(|| {
            while !stop.load(Ordering::Acquire) {
                t.clip.0.set_remote_flags(PLAIN);
                t.clip.0.set_remote_flags(LOCKS);
            }
        });
        for n in 0..300 {
            let name = format!("d{n}");
            let (first, copied) = t.pastes(&[(&name, DIR), (&format!("{name}\\sub"), DIR)]).unwrap_or_else(|| panic!("{name}: not shown"));
            assert!(!copied && first.ends_with(&name), "{first:?}");
            let inside = std::fs::File::open(&first).unwrap();
            t.lets_go();
            // (The kernel keeps what a path leads to for a second; the folder's list it asks
            // for each time.)
            use std::os::fd::AsRawFd;
            let listed = std::fs::read_dir(format!("/proc/self/fd/{}", inside.as_raw_fd())).map(|d| d.flatten().count());
            assert!(!matches!(listed, Ok(1..)), "{name} is still shown: {listed:?}");
        }
    });
}

/// With one mount and no more to be had, files pasted while a copy held has it are copied
/// here, time after time.
#[test]
fn files_are_copied_when_no_more_mounts_are_to_be_had() {
    let Some(t) = Test::with_mount("one-mount", LOCKS, true) else { return };
    let (first, copied) = t.pastes(&[("first", 0)]).unwrap();
    assert!(!copied && first.exists());
    t.without_privileges(|| {
        for n in 0..4 {
            let name = format!("f{n}");
            let (pasted, copied) = t.pastes(&[(&name, 0)]).unwrap_or_else(|| panic!("{name} isn't pasted"));
            // (Root can mount all the same.)
            assert!((copied || unsafe { libc::geteuid() } == 0) && pasted.exists(), "{pasted:?}");
            assert!(first.exists(), "the first is shown still");
        }
    });
    let mut locks = t.sent();
    locks.retain(|s| matches!(s, Sent::Lock(_) | Sent::Unlock(_)));
    let (taken, back) = (locks.iter().filter(|s| matches!(s, Sent::Lock(_))).count(), locks.iter().filter(|s| matches!(s, Sent::Unlock(_))).count());
    assert_eq!((taken, back), (5, 3), "the first copy's and the last's are kept: {locks:?}");
}

/// Without a mount each paste has a folder, and only the last few stay.
#[test]
fn few_folders_of_pastes_are_kept() {
    let Some(t) = Test::with_mount("folders", LOCKS, false) else { return };
    let mut all = Vec::new();
    for n in 0..MOST_HELD + 5 {
        let (pasted, copied) = t.pastes(&[(&format!("f{n}"), 0)]).unwrap();
        assert!(copied && pasted.exists());
        all.push(pasted);
    }
    assert_eq!(t.folders().len(), MOST_HELD + 1);
    assert_eq!(all.iter().filter(|p| p.exists()).count(), MOST_HELD + 1);
    assert!(all[all.len() - MOST_HELD - 1..].iter().all(|p| p.exists()), "the newest");
}

/// A session that ends while files are copied takes their folder with it.
#[test]
fn a_copy_under_way_leaves_nothing_as_the_channel_goes() {
    let Some(t) = Test::with_mount("ends", LOCKS, false) else { return };
    let names: Vec<String> = (0..3000).map(|n| format!("f{n}")).collect();
    let mut list: Vec<(&str, u32)> = names.iter().map(|n| (n.as_str(), 0)).collect();
    // (With a size, the last is asked for, and the answer never comes.)
    list.push(("large", 0));
    let mut list = packed(&list);
    let size = std::mem::size_of::<sys::FILEDESCRIPTORW>();
    let at = list.len() - size + std::mem::offset_of!(sys::FILEDESCRIPTORW, nFileSizeLow);
    list[at..at + 4].copy_from_slice(&50_000_000u32.to_le_bytes());
    t.clip.0.server_list_changed(true);
    std::thread::scope(|s| {
        let paste = s.spawn(|| t.clip.uris_from_server(&list, t.clip.0.list(), &mut |_| true));
        while !t.log().iter().any(|s| matches!(s, Sent::Asks(Some(_)))) {
            assert!(!paste.is_finished(), "nothing was asked for");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(t.folders().len(), 1);
        t.clip.0.detach();
        assert_eq!(t.folders(), Vec::<PathBuf>::new());
        assert_eq!(paste.join().unwrap(), None);
    });
}

/// A helper whose mount fails while its first list comes: the files are copied here, at
/// whatever moment that is. (The one before the helper has the list is met now and then.)
#[test]
fn files_are_copied_when_the_mount_fails_meanwhile() {
    for n in 0..100 {
        let t = Test::made("fails", LOCKS, false);
        std::thread::sleep(Duration::from_micros(n * 10));
        let (pasted, copied) = t.pastes(&[("f", 0)]).unwrap_or_else(|| panic!("not pasted after {n}"));
        // (Root can mount all the same.)
        assert!((copied || unsafe { libc::geteuid() } == 0) && pasted.exists());
    }
}

/// One mount is made at a time: files aren't shown while another copy's are on their way.
#[test]
fn files_are_shown_one_copy_after_the_other() {
    let Some(t) = Test::with_mount("in-turn", LOCKS, true) else { return };
    let alone = held(&t.clip.0.mounting);
    std::thread::scope(|s| {
        let paste = s.spawn(|| t.pastes(&[("f", 0)]));
        std::thread::sleep(Duration::from_millis(100));
        assert!(!paste.is_finished() && t.clip.0.list() > 0);
        assert!(held(&t.clip.0.theirs).of(t.clip.0.list()).unwrap().slot.is_none(), "no helper has them yet");
        drop(alone);
        assert!(paste.join().unwrap().unwrap().0.exists());
    });
}

/// An old folder is gone when the session's end returns, also one that was just going.
#[test]
fn the_end_waits_for_a_folder_that_goes() {
    let Some(t) = Test::with_mount("end-goes", LOCKS, false) else { return };
    let names: Vec<String> = (0..20_000).map(|n| format!("f{n}")).collect();
    let list: Vec<(&str, u32)> = names.iter().map(|n| (n.as_str(), 0)).collect();
    t.pastes(&list).unwrap();
    t.pastes(&[("small", 0)]).unwrap();
    // (It is old at once, and looked at.)
    held(&t.clip.0.pasted)[0].until = Some(Instant::now());
    std::thread::scope(|s| {
        s.spawn(|| t.clip.0.look());
        while held(&t.clip.0.pasted).len() > 1 {
            std::thread::sleep(Duration::from_micros(100));
        }
        t.clip.0.detach();
        assert!(t.folders().is_empty(), "{:?}", t.folders());
    });
}
