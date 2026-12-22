//! The launcher's command line, as mstsc's: `rustytsc` opens the dialog,
//! `rustytsc file.rdp` and `rustytsc /v:host` connect at once, `rustytsc /edit file.rdp`
//! opens the file in the dialog. Every other switch (mstsc's `/f`, `/w:1600`, ...; ours
//! `--allow=clipboard`, ...) goes to the session as given; ours need the `--name=value`
//! form here, so a bare word is always the file.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

/// What to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Show the dialog, with this file (else Default.rdp).
    Dialog(Option<PathBuf>),
    /// Connect now: this file (else Default.rdp, with `/v:` on top).
    Connect(Option<PathBuf>),
    /// `--connect=Group/Name`: connect a directory entry.
    Entry(String),
    /// `--list`: print the directory's tree (no secrets).
    List,
    /// `--import=PATH` (repeatable; `.rdp` files, folders, `.rtd` directories), into the
    /// group `--into=Group/Sub` (else the top).
    Import { paths: Vec<PathBuf>, into: Option<String> },
    /// `--directory-password`: set, change or remove the directory's password.
    DirectoryPassword,
    /// `--manager`: the connection manager window.
    Manager,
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
    /// `--new-instance`: run apart from an already running rustytsc instead of handing
    /// it the command line (the live test runner uses it).
    pub new_instance: bool,
}

impl Args {
    /// The file made absolute against `cwd`, the folder the command was given in (a
    /// running instance gets the command line of another start, from its folder).
    pub fn resolve(mut self, cwd: Option<&std::path::Path>) -> Self {
        if let (Some(cwd), Action::Dialog(Some(f)) | Action::Connect(Some(f))) = (cwd, &mut self.action) {
            if f.is_relative() {
                *f = cwd.join(&*f);
            }
        }
        if let (Some(cwd), Action::Import { paths, .. }) = (cwd, &mut self.action) {
            for f in paths.iter_mut().filter(|f| f.is_relative()) {
                *f = cwd.join(&*f);
            }
        }
        self
    }
}

/// Usage text for `/?` and `--help`.
pub const USAGE: &str = "\
usage: rustytsc [file.rdp] [/v:host[:port]] [switches]
       rustytsc /edit file.rdp

  (nothing)        open the connection dialog
  file.rdp         connect with this file (asks first if it is not one rustytsc saved)
  /v:host[:port]   connect to this computer, with the dialog's last settings
  /edit file.rdp   open this file in the connection dialog

The connections directory (encrypted, ~/.local/share/rustytsc/connections.rtd; opened by
the desktop keyring, else its password):
  --connect=Group/Name     connect this entry of the directory
  --list                   print the directory's groups and connections (no passwords)
  --import=PATH            add connection files (.rdp, .rustytsc; a VNC viewer's .vnc
                           and Remmina's .remmina, without their passwords), folders
                           of them, or another .rtd directory
                           (repeatable; creates the directory if there is none yet)
  --into=Group/Sub         the group --import adds to (else the top)
  --allow=clipboard,...    with --import: allow these redirections the files ask for
                           (the others are asked on the terminal, else refused)
  --directory-password     set, change or remove the directory's password
  --manager                open the connection manager (the directory as a tree)

  /?, --help       this help
  --version        print the version

A rustytsc already running takes the command line over (its dialogs and sessions are one
app); --new-instance runs apart from it.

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
/// An argument that must be text (a switch, a directory name).
fn text(a: OsString) -> Result<String, String> {
    a.into_string().map_err(|a| format!("{} isn't valid text (UTF-8)", a.to_string_lossy()))
}

/// File names are bytes, not always UTF-8 (a Latin-1 name from an old share): files and
/// import paths are kept as given; switches and directory names must be text.
pub fn parse<S: Into<OsString>, I: IntoIterator<Item = S>>(args: I) -> Result<Args, String> {
    let mut file = None;
    let mut edit = false;
    let mut server = false;
    let mut pass = Vec::new();
    let mut session_binary = None;
    let mut inherit_output = false;
    let mut new_instance = false;
    let mut help = false;
    let mut version = false;
    let mut files_only = false;
    let mut entry: Option<String> = None;
    let mut list = false;
    let mut imports: Vec<PathBuf> = Vec::new();
    let mut into: Option<String> = None;
    let mut directory_password = false;
    let mut manager = false;
    // `--connect NAME` and `--import PATH`: the next argument is the value.
    let mut wants: Option<&str> = None;
    for a in args {
        let a: OsString = a.into();
        match wants.take() {
            Some("connect") => {
                entry = Some(text(a)?);
                continue;
            }
            Some("import") => {
                imports.push(PathBuf::from(a));
                continue;
            }
            _ => {}
        }
        if files_only || !is_switch(&a.to_string_lossy()) {
            if file.replace(PathBuf::from(&a)).is_some() {
                return Err(format!("more than one file ({})", a.to_string_lossy()));
            }
            continue;
        }
        // A path after `--import=` or `/edit:`, as given.
        let after = |sep: u8| a.as_bytes().iter().position(|&b| b == sep).map(|at| PathBuf::from(OsStr::from_bytes(&a.as_bytes()[at + 1..])));
        let lossy = a.to_string_lossy().to_ascii_lowercase();
        if lossy.starts_with("--import=") {
            match after(b'=') {
                Some(p) if !p.as_os_str().is_empty() => imports.push(p),
                _ => return Err("--import=PATH".into()),
            }
            continue;
        }
        if lossy.starts_with("/edit:") || lossy.starts_with("-edit:") {
            edit = true;
            file = after(b':').filter(|p| !p.as_os_str().is_empty()).or(file);
            continue;
        }
        let a = text(a)?;
        let lower = a.to_ascii_lowercase();
        let name = lower.trim_start_matches(['/', '-']).split([':', '=']).next().unwrap_or("").to_string();
        match (a.starts_with("--"), name.as_str()) {
            (true, "") => files_only = true,
            (true, "help") | (false, "?") => help = true,
            (true, "version") => version = true,
            (true, "new-instance") => new_instance = true,
            (true, "connect") => match a.split_once('=') {
                Some((_, v)) if !v.trim().is_empty() => entry = Some(v.to_string()),
                Some(_) => return Err("--connect=Group/Name".into()),
                None => wants = Some("connect"),
            },
            (true, "list") => list = true,
            (true, "import") => wants = Some("import"),
            (true, "into") => into = Some(a.split_once('=').map(|(_, v)| v.to_string()).ok_or("--into=Group/Sub")?),
            (true, "directory-password") => directory_password = true,
            (true, "manager") => manager = true,
            (true, "session-binary") => {
                let v = a.split_once('=').map(|(_, v)| v).filter(|v| !v.is_empty()).ok_or("--session-binary=PATH")?;
                session_binary = Some(PathBuf::from(v));
            }
            (true, "session-output") => match a.split_once('=').map(|(_, v)| v) {
                Some("inherit") => inherit_output = true,
                Some("log") => inherit_output = false,
                _ => return Err("--session-output=inherit or --session-output=log".into()),
            },
            // `/edit file` (`/edit:file` is taken above).
            (false, "edit") => edit = true,
            (false, "v") => {
                server = true;
                pass.push(a);
            }
            _ => pass.push(a),
        }
    }
    if let Some(w) = wants {
        return Err(format!("--{w} needs a value"));
    }
    let directory_actions = [entry.is_some(), list, !imports.is_empty(), directory_password, manager].iter().filter(|b| **b).count();
    if directory_actions > 1 {
        return Err("give only one of --connect, --list, --import and --directory-password".into());
    }
    if into.is_some() && imports.is_empty() {
        return Err("--into goes with --import".into());
    }
    if directory_actions == 1 && (file.is_some() || edit || server) {
        return Err("a directory option goes without a file, /edit or /v:".into());
    }
    let action = if help {
        Action::Help
    } else if version {
        Action::Version
    } else if let Some(e) = entry {
        Action::Entry(e)
    } else if list {
        Action::List
    } else if !imports.is_empty() {
        Action::Import { paths: imports, into }
    } else if directory_password {
        Action::DirectoryPassword
    } else if manager {
        Action::Manager
    } else if edit {
        Action::Dialog(Some(file.ok_or("/edit needs a file")?))
    } else if file.is_some() || server {
        Action::Connect(file)
    } else {
        Action::Dialog(None)
    };
    Ok(Args { action, pass, session_binary, inherit_output, new_instance })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pv(v: &[&str]) -> Result<Args, String> {
        parse(v.iter().map(|s| s.to_string()))
    }

    #[test]
    fn directory_options() {
        assert_eq!(pv(&["--connect=Production/EU/web01"]).unwrap().action, Action::Entry("Production/EU/web01".into()));
        assert_eq!(pv(&["--connect", "Lab/pc 1", "/f"]).unwrap().action, Action::Entry("Lab/pc 1".into()));
        assert_eq!(pv(&["--connect", "Lab/pc", "/f"]).unwrap().pass, ["/f"]);
        assert_eq!(pv(&["--list"]).unwrap().action, Action::List);
        assert_eq!(
            pv(&["--import=a.rdp", "--import", "Servers", "--into=Lab"]).unwrap().action,
            Action::Import { paths: vec!["a.rdp".into(), "Servers".into()], into: Some("Lab".into()) }
        );
        assert_eq!(pv(&["--directory-password"]).unwrap().action, Action::DirectoryPassword);
        assert_eq!(pv(&["--manager"]).unwrap().action, Action::Manager);
        assert!(pv(&["--manager", "--list"]).is_err());
        assert!(pv(&["--connect"]).is_err());
        assert!(pv(&["--connect="]).is_err());
        assert!(pv(&["--list", "--import=a.rdp"]).is_err());
        assert!(pv(&["--into=Lab"]).is_err());
        assert!(pv(&["--connect=x", "pc.rdp"]).is_err());
    }

    #[test]
    fn imports_are_taken_from_the_callers_folder() {
        let a = pv(&["--import=a.rdp", "--import=/abs/b"]).unwrap().resolve(Some(std::path::Path::new("/home/me")));
        assert_eq!(a.action, Action::Import { paths: vec!["/home/me/a.rdp".into(), "/abs/b".into()], into: None });
    }
    use std::path::Path;

    fn p(s: &str) -> Result<Args, String> {
        parse(s.split_whitespace().map(str::to_string))
    }

    #[test]
    fn a_file_name_that_isnt_utf8_is_kept_as_given() {
        use std::os::unix::ffi::OsStringExt;
        let latin1 = || OsString::from_vec(b"B\xfcro.rdp".to_vec());
        let want = PathBuf::from(latin1());
        assert_eq!(parse([latin1()]).unwrap().action, Action::Connect(Some(want.clone())));
        assert_eq!(parse([OsString::from("/edit"), latin1()]).unwrap().action, Action::Dialog(Some(want.clone())));
        let mut edit = b"/edit:".to_vec();
        edit.extend_from_slice(b"B\xfcro.rdp");
        assert_eq!(parse([OsString::from_vec(edit)]).unwrap().action, Action::Dialog(Some(want.clone())));
        let mut import = b"--import=".to_vec();
        import.extend_from_slice(b"B\xfcro.rdp");
        assert_eq!(parse([OsString::from_vec(import)]).unwrap().action, Action::Import { paths: vec![want.clone()], into: None });
        assert_eq!(parse([OsString::from("--import"), latin1()]).unwrap().action, Action::Import { paths: vec![want], into: None });
        // A switch or a directory name must be text: an error, not a panic.
        assert!(parse([OsString::from_vec(b"/v:h\xfcst".to_vec())]).is_err());
        assert!(parse([OsString::from("--connect"), latin1()]).is_err());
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

    #[test]
    fn new_instance_is_ours_not_the_sessions() {
        let a = p("--new-instance /edit pc.rdp").unwrap();
        assert!(a.new_instance);
        assert!(a.pass.is_empty());
        assert!(!p("/edit pc.rdp").unwrap().new_instance);
    }

    #[test]
    fn a_handed_over_file_is_taken_from_the_callers_folder() {
        let cwd = Path::new("/home/me/work");
        let a = p("/edit pc.rdp").unwrap().resolve(Some(cwd));
        assert_eq!(a.action, Action::Dialog(Some(PathBuf::from("/home/me/work/pc.rdp"))));
        let a = p("sub/pc.rdp /f").unwrap().resolve(Some(cwd));
        assert_eq!(a.action, Action::Connect(Some(PathBuf::from("/home/me/work/sub/pc.rdp"))));
        assert_eq!(a.pass, ["/f"]);
        // Absolute paths, no file and no folder stay as they are.
        let a = p("/edit /srv/pc.rdp").unwrap().resolve(Some(cwd));
        assert_eq!(a.action, Action::Dialog(Some(PathBuf::from("/srv/pc.rdp"))));
        assert_eq!(p("/v:host").unwrap().resolve(Some(cwd)).action, Action::Connect(None));
        assert_eq!(p("pc.rdp").unwrap().resolve(None).action, Action::Connect(Some(PathBuf::from("pc.rdp"))));
    }
}
