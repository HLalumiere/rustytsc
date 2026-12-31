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
    /// Connect to the computer a link names with its protocol (`vnc://host:5901`), as a
    /// desktop hands one over. A link can come from a web page, so it is nobody's own
    /// settings: it asks first, as a file from elsewhere does.
    Link(String),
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
    /// `--add-to-menu` and `--remove-from-menu` (false): the AppImage's menu entry.
    Menu(bool),
    Help,
    Version,
    /// `--serve`: no window, only here for the command line that comes next (`--wait`
    /// starts the app so; not in the usage text).
    Serve,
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
    /// `--wait`: the command stays until what it connects is over.
    pub wait: bool,
}

impl Args {
    /// The files (and the session's `--log-file=`) made absolute against `cwd`, the folder the command was given in (a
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
        if let Some(cwd) = cwd {
            for a in &mut self.pass {
                let Some(path) = a.strip_prefix("--log-file=").filter(|p| !p.is_empty()) else { continue };
                // (A folder whose name isn't text can't be passed on in a switch.)
                if let Some(abs) = cwd.join(path).to_str() {
                    *a = format!("--log-file={abs}");
                }
            }
        }
        self
    }
}

/// Usage text for `/?` and `--help`.
pub const USAGE: &str = "\
usage: rustytsc [file] [/v:host[:port]] [switches]
       rustytsc vnc://host[:port]
       rustytsc /edit file

  (nothing)        open the connection dialog
  file             connect with this connection file: an .rdp file, or a .rustytsc file
                   (rustytsc's own, for what isn't RDP). It asks first if the file is
                   not one rustytsc saved. A VNC viewer's .vnc file, a Remmina
                   profile (.remmina) and a virt-viewer file (.vv, as Proxmox gives)
                   connect with what rustytsc reads of them; a .vv file that says it
                   is for one connection is deleted once it is used, as virt-viewer does
  /v:host[:port]   connect to this computer, with the dialog's last settings: over RDP,
                   or over what the port is usually for (5900 to 5999 VNC, 5930 SPICE);
                   rdp://, vnc:// or spice:// before the computer says it instead. With
                   a file, the file says the protocol
  vnc://host[:port]  connect to this computer over VNC, from a link (a desktop hands
                   one over); rdp:// and spice:// too, and Microsoft's links with settings
                   (rdp://full%20address=s:host&audiomode=i:2). A link may come from
                   anywhere, so it asks first, as a file from elsewhere does;
                   /v:vnc://host[:port] is your own command
  /edit file       open this file in the connection dialog
  --wait           with any of these but /edit: end only when the connection has, or a
                   RemoteApp program its last window (where the server tells whose they
                   are); with status 0, or 1 if it didn't connect or start

The connections directory (encrypted, ~/.local/share/rustytsc/connections.rtd; opened by
the desktop keyring, else its password):
  --connect=Group/Name     connect this entry of the directory
  --list                   print the directory's groups and connections (no passwords)
  --import=PATH            add connection files (.rdp, .rustytsc; a VNC viewer's .vnc,
                           Remmina's .remmina and virt-viewer's .vv, without their
                           passwords), folders
                           of them, or another .rtd directory
                           (repeatable; creates the directory if there is none yet)
  --into=Group/Sub         the group --import adds to (else the top)
  --allow=clipboard,...    with --import: allow these redirections the files ask for
                           (the others are asked on the terminal, else refused)
  --directory-password     set, change or remove the directory's password
  --manager                open the connection manager (the directory as a tree)

From rustytsc's AppImage (the other packages do it when they are installed):
  --add-to-menu            add it to the applications menu, with its icon and file types
  --remove-from-menu       take them out again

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

/// The path a `file://` link names (`file:///home/me/a%20b.rdp`, with no host or this
/// one's as `localhost`), its `%XX` taken back to bytes. `None` for anything else.
fn file_uri(a: &[u8]) -> Option<PathBuf> {
    let rest = a.strip_prefix(b"file://").or_else(|| a.strip_prefix(b"FILE://"))?;
    let rest = rest.strip_prefix(b"localhost").unwrap_or(rest);
    if !rest.starts_with(b"/") {
        return None;
    }
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(rest.len());
    let mut i = 0;
    while i < rest.len() {
        match (rest[i], rest.get(i + 1).copied().and_then(hex), rest.get(i + 2).copied().and_then(hex)) {
            (b'%', Some(h), Some(l)) => {
                out.push(h << 4 | l);
                i += 3;
            }
            (b, _, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    (!out.contains(&0)).then(|| PathBuf::from(OsStr::from_bytes(&out)))
}

/// An argument that must be text (a switch, a directory name).
fn text(a: OsString) -> Result<String, String> {
    a.into_string().map_err(|a| format!("{} isn't valid text (UTF-8)", a.to_string_lossy()))
}

/// File names are bytes, not always UTF-8 (a Latin-1 name from an old share): files and
/// import paths are kept as given; switches and directory names must be text.
pub fn parse<S: Into<OsString>, I: IntoIterator<Item = S>>(args: I) -> Result<Args, String> {
    let mut file = None;
    let mut link: Option<String> = None;
    let mut edit = false;
    let mut server = false;
    let mut pass = Vec::new();
    let mut session_binary = None;
    let mut inherit_output = false;
    let mut new_instance = false;
    let mut wait = false;
    let mut serve = false;
    let mut help = false;
    let mut version = false;
    let mut files_only = false;
    let mut entry: Option<String> = None;
    let mut list = false;
    let mut imports: Vec<PathBuf> = Vec::new();
    let mut into: Option<String> = None;
    let mut directory_password = false;
    let mut manager = false;
    let mut menu: Option<bool> = None;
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
                // (An unset variable in a script: the folder it runs in isn't meant.)
                if a.is_empty() {
                    return Err("--import=PATH".into());
                }
                imports.push(PathBuf::from(a));
                continue;
            }
            _ => {}
        }
        if files_only || !is_switch(&a.to_string_lossy()) {
            // A link that names its protocol (vnc://host:5901), as a desktop hands one over.
            if let Some(l) = a.to_str().filter(|t| !files_only && rdpfile::catalog::Protocol::of_address(t).0.is_some()) {
                // It is written into a connection file, where a line of its own would be a
                // setting of its own.
                if l.trim().chars().any(char::is_control) {
                    return Err("a link can't have line breaks or other control characters in it".into());
                }
                if link.replace(l.trim().to_string()).is_some() {
                    return Err(format!("more than one link ({l})"));
                }
                continue;
            }
            // A desktop may hand a file over as a file:// link too.
            let path = file_uri(a.as_bytes()).filter(|_| !files_only).unwrap_or_else(|| PathBuf::from(&a));
            if file.replace(path).is_some() {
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
            (true, "wait") => wait = true,
            (true, "serve") => serve = true,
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
            (true, "add-to-menu") => menu = Some(true),
            (true, "remove-from-menu") => menu = Some(false),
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
    if link.is_some() && (file.is_some() || edit || server || directory_actions == 1) {
        return Err("a link goes alone: without a file, /edit, /v: or a directory option".into());
    }
    if menu.is_some() && (file.is_some() || edit || server || link.is_some() || directory_actions == 1) {
        return Err("--add-to-menu and --remove-from-menu go alone".into());
    }
    let action = if serve {
        Action::Serve
    } else if help {
        Action::Help
    } else if version {
        Action::Version
    } else if let Some(adds) = menu {
        Action::Menu(adds)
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
    } else if let Some(l) = link {
        Action::Link(l)
    } else if edit {
        Action::Dialog(Some(file.ok_or("/edit needs a file")?))
    } else if file.is_some() || server {
        Action::Connect(file)
    } else {
        Action::Dialog(None)
    };
    if wait && !matches!(action, Action::Connect(_) | Action::Link(_) | Action::Entry(_) | Action::Help | Action::Version) {
        return Err("--wait goes with a connection: a file, /v:, a link or --connect".into());
    }
    Ok(Args { action, pass, session_binary, inherit_output, new_instance, wait })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pv(v: &[&str]) -> Result<Args, String> {
        parse(v.iter().map(|s| s.to_string()))
    }

    #[test]
    fn wait_goes_with_a_connection() {
        for ok in [&["--wait", "a.rdp"][..], &["a.rdp", "--app=||word", "--wait"], &["--wait", "/v:h"], &["--wait", "vnc://h"], &["--wait", "--connect=x"]] {
            let a = pv(ok).unwrap();
            assert!(a.wait && !a.pass.iter().any(|p| p == "--wait"), "{ok:?}");
        }
        assert!(!pv(&["a.rdp"]).unwrap().wait);
        for no in [&["--wait"][..], &["--wait", "--manager"], &["--wait", "/edit", "a.rdp"], &["--wait", "--serve"]] {
            assert!(pv(no).is_err(), "{no:?}");
        }
        assert_eq!(pv(&["--serve"]).unwrap().action, Action::Serve);
    }

    #[test]
    fn a_link_is_a_computer_or_a_file() {
        // vnc://host is a link: a connection of its own, the session's switches with it.
        let a = pv(&["vnc://wall.example:5901"]).unwrap();
        assert_eq!((a.action, a.pass), (Action::Link("vnc://wall.example:5901".into()), vec![]));
        let a = pv(&["VNC://other", "/f"]).unwrap();
        assert_eq!((a.action, a.pass), (Action::Link("VNC://other".into()), vec!["/f".to_string()]));
        // /v: with the same address is the user's own command, not a link.
        let a = pv(&["/v:vnc://wall.example"]).unwrap();
        assert_eq!((a.action, a.pass), (Action::Connect(None), vec!["/v:vnc://wall.example".to_string()]));
        // A link goes alone; and after --, a name is a file whatever it looks like.
        for with in [&["wall.rustytsc", "vnc://h"][..], &["vnc://h", "/v:other"], &["/edit", "vnc://h"], &["--connect=x", "vnc://h"], &["--manager", "vnc://h"], &["vnc://h", "vnc://i"]] {
            assert!(pv(with).is_err(), "{with:?}");
        }
        assert_eq!(pv(&["--", "vnc://h"]).unwrap().action, Action::Connect(Some("vnc://h".into())));
        for link in ["rdp://h:3390", "rdp://full%20address=s:h&audiomode=i:2"] {
            assert_eq!(pv(&[link]).unwrap().action, Action::Link(link.into()));
        }
        // Other links aren't ours: a file by that name, which won't be there.
        assert_eq!(pv(&["ssh://h"]).unwrap().action, Action::Connect(Some("ssh://h".into())));
        // file:// is the file it names.
        for (link, path) in [("file:///home/me/pc.rdp", "/home/me/pc.rdp"), ("file://localhost/home/me/a%20b.rustytsc", "/home/me/a b.rustytsc"), ("file:///x/100%25%2f.vnc", "/x/100%/.vnc"), ("file:///x/odd%zz%4", "/x/odd%zz%4")] {
            assert_eq!(pv(&[link]).unwrap().action, Action::Connect(Some(path.into())), "{link}");
        }
        assert_eq!(pv(&["/edit", "file:///home/me/pc.rdp"]).unwrap().action, Action::Dialog(Some("/home/me/pc.rdp".into())));
        // Bytes that aren't UTF-8 come back as they were.
        use std::os::unix::ffi::OsStringExt;
        assert_eq!(pv(&["file:///mnt/B%FCro.rdp"]).unwrap().action, Action::Connect(Some(PathBuf::from(OsString::from_vec(b"/mnt/B\xfcro.rdp".to_vec())))));
        // Another computer's file, a relative one, a NUL: not a path of ours.
        for not in ["file://server/share/pc.rdp", "file:pc.rdp", "file:///x/%00.rdp"] {
            assert_eq!(pv(&[not]).unwrap().action, Action::Connect(Some(not.into())), "{not}");
        }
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
        assert_eq!(pv(&["--add-to-menu"]).unwrap().action, Action::Menu(true));
        assert_eq!(pv(&["--remove-from-menu"]).unwrap().action, Action::Menu(false));
        assert!(pv(&["--add-to-menu", "a.rdp"]).is_err());
        assert!(pv(&["--manager", "--list"]).is_err());
        assert!(pv(&["--connect"]).is_err());
        assert!(pv(&["--connect="]).is_err());
        assert!(pv(&["--list", "--import=a.rdp"]).is_err());
        assert!(pv(&["--into=Lab"]).is_err());
        assert!(pv(&["--connect=x", "pc.rdp"]).is_err());
    }

    #[test]
    fn an_empty_import_is_refused() {
        // Review 2026-12-24 R102: it was the folder rustytsc ran in, and all below it.
        assert!(pv(&["--import", ""]).is_err());
        assert!(pv(&["--import", "a.rdp", "--import", ""]).is_err());
        assert!(pv(&["--import="]).is_err());
    }

    #[test]
    fn a_link_says_where_to_connect_and_nothing_more() {
        // Review 2026-12-24 R104: a line break in it added settings of its own to the
        // connection file.
        for link in ["vnc://pc.example\nredirectclipboard:i:1", "vnc://pc.example\rx", "vnc://pc\u{85}x", "vnc://a\tb"] {
            assert!(pv(&[link]).is_err(), "{link:?}");
        }
        // What only surrounds it goes, as before.
        assert_eq!(pv(&["vnc://pc.example\n"]).unwrap().action, Action::Link("vnc://pc.example".into()));
    }

    #[test]
    fn a_log_file_is_made_in_the_callers_folder() {
        // Review 2026-12-24 R273: a running rustytsc took it from its own.
        let cwd = Path::new("/home/me/work");
        let a = pv(&["pc.rdp", "--log-file=trace.log", "/f"]).unwrap().resolve(Some(cwd));
        assert_eq!(a.pass, ["--log-file=/home/me/work/trace.log", "/f"]);
        let a = pv(&["pc.rdp", "--log-file=/tmp/t.log", "--log-file="]).unwrap().resolve(Some(cwd));
        assert_eq!(a.pass, ["--log-file=/tmp/t.log", "--log-file="]);
        assert_eq!(pv(&["pc.rdp", "--log-file=t.log"]).unwrap().resolve(None).pass, ["--log-file=t.log"]);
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
