//! What the launcher keeps between runs, all under `$XDG_CONFIG_HOME/rustytsc` (else
//! `~/.config/rustytsc`):
//!
//! - `Default.rdp`: the dialog's last settings (mstsc's `Documents\Default.rdp`).
//! - `recent`: the computers connected to from the dialog, newest first, with the user
//!   name last used for each (mstsc's MRU list and username hints).
//! - `saved-files`: the files rustytsc saved (path and SHA-256 of what it wrote). A file
//!   still matching its record is trusted: it connects without the consent prompt, its
//!   redirections as written. Any change made elsewhere makes it untrusted again.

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
    replace(path, data, 0o600, false).map_err(|e| format!("{}: {e}", path.display()))
}

/// Write `data` over the user's document at `path` through a new file renamed over it,
/// so a full disk or a crash leaves the old file whole. The new file takes the old one's
/// permissions. Where a rename would change more than the bytes, the file is written in
/// place as before: a symlink (the rename would replace the link, not its target), a
/// file with other hard links (they would keep the old bytes), one the user doesn't own
/// (the new one would be theirs), and a folder where no new file can be made.
pub fn write_document(path: &Path, data: &[u8]) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let in_place = || std::fs::write(path, data).map_err(|e| format!("{}: {e}", path.display()));
    let old = std::fs::symlink_metadata(path).ok();
    // SAFETY: geteuid only reads the process's user id.
    let uid = unsafe { libc::geteuid() };
    if let Some(m) = &old {
        if !m.is_file() || m.nlink() > 1 || m.uid() != uid {
            return in_place();
        }
    }
    let mode = old.as_ref().map(|m| m.mode() & 0o7777);
    match replace(path, data, mode.unwrap_or(0o666), mode.is_some()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => in_place(),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Write `data` to a new file beside `path`, created with `mode` (less the umask, unless
/// `exact`), synced, and renamed over `path`.
fn replace(path: &Path, data: &[u8], mode: u32, exact: bool) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    let name = path.file_name().ok_or_else(|| std::io::Error::other("no file name"))?.to_string_lossy();
    let tmp = dir.join(format!(".{name}.new{}", std::process::id()));
    let f = std::fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(&tmp)?;
    let res = (|| {
        let mut f = f;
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
    directory::crypto::sha256(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// The files rustytsc saved: absolute path and the SHA-256 of what was written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedFiles(pub Vec<(String, PathBuf)>);

/// How many saved files are remembered.
const SAVED_MAX: usize = 200;

impl SavedFiles {
    pub fn parse(text: &str) -> Self {
        Self(
            text.lines()
                .filter_map(|l| l.split_once('\t'))
                .filter(|(h, _)| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
                .filter_map(|(h, p)| Some((h.to_string(), parse_path(p)?)))
                .collect(),
        )
    }

    pub fn to_text(&self) -> String {
        self.0.iter().map(|(h, p)| format!("{h}\t{}\n", path_text(p))).collect()
    }

    /// Note that rustytsc wrote `data` to `path` (absolute; no newline or tab in it).
    pub fn record(&mut self, path: &Path, data: &[u8]) {
        use std::os::unix::ffi::OsStrExt;
        if !path.is_absolute() || path.as_os_str().as_bytes().iter().any(|b| matches!(b, b'\n' | b'\t' | b'\r')) {
            return;
        }
        self.0.retain(|(_, p)| p != path);
        self.0.insert(0, (sha256_hex(data), path.to_path_buf()));
        self.0.truncate(SAVED_MAX);
    }

    /// Whether `data`, read from `path`, is what rustytsc saved there.
    pub fn trusts(&self, path: &Path, data: &[u8]) -> bool {
        let h = sha256_hex(data);
        self.0.iter().any(|(rh, p)| p == path && *rh == h)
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

/// Whether the file at `path` is one rustytsc saved and nobody changed since.
pub fn is_trusted(path: &Path) -> bool {
    let Ok(p) = std::fs::canonicalize(path) else { return false };
    let Ok(data) = std::fs::read(&p) else { return false };
    SavedFiles::load().trusts(&p, &data)
}

/// Whether `file`, read from `path`, is the one rustytsc saved there: the bytes on disk
/// are trusted and read as `file` does. A file swapped after it was read isn't.
pub fn is_trusted_content(path: &Path, file: &rdpfile::RdpFile) -> bool {
    let Ok(p) = std::fs::canonicalize(path) else { return false };
    let Ok(data) = std::fs::read(&p) else { return false };
    SavedFiles::load().trusts(&p, &data) && same_content(&data, file)
}

/// Whether `data` reads as `file`.
fn same_content(data: &[u8], file: &rdpfile::RdpFile) -> bool {
    rdpfile::RdpFile::parse_bytes(data).is_ok_and(|f| f.to_text() == file.to_text())
}

/// Record the file at `path`, which rustytsc just wrote, as trusted.
pub fn record_saved(path: &Path) -> Result<(), String> {
    let p = std::fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let data = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut s = SavedFiles::load();
    s.record(&p, &data);
    s.save()
}

/// Save `data` to `path` and record it as trusted. Files outside the config folder keep
/// the folder's usual permissions (they are the user's documents).
pub fn save_rdp(path: &Path, data: &[u8]) -> Result<(), String> {
    let inside = config_dir().is_some_and(|d| path.starts_with(d));
    if inside {
        write_private(path, data)?;
    } else {
        write_document(path, data)?;
    }
    let p = std::fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut s = SavedFiles::load();
    s.record(&p, data);
    s.save()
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
        assert_eq!(SavedFiles::parse(&format!("{h}\t/a b.rdp\n")).0, [(h.clone(), PathBuf::from("/a b.rdp"))]);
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
}
