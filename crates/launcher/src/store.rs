//! What the launcher keeps between runs, all under `$XDG_CONFIG_HOME/rustytsc` (else
//! `~/.config/rustytsc`):
//!
//! - `Default.rdp`: the dialog's last settings (mstsc's `Documents\Default.rdp`).
//! - `recent`: the computers connected to from the dialog, newest first, with the user
//!   name last used for each (mstsc's MRU list and username hints).
//! - `saved-files`: the files rustytsc saved (path and SHA-256 of what it wrote). A file
//!   still matching its record is trusted: it connects without the consent prompt, its
//!   redirections as written. Any change made elsewhere makes it untrusted again. A
//!   record marked `answered` is of settings the user trusted ("Trust These Settings…")
//!   rather than rustytsc's own: in the directory they still get accounts of their own.

use std::path::{Path, PathBuf};

/// The folder for all of it; `None` without a home folder.
pub fn config_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("rustytsc"))
}

/// Where the sessions' logs go: `$XDG_STATE_HOME/rustytsc/logs` (else
/// `~/.local/state/rustytsc/logs`).
pub fn log_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(base.join("rustytsc").join("logs"))
}

/// Where connection files for the sessions go: `$XDG_RUNTIME_DIR/rustytsc` (private to
/// the user), else the config folder.
pub fn runtime_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute()).map(|p| p.join("rustytsc")).or_else(config_dir)
}

/// A file name for a session's connection file, `{what}-{pid}-{n}.rdp`, never the same
/// twice in this process. The number is counted for the whole launcher, not per dialog:
/// two starts sharing a name could replace or delete each other's file before the
/// session reads it.
pub fn temp_name(what: &str) -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(1);
    format!("{what}-{}-{}.rdp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Where to write a session's connection file: [`temp_name`] in [`runtime_dir`].
pub fn temp_rdp(what: &str) -> Option<PathBuf> {
    runtime_dir().map(|d| d.join(temp_name(what)))
}

/// Default.rdp's path.
pub fn default_rdp() -> Option<PathBuf> {
    config_dir().map(|d| d.join("Default.rdp"))
}

/// Write `data` to `path` through a new file renamed over it, mode 0600, making the
/// folder (0700) if needed.
pub fn write_private(path: &Path, data: &[u8]) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    let dir = path.parent().ok_or("no folder")?;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    replace(path, data, 0o600, false, None).map_err(|e| format!("{}: {e}", path.display()))
}

/// Write a settings file the user may edit or keep elsewhere (`app.toml`, the
/// appearance, the Mastodon server) as [`write_private`] does, but keep a symlink to it:
/// a dotfile manager (stow) links these into `~/dotfiles`, and a new file renamed over
/// the link would leave the dotfiles copy behind. The file the link points to is
/// replaced, as a document is; a link to nothing yet is written through, which makes it.
pub fn write_setting(path: &Path, data: &[u8]) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => match std::fs::canonicalize(path) {
            Ok(target) => write_document(&target, data),
            Err(_) => std::fs::write(path, data).map_err(|e| format!("{}: {e}", path.display())),
        },
        _ => write_private(path, data),
    }
}

/// Write `data` over the user's document at `path` through a new file renamed over it,
/// so a full disk or a crash leaves the old file whole. The new file takes the old one's
/// permissions and group. Where a rename would change more than the bytes, the file is
/// written in place as before: a symlink (the rename would replace the link, not its
/// target), a file with other hard links (they would keep the old bytes), one the user
/// doesn't own (the new one would be theirs), one with an access control list (the new
/// one wouldn't have it), one whose group the new file can't be given (the user isn't
/// in that group), and a folder where no new file can be made.
pub fn write_document(path: &Path, data: &[u8]) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let in_place = || std::fs::write(path, data).map_err(|e| format!("{}: {e}", path.display()));
    let old = std::fs::symlink_metadata(path).ok();
    // SAFETY: geteuid only reads the process's user id.
    let uid = unsafe { libc::geteuid() };
    if let Some(m) = &old {
        if !m.is_file() || m.nlink() > 1 || m.uid() != uid || has_acl(path) {
            return in_place();
        }
    }
    let mode = old.as_ref().map(|m| m.mode() & 0o7777);
    match replace(path, data, mode.unwrap_or(0o666), mode.is_some(), old.as_ref().map(|m| m.gid())) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => in_place(),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Whether the file at `path` has an access control list beyond its mode bits. Other
/// extended attributes (an SELinux label) are given to a new file by the system.
fn has_acl(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(p) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return true };
    // SAFETY: both strings are NUL-terminated; a null buffer of size 0 only asks the size.
    let n = unsafe { libc::lgetxattr(p.as_ptr(), c"system.posix_acl_access".as_ptr(), std::ptr::null_mut(), 0) };
    n >= 0
}

/// Write `data` to a new file beside `path`, created with `mode` (less the umask, unless
/// `exact`) and given the group `gid` when set, synced, and renamed over `path`. A group
/// the user isn't in fails as PermissionDenied.
fn replace(path: &Path, data: &[u8], mode: u32, exact: bool, gid: Option<u32>) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    let name = path.file_name().ok_or_else(|| std::io::Error::other("no file name"))?.to_string_lossy();
    let tmp = dir.join(format!(".{name}.new{}", std::process::id()));
    let f = std::fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(&tmp)?;
    let res = (|| {
        let mut f = f;
        // Before the mode: a change of group clears the setgid bit.
        if let Some(g) = gid.filter(|&g| f.metadata().is_ok_and(|m| m.gid() != g)) {
            std::os::unix::fs::fchown(&f, None, Some(g))?;
        }
        if exact {
            f.set_permissions(std::fs::Permissions::from_mode(mode))?;
        }
        f.write_all(data)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

/// The recent computers, newest first, with the user name last used for each.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Recent(pub Vec<(String, String)>);

/// How many computers the list keeps (mstsc: 10).
const RECENT_MAX: usize = 10;

impl Recent {
    pub fn parse(text: &str) -> Self {
        let mut r = Self::default();
        for l in text.lines().rev() {
            let (host, user) = l.split_once('\t').unwrap_or((l, ""));
            r.push(host, user);
        }
        r
    }

    pub fn to_text(&self) -> String {
        self.0.iter().map(|(h, u)| format!("{h}\t{u}\n")).collect()
    }

    /// Put `host` first (once, whatever its case), with `user`.
    pub fn push(&mut self, host: &str, user: &str) {
        let host = host.trim();
        if host.is_empty() || host.chars().chain(user.chars()).any(char::is_control) {
            return;
        }
        self.0.retain(|(h, _)| !h.eq_ignore_ascii_case(host));
        self.0.insert(0, (host.to_string(), user.trim().to_string()));
        self.0.truncate(RECENT_MAX);
    }

    /// The user name last used for `host`.
    pub fn user_for(&self, host: &str) -> Option<&str> {
        self.0.iter().find(|(h, _)| h.eq_ignore_ascii_case(host.trim())).map(|(_, u)| u.as_str()).filter(|u| !u.is_empty())
    }

    pub fn load() -> Self {
        config_dir().and_then(|d| std::fs::read_to_string(d.join("recent")).ok()).map(|t| Self::parse(&t)).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let d = config_dir().ok_or("no home folder")?;
        write_private(&d.join("recent"), self.to_text().as_bytes())
    }
}

fn sha256_hex(data: &[u8]) -> String {
    hex(&directory::crypto::sha256(data))
}

fn hex(digest: &[u8; 32]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// How far settings are trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    /// From a file rustytsc didn't save: Connect asks before using what they share.
    None,
    /// From such a file, trusted by the user's answer ("Trust These Settings…"): Connect
    /// uses them as they are, but they are still someone else's, so in the directory
    /// they get accounts of their own, as an imported file's do.
    Answered,
    /// rustytsc's own: made in it, or a file it saved them to.
    Own,
}

impl Trust {
    /// Whether Connect uses them as they are.
    pub fn trusted(self) -> bool {
        self != Trust::None
    }
}

/// What the directory keeps of settings trusted as `trust`: rustytsc's own as they are,
/// signing in as the group they land in does; settings the user trusted as they are too,
/// but as someone else's, so the entry gets accounts of its own and never signs in with
/// the saved accounts above it; `None` for untrusted ones, which first need the question
/// about what they share.
pub fn kept(trust: Trust, file: &rdpfile::RdpFile) -> Option<directory::import::Kept> {
    use directory::import::Kept;
    match trust {
        Trust::Own => Some(Kept::Own(file.clone())),
        Trust::Answered => Some(Kept::Foreign(file.clone())),
        Trust::None => None,
    }
}

/// The files rustytsc saved: the SHA-256 of what was written, the absolute path, and
/// whether the settings were trusted by the user's answer rather than its own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedFiles(pub Vec<(String, PathBuf, bool)>);

/// How many saved files are remembered.
const SAVED_MAX: usize = 200;

/// The third field of a record of settings trusted by the user's answer. Releases
/// before it read such a line as a record of another path, so they don't trust it.
const ANSWERED: &str = "answered";

impl SavedFiles {
    pub fn parse(text: &str) -> Self {
        Self(
            text.lines()
                .filter_map(|l| {
                    let mut f = l.split('\t');
                    let (h, p) = (f.next()?, f.next()?);
                    let answered = match f.next() {
                        None => false,
                        Some(ANSWERED) => true,
                        Some(_) => return None,
                    };
                    if f.next().is_some() || h.len() != 64 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return None;
                    }
                    Some((h.to_string(), parse_path(p)?, answered))
                })
                .collect(),
        )
    }

    pub fn to_text(&self) -> String {
        self.0.iter().map(|(h, p, a)| format!("{h}\t{}{}\n", path_text(p), if *a { format!("\t{ANSWERED}") } else { String::new() })).collect()
    }

    /// Note that rustytsc wrote `data` to `path` (absolute; no newline or tab in it).
    pub fn record(&mut self, path: &Path, data: &[u8]) {
        self.record_digest(path, &directory::crypto::sha256(data));
    }

    /// As [`record`](Self::record), with the SHA-256 of what was written.
    pub fn record_digest(&mut self, path: &Path, digest: &[u8; 32]) {
        self.insert(path, digest, false);
    }

    /// Record `digest` at `path`, `answered` or as rustytsc's own.
    fn insert(&mut self, path: &Path, digest: &[u8; 32], answered: bool) {
        use std::os::unix::ffi::OsStrExt;
        if !path.is_absolute() || path.as_os_str().as_bytes().iter().any(|b| matches!(b, b'\n' | b'\t' | b'\r')) {
            return;
        }
        self.0.retain(|(_, p, _)| p != path);
        self.0.insert(0, (hex(digest), path.to_path_buf(), answered));
        self.0.truncate(SAVED_MAX);
    }

    /// Forget what rustytsc saved at `path` (it wrote something it doesn't vouch for).
    pub fn forget(&mut self, path: &Path) -> bool {
        let n = self.0.len();
        self.0.retain(|(_, p, _)| p != path);
        self.0.len() != n
    }

    /// Note that rustytsc wrote `data` to `path`, trusted as `trust`: untrusted takes
    /// back an earlier record of that path. Returns whether the list changed.
    pub fn note(&mut self, path: &Path, data: &[u8], trust: Trust) -> bool {
        match trust {
            Trust::None => self.forget(path),
            Trust::Own => {
                self.record(path, data);
                true
            }
            Trust::Answered => {
                self.insert(path, &directory::crypto::sha256(data), true);
                true
            }
        }
    }

    /// How far `data`, read from `path`, is trusted: as recorded when it is what
    /// rustytsc saved there, else not at all.
    pub fn trust(&self, path: &Path, data: &[u8]) -> Trust {
        let h = sha256_hex(data);
        match self.0.iter().find(|(rh, p, _)| p == path && *rh == h) {
            Some((_, _, true)) => Trust::Answered,
            Some((_, _, false)) => Trust::Own,
            None => Trust::None,
        }
    }

    /// Whether `data`, read from `path`, is what rustytsc saved there.
    #[cfg(test)]
    pub fn trusts(&self, path: &Path, data: &[u8]) -> bool {
        self.trust(path, data).trusted()
    }

    fn file() -> Option<PathBuf> {
        config_dir().map(|d| d.join("saved-files"))
    }

    pub fn load() -> Self {
        Self::file().and_then(|f| std::fs::read_to_string(f).ok()).map(|t| Self::parse(&t)).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        write_private(&Self::file().ok_or("no home folder")?, self.to_text().as_bytes())
    }
}

/// A path as `saved-files` keeps it: as it is when it is text, else (a name that isn't
/// UTF-8, from a Latin-1 share) `%` and the hex of its bytes, which no absolute path
/// starts with.
fn path_text(p: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    match p.to_str() {
        Some(s) if !s.chars().any(char::is_control) => s.to_string(),
        _ => format!("%{}", p.as_os_str().as_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>()),
    }
}

/// A path from [`path_text`]; absolute only.
fn parse_path(text: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let p = match text.strip_prefix('%') {
        None => PathBuf::from(text),
        Some(hex) if hex.len() % 2 == 0 => {
            let bytes = (0..hex.len()).step_by(2).map(|i| hex.get(i..i + 2).and_then(|b| u8::from_str_radix(b, 16).ok())).collect::<Option<Vec<u8>>>()?;
            PathBuf::from(std::ffi::OsString::from_vec(bytes))
        }
        Some(_) => return None,
    };
    p.starts_with("/").then_some(p)
}

/// How far `data`, read from `path`, is trusted (see [`SavedFiles::trust`]).
pub fn trust_of_bytes(path: &Path, data: &[u8]) -> Trust {
    let Ok(p) = std::fs::canonicalize(path) else { return Trust::None };
    SavedFiles::load().trust(&p, data)
}

/// The most [`read_trusted`] reads of an `.rdp` file: the most `rdpfile` reads.
pub const RDP_MAX: u64 = rdpfile::MAX_FILE_SIZE;

/// The most [`read_trusted`] reads of a directory export (`.rtd`): the most the
/// directory opens.
pub const RTD_MAX: u64 = directory::store::MAX_FILE;

/// At most `max` bytes of the file at `path`; a larger file is refused rather than
/// read whole (a folder someone else shares could hold one of gigabytes), and so is
/// anything but a regular file. Read as the directory reads its files: opened without
/// blocking, so a FIFO put in a file's place doesn't hang the launcher's main thread.
pub fn read_capped(path: &Path, max: u64) -> std::io::Result<Vec<u8>> {
    directory::read_capped(path, max, "a connection file").map_err(|e| match e {
        directory::Error::Io(_, e) => e,
        e => std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()),
    })
}

/// The bytes of the file at `path`, at most `max` ([`RDP_MAX`] or [`RTD_MAX`]), and
/// how far they are trusted: one read, so the answer is about the bytes returned.
pub fn read_trusted(path: &Path, max: u64) -> std::io::Result<(Vec<u8>, Trust)> {
    let data = read_capped(path, max)?;
    let trust = trust_of_bytes(path, &data);
    Ok((data, trust))
}

/// How far `file`, read from `path`, is trusted: as recorded when the bytes on disk are
/// what rustytsc saved there and read as `file` does. A file swapped after it was read
/// isn't trusted.
pub fn trust_of_content(path: &Path, file: &rdpfile::RdpFile) -> Trust {
    let Ok(p) = std::fs::canonicalize(path) else { return Trust::None };
    let Ok(data) = read_capped(&p, RDP_MAX) else { return Trust::None };
    if !same_content(&data, file) {
        return Trust::None;
    }
    SavedFiles::load().trust(&p, &data)
}

/// Whether `data` reads as `file`.
fn same_content(data: &[u8], file: &rdpfile::RdpFile) -> bool {
    rdpfile::RdpFile::parse_bytes(data).is_ok_and(|f| f.to_text() == file.to_text())
}

/// Record the file at `path`, which rustytsc just wrote, as trusted: `digest` is the
/// SHA-256 of the bytes it wrote, not of what is there now, which may already be
/// another file.
pub fn record_saved(path: &Path, digest: &[u8; 32]) -> Result<(), String> {
    let p = std::fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut s = SavedFiles::load();
    s.record_digest(&p, digest);
    s.save()
}

/// Save `data` to `path`, recorded as trusted as far as it is (`trust`: settings
/// rustytsc made, or a file it saved, are its own; settings the user trusted stay marked
/// so). Settings from a file it didn't save stay untrusted where they are written: their
/// redirections still pass the consent question at Connect. Files outside the config
/// folder keep the folder's usual permissions (they are the user's documents).
pub fn save_rdp(path: &Path, data: &[u8], trust: Trust) -> Result<(), String> {
    let inside = config_dir().is_some_and(|d| path.starts_with(d));
    if inside {
        write_private(path, data)?;
    } else {
        write_document(path, data)?;
    }
    let p = std::fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut s = SavedFiles::load();
    if s.note(&p, data, trust) {
        s.save()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_keeps_ten_newest_first() {
        let mut r = Recent::default();
        for i in 0..12 {
            r.push(&format!("pc{i}"), "u");
        }
        assert_eq!(r.0.len(), 10);
        assert_eq!(r.0[0].0, "pc11");
        r.push("PC5", "CORP\\bob");
        assert_eq!(r.0[0], ("PC5".to_string(), "CORP\\bob".to_string()));
        assert_eq!(r.0.iter().filter(|(h, _)| h.eq_ignore_ascii_case("pc5")).count(), 1);
        assert_eq!(r.user_for("pc5"), Some("CORP\\bob"));
        assert_eq!(Recent::parse(&r.to_text()), r);
        r.push("bad\nhost", "");
        r.push("  ", "");
        assert_eq!(r.0[0].0, "PC5");
    }

    #[test]
    fn trusted_bytes_must_be_the_file_imported() {
        let saved = b"full address:s:pc\r\n";
        let file = rdpfile::RdpFile::parse_bytes(saved).unwrap();
        assert!(same_content(saved, &file));
        // Swapped between the trust check and the import's read.
        let other = rdpfile::RdpFile::parse_bytes(b"full address:s:pc\r\ndrivestoredirect:s:*\r\n").unwrap();
        assert!(!same_content(saved, &other));
    }

    #[test]
    fn saved_files_trust_only_what_was_written() {
        let mut s = SavedFiles::default();
        let p = Path::new("/home/me/pc.rdp");
        s.record(p, b"full address:s:pc\n");
        assert!(s.trusts(p, b"full address:s:pc\n"));
        assert!(!s.trusts(p, b"full address:s:evil\n"));
        assert!(!s.trusts(Path::new("/home/me/other.rdp"), b"full address:s:pc\n"));
        s.record(p, b"full address:s:pc2\n");
        assert_eq!(s.0.len(), 1);
        assert!(!s.trusts(p, b"full address:s:pc\n"));
        s.record(Path::new("relative.rdp"), b"x");
        s.record(Path::new("/odd\tname.rdp"), b"x");
        assert_eq!(s.0.len(), 1);
        assert_eq!(SavedFiles::parse(&s.to_text()), s);
        assert_eq!(SavedFiles::parse("junk\nzz\t/x\n"), SavedFiles::default());
    }

    #[test]
    fn a_record_is_of_the_bytes_written() {
        // Review 2026-12-20 #85: the record was of what was read back from disk.
        let mut s = SavedFiles::default();
        let p = Path::new("/home/me/Work.rtd");
        s.record_digest(p, &directory::crypto::sha256(b"exported"));
        assert!(s.trusts(p, b"exported"));
        assert!(!s.trusts(p, b"swapped in after the export"));
    }

    #[test]
    fn untrusted_saves_are_not_vouched_for() {
        // Review 2026-12-20 #23: Save made a mailed file rustytsc's own.
        let mut s = SavedFiles::default();
        let p = Path::new("/home/me/invoice.rdp");
        assert!(!s.note(p, b"drivestoredirect:s:*\n", Trust::None));
        assert!(!s.trusts(p, b"drivestoredirect:s:*\n"));
        // A file rustytsc saved there before, overwritten with untrusted settings that
        // happen to read the same, is no longer its own either.
        assert!(s.note(p, b"full address:s:pc\n", Trust::Own));
        assert!(s.trusts(p, b"full address:s:pc\n"));
        assert!(s.note(p, b"full address:s:pc\n", Trust::None));
        assert!(!s.trusts(p, b"full address:s:pc\n"));
        assert!(s.0.is_empty());
    }

    #[test]
    fn saved_files_keep_names_that_are_not_text() {
        use std::os::unix::ffi::OsStrExt;
        let mut s = SavedFiles::default();
        // "Büro.rdp" in Latin-1, as on an old share.
        let latin1 = Path::new(std::ffi::OsStr::from_bytes(b"/mnt/share/B\xfcro.rdp"));
        s.record(latin1, b"full address:s:pc\n");
        s.record(Path::new("/home/me/100%.rdp"), b"x");
        let back = SavedFiles::parse(&s.to_text());
        assert_eq!(back, s);
        assert!(back.trusts(latin1, b"full address:s:pc\n"));
        assert!(!back.trusts(Path::new("/mnt/share/B\u{FFFD}ro.rdp"), b"full address:s:pc\n"));
        // Paths written before keep reading as they were; a bad or relative one is dropped.
        let h = "0".repeat(64);
        assert_eq!(SavedFiles::parse(&format!("{h}\t/a b.rdp\n")).0, [(h.clone(), PathBuf::from("/a b.rdp"), false)]);
        assert_eq!(SavedFiles::parse(&format!("{h}\t%2\n{h}\t%zz\n{h}\t%78\n")), SavedFiles::default());
    }

    #[test]
    fn temp_names_are_never_reused() {
        // Review 84: every dialog's first Connect, and every /v: start, used the same name.
        let pid = std::process::id();
        let names: Vec<String> = (0..4).map(|i| temp_name(if i % 2 == 0 { "connect" } else { "entry" })).collect();
        let mut unique = names.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), names.len(), "{names:?}");
        assert!(names[0].starts_with(&format!("connect-{pid}-")) && names[0].ends_with(".rdp"));
        assert!(names[1].starts_with(&format!("entry-{pid}-")));
        let a = temp_name("connect");
        let b = temp_name("connect");
        assert_ne!(a, b);
    }

    #[test]
    fn private_writes_replace_whole_files() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("rustytsc-store-test-{}", std::process::id()));
        let f = dir.join("sub").join("x");
        write_private(&f, b"one").unwrap();
        write_private(&f, b"two").unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), b"two");
        assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn documents_are_replaced_whole_keeping_their_mode_and_links() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("rustytsc-document-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("office.rdp");
        write_document(&f, b"one").unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), b"one");
        // The old file's mode is kept, and the write is a new file renamed over it.
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o640)).unwrap();
        let held = std::fs::File::open(&f).unwrap();
        write_document(&f, b"two").unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), b"two");
        assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o7777, 0o640);
        let mut old = String::new();
        std::io::Read::read_to_string(&mut &held, &mut old).unwrap();
        assert_eq!(old, "one", "the old file was replaced, not truncated");
        // A symlink is written through, and stays a link.
        let link = dir.join("link.rdp");
        std::os::unix::fs::symlink(&f, &link).unwrap();
        write_document(&link, b"three").unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read(&f).unwrap(), b"three");
        // A hard link keeps sharing the bytes.
        let hard = dir.join("hard.rdp");
        std::fs::hard_link(&f, &hard).unwrap();
        write_document(&f, b"four").unwrap();
        assert_eq!(std::fs::read(&hard).unwrap(), b"four");
        assert!(std::fs::read_dir(&dir).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().contains(".new")), "no temporary file left");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn documents_keep_their_group() {
        // Review 2026-12-20 #86 (fix review): the new file took the user's primary group.
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        // SAFETY: getgroups fills at most the buffer's length; getegid only reads.
        let mut groups = [0 as libc::gid_t; 64];
        let n = unsafe { libc::getgroups(groups.len() as libc::c_int, groups.as_mut_ptr()) };
        let primary = unsafe { libc::getegid() };
        let Some(&other) = groups[..n.max(0) as usize].iter().find(|&&g| g != primary) else {
            eprintln!("skipped: the user is in no group but their own");
            return;
        };
        let dir = std::env::temp_dir().join(format!("rustytsc-group-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("office.rdp");
        std::fs::write(&f, b"one").unwrap();
        std::os::unix::fs::chown(&f, None, Some(other)).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o660)).unwrap();
        let held = std::fs::File::open(&f).unwrap();
        write_document(&f, b"two").unwrap();
        let m = std::fs::metadata(&f).unwrap();
        assert_eq!((m.gid(), m.mode() & 0o7777), (other, 0o660));
        assert_ne!(held.metadata().unwrap().ino(), m.ino(), "still replaced through a new file");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rdp_files_are_read_up_to_rdpfiles_cap() {
        // Fix review of 2026-12-20: an .rdp file was read up to the directory's 64 MiB.
        let dir = std::env::temp_dir().join(format!("rustytsc-cap-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("big.rdp");
        std::fs::write(&f, vec![b'\n'; RDP_MAX as usize]).unwrap();
        assert_eq!(read_trusted(&f, RDP_MAX).unwrap().0.len() as u64, RDP_MAX);
        std::fs::OpenOptions::new().append(true).open(&f).and_then(|mut h| std::io::Write::write_all(&mut h, b"\n")).unwrap();
        assert_eq!(read_trusted(&f, RDP_MAX).unwrap_err().kind(), std::io::ErrorKind::InvalidData);
        assert!(read_trusted(&f, RTD_MAX).is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_regular_files_are_read_and_a_fifo_never_blocks() {
        // Review 2026-12-20 #36 (fix review 2): the manager's import opened the files it
        // collected again with a blocking open, so a FIFO renamed over one hung the
        // launcher's main thread.
        let dir = std::env::temp_dir().join(format!("rustytsc-fifo-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("x.rdp");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: a NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        // With a blocking open this would wait for a writer for good.
        assert!(read_capped(&fifo, RDP_MAX).is_err());
        assert!(read_trusted(&fifo, RDP_MAX).is_err());
        assert_eq!(trust_of_content(&fifo, &rdpfile::RdpFile::new()), Trust::None);
        assert!(read_capped(&dir, RDP_MAX).is_err(), "a folder isn't read either");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn settings_trusted_by_answer_stay_someone_elses() {
        // Review 2026-12-20 #23 (fix review 2): "Trust These Settings…" made a mailed
        // file rustytsc's own, so Save to Directory gave its entry the saved accounts
        // above it. The record keeps that the user trusted it, across a reopen.
        let mut s = SavedFiles::default();
        let (mine, mailed) = (Path::new("/home/me/pc.rdp"), Path::new("/home/me/invoice.rdp"));
        s.note(mine, b"full address:s:pc\n", Trust::Own);
        s.note(mailed, b"full address:s:attacker.example\n", Trust::Answered);
        let back = SavedFiles::parse(&s.to_text());
        assert_eq!(back, s);
        assert_eq!(back.trust(mine, b"full address:s:pc\n"), Trust::Own);
        assert_eq!(back.trust(mailed, b"full address:s:attacker.example\n"), Trust::Answered);
        assert_eq!(back.trust(mailed, b"full address:s:other\n"), Trust::None);
        // An unknown marker isn't trusted at all.
        let h = "0".repeat(64);
        assert_eq!(SavedFiles::parse(&format!("{h}\t/x.rdp\tsomething\n{h}\t/y.rdp\tanswered\tmore\n")), SavedFiles::default());
        // In the directory: rustytsc's own settings as they are; trusted ones as
        // someone else's, so their entry gets accounts of its own.
        let file = rdpfile::RdpFile::parse_str("full address:s:attacker.example\r\n");
        assert!(matches!(kept(Trust::Own, &file), Some(directory::import::Kept::Own(_))));
        assert!(matches!(kept(Trust::Answered, &file), Some(directory::import::Kept::Foreign(f)) if f.to_text() == file.to_text()));
        assert!(kept(Trust::None, &file).is_none());
    }

    #[test]
    fn settings_keep_a_symlink() {
        // Review 2026-12-20 #86 (fix review): app.toml linked into ~/dotfiles became a
        // regular file, and the dotfiles copy stopped getting the changes.
        let dir = std::env::temp_dir().join(format!("rustytsc-setting-test-{}", std::process::id()));
        let dotfiles = dir.join("dotfiles");
        std::fs::create_dir_all(&dotfiles).unwrap();
        let target = dotfiles.join("app.toml");
        std::fs::write(&target, b"one").unwrap();
        let link = dir.join("config").join("app.toml");
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        write_setting(&link, b"two").unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read(&target).unwrap(), b"two");
        // A link to nothing yet makes the file it names.
        std::fs::remove_file(&target).unwrap();
        write_setting(&link, b"three").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"three");
        // A plain file is still replaced, private.
        let plain = dir.join("config").join("appearance");
        write_setting(&plain, b"dark\n").unwrap();
        assert_eq!(std::fs::read(&plain).unwrap(), b"dark\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
