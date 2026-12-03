//! mstsc-style command line.
//!
//! `rustytsc-session [file.rdp] [/v:host[:port]] [/g:gateway] [/admin] [/f] [/w:N /h:N]
//! [/public] [/span] [/multimon] [/prompt] [/restrictedAdmin] [/remoteGuard]
//! [/allow:clipboard,...] [/audio-latency:ms] [--tcp-only] [--trust-file] [--connect-untrusted] [/l]`
//!
//! Switches are case-insensitive and may start with `/` or `-`, as mstsc accepts. Values
//! follow a colon (`/v:host`). `--trust-file` is ours: it applies the file's
//! redirections as written (only for files you made yourself); `/allow:` keeps only the
//! listed ones from an untrusted file. `--connect-untrusted` connects such a file without
//! asking first (scripts and the live test runner; its redirections still stay off unless
//! `/allow:`ed). `--tcp-only` is ours too: it declines the server's
//! offer of a reliable UDP tunnel, which mstsc only lets a policy turn off.

use std::path::PathBuf;

use rdpfile::trust::Redirection;

/// `/allow:` names, as mstsc's Local Resources tab lists them.
const ALLOW_NAMES: [(&str, Redirection); 12] = [
    ("clipboard", Redirection::Clipboard),
    ("printers", Redirection::Printers),
    ("drives", Redirection::Drives),
    ("smartcards", Redirection::SmartCards),
    ("webauthn", Redirection::WebAuthn),
    ("ports", Redirection::SerialPorts),
    ("pos", Redirection::PointOfService),
    ("pnp", Redirection::PlugAndPlay),
    ("usb", Redirection::Usb),
    ("cameras", Redirection::Cameras),
    ("microphone", Redirection::Microphone),
    ("location", Redirection::Location),
];

/// What the command line asked for. Every field is "not given" by default, so the
/// `.rdp` file (or mstsc's defaults) decide.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    pub file: Option<PathBuf>,
    /// `/v:` target, overrides the file's `full address`.
    pub server: Option<String>,
    pub gateway: Option<String>,
    pub admin: bool,
    pub fullscreen: bool,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Don't store credentials or certificate decisions on this machine.
    pub public: bool,
    pub span: bool,
    pub multimon: bool,
    /// Always ask for credentials, even if some are saved.
    pub prompt: bool,
    pub restricted_admin: bool,
    pub remote_guard: bool,
    pub trust_file: bool,
    /// Don't ask before connecting an untrusted file (it stays restricted).
    pub connect_untrusted: bool,
    /// Redirections to keep from an untrusted file (`/allow:clipboard,drives`).
    pub allow: Vec<Redirection>,
    pub help: bool,
    /// `/l`: list the local monitors and their IDs, then exit.
    pub list: bool,
    /// `--capabilities`: print what this machine offers (for the live test runner) and exit.
    pub capabilities: bool,
    /// `/audio-latency:<ms>`: the remote audio jitter buffer target (20..=1000).
    pub audio_latency: Option<u32>,
    /// `--tcp-only`: decline the server's reliable UDP tunnel.
    pub tcp_only: bool,
}

/// Usage text printed for `/?` or a bad command line.
pub const USAGE: &str = "usage: rustytsc-session [file.rdp] [/v:host[:port]] [/g:gateway] [/admin] [/f] \
[/w:width /h:height] [/public] [/span] [/multimon] [/prompt] [/restrictedAdmin] [/remoteGuard] [/allow:clipboard,drives,...] [/audio-latency:ms] [--tcp-only] [--trust-file] [--connect-untrusted] [/l]";

/// Parse arguments (without the program name). Errors name the bad argument. Needs a
/// file or `/v:` unless help was asked for; `/w` and `/h` must come together and be in
/// 200..=8192 like mstsc's limits.
pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Options, String> {
    let mut o = Options::default();
    for arg in args {
        let Some(switch) = arg.strip_prefix('/').or_else(|| arg.strip_prefix('-')) else {
            if o.file.is_some() {
                return Err(format!("more than one connection file: {arg}"));
            }
            o.file = Some(PathBuf::from(arg));
            continue;
        };
        let switch = switch.strip_prefix('-').unwrap_or(switch); // --long
        let (name, value) = match switch.split_once(':') {
            Some((n, v)) => (n.to_ascii_lowercase(), Some(v)),
            None => (switch.to_ascii_lowercase(), None),
        };
        let need = |v: Option<&str>| -> Result<String, String> {
            match v {
                Some(v) if !v.is_empty() => Ok(v.to_string()),
                _ => Err(format!("{arg} needs a value")),
            }
        };
        let size = |v: Option<&str>| -> Result<u32, String> {
            let n: u32 = need(v)?.parse().map_err(|_| format!("{arg}: not a number"))?;
            if (200..=8192).contains(&n) {
                Ok(n)
            } else {
                Err(format!("{arg}: must be between 200 and 8192"))
            }
        };
        match (name.as_str(), value) {
            ("v", v) => o.server = Some(need(v)?),
            ("g", v) => o.gateway = Some(need(v)?),
            ("w", v) => o.width = Some(size(v)?),
            ("h", v) => o.height = Some(size(v)?),
            ("allow", v) => {
                for name in need(v)?.split(',') {
                    let name = name.trim().to_ascii_lowercase();
                    let r = ALLOW_NAMES.iter().find(|(n, _)| *n == name).map(|(_, r)| *r);
                    o.allow.push(r.ok_or_else(|| format!("/allow: unknown redirection {name}"))?);
                }
            }
            ("audio-latency", v) => {
                let ms: u32 = need(v)?.parse().map_err(|_| format!("{arg}: not a number"))?;
                if !(20..=1000).contains(&ms) {
                    return Err(format!("{arg}: must be between 20 and 1000"));
                }
                o.audio_latency = Some(ms);
            }
            ("admin", None) => o.admin = true,
            ("f" | "fullscreen", None) => o.fullscreen = true,
            ("public", None) => o.public = true,
            ("span", None) => o.span = true,
            ("multimon", None) => o.multimon = true,
            ("prompt", None) => o.prompt = true,
            ("restrictedadmin", None) => o.restricted_admin = true,
            ("remoteguard", None) => o.remote_guard = true,
            ("trust-file", None) => o.trust_file = true,
            ("connect-untrusted", None) => o.connect_untrusted = true,
            ("tcp-only", None) => o.tcp_only = true,
            ("?" | "help", None) => o.help = true,
            ("l", None) => o.list = true,
            ("capabilities", None) => o.capabilities = true,
            _ => return Err(format!("unknown option: {arg}")),
        }
    }
    if o.help || o.list || o.capabilities {
        return Ok(o);
    }
    if o.width.is_some() != o.height.is_some() {
        return Err("/w and /h must be given together".into());
    }
    if o.file.is_none() && o.server.is_none() {
        return Err("give a .rdp file or /v:host".into());
    }
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parse a space-separated command line.
    fn p(s: &str) -> Result<Options, String> {
        parse(s.split_whitespace().map(String::from))
    }

    #[test]
    fn mstsc_switches() {
        let o = p("work.rdp /V:host.example:3390 /f /Admin /prompt -public").unwrap();
        assert_eq!(o.file, Some(PathBuf::from("work.rdp")));
        assert_eq!(o.server.as_deref(), Some("host.example:3390"));
        assert!(o.fullscreen && o.admin && o.prompt && o.public);
        assert!(!o.multimon && !o.span && !o.trust_file);
    }

    #[test]
    fn size_needs_both_and_a_sane_range() {
        let o = p("/v:h /w:1920 /h:1080").unwrap();
        assert_eq!((o.width, o.height), (Some(1920), Some(1080)));
        assert!(p("/v:h /w:1920").is_err());
        assert!(p("/v:h /w:100 /h:100").is_err());
        assert!(p("/v:h /w:abc /h:1080").is_err());
    }

    #[test]
    fn rejects_bad_input() {
        assert!(p("").is_err(), "no target");
        assert!(p("/v:").is_err(), "empty value");
        assert!(p("/v:h /bogus").is_err());
        assert!(p("/v:h /admin:yes").is_err(), "flag with a value");
        assert!(p("a.rdp b.rdp").is_err());
        assert!(p("/?").unwrap().help);
    }

    #[test]
    fn audio_latency_is_bounded() {
        assert_eq!(p("/v:h /audio-latency:250").unwrap().audio_latency, Some(250));
        assert!(p("/v:h /audio-latency:5").is_err());
        assert!(p("/v:h /audio-latency:5000").is_err());
        assert!(p("/v:h /audio-latency").is_err());
    }

    #[test]
    fn long_options() {
        let o = p("a.rdp --trust-file --multimon /SPAN /remoteGuard /restrictedAdmin").unwrap();
        assert!(p("a.rdp --connect-untrusted").unwrap().connect_untrusted);
        assert!(o.trust_file && o.multimon && o.span && o.remote_guard && o.restricted_admin);
        assert!(!o.tcp_only);
        assert!(p("/v:h --tcp-only").unwrap().tcp_only);
    }

    #[test]
    fn allow_list() {
        let o = p("a.rdp /allow:Clipboard,drives").unwrap();
        assert_eq!(o.allow, vec![Redirection::Clipboard, Redirection::Drives]);
        assert!(p("a.rdp /allow:clipboard,teleport").is_err());
        assert!(p("a.rdp /allow:").is_err());
    }
}
