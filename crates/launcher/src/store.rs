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
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let dir = path.parent().ok_or("no folder")?;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let name = path.file_name().ok_or("no file name")?.to_string_lossy();
    let tmp = dir.join(format!(".{name}.new{}", std::process::id()));
    let res = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(data).and_then(|_| f.sync_all()))
        .and_then(|_| std::fs::rename(&tmp, path));
    res.map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{}: {e}", path.display())
    })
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
                .filter(|(h, p)| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()) && p.starts_with('/'))
                .map(|(h, p)| (h.to_string(), PathBuf::from(p)))
                .collect(),
        )
    }

    pub fn to_text(&self) -> String {
        self.0.iter().map(|(h, p)| format!("{h}\t{}\n", p.display())).collect()
    }

    /// Note that rustytsc wrote `data` to `path` (absolute; no newline or tab in it).
    pub fn record(&mut self, path: &Path, data: &[u8]) {
        self.record_digest(path, &directory::crypto::sha256(data));
    }

    /// As [`record`](Self::record), with the SHA-256 of what was written.
    pub fn record_digest(&mut self, path: &Path, digest: &[u8; 32]) {
        let s = path.to_string_lossy();
        if !path.is_absolute() || s.contains(['\n', '\t', '\r']) {
            return;
        }
        self.0.retain(|(_, p)| p != path);
        self.0.insert(0, (hex(digest), path.to_path_buf()));
        self.0.truncate(SAVED_MAX);
    }

    /// Forget what rustytsc saved at `path` (it wrote something it doesn't vouch for).
    pub fn forget(&mut self, path: &Path) -> bool {
        let n = self.0.len();
        self.0.retain(|(_, p)| p != path);
        self.0.len() != n
    }

    /// Note that rustytsc wrote `data` to `path`: as its own (`trusted`), else as
    /// nothing it vouches for, which also takes back an earlier record of that path.
    /// Returns whether the list changed.
    pub fn note(&mut self, path: &Path, data: &[u8], trusted: bool) -> bool {
        if trusted {
            self.record(path, data);
            true
        } else {
            self.forget(path)
        }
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

/// Whether the file at `path` is one rustytsc saved and nobody changed since. Only for
/// a question that is asked again where the file is used: what is then read may be
/// another file. Decide on the bytes used with [`is_trusted_bytes`] or
/// [`is_trusted_content`].
pub fn is_trusted(path: &Path) -> bool {
    let Ok(data) = std::fs::read(path) else { return false };
    is_trusted_bytes(path, &data)
}

/// Whether `data`, read from `path`, is what rustytsc saved there.
pub fn is_trusted_bytes(path: &Path, data: &[u8]) -> bool {
    let Ok(p) = std::fs::canonicalize(path) else { return false };
    SavedFiles::load().trusts(&p, data)
}

/// The bytes of the file at `path`, and whether they are what rustytsc saved there:
/// one read, so the answer is about the bytes returned.
pub fn read_trusted(path: &Path) -> std::io::Result<(Vec<u8>, bool)> {
    let data = std::fs::read(path)?;
    let trusted = is_trusted_bytes(path, &data);
    Ok((data, trusted))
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

/// Record the file at `path`, which rustytsc just wrote, as trusted: `digest` is the
/// SHA-256 of the bytes it wrote, not of what is there now, which may already be
/// another file.
pub fn record_saved(path: &Path, digest: &[u8; 32]) -> Result<(), String> {
    let p = std::fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut s = SavedFiles::load();
    s.record_digest(&p, digest);
    s.save()
}

/// Save `data` to `path`, recorded as trusted when it is (`trusted`: settings rustytsc
/// made, or a file it saved). Settings from a file it didn't save stay untrusted where
/// they are written: their redirections still pass the consent question at Connect.
/// Files outside the config folder keep the folder's usual permissions (they are the
/// user's documents).
pub fn save_rdp(path: &Path, data: &[u8], trusted: bool) -> Result<(), String> {
    let inside = config_dir().is_some_and(|d| path.starts_with(d));
    if inside {
        write_private(path, data)?;
    } else {
        std::fs::write(path, data).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let p = std::fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut s = SavedFiles::load();
    if s.note(&p, data, trusted) {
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
        assert!(!s.note(p, b"drivestoredirect:s:*\n", false));
        assert!(!s.trusts(p, b"drivestoredirect:s:*\n"));
        // A file rustytsc saved there before, overwritten with untrusted settings that
        // happen to read the same, is no longer its own either.
        assert!(s.note(p, b"full address:s:pc\n", true));
        assert!(s.trusts(p, b"full address:s:pc\n"));
        assert!(s.note(p, b"full address:s:pc\n", false));
        assert!(!s.trusts(p, b"full address:s:pc\n"));
        assert!(s.0.is_empty());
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
}
