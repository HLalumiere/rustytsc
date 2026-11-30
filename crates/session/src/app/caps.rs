//! `--capabilities`: what this machine and compositor offer, for the live test runner
//! (`tests/live/run.sh`), which skips cases whose needs aren't met and records why. One
//! `capability <name>: yes|no (<reason>)` line each; nothing connects.

use super::App;

/// Whether we run under WSL (WSLg's compositor).
pub(super) fn is_wsl() -> bool {
    std::path::Path::new("/dev/dxg").exists()
}

impl App {
    /// Every capability with its answer and the reason.
    pub fn capabilities(&self) -> Vec<(&'static str, bool, String)> {
        let wsl = is_wsl();
        let mut out = Vec::new();
        out.push(match &self.gpu {
            Some(g) => ("gpu", true, format!("EGL/GLES on {}", crate::prompt::clean(&g.renderer_name(), false))),
            None => ("gpu", false, "no EGL/GLES (or RUSTYTSC_RENDERER=shm)".into()),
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
        out
    }
}
