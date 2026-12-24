//! The accepted certificates FreeRDP keeps, found again after its files' names changed.
//!
//! FreeRDP keeps a certificate accepted for good as `server/HOST_PORT.pem` in its
//! configuration folder. Until 3.33 the name was in lower case with `:` as `.`; from
//! 3.34 on it is the computer's name as typed. A certificate accepted before for `PC01`
//! or an IPv6 address would then not be found: the computer would be taken for one never
//! seen, and a certificate that changed since for a first one.

use std::path::Path;

/// The file of `host` as FreeRDP names it since 3.34. None for a name that isn't a plain
/// file name.
fn name(host: &str, port: u32) -> Option<String> {
    (!host.is_empty() && !host.contains(['/', '\0'])).then(|| format!("{host}_{port}.pem"))
}

/// The same as FreeRDP named it until 3.33.
fn old_name(host: &str, port: u32) -> String {
    format!("{host}_{port}.pem").to_ascii_lowercase().replace(':', ".").replace('\\', "_")
}

/// If FreeRDP has nothing under `host`'s name in `config`, its configuration folder, but
/// has a certificate under the name it had before, give it the new name as well. (The old
/// file stays: it may be another spelling's own.)
pub(crate) fn carry_over(config: &Path, host: &str, port: u32) {
    let Some(name) = name(host, port) else { return };
    let old = old_name(host, port);
    let store = config.join("server");
    let to = store.join(&name);
    if name == old || to.symlink_metadata().is_ok() {
        return;
    }
    match std::fs::copy(store.join(&old), &to) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            // A part of a file would read as another certificate.
            let _ = std::fs::remove_file(&to);
            eprintln!("the certificate accepted for this computer before can't be used: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_certificate_accepted_before_is_found_under_the_new_name() {
        let dir = std::env::temp_dir().join(format!("rt-certstore-{}", std::process::id()));
        let store = dir.join("server");
        std::fs::create_dir_all(&store).unwrap();
        let read = |n: &str| std::fs::read_to_string(store.join(n)).ok();
        std::fs::write(store.join("pc01_3389.pem"), "pc01").unwrap();
        std::fs::write(store.join("fe80..1_3390.pem"), "v6").unwrap();

        carry_over(&dir, "PC01", 3389);
        assert_eq!(read("PC01_3389.pem").as_deref(), Some("pc01"));
        assert_eq!(read("pc01_3389.pem").as_deref(), Some("pc01"), "the old one stays");
        carry_over(&dir, "fe80::1", 3390);
        assert_eq!(read("fe80::1_3390.pem").as_deref(), Some("v6"));

        // One accepted since under the new name is left alone.
        std::fs::write(store.join("PC01_3389.pem"), "newer").unwrap();
        carry_over(&dir, "PC01", 3389);
        assert_eq!(read("PC01_3389.pem").as_deref(), Some("newer"));

        // Nothing before, another port, a name that is a path: nothing made.
        let count = || std::fs::read_dir(&store).unwrap().count();
        let before = count();
        for (host, port) in [("PC02", 3389), ("PC01", 3390), ("../PC01", 3389), ("", 3389), ("pc01", 3389)] {
            carry_over(&dir, host, port);
        }
        assert_eq!(count(), before);
        carry_over(&dir.join("none"), "PC01", 3389);
        assert!(!dir.join("none").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
