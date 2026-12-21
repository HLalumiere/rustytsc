//! Files copied on the remote, pasted here by copying them first: where FreeRDP's FUSE
//! mount can't be made (the Flatpak sandbox, a system without `fusermount3`), the files
//! are fetched from the server (MS-RDPECLIP FileContents requests) into a folder of ours
//! when a local app pastes, and the app gets their paths. A large file makes the paste
//! wait until it has arrived. File managers read the clipboard as soon as it changes (to
//! know if they can paste), the same way as when pasting, so in practice the copy starts
//! when something is copied on the remote: a copy under way stops when the remote
//! clipboard changes, and a session's copy goes when it ends. Each copy's folder holds a
//! lock file its session keeps locked, so the copies of a session that is gone (crashed)
//! are removed by the next. As a copy starts without a paste, it never takes the disk
//! below [`RESERVE`] free: it fails first.
//!
//! This module holds what doesn't touch the channel: the file list, safe local paths,
//! the copy loop (given a way to ask the server) and the `text/uri-list`.

use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Asked of the server per request. Windows answers large ranges in one response.
pub(crate) const CHUNK: u32 = 1 << 20;
/// Range requests kept in flight for one file, so the copy isn't bounded by one chunk
/// per round trip (FreeRDP's own FUSE reads leave several outstanding too).
pub(crate) const IN_FLIGHT: usize = 4;

/// One entry of the server's file list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    /// Its path in the list, components split (Windows separates them with `\`).
    pub parts: Vec<String>,
    pub dir: bool,
    /// Its size, when the list gives it.
    pub size: Option<u64>,
    /// When it was last written, when the list gives it.
    pub modified: Option<SystemTime>,
}

/// What a request asks the server for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ask {
    /// The file's size (8 bytes back).
    Size,
    /// `len` bytes from `at`.
    Range { at: u64, len: u32 },
}

/// An entry from a file descriptor's fields. `None` for a name that isn't a safe
/// relative path: empty, `.` or `..` parts, `/` in a part, a drive or a root, or control
/// characters (below U+0020: NUL, line breaks, escapes), which would end a name early or
/// break a `text/uri-list` line. Whatever else Linux allows in a file name is kept,
/// `:<>"|?*` too (a server that isn't Windows sends them): local paths take them as they
/// are, both uri-lists percent-encode what needs it, and where a name is shown (the log,
/// a notice) it is escaped there.
pub(crate) fn entry(name: &[u16], flags: u32, attributes: u32, size: (u32, u32), written: (u32, u32)) -> Option<Entry> {
    use crate::sys::FD_FLAGS::{FD_ATTRIBUTES, FD_FILESIZE, FD_WRITESTIME};
    let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    let name = String::from_utf16(&name[..end]).ok()?;
    let parts: Vec<String> = name.split('\\').map(str::to_string).collect();
    let bad = |p: &String| p.is_empty() || p == "." || p == ".." || p.contains('/') || p.chars().any(|c| c < ' ');
    // A drive (`C:`) would be an ordinary name here, but a list of relative names never
    // starts with one.
    let drive = |p: &str| matches!(p.as_bytes(), [l, b':'] if l.is_ascii_alphabetic());
    if parts.iter().any(bad) || drive(&parts[0]) {
        return None;
    }
    let dir = flags & FD_ATTRIBUTES != 0 && attributes & crate::sys::FILE_ATTRIBUTE_DIRECTORY != 0;
    let size = (flags & FD_FILESIZE != 0).then(|| (u64::from(size.0) << 32) | u64::from(size.1));
    let modified = (flags & FD_WRITESTIME != 0).then(|| filetime((u64::from(written.1) << 32) | u64::from(written.0))).flatten();
    Some(Entry { parts, dir, size, modified })
}

/// A Windows FILETIME (100 ns since 1601) as a time, if after 1970.
fn filetime(t: u64) -> Option<SystemTime> {
    const TO_1970: u64 = 116_444_736_000_000_000;
    let since = t.checked_sub(TO_1970)?;
    UNIX_EPOCH.checked_add(Duration::from_nanos(since.checked_mul(100)?))
}

/// Space a copy leaves free on its disk for everything else.
pub(crate) const RESERVE: u64 = 1 << 30;

/// Bytes free to us on the filesystem holding `path`.
pub(crate) fn free_space(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    Some((s.f_bavail as u64).saturating_mul(s.f_frsize as u64))
}

/// Copy `entries` into `dest` (made if needed), asking the server through `send` (entry
/// index, what), whose request `wait` waits for the answer to: `None` from either fails
/// the copy. Up to [`IN_FLIGHT`] ranges of a file are asked before the first answer is
/// waited for. A server that answers less than a range asked for is asked again from
/// there (the answers to the ranges already asked are dropped), and once it gives the
/// same short size twice in a row, it is asked for ranges of that size for the rest of
/// the file (one short read, from a slow disk, changes nothing). A server that fails a
/// request while ranges are asked several at a time (the first of them too: the others
/// went out before its answer) is asked one range at a time from then on, from where the
/// copy is, before the copy fails (it may not take several at once).
/// Returns the paths of the top-level entries, the ones a paste names. `progress` hears
/// the bytes copied so far. `free` tells the space left on `dest`'s disk: the copy fails
/// before what it still has to write (as far as sizes are known) would leave less than
/// [`RESERVE`], checked again before each range is asked.
pub(crate) fn copy<R>(entries: &[Entry], dest: &Path, mut send: impl FnMut(u32, Ask) -> Option<R>, mut wait: impl FnMut(R) -> Option<Vec<u8>>,
    mut free: impl FnMut() -> Option<u64>, mut progress: impl FnMut(u64)) -> std::io::Result<Vec<PathBuf>> {
    let failed = |what: String| std::io::Error::other(what);
    let mb = |b: u64| (b as f64 / 1e6).ceil();
    let mut room = |need: u64| match free() {
        Some(f) if f < need.saturating_add(RESERVE) => {
            Err(failed(format!("not enough disk space: {} MB to copy, {} MB free, {} MB kept free", mb(need), mb(f), mb(RESERVE))))
        }
        _ => Ok(()),
    };
    // Bytes of the entries not started yet, where the list gives their size.
    let mut ahead: u64 = entries.iter().filter_map(|e| e.size).fold(0, u64::saturating_add);
    room(ahead)?;
    private_dir(dest)?;
    let mut top = Vec::new();
    let mut copied = 0u64;
    // Ranges asked at once: one from the first time the server fails a request while
    // several are asked.
    let mut depth = IN_FLIGHT;
    let mut flight = std::collections::VecDeque::with_capacity(IN_FLIGHT);
    for (index, e) in entries.iter().enumerate() {
        ahead = ahead.saturating_sub(e.size.unwrap_or(0));
        let path = e.parts.iter().fold(dest.to_path_buf(), |p, c| p.join(c));
        if e.parts.len() == 1 {
            top.push(path.clone());
        }
        if e.dir {
            private_dir(&path)?;
            continue;
        }
        if let Some(parent) = path.parent() {
            private_dir(parent)?;
        }
        let index = index as u32;
        let size = match e.size {
            Some(s) => s,
            None => {
                let b = send(index, Ask::Size).and_then(&mut wait).ok_or_else(|| failed(format!("no size for {}", path.display())))?;
                u64::from_le_bytes(b.get(..8).and_then(|b| b.try_into().ok()).ok_or_else(|| failed("a size of the wrong length".into()))?)
            }
        };
        let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path)?;
        let stopped = |at: u64| failed(format!("{} stopped at {at} of {size} bytes", path.display()));
        // Written up to `at`; asked up to `next`, in the ranges in `flight`, in order.
        let (mut at, mut next) = (0u64, 0u64);
        // The range asked for, and the last short answer's size, if the last was short.
        let (mut chunk, mut short) = (u64::from(CHUNK), None);
        while at < size {
            while flight.len() < depth && next < size {
                room((size - at).saturating_add(ahead))?;
                let len = (size - next).min(chunk) as u32;
                flight.push_back((len, send(index, Ask::Range { at: next, len }).ok_or_else(|| stopped(at))?));
                next += u64::from(len);
            }
            let Some((len, asked)) = flight.pop_front() else { break };
            let Some(data) = wait(asked) else {
                if depth == 1 {
                    return Err(stopped(at));
                }
                // Perhaps it takes one request at a time (even the first of several may
                // fail, or go unanswered, once the next arrives): the rest in flight is
                // dropped unanswered (a late answer goes nowhere), and asked again one by
                // one.
                depth = 1;
                flight.clear();
                next = at;
                continue;
            };
            if data.is_empty() || data.len() > len as usize {
                return Err(failed(format!("{}: the server sent {} bytes for {len}", path.display(), data.len())));
            }
            file.write_all(&data)?;
            at += data.len() as u64;
            copied += data.len() as u64;
            progress(copied);
            if data.len() < len as usize {
                // Less than asked: what is in flight was asked from the wrong places.
                let n = data.len() as u64;
                if short == Some(n) {
                    chunk = n;
                }
                short = Some(n);
                for (_, asked) in flight.drain(..) {
                    let _ = wait(asked);
                }
                next = at;
            } else {
                short = None;
            }
        }
        if let Some(t) = e.modified {
            let _ = file.set_modified(t);
        }
    }
    Ok(top)
}

/// Paths as a `text/uri-list` (`file://` URIs, CRLF-separated, bytes outside the
/// unreserved set and `/` percent-encoded).
pub(crate) fn uri_list(paths: &[PathBuf]) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    let mut out = Vec::new();
    for p in paths {
        out.extend_from_slice(b"file://");
        for &b in p.as_os_str().as_bytes() {
            if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
                out.push(b);
            } else {
                out.extend_from_slice(format!("%{b:02X}").as_bytes());
            }
        }
        out.extend_from_slice(b"\r\n");
    }
    out
}

/// Where pasted files go: `$XDG_CACHE_HOME/rustytsc/pasted` (`~/.cache` without it). In
/// the Flatpak that is `~/.var/app/<id>/cache`, which the host sees at the same path.
pub(crate) fn root() -> Option<PathBuf> {
    let cache = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
    Some(cache.join("rustytsc").join("pasted"))
}

/// The lock file in each paste's folder (hidden: pastes name only the files beside it).
const OWNER: &str = ".rustytsc-owner";

/// One paste's folder; it is removed when this goes.
#[derive(Debug)]
pub(crate) struct Folder {
    pub path: PathBuf,
    /// Locked while the folder is ours.
    _owner: std::fs::File,
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// A new folder for one paste under `root`, named by the time (unique within it), with
/// its lock file locked. It is made under a hidden name and shows under its own only once
/// locked: another session's [`clean`] never sees it unlocked.
pub(crate) fn new_folder(root: &Path) -> std::io::Result<Folder> {
    private_dir(root)?;
    // One made before pastes were private.
    std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700))?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    for n in 0..1000u32 {
        let name = format!("{}-{}-{n}", now.as_secs(), now.subsec_nanos());
        let (making, path) = (root.join(format!(".{name}")), root.join(&name));
        if path.exists() {
            continue;
        }
        match std::fs::DirBuilder::new().mode(0o700).create(&making) {
            Ok(()) => {
                let owner = std::fs::File::create(making.join(OWNER)).and_then(|f| if try_lock(&f) { Ok(f) } else { Err(std::io::Error::last_os_error()) });
                let ready = owner.and_then(|f| std::fs::rename(&making, &path).map(|()| f));
                return match ready {
                    Ok(f) => Ok(Folder { path, _owner: f }),
                    Err(e) => {
                        let _ = std::fs::remove_dir_all(&making);
                        Err(e)
                    }
                };
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("no free folder name"))
}

/// Make `path` and what is missing above it, for us alone (0700): the pasted files are
/// the remote computer's, and other local users mustn't read them.
fn private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// Lock `f` for us alone, without waiting (`flock`: it holds while the file stays open
/// in this process, and goes when the process does). False if another holds it.
fn try_lock(f: &std::fs::File) -> bool {
    use std::os::fd::AsRawFd;
    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;
    extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    unsafe { flock(f.as_raw_fd(), LOCK_EX | LOCK_NB) == 0 }
}

/// Remove the pastes under `root` no session holds: their lock file unlocked, or none
/// and older than `age`; and folders still being made (hidden names) only once older
/// than `age` (a session that died making one).
pub(crate) fn clean(root: &Path, age: Duration) {
    let Ok(dirs) = std::fs::read_dir(root) else { return };
    for d in dirs.flatten() {
        let old = || d.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|e| e >= age);
        if d.file_name().as_encoded_bytes().starts_with(b".") {
            if old() {
                let _ = std::fs::remove_dir_all(d.path());
            }
            continue;
        }
        let gone = match std::fs::File::open(d.path().join(OWNER)) {
            Ok(f) => try_lock(&f),
            Err(_) => old(),
        };
        if gone {
            let _ = std::fs::remove_dir_all(d.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::FD_FLAGS::{FD_ATTRIBUTES, FD_FILESIZE, FD_WRITESTIME};

    fn utf16(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0, 0x41]).collect()
    }

    #[test]
    fn entries_keep_safe_relative_paths_only() {
        let e = entry(&utf16("dir\\a b.txt"), FD_FILESIZE | FD_ATTRIBUTES, 0x20, (1, 5), (0, 0)).unwrap();
        assert_eq!(e.parts, ["dir", "a b.txt"]);
        assert_eq!((e.dir, e.size), (false, Some((1 << 32) + 5)));
        let d = entry(&utf16("dir"), FD_ATTRIBUTES, crate::sys::FILE_ATTRIBUTE_DIRECTORY, (0, 0), (0, 0)).unwrap();
        assert!(d.dir && d.size.is_none());
        for bad in ["", "..\\x", "a\\..\\b", "a\\\\b", "C:\\x", "C:", "a/b", ".", "\\x", "x\\", "\x1b]0;x\x07", "a\tb", "x\nfile:///etc/passwd", "x\r"] {
            assert_eq!(entry(&utf16(bad), 0, 0, (0, 0), (0, 0)), None, "{bad:?}");
        }
        // Review 2026-12-20 #17 (fix review): what Linux allows in a name and Windows
        // doesn't is kept, as it is.
        for good in ["what?.md", "notes: v2.txt", "a:b", "<b>x", "a|b", "\"q\"", "*", "dir\\x?y", "C:x", "1:", "..x", "~"] {
            let e = entry(&utf16(good), 0, 0, (0, 0), (0, 0)).unwrap_or_else(|| panic!("{good:?}"));
            assert_eq!(e.parts.join("\\"), good);
        }
    }

    #[test]
    fn times_come_from_filetime() {
        // 2026-12-19 00:00:00 UTC.
        let secs = 1_797_638_400u64;
        let ft = (secs * 10_000_000) + 116_444_736_000_000_000;
        let e = entry(&utf16("f"), FD_WRITESTIME, 0, (0, 0), ((ft & 0xFFFF_FFFF) as u32, (ft >> 32) as u32)).unwrap();
        assert_eq!(e.modified, Some(UNIX_EPOCH + Duration::from_secs(secs)));
        assert_eq!(filetime(5), None);
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rustytsc-clipcopy-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// A server holding `files` (by entry index): answers sizes and ranges, at most
    /// `most` bytes at a time.
    fn server(files: Vec<Vec<u8>>, most: usize) -> impl FnMut(u32, Ask) -> Option<Vec<u8>> {
        move |i, ask| {
            let f = files.get(i as usize)?;
            Some(match ask {
                Ask::Size => (f.len() as u64).to_le_bytes().to_vec(),
                Ask::Range { at, len } => f.get(at as usize..)?.iter().take((len as usize).min(most)).copied().collect(),
            })
        }
    }

    #[test]
    fn files_and_folders_arrive_whole() {
        let dest = temp("whole");
        let big: Vec<u8> = (0..(CHUNK as usize * 2 + 77)).map(|i| (i * 7) as u8).collect();
        let entries = vec![
            Entry { parts: vec!["dir".into()], dir: true, size: None, modified: None },
            Entry { parts: vec!["dir".into(), "big.bin".into()], dir: false, size: Some(big.len() as u64), modified: None },
            Entry { parts: vec!["note.txt".into()], dir: false, size: None, modified: Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000)) },
            Entry { parts: vec!["empty".into()], dir: false, size: Some(0), modified: None },
        ];
        let files = vec![Vec::new(), big.clone(), b"hello".to_vec(), Vec::new()];
        let mut last = 0;
        // The server answers at most 300 000 bytes at a time: the rest is asked again.
        let top = copy(&entries, &dest, server(files, 300_000), Some, || None, |n| last = n).unwrap();
        assert_eq!(top, [dest.join("dir"), dest.join("note.txt"), dest.join("empty")]);
        assert_eq!(std::fs::read(dest.join("dir/big.bin")).unwrap(), big);
        assert_eq!(std::fs::read(dest.join("note.txt")).unwrap(), b"hello");
        assert_eq!(std::fs::read(dest.join("empty")).unwrap(), b"");
        assert_eq!(last, big.len() as u64 + 5);
        let t = std::fs::metadata(dest.join("note.txt")).unwrap().modified().unwrap();
        assert_eq!(t, UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        // For us alone, whatever the umask.
        let mode = |p: &str| std::fs::metadata(dest.join(p)).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(""), mode("dir"), mode("dir/big.bin"), mode("note.txt")), (0o700, 0o700, 0o600, 0o600));
        std::fs::remove_dir_all(&dest).unwrap();
    }

    /// Review 2026-12-20 #67: ranges are asked [`IN_FLIGHT`] at a time, written in order,
    /// and a server that answers less than asked twice in a row is then asked for what it
    /// gives (3 ranges, asked again from its first answer, then 10 of its size).
    #[test]
    fn ranges_are_asked_ahead_and_written_in_order() {
        use std::cell::Cell;
        let dest = temp("ahead");
        for (size, most, requests) in [(5 * CHUNK as usize + 3, usize::MAX, 6), (3 * CHUNK as usize, CHUNK as usize / 4, 3 + 3 + 10)] {
            let data: Vec<u8> = (0..size).map(|i| (i * 13 % 251) as u8).collect();
            let entries = vec![Entry { parts: vec!["f".into()], dir: false, size: Some(size as u64), modified: None }];
            // Requests are answered only when waited for: (at, len) of each sent.
            let (outstanding, most_out, sent) = (Cell::new(0usize), Cell::new(0usize), Cell::new(0usize));
            let send = |_, ask| {
                let Ask::Range { at, len } = ask else { return None };
                outstanding.set(outstanding.get() + 1);
                most_out.set(most_out.get().max(outstanding.get()));
                sent.set(sent.get() + 1);
                Some((at, len))
            };
            let wait = |(at, len): (u64, u32)| {
                outstanding.set(outstanding.get() - 1);
                Some(data[at as usize..][..(len as usize).min(most)].to_vec())
            };
            copy(&entries, &dest, send, wait, || None, |_| {}).unwrap();
            assert_eq!(std::fs::read(dest.join("f")).unwrap(), data);
            assert_eq!((most_out.get(), sent.get(), outstanding.get()), (IN_FLIGHT, requests, 0), "{size} {most}");
        }
        std::fs::remove_dir_all(&dest).unwrap();
    }

    /// Review 2026-12-20 #67 (fix review): one short answer (a slow disk on the server)
    /// doesn't make the ranges small: the copy asks again from there in whole ranges (4,
    /// then 5), not in 4 KiB ones (over a thousand).
    #[test]
    fn one_short_answer_keeps_the_range_size() {
        use std::cell::Cell;
        let dest = temp("oneshort");
        let size = 5 * CHUNK as usize;
        let data: Vec<u8> = (0..size).map(|i| (i * 7 % 253) as u8).collect();
        let entries = vec![Entry { parts: vec!["f".into()], dir: false, size: Some(size as u64), modified: None }];
        let (sent, cut) = (Cell::new(0usize), Cell::new(true));
        let send = |_, ask| {
            let Ask::Range { at, len } = ask else { return None };
            sent.set(sent.get() + 1);
            Some((at, len))
        };
        let wait = |(at, len): (u64, u32)| {
            let len = if cut.replace(false) { 4096 } else { len as usize };
            Some(data[at as usize..][..len].to_vec())
        };
        copy(&entries, &dest, send, wait, || None, |_| {}).unwrap();
        assert_eq!(std::fs::read(dest.join("f")).unwrap(), data);
        assert_eq!(sent.get(), 4 + 5);
        std::fs::remove_dir_all(&dest).unwrap();
    }

    /// Review 2026-12-20 #67 (fix review): a server that fails a request while another is
    /// in flight is asked one range at a time from then on, and the copy goes through.
    #[test]
    fn a_server_taking_one_request_at_a_time_gets_one() {
        use std::cell::Cell;
        let dest = temp("serial");
        let size = 3 * CHUNK as usize + 5;
        let data: Vec<u8> = (0..size).map(|i| (i * 11 % 241) as u8).collect();
        let entries = vec![Entry { parts: vec!["f".into()], dir: false, size: Some(size as u64), modified: None }];
        // A request the server has, until answered or dropped; it fails those asked while
        // it had another.
        struct Req<'a> {
            at: u64,
            len: u32,
            beside: bool,
            open: &'a Cell<usize>,
        }
        impl Drop for Req<'_> {
            fn drop(&mut self) {
                self.open.set(self.open.get() - 1);
            }
        }
        let (open, sent) = (Cell::new(0usize), Cell::new(0usize));
        let send = |_, ask| {
            let Ask::Range { at, len } = ask else { return None };
            sent.set(sent.get() + 1);
            let beside = open.get() > 0;
            open.set(open.get() + 1);
            Some(Req { at, len, beside, open: &open })
        };
        let wait = |r: Req| (!r.beside).then(|| data[r.at as usize..][..r.len as usize].to_vec());
        copy(&entries, &dest, send, wait, || None, |_| {}).unwrap();
        assert_eq!(std::fs::read(dest.join("f")).unwrap(), data);
        // All 4 ranges at once (only the first answered), then the 3 left one by one.
        assert_eq!((sent.get(), open.get()), (4 + 3, 0));
        // One that fails asked alone still fails the copy.
        assert!(copy(&entries, &dest, |_, a| Some(a), |_| None, || None, |_| {}).is_err());
        std::fs::remove_dir_all(&dest).unwrap();
    }

    /// Review 2026-12-20 #67 (fix review 2): a server that keeps only the newest request
    /// fails the first of several, asked before the others: it too gets one range at a
    /// time from then on.
    #[test]
    fn a_server_keeping_only_the_newest_request_gets_one() {
        use std::cell::Cell;
        let dest = temp("newest");
        let size = 3 * CHUNK as usize + 5;
        let data: Vec<u8> = (0..size).map(|i| (i * 17 % 239) as u8).collect();
        let entries = vec![Entry { parts: vec!["f".into()], dir: false, size: Some(size as u64), modified: None }];
        let (newest, sent) = (Cell::new(0usize), Cell::new(0usize));
        let send = |_, ask| {
            let Ask::Range { at, len } = ask else { return None };
            sent.set(sent.get() + 1);
            newest.set(sent.get());
            Some((sent.get(), at, len))
        };
        let wait = |(n, at, len): (usize, u64, u32)| (n == newest.get()).then(|| data[at as usize..][..len as usize].to_vec());
        copy(&entries, &dest, send, wait, || None, |_| {}).unwrap();
        assert_eq!(std::fs::read(dest.join("f")).unwrap(), data);
        // All 4 ranges at once (none answered), then the 4 one by one.
        assert_eq!(sent.get(), 4 + 4);
        std::fs::remove_dir_all(&dest).unwrap();
    }

    #[test]
    fn a_server_that_stops_fails_the_copy() {
        let dest = temp("stops");
        let entries = vec![Entry { parts: vec!["f".into()], dir: false, size: Some(10), modified: None }];
        assert!(copy(&entries, &dest, server(vec![b"short".to_vec()], 100), Some, || None, |_| {}).is_err());
        assert!(copy(&entries, &dest, |_, _| None, Some, || None, |_| {}).is_err());
        assert!(copy(&entries, &dest, |_, _| Some(vec![0; 11]), Some, || None, |_| {}).is_err());
        std::fs::remove_dir_all(&dest).unwrap();
    }

    #[test]
    fn a_copy_leaves_the_reserve_free() {
        let dest = temp("space");
        let sized = |n: u64| Entry { parts: vec![format!("f{n}")], dir: false, size: Some(n), modified: None };
        let later = Entry { parts: vec!["u".into()], dir: false, size: None, modified: None };
        let files = vec![vec![1; 10], vec![2; 30]];
        let entries = vec![sized(10), later];
        // The listed sizes don't fit: nothing is asked or written.
        let mut asked = 0;
        let mut counted = |i, a| {
            asked += 1;
            server(files.clone(), 100)(i, a)
        };
        assert!(copy(&entries, &dest, &mut counted, Some, || Some(RESERVE + 9), |_| {}).is_err());
        assert_eq!(asked, 0);
        assert!(!dest.exists());
        // They fit, but the file whose size comes in a reply doesn't.
        assert!(copy(&entries, &dest, server(files.clone(), 100), Some, || Some(RESERVE + 20), |_| {}).is_err());
        assert_eq!(std::fs::read(dest.join("f10")).unwrap().len(), 10);
        assert_eq!(std::fs::read(dest.join("u")).unwrap(), b"");
        // All fit.
        assert!(copy(&entries, &dest, server(files, 100), Some, || Some(RESERVE + 30), |_| {}).is_ok());
        assert_eq!(std::fs::read(dest.join("u")).unwrap().len(), 30);
        // The disk fills up from elsewhere midway (checked before the copy, then per chunk).
        let mut left = [RESERVE + 30, RESERVE + 30, RESERVE].into_iter();
        let two = [sized(10), sized(20)];
        assert!(copy(&two, &dest, server(vec![vec![1; 10], vec![2; 20]], 100), Some, || left.next(), |_| {}).is_err());
        assert_eq!(std::fs::read(dest.join("f20")).unwrap(), b"");
        // Free space that can't be told doesn't stop it.
        assert!(copy(&two, &dest, server(vec![vec![1; 10], vec![2; 20]], 100), Some, || None, |_| {}).is_ok());
        std::fs::remove_dir_all(&dest).unwrap();
        assert!(free_space(Path::new("/")).is_some());
    }

    #[test]
    fn uris_are_percent_encoded() {
        let list = uri_list(&[PathBuf::from("/home/u/a b%c/é.txt"), PathBuf::from("/x")]);
        assert_eq!(list, b"file:///home/u/a%20b%25c/%C3%A9.txt\r\nfile:///x\r\n");
        // Names a server that isn't Windows gives (review 2026-12-20 #17).
        let list = uri_list(&[PathBuf::from("/p/what?: <a>|\"*\"#!.txt")]);
        assert_eq!(list, b"file:///p/what%3F%3A%20%3Ca%3E%7C%22%2A%22%23%21.txt\r\n");
    }

    #[test]
    fn pastes_get_folders_of_their_own_and_those_of_no_session_go() {
        let root = temp("folders");
        // A root made before pastes were private becomes private.
        std::fs::create_dir_all(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        let a = new_folder(&root).unwrap();
        let b = new_folder(&root).unwrap();
        assert_ne!(a.path, b.path);
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&root), mode(&a.path)), (0o700, 0o700));
        // A session that is gone: its folder is there, its lock file unlocked.
        let gone = root.join("gone");
        std::fs::create_dir_all(&gone).unwrap();
        std::fs::write(gone.join(OWNER), b"").unwrap();
        // One being made (no lock file yet), and one so old it can't be.
        let making = root.join("making");
        std::fs::create_dir_all(&making).unwrap();
        // One another session is making under its hidden name, not locked yet: a lock
        // file there that anyone could lock doesn't make it gone.
        let hidden = root.join(".1-2-0");
        std::fs::create_dir_all(&hidden).unwrap();
        std::fs::write(hidden.join(OWNER), b"").unwrap();
        clean(&root, Duration::from_secs(3600));
        assert!(a.path.exists() && b.path.exists() && making.exists() && hidden.exists());
        assert!(!gone.exists());
        // Ours are made under hidden names and shown once locked.
        assert!(!a.path.file_name().unwrap().to_string_lossy().starts_with('.'));
        clean(&root, Duration::ZERO);
        assert!(a.path.exists() && b.path.exists() && !making.exists() && !hidden.exists());
        let path = a.path.clone();
        drop(a);
        assert!(!path.exists());
        drop(b);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
