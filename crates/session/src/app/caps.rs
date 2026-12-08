//! `--capabilities`: what this machine and compositor offer, for the live test runner
//! (`tests/live/run.sh`), which skips cases whose needs aren't met and records why. One
//! `capability <name>: yes|no (<reason>)` line each; nothing connects.

use super::App;

/// Whether we run under WSL (WSLg's compositor).
pub(super) fn is_wsl() -> bool {
    std::path::Path::new("/dev/dxg").exists()
}

/// The app_id our windows carry, which desktops match to a desktop entry for the icon:
/// the entry's name (`data/io.github.hlalumiere.rustytsc.desktop`, installed by
/// `scripts/install-desktop.sh`). WSLg keys each entry by the last dot-separated part of
/// its file name only, and compares the app_id to that as it is, so there the app_id is
/// that part.
pub(super) fn app_id() -> &'static str {
    if is_wsl() {
        "rustytsc"
    } else {
        "io.github.hlalumiere.rustytsc"
    }
}

impl App {
    /// Every capability with its answer and the reason.
    pub fn capabilities(&self) -> Vec<(&'static str, bool, String)> {
        let wsl = is_wsl();
        let mut out = Vec::new();
        out.push(match &self.gpu {
            Some(g) => ("gpu", true, format!("EGL/GLES on {}", crate::prompt::clean(&g.renderer_name(), false))),
            None => ("gpu", false, "no EGL/GLES (or --renderer=shm)".into()),
        });
        for (name, b) in [("decode-cuda", media::Backend::Cuda), ("decode-vaapi", media::Backend::Vaapi)] {
            out.push(match media::H264Decoder::open(b) {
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
        let lock = self.rel.available() && !wsl;
        out.push((
            "pointer-lock",
            lock,
            if wsl {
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
        let entry = desktop_entry();
        out.push((
            "desktop-entry",
            entry.is_some(),
            entry.unwrap_or_else(|| "rustytsc's desktop entry isn't installed (sudo bash scripts/install-desktop.sh)".into()),
        ));
        out
    }
}

/// Where rustytsc's desktop entry is installed, among the folders the compositor reads
/// (WSLg: only the system ones).
fn desktop_entry() -> Option<String> {
    let file = "applications/io.github.hlalumiere.rustytsc.desktop";
    // Where to look, and how to name it (the home folder as ~, kept out of results).
    let mut dirs = vec![("/usr/local/share".to_string(), "/usr/local/share"), ("/usr/share".to_string(), "/usr/share")];
    if !is_wsl() {
        if let Some(home) = std::env::var_os("HOME") {
            dirs.insert(0, (format!("{}/.local/share", home.to_string_lossy()), "~/.local/share"));
        }
    }
    dirs.into_iter().find(|(d, _)| std::path::Path::new(&format!("{d}/{file}")).exists()).map(|(_, shown)| format!("{shown}/{file}"))
}
