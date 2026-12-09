//! The launcher's command line, as mstsc's: `rustytsc` opens the dialog,
//! `rustytsc file.rdp` and `rustytsc /v:host` connect at once, `rustytsc /edit file.rdp`
//! opens the file in the dialog. Every other switch (mstsc's `/f`, `/w:1600`, ...; ours
//! `--allow=clipboard`, ...) goes to the session as given; ours need the `--name=value`
//! form here, so a bare word is always the file.

use std::path::PathBuf;

/// What to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Show the dialog, with this file (else Default.rdp).
    Dialog(Option<PathBuf>),
    /// Connect now: this file (else Default.rdp, with `/v:` on top).
    Connect(Option<PathBuf>),
    Help,
    Version,
}

/// The parsed command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub action: Action,
    /// Switches for the session, in order.
    pub pass: Vec<String>,
    /// `--session-binary=PATH`: the session program (else next to this one, else PATH).
    pub session_binary: Option<PathBuf>,
    /// `--session-output=inherit`: sessions write to this program's stdout and stderr
    /// (the live test runner reads them there) instead of a log file each.
    pub inherit_output: bool,
}

/// Usage text for `/?` and `--help`.
pub const USAGE: &str = "\
usage: rustytsc [file.rdp] [/v:host[:port]] [switches]
       rustytsc /edit file.rdp

  (nothing)        open the connection dialog
  file.rdp         connect with this file (asks first if it is not one rustytsc saved)
  /v:host[:port]   connect to this computer, with the dialog's last settings
  /edit file.rdp   open this file in the connection dialog
  /?, --help       this help
  --version        print the version

Every other switch goes to rustytsc-session (see rustytsc-session --help), for example
/f, /w:1600 /h:900, /admin, /public, --allow=clipboard. Give its options as --name=value.

For testing: --session-binary=PATH runs that session program; --session-output=inherit
sends the sessions' output here instead of a log each (~/.local/state/rustytsc/logs).";

/// mstsc's rule for telling a switch from a file: a `/` argument whose name part has a
/// `/` or `.` is a path (`/home/me/pc.rdp`), as the session decides it.
fn is_switch(a: &str) -> bool {
    if a.starts_with("--") || (a.starts_with('-') && a.len() > 1) {
        return true;
    }
    match a.strip_prefix('/') {
        Some(rest) => {
            let name = rest.split(':').next().unwrap_or("");
            !name.is_empty() && !name.contains(['/', '.'])
        }
        None => false,
    }
}

/// Parse arguments (without the program name).
pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Args, String> {
    let mut file = None;
    let mut edit = false;
    let mut server = false;
    let mut pass = Vec::new();
    let mut session_binary = None;
    let mut inherit_output = false;
    let mut help = false;
    let mut version = false;
    let mut files_only = false;
    for a in args {
        if files_only || !is_switch(&a) {
            if file.replace(PathBuf::from(&a)).is_some() {
                return Err(format!("more than one file ({a})"));
            }
            continue;
        }
        let lower = a.to_ascii_lowercase();
        let name = lower.trim_start_matches(['/', '-']).split([':', '=']).next().unwrap_or("").to_string();
        match (a.starts_with("--"), name.as_str()) {
            (true, "") => files_only = true,
            (true, "help") | (false, "?") => help = true,
            (true, "version") => version = true,
            (true, "session-binary") => {
                let v = a.split_once('=').map(|(_, v)| v).filter(|v| !v.is_empty()).ok_or("--session-binary=PATH")?;
                session_binary = Some(PathBuf::from(v));
            }
            (true, "session-output") => match a.split_once('=').map(|(_, v)| v) {
                Some("inherit") => inherit_output = true,
                Some("log") => inherit_output = false,
                _ => return Err("--session-output=inherit or --session-output=log".into()),
            },
            (false, "edit") => {
                edit = true;
                // `/edit:file` or `/edit file`.
                if let Some((_, v)) = a.split_once(':').filter(|(_, v)| !v.is_empty()) {
                    file = Some(PathBuf::from(v));
                }
            }
            (false, "v") => {
                server = true;
                pass.push(a);
            }
            _ => pass.push(a),
        }
    }
    let action = if help {
        Action::Help
    } else if version {
        Action::Version
    } else if edit {
        Action::Dialog(Some(file.ok_or("/edit needs a file")?))
    } else if file.is_some() || server {
        Action::Connect(file)
    } else {
        Action::Dialog(None)
    };
    Ok(Args { action, pass, session_binary, inherit_output })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Result<Args, String> {
        parse(s.split_whitespace().map(str::to_string))
    }

    #[test]
    fn mstsc_s_forms() {
        assert_eq!(p("").unwrap().action, Action::Dialog(None));
        assert_eq!(p("pc.rdp").unwrap().action, Action::Connect(Some("pc.rdp".into())));
        assert_eq!(p("/home/me/pc.rdp").unwrap().action, Action::Connect(Some("/home/me/pc.rdp".into())));
        assert_eq!(p("/edit pc.rdp").unwrap().action, Action::Dialog(Some("pc.rdp".into())));
        assert_eq!(p("/EDIT:pc.rdp").unwrap().action, Action::Dialog(Some("pc.rdp".into())));
        assert!(p("/edit").is_err());
        assert_eq!(p("/?").unwrap().action, Action::Help);
        assert_eq!(p("--version").unwrap().action, Action::Version);
    }

    #[test]
    fn v_connects_with_the_last_settings() {
        let a = p("/v:pc:3390 /f").unwrap();
        assert_eq!(a.action, Action::Connect(None));
        assert_eq!(a.pass, vec!["/v:pc:3390", "/f"]);
    }

    #[test]
    fn other_switches_pass_through_in_order() {
        let a = p("pc.rdp /w:1600 /h:900 --allow=clipboard,drives -- /odd.rdp").unwrap_err();
        assert!(a.contains("more than one file"));
        let a = p("/w:1600 pc.rdp /h:900 --allow=clipboard --session-binary=/opt/s").unwrap();
        assert_eq!(a.action, Action::Connect(Some("pc.rdp".into())));
        assert_eq!(a.pass, vec!["/w:1600", "/h:900", "--allow=clipboard"]);
        assert_eq!(a.session_binary, Some("/opt/s".into()));
        assert!(!a.inherit_output);
        assert!(p("--session-output=inherit").unwrap().inherit_output);
        assert!(p("--session-output=file").is_err());
        assert_eq!(p("-- /f").unwrap().action, Action::Connect(Some("/f".into())));
    }
}
