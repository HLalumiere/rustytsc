//! The accepted certificates FreeRDP keeps, found again after its files' names changed.
//!
//! FreeRDP keeps a certificate accepted for good as `server/HOST_PORT.pem` in its
//! configuration folder, and has changed how it writes HOST twice: in lower case with `:`
//! as `.` until 3.33, as typed in 3.34 and 3.35.0, and in lower case with `:` as `%3a`
//! from 3.35.1 on. A certificate accepted before for `PC01` or an IPv6 address would then
//! not be found: the computer would be taken for one never seen, and a certificate that
//! changed since for a first one.

use std::ffi::{CStr, CString};
use std::path::Path;
use std::time::SystemTime;

use freerdp_sys as sys;

/// The file of `host` as the FreeRDP in use names it. None for a name that can't be one.
fn name(host: &str, port: u16) -> Option<String> {
    if host.is_empty() {
        return None;
    }
    let host = CString::new(host).ok()?;
    // SAFETY: a valid string; the answer is a new string of ours to free, or null.
    let name = unsafe {
        let p = sys::freerdp_certificate_data_hash(host.as_ptr(), port);
        if p.is_null() {
            return None;
        }
        let name = CStr::from_ptr(p).to_str().map(str::to_owned);
        libc::free(p.cast());
        name.ok()?
    };
    (!name.contains('/')).then_some(name)
}

/// Whether `file` is a name FreeRDP has given `host`'s certificate before: as typed, in
/// any spelling of the same computer, or with `:` as `.`.
fn earlier_name(file: &str, host: &str, port: u16) -> bool {
    let typed = format!("{host}_{port}.pem");
    file.eq_ignore_ascii_case(&typed) || file.eq_ignore_ascii_case(&typed.replace(':', ".").replace('\\', "_"))
}

/// If `config`, FreeRDP's configuration folder, has a certificate of `host` under a name
/// it had before, accepted later than the one under today's name (or with none there),
/// give it today's name as well. The other file stays, for an older version of the app.
pub(crate) fn carry_over(config: &Path, host: &str, port: u16) {
    let Some(name) = name(host, port) else { return };
    let store = config.join("server");
    let Ok(entries) = std::fs::read_dir(&store) else { return };
    let modified = |p: &Path| std::fs::metadata(p).ok().filter(|m| m.is_file()).and_then(|m| m.modified().ok());
    let newest: Option<(SystemTime, std::path::PathBuf)> = entries
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|f| f != name && earlier_name(f, host, port)))
        .filter_map(|e| Some((modified(&e.path())?, e.path())))
        .max();
    let Some((accepted, from)) = newest else { return };
    let to = store.join(&name);
    if to.symlink_metadata().is_ok() && modified(&to).is_none_or(|t| t >= accepted) {
        return;
    }
    // Whole or not at all: a part of a file would read as another certificate.
    let part = store.join(format!("{name}.{}.new", std::process::id()));
    if let Err(e) = std::fs::copy(&from, &part).and_then(|_| std::fs::rename(&part, &to)) {
        let _ = std::fs::remove_file(&part);
        eprintln!("the certificate accepted for this computer before can't be used: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_certificate_accepted_before_is_found_under_the_new_name() {
        let dir = std::env::temp_dir().join(format!("rt-certstore-{}", std::process::id()));
        let store = dir.join("server");
        std::fs::create_dir_all(&store).unwrap();
        let read = |n: &str| std::fs::read_to_string(store.join(n)).ok();
        // Accepted `ago` seconds ago.
        let accepted = |n: &str, what: &str, ago: u64| {
            std::fs::write(store.join(n), what).unwrap();
            let file = std::fs::File::options().write(true).open(store.join(n)).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(ago)).unwrap();
        };
        let today = |host: &str, port| read(&name(host, port).unwrap());

        // As typed (3.34, 3.35.0), and an IPv6 address as until 3.33.
        accepted("PC01_3389.pem", "pc01", 50);
        accepted("fe80..1_3390.pem", "v6", 50);
        carry_over(&dir, "PC01", 3389);
        assert_eq!(today("PC01", 3389).as_deref(), Some("pc01"));
        assert_eq!(read("PC01_3389.pem").as_deref(), Some("pc01"), "the old one stays");
        carry_over(&dir, "fe80::1", 3390);
        assert_eq!(today("fe80::1", 3390).as_deref(), Some("v6"));

        // Of several, the one accepted last: until 3.33, then with 3.35.0.
        accepted("pc03_3389.pem", "first", 90);
        accepted("PC03_3389.pem", "second", 60);
        carry_over(&dir, "PC03", 3389);
        assert_eq!(today("PC03", 3389).as_deref(), Some("second"));

        // One accepted since under today's name is left alone.
        accepted(&name("PC01", 3389).unwrap(), "newer", 10);
        carry_over(&dir, "PC01", 3389);
        assert_eq!(today("PC01", 3389).as_deref(), Some("newer"));

        // Nothing before, another port, a name that is a path: nothing made.
        let count = || std::fs::read_dir(&store).unwrap().count();
        let before = count();
        for (host, port) in [("PC02", 3389), ("PC01", 3390), ("../PC01", 3389), ("", 3389), ("PC0", 3389)] {
            carry_over(&dir, host, port);
        }
        assert_eq!(count(), before);
        carry_over(&dir.join("none"), "PC01", 3389);
        assert!(!dir.join("none").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// FreeRDP's own rule, so that the next change of it is seen here (the vendored one's:
    /// a system's may be older).
    #[cfg(not(feature = "system"))]
    #[test]
    fn freerdp_names_the_files_as_we_know_it() {
        assert_eq!(name("PC01.Example", 3389).as_deref(), Some("pc01.example_3389.pem"));
        assert_eq!(name("fe80::1", 3390).as_deref(), Some("fe80%3a%3a1_3390.pem"));
        assert_eq!(name("../x", 1).as_deref(), Some("..%2fx_1.pem"));
        assert_eq!(name("", 1), None);
    }
}
