//! rustytsc from its AppImage (`scripts/appimage.sh`), which brings its own GTK, OpenSSL
//! and the rest. The libraries find each other by themselves; the files they look for by a
//! path fixed when they were built, or by an environment variable, are named to them here,
//! by the variable. Each program sets its own at its start, and gives none of them to the
//! programs it starts ([`restore`], [`changed`]): the browser's GTK isn't ours.
//!
//! From any other package, and from a build folder, all of this does nothing.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// The variables set, each with the value it had.
static CHANGED: OnceLock<Vec<(&'static str, Option<OsString>)>> = OnceLock::new();

/// Which of our programs this is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Program {
    /// `rustytsc`, with GTK.
    App,
    /// `rustytsc-session`, without.
    Session,
}

/// The bundle's `usr/share/rustytsc`, when this program runs from one.
fn share() -> Option<PathBuf> {
    share_of(&std::env::current_exe().ok()?)
}

fn share_of(program: &Path) -> Option<PathBuf> {
    let share = program.parent()?.parent()?.join("share/rustytsc");
    share.join("bundle").is_file().then_some(share)
}

/// The bundle's `usr/share`, laid out as a package's, when this program runs from one.
pub fn usr_share() -> Option<PathBuf> {
    share()?.parent().map(Path::to_path_buf)
}

/// The AppImage's file, when this program runs from one: what a menu entry names. (Not the
/// variable alone: a terminal that is an AppImage itself hands its own on.)
pub fn appimage() -> Option<PathBuf> {
    share()?;
    std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|p| p.is_absolute() && p.is_file())
}

/// Name the bundle's files to its libraries. Called first thing in `main`, before any
/// thread exists and before GTK or OpenSSL starts.
pub fn enter(program: Program) {
    let Some(share) = share() else { return };
    let set = variables(program, &share, &|name| std::env::var_os(name).filter(|v| !v.is_empty()), &|path| Path::new(path).exists());
    let before = set.iter().map(|(name, _)| (*name, std::env::var_os(name))).collect();
    if CHANGED.set(before).is_ok() {
        for (name, value) in set {
            std::env::set_var(name, value);
        }
    }
    if program == Program::App {
        // The loader of GTK's SVG icons. gdk-pixbuf's list of loaders is a file, which can't
        // say where this one is (the AppImage is mounted at another place each time), so it
        // has the bare name: the system finds one that is loaded already by that.
        // SAFETY: it and the libraries it brings do nothing when loaded, and stay.
        match unsafe { libloading::Library::new(share.join("../../lib/rustytsc/libpixbufloader-svg.so")) } {
            Ok(l) => std::mem::forget(l),
            Err(e) => eprintln!("rustytsc: no icons: {e}"),
        }
    }
}

/// What [`enter`] sets, for a bundle whose data is in `share`.
fn variables(program: Program, share: &Path, var: &dyn Fn(&str) -> Option<OsString>, exists: &dyn Fn(&str) -> bool) -> Vec<(&'static str, OsString)> {
    let mut set = Vec::new();
    match program {
        Program::App => {
            // Before the system's: GTK stops the program over a key its schema lacks.
            set.push(("GSETTINGS_SCHEMA_DIR", share.join("schemas").into()));
            set.push(("GDK_PIXBUF_MODULE_FILE", share.join("loaders.cache").into()));
            // After the system's: our icon, and icons for a system without any.
            let mut dirs = var("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
            for dir in [share.parent(), Some(share)].into_iter().flatten() {
                dirs.push(":");
                dirs.push(dir);
            }
            set.push(("XDG_DATA_DIRS", dirs));
        }
        Program::Session => {
            let modules = share.join("../../lib/rustytsc/ossl-modules");
            set.push(("OPENSSL_MODULES", modules.into()));
            // The certificates OpenSSL trusts: ours looks where Ubuntu has them.
            let named = var("SSL_CERT_FILE").is_some() || var("SSL_CERT_DIR").is_some();
            if !named && !exists("/usr/lib/ssl/certs") {
                if let Some(file) = CERTIFICATES.into_iter().find(|p| exists(p)) {
                    set.push(("SSL_CERT_FILE", file.into()));
                }
            }
        }
    }
    set
}

/// The system's list of trusted certificates, by distribution.
const CERTIFICATES: [&str; 5] = [
    // Arch, Alpine, Gentoo
    "/etc/ssl/certs/ca-certificates.crt",
    // Fedora, RHEL
    "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
    "/etc/pki/tls/certs/ca-bundle.crt",
    // openSUSE
    "/var/lib/ca-certificates/ca-bundle.pem",
    "/etc/ssl/ca-bundle.pem",
];

/// The variables [`enter`] set, with the values they had: what a program started any other
/// way than [`restore`]'s is to get instead.
pub fn changed() -> &'static [(&'static str, Option<OsString>)] {
    CHANGED.get().map_or(&[], Vec::as_slice)
}

/// Give `command` the environment this program was started with.
pub fn restore(command: &mut Command) {
    for (name, before) in changed() {
        match before {
            Some(v) => command.env(name, v),
            None => command.env_remove(name),
        };
    }
}

/// `rustytsc-session`'s command, with the environment for it. On a system without libva,
/// which FFmpeg needs to start at all, it gets ours: elsewhere the system's is the one its
/// video driver is made for, and may be newer than ours.
pub fn session(program: &Path) -> Command {
    let mut command = Command::new(program);
    restore(&mut command);
    if let Some(share) = share() {
        // SAFETY: libva's initialisers do nothing but set themselves up.
        let there = ["libva.so.2", "libva-drm.so.2"].iter().all(|l| unsafe { libloading::Library::new(l) }.is_ok());
        if !there {
            let mut path = share.join("../../lib/rustytsc/fallback").into_os_string();
            if let Some(before) = std::env::var_os("LD_LIBRARY_PATH").filter(|v| !v.is_empty()) {
                path.push(":");
                path.push(before);
            }
            command.env("LD_LIBRARY_PATH", path);
        }
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(set: &[(&'static str, OsString)]) -> Vec<&'static str> {
        set.iter().map(|(n, _)| *n).collect()
    }

    #[test]
    fn only_a_bundle_counts() {
        let dir = std::env::temp_dir().join(format!("rustytsc-bundle-{}", std::process::id()));
        let share = dir.join("usr/share/rustytsc");
        std::fs::create_dir_all(&share).unwrap();
        let program = dir.join("usr/bin/rustytsc");
        assert_eq!(share_of(&program), None);
        std::fs::write(share.join("bundle"), "1.0.0\n").unwrap();
        assert_eq!(share_of(&program), Some(share));
        std::fs::remove_dir_all(&dir).unwrap();
        // This test program isn't in one.
        enter(Program::App);
        assert!(changed().is_empty());
        assert_eq!(appimage(), None);
    }

    #[test]
    fn the_app_keeps_the_systems_data_first() {
        let share = Path::new("/m/usr/share/rustytsc");
        let set = variables(Program::App, share, &|_| None, &|_| true);
        assert_eq!(names(&set), ["GSETTINGS_SCHEMA_DIR", "GDK_PIXBUF_MODULE_FILE", "XDG_DATA_DIRS"]);
        assert_eq!(set[2].1, "/usr/local/share:/usr/share:/m/usr/share:/m/usr/share/rustytsc");
        let set = variables(Program::App, share, &|n| (n == "XDG_DATA_DIRS").then(|| "/nix/share".into()), &|_| true);
        assert_eq!(set[2].1, "/nix/share:/m/usr/share:/m/usr/share/rustytsc");
    }

    #[test]
    fn the_session_finds_the_systems_certificates() {
        let share = Path::new("/m/usr/share/rustytsc");
        // Debian and Ubuntu: where our OpenSSL looks by itself.
        assert_eq!(names(&variables(Program::Session, share, &|_| None, &|_| true)), ["OPENSSL_MODULES"]);
        let fedora = |p: &str| p.starts_with("/etc/pki/");
        let set = variables(Program::Session, share, &|_| None, &fedora);
        assert_eq!(set[1], ("SSL_CERT_FILE", "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem".into()));
        // The user's own choice stays.
        let set = variables(Program::Session, share, &|n| (n == "SSL_CERT_DIR").then(|| "/mine".into()), &fedora);
        assert_eq!(names(&set), ["OPENSSL_MODULES"]);
        // No list anywhere: OpenSSL is left to say so.
        assert_eq!(names(&variables(Program::Session, share, &|_| None, &|_| false)), ["OPENSSL_MODULES"]);
    }
}
