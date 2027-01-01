//! `--capabilities`: what this machine and compositor offer, for the live test runner
//! (`tests/live/run.sh`), which skips cases whose needs aren't met and records why. One
//! `capability <name>: yes|no (<reason>)` line each; nothing connects.

use super::App;

/// Whether we run under WSL (Windows underneath).
pub(super) fn is_wsl() -> bool {
    promptproto::is_wsl()
}

/// Whether the compositor is WSLg's.
pub(super) fn is_wslg() -> bool {
    promptproto::is_wslg()
}

/// The desktop is GNOME, or one built on its shell. It asks before shortcuts go to the
/// remote computer, and sizes RemoteApp windows (maximizes and tiles them).
pub(super) fn is_gnome() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| names_gnome(&d))
}

/// Whether `desktop` (`XDG_CURRENT_DESKTOP`) names GNOME, alone or as in `ubuntu:GNOME`.
fn names_gnome(desktop: &str) -> bool {
    desktop.split(':').any(|d| d.eq_ignore_ascii_case("GNOME"))
}

/// The app_id our windows carry, which desktops match to a desktop entry for the icon
/// (the launcher's windows use the same rule; see `promptproto::app_id`).
pub(super) fn app_id() -> &'static str {
    promptproto::app_id()
}

impl App {
    /// Every capability with its answer and the reason.
    pub fn capabilities(&self) -> Vec<(&'static str, bool, String)> {
        let (wsl, wslg) = (is_wsl(), is_wslg());
        let mut out = Vec::new();
        out.push(match &self.gpu {
            Some(g) => ("gpu", true, format!("EGL/GLES on {}", crate::prompt::clean(&g.renderer_name(), false))),
            None => ("gpu", false, "no EGL/GLES (or --renderer=shm)".into()),
        });
        out.push(match media::available() {
            Ok(()) => ("h264", true, "FFmpeg has a decoder".into()),
            Err(e) => ("h264", false, crate::prompt::clean(&e, false)),
        });
        for (name, b) in [("decode-cuda", media::Backend::Cuda), ("decode-vaapi", media::Backend::Vaapi)] {
            out.push(match media::VideoDecoder::open(b) {
                Ok(_) => (name, true, b.name().into()),
                Err(e) => (name, false, crate::prompt::clean(&e, false)),
            });
        }
        let inhibit = self.shortcuts.available();
        out.push((
            "shortcut-inhibit",
            inhibit,
            if inhibit { "zwp_keyboard_shortcuts_inhibit_manager_v1".into() } else { "the compositor lacks zwp_keyboard_shortcuts_inhibit_manager_v1".into() },
        ));
        let lock = self.rel.available() && !wslg;
        out.push((
            "pointer-lock",
            lock,
            if wslg {
                "WSLg accepts pointer locks but never applies them".into()
            } else if lock {
                "pointer constraints and relative pointer".into()
            } else {
                "the compositor lacks zwp_pointer_constraints_v1 or zwp_relative_pointer_manager_v1".into()
            },
        ));
        let outs = self.outputs();
        let fractional = outs.iter().any(|o| (o.info.scale - o.info.scale.round()).abs() > 0.01);
        let frac_ok = self.fractional.is_some() && fractional;
        out.push((
            "fractional-scale",
            frac_ok,
            if frac_ok {
                "a monitor with a fractional scale".into()
            } else if self.fractional.is_none() {
                "the compositor lacks wp_fractional_scale_manager_v1".into()
            } else {
                "no monitor has a fractional scale".into()
            },
        ));
        out.push(("monitors", outs.len() > 1, format!("{} monitor(s)", outs.len())));
        out.push(("bare-metal", !wsl, if wsl { "running under WSL (WSLg)".into() } else { "not WSL".into() }));
        let icons = self.toplevel_icons.available();
        out.push((
            "toplevel-icon",
            icons,
            if icons { "xdg_toplevel_icon_manager_v1".into() } else { "the compositor lacks xdg_toplevel_icon_manager_v1".into() },
        ));
        let gnome = is_gnome();
        out.push(("gnome", gnome, if gnome { "GNOME's shell".into() } else { "the desktop isn't GNOME".into() }));
        let entry = desktop_entry();
        out.push(("desktop-entry", entry.is_ok(), entry.unwrap_or_else(|e| e)));
        out
    }
}

/// Where rustytsc's desktop entry is installed, among the folders the compositor reads
/// (WSLg's: only the system ones), or why the desktop has none it takes: GLib's desktops
/// (GNOME) pass over an entry whose program they don't find.
pub(super) fn desktop_entry() -> Result<String, String> {
    let file = "applications/io.github.hlalumiere.rustytsc.desktop";
    let how = match () {
        _ if bundle::appimage().is_some() => "rustytsc's menu, Add to the Applications Menu",
        _ if is_wslg() => "sudo bash scripts/install-desktop.sh",
        _ => "bash scripts/install-desktop.sh --user",
    };
    let var = |name| std::env::var(name).ok();
    let home = var("HOME");
    let found = entry_dirs(var("XDG_DATA_HOME").as_deref(), var("XDG_DATA_DIRS").as_deref(), var("HOME").as_deref(), is_wslg())
        .into_iter()
        .find_map(|d| std::fs::read_to_string(format!("{d}/{file}")).ok().map(|text| (format!("{}/{file}", shown(&d, home.as_deref())), text)));
    let Some((path, text)) = found else {
        return Err(format!("rustytsc's desktop entry isn't installed ({how})"));
    };
    // (WSLg's compositor only reads the icon.)
    match entry_program(&text) {
        Some(p) if !is_wslg() && !runnable(&p, var("PATH").as_deref()) => Err(format!("{path} names a program that isn't there, so the desktop passes over it ({how})")),
        _ => Ok(path),
    }
}

/// The program a desktop entry's `Exec` runs: its first word, which may be quoted.
fn entry_program(entry: &str) -> Option<String> {
    let exec = entry.lines().find_map(|l| l.strip_prefix("Exec="))?.trim();
    let word = match exec.strip_prefix('"') {
        Some(rest) => rest.split('"').next(),
        None => exec.split_whitespace().next(),
    };
    word.filter(|w| !w.is_empty()).map(str::to_string)
}

/// Whether `program` (a path, or a name looked up in `path`) is there to run.
fn runnable(program: &str, path: Option<&str>) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let there = |p: &std::path::Path| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    if program.contains('/') {
        there(std::path::Path::new(program))
    } else {
        path.unwrap_or("").split(':').filter(|d| !d.is_empty()).any(|d| there(&std::path::Path::new(d).join(program)))
    }
}

/// The XDG data folders, in the desktop's order: the user's, then `XDG_DATA_DIRS`,
/// which holds Flatpak's exports on the host and `/app/share` inside the sandbox.
/// WSLg reads only the system ones, whatever the environment says. The usual folder in
/// `home` counts even where `XDG_DATA_HOME` is another: that may be set for us alone (the
/// live tests do), and the desktop has its own environment.
fn entry_dirs(data_home: Option<&str>, data_dirs: Option<&str>, home: Option<&str>, wslg: bool) -> Vec<String> {
    let system = || vec!["/usr/local/share".to_string(), "/usr/share".to_string()];
    if wslg {
        return system();
    }
    let mut dirs = Vec::new();
    dirs.extend(data_home.filter(|d| d.starts_with('/')).map(|d| d.trim_end_matches('/').to_string()));
    dirs.extend(home.map(|h| format!("{}/.local/share", h.trim_end_matches('/'))));
    let listed: Vec<String> = data_dirs
        .unwrap_or("")
        .split(':')
        .filter(|d| d.starts_with('/'))
        .map(|d| d.trim_end_matches('/').to_string())
        .collect();
    dirs.extend(if listed.is_empty() { system() } else { listed });
    dirs.dedup();
    dirs
}

/// A folder as shown in results: the home folder as ~, kept out of them.
fn shown(dir: &str, home: Option<&str>) -> String {
    match home.and_then(|h| dir.strip_prefix(h)) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
        _ => dir.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gnome_is_known_by_its_name() {
        assert!(names_gnome("ubuntu:GNOME") && names_gnome("GNOME"));
        assert!(!names_gnome("KDE") && !names_gnome("sway") && !names_gnome(""));
    }

    /// The entry's program, as GLib reads it, and whether it is there to run.
    #[test]
    fn an_entry_needs_its_program() {
        let program = |exec: &str| entry_program(&format!("[Desktop Entry]\nName=x\n{exec}\nIcon=y\n"));
        assert_eq!(program("Exec=rustytsc %u").as_deref(), Some("rustytsc"));
        assert_eq!(program("Exec=\"/opt/my apps/rustytsc\" %u").as_deref(), Some("/opt/my apps/rustytsc"));
        assert_eq!(program("Exec="), None);
        assert_eq!(program("TryExec=a"), None);
        assert!(runnable("/bin/sh", None) && runnable("sh", Some("/nowhere:/bin")));
        assert!(!runnable("sh", Some("/nowhere")) && !runnable("/bin", None) && !runnable("/etc/passwd", None));
    }

    #[test]
    fn entry_dirs_follow_xdg_and_keep_wslg_to_the_system() {
        let dirs = entry_dirs(Some("/h/data/"), Some("/h/.local/share/flatpak/exports/share:/usr/share/:relative"), Some("/h"), false);
        assert_eq!(dirs, ["/h/data", "/h/.local/share", "/h/.local/share/flatpak/exports/share", "/usr/share"]);
        let empty = entry_dirs(Some("/h/data"), Some(""), None, false);
        assert_eq!(empty, ["/h/data", "/usr/local/share", "/usr/share"]);
        let usual = entry_dirs(Some("/h/.local/share"), Some(""), Some("/h"), false);
        assert_eq!(usual, ["/h/.local/share", "/usr/local/share", "/usr/share"]);
        let sandbox = entry_dirs(Some("/h/data"), Some("/app/share:/usr/share"), None, false);
        assert_eq!(sandbox[1], "/app/share");
        assert_eq!(entry_dirs(Some("/h/data"), Some("/app/share"), Some("/h"), true), ["/usr/local/share", "/usr/share"]);
    }

    #[test]
    fn home_is_shown_as_tilde() {
        assert_eq!(shown("/home/a/.local/share", Some("/home/a")), "~/.local/share");
        assert_eq!(shown("/home/ab/x", Some("/home/a")), "/home/ab/x");
        assert_eq!(shown("/usr/share", Some("/home/a")), "/usr/share");
    }
}
