//! `rustytsc`: mstsc's connection dialog, and the launcher that starts one
//! `rustytsc-session` per connection and shows its prompts as GTK dialogs (the session
//! itself has no GTK dependency; see crate `promptproto`).
//!
//! `rustytsc` opens the dialog; `rustytsc file.rdp` and `rustytsc /v:host` connect at
//! once; `rustytsc /edit file.rdp` opens the file in the dialog (see [`args`]).

/// `eprintln!` as one write a line. std's writes a line in pieces (stderr is unbuffered),
/// so a line could be split by another process writing to the same log: the app and its
/// sessions share one with `--session-output=inherit`, and the live test runner reads it.
/// Defined ahead of the modules, it takes the place of std's in all of this crate.
macro_rules! eprintln {
    () => {
        eprintln!("")
    };
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let mut line = format!($($arg)*);
        line.push('\n');
        let _ = std::io::stderr().lock().write_all(line.as_bytes());
    }};
}

mod app;
mod appearance;
mod clipboard;
mod args;
mod devices;
mod dircli;
mod manager;
mod session_window;
mod viewport;
mod share;
mod model;
mod prefs;
mod prompts;
mod resize;
mod spawn;
mod tray;
mod store;
mod window;
mod surfaces;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::args::Action;
use crate::spawn::Launch;

fn main() -> ExitCode {
    // As bytes: a file name needn't be UTF-8 (std::env::args() would panic on one).
    let a = match args::parse(std::env::args_os().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("rustytsc: {e}\n(--help lists the switches)");
            return ExitCode::from(2);
        }
    };
    match a.action {
        Action::Help => {
            println!("{}", args::USAGE);
            return ExitCode::SUCCESS;
        }
        Action::Version => {
            println!("rustytsc {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        // The directory from the terminal, in this process.
        Action::List => return dircli::list(),
        Action::Import { paths, into } => {
            let cwd = std::env::current_dir().ok();
            let a = args::Args { action: Action::Import { paths, into }, ..a }.resolve(cwd.as_deref());
            let Action::Import { paths, into } = a.action else { unreachable!() };
            let allow = match dircli::allowed(&a.pass) {
                Ok(allow) => allow,
                Err(e) => {
                    eprintln!("rustytsc: {e}");
                    return ExitCode::FAILURE;
                }
            };
            return dircli::import(&paths, into.as_deref(), &allow);
        }
        Action::DirectoryPassword => return dircli::set_password(),
        _ => {}
    }
    quiet_driver_probing();
    let binary = spawn::session_binary(a.session_binary.as_deref());
    // One app per user: a later start hands its command line (and folder) to this one,
    // which opens its dialog or connects; `--new-instance` runs apart.
    let mut flags = gio::ApplicationFlags::HANDLES_COMMAND_LINE;
    if a.new_instance {
        flags |= gio::ApplicationFlags::NON_UNIQUE;
    }
    let app = adw::Application::builder().application_id(promptproto::APP_ID).flags(flags).build();
    let launcher: Rc<RefCell<Option<Rc<app::Launcher>>>> = Default::default();
    {
        let launcher = launcher.clone();
        let inherit = a.inherit_output;
        app.connect_startup(move |app| {
            gtk::Window::set_default_icon_name(promptproto::APP_ID);
            appearance::install(app);
            surfaces::fit_shadows();
            *launcher.borrow_mut() = Some(app::Launcher::new(app.clone(), binary.clone(), inherit));
        });
    }
    app.connect_command_line(move |_, cl| {
        let Some(l) = launcher.borrow().clone() else { return glib::ExitCode::FAILURE };
        // Checked before handing it over, so it parses here too.
        let Ok(a) = args::parse(cl.arguments().into_iter().skip(1)) else { return glib::ExitCode::from(2) };
        let a = a.resolve(cl.cwd().as_deref());
        if cl.is_remote() {
            let what = match &a.action {
                Action::Dialog(Some(f)) => format!("the dialog for {}", f.display()),
                Action::Dialog(None) => "the dialog".into(),
                Action::Connect(Some(f)) => format!("connect with {}", f.display()),
                Action::Connect(None) => "connect".into(),
                Action::Link(l) => format!("connect to {l}"),
                Action::Entry(e) => format!("connect {e} from the directory"),
                Action::Manager => "the connection manager".into(),
                _ => "nothing".into(),
            };
            eprintln!("rustytsc: a later start handed over: {what}");
        }
        l.open(&a.action, &a.pass);
        glib::ExitCode::SUCCESS
    });
    if let Err(e) = app.register(gio::Cancellable::NONE) {
        eprintln!("rustytsc: couldn't start: {e}");
        return ExitCode::FAILURE;
    }
    if app.is_remote() && (a.session_binary.is_some() || a.inherit_output) {
        eprintln!("rustytsc: a rustytsc already runs and takes this over with its own session program and output; --new-instance runs apart");
    }
    // Our arguments as given (GApplication ignores unknown options when it handles the
    // command line and has none of its own: mstsc's switches aren't its).
    ExitCode::from(run_with_args_os(app.upcast_ref()))
}

/// `Application::run_with_args` with the arguments as bytes (gio's takes `str` only, and a
/// file name needn't be UTF-8): GApplication hands them on as given.
fn run_with_args_os(app: &gio::Application) -> u8 {
    use gtk::glib::translate::ToGlibPtr;
    use std::os::unix::ffi::OsStringExt;
    // Arguments never hold a NUL.
    let argv: Vec<std::ffi::CString> = std::env::args_os().map(|a| std::ffi::CString::new(a.into_vec()).unwrap_or_default()).collect();
    let mut ptrs: Vec<*mut std::ffi::c_char> = argv.iter().map(|a| a.as_ptr().cast_mut()).collect();
    ptrs.push(std::ptr::null_mut());
    let code = unsafe { gio::ffi::g_application_run(app.to_glib_none().0, argv.len() as i32, ptrs.as_mut_ptr()) };
    code.clamp(0, 255) as u8
}

/// GTK draws with OpenGL: as the session does, keep Mesa's harmless driver-probing
/// warnings quiet and, on WSL, go straight to the D3D12 driver (each only if unset).
/// Called before any thread exists; the sessions inherit the same values.
fn quiet_driver_probing() {
    if std::env::var_os("EGL_LOG_LEVEL").is_none() {
        std::env::set_var("EGL_LOG_LEVEL", "fatal");
    }
    if std::env::var_os("GALLIUM_DRIVER").is_none() && promptproto::has_dxg() {
        std::env::set_var("GALLIUM_DRIVER", "d3d12");
    }
}

/// `rustytsc file.rdp` or `rustytsc /v:host`: connect without the dialog, as mstsc. A
/// file rustytsc saved is applied as written; any other asks first (in the session's
/// consent dialog). With `/v:` and no file, the dialog's last settings (Default.rdp)
/// come along when they are rustytsc's own. Another program's file (a VNC viewer's, a
/// Remmina profile) connects with what rustytsc reads of it, asking first too.
pub(crate) fn connect_now(launcher: &Rc<app::Launcher>, file: Option<&Path>, pass: &[String]) {
    let server = pass.iter().rev().find_map(|s| {
        let l = s.to_ascii_lowercase();
        (l.starts_with("/v:") || l.starts_with("-v:")).then(|| s[3..].to_string())
    });
    let (launch, settings, temp) = match file {
        Some(f) => {
            let abs: PathBuf = std::fs::canonicalize(f).unwrap_or_else(|_| f.to_path_buf());
            if rdpfile::foreign::kind(&abs).is_some() {
                match foreign_copy(&abs) {
                    Ok((t, settings)) => (Launch { file: Some(t.path().to_path_buf()), trusted: false, switches: pass.to_vec() }, Some(settings), Some(t)),
                    Err(e) => return launcher.show_error(&format!("{} can't be used: {e}.", abs.display()), None, None),
                }
            } else {
                // One read: trust is decided on these bytes, and a trusted file reaches the
                // session as a private copy of them, not as a path it would read again.
                let read = store::read_trusted(&abs, store::RDP_MAX).ok();
                let settings = read.as_ref().and_then(|(b, _)| rdpfile::RdpFile::parse_bytes(b).ok());
                match read.filter(|(_, trust)| trust.trusted()).and_then(|(bytes, _)| private_copy(&bytes).ok()) {
                    Some(t) => (Launch { file: Some(t.path().to_path_buf()), trusted: true, switches: pass.to_vec() }, settings, Some(t)),
                    // Not trusted (or no copy could be written): the session reads the file
                    // and asks first.
                    None => (Launch { file: Some(abs), trusted: false, switches: pass.to_vec() }, settings, None),
                }
            }
        }
        None => {
            let temp = store::default_rdp().and_then(|p| store::read_trusted(&p, store::RDP_MAX).ok()).filter(|(_, trust)| trust.trusted()).and_then(|(bytes, _)| private_copy(&bytes).ok());
            let launch = Launch { file: temp.as_ref().map(|t| t.path().to_path_buf()), trusted: temp.is_some(), switches: pass.to_vec() };
            (launch, None, temp)
        }
    };
    let (host, recent) = named(settings, server.as_deref());
    if let Some(recent) = recent {
        let mut r = store::Recent::load();
        let user = r.user_for(&recent).unwrap_or_default().to_string();
        r.push(&recent, &user);
        let _ = r.save();
    }
    launcher.start_opened(launch, &host, temp);
}

/// `rustytsc vnc://host:5901`: connect to the computer a link names. A link may come
/// from a web page or a document, so it is taken as a connection file from elsewhere
/// that says where to connect and nothing more: the session asks before it connects,
/// with the clipboard off unless the user allows it, and none of the dialog's last
/// settings come along (they may allow what only the user's own connections may).
pub(crate) fn connect_link(launcher: &Rc<app::Launcher>, link: &str, pass: &[String]) {
    let mut settings = rdpfile::RdpFile::new();
    model::set_computer(&mut settings, link);
    let copy = match private_copy(&settings.to_bytes()) {
        Ok(c) => c,
        Err(e) => return launcher.show_error(&format!("{link} can't be opened: {e}."), None, None),
    };
    let (host, recent) = named(Some(settings), None);
    if let Some(recent) = recent {
        let mut r = store::Recent::load();
        let user = r.user_for(&recent).unwrap_or_default().to_string();
        r.push(&recent, &user);
        let _ = r.save();
    }
    launcher.start_opened(Launch { file: Some(copy.path().to_path_buf()), trusted: false, switches: pass.to_vec() }, &host, Some(copy));
}

/// What a connection started from the command line is called, from its file's
/// `settings` and `/v:`, which wins: the computer for its window, and for the recent
/// computers (said with its protocol where the address alone doesn't: `vnc://host`).
fn named(settings: Option<rdpfile::RdpFile>, server: Option<&str>) -> (String, Option<String>) {
    let mut f = settings.unwrap_or_default();
    if let Some(s) = server {
        f.remove("server port");
        model::set_computer(&mut f, s);
    }
    (model::computer(&f).unwrap_or_default(), model::recent_name(&f))
}

/// Another program's connection file at `path` as a private file of ours for a session
/// (which asks before using it, as for any file rustytsc didn't save), and its settings.
fn foreign_copy(path: &Path) -> Result<(store::SessionFile, rdpfile::RdpFile), String> {
    let bytes = store::read_capped(path, store::RDP_MAX).map_err(|e| e.to_string())?;
    let read = rdpfile::foreign::read(path, &bytes)?;
    let copy = private_copy(&read.file.to_bytes())?;
    Ok((copy, read.file))
}

/// A private connection file for a session holding `bytes`.
fn private_copy(bytes: &[u8]) -> Result<store::SessionFile, String> {
    store::SessionFile::new("connect", bytes).map_err(|e| format!("its settings couldn't be written ({e})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_from_the_command_line_is_named_by_its_computer() {
        let file = |t: &str| Some(rdpfile::RdpFile::parse_str(t));
        let both = |s: &str| (s.to_string(), Some(s.to_string()));
        assert_eq!(named(file("full address:s:pc.example:3390\n"), None), both("pc.example:3390"));
        assert_eq!(named(None, Some("pc.example")), both("pc.example"));
        assert_eq!(named(None, None), (String::new(), None));
        // /v: takes the place of all the file says of where it connects.
        assert_eq!(named(file("full address:s:old\nalternate full address:s:alt\nserver port:i:4000\n"), Some("new:3391")), both("new:3391"));
        // Another protocol's: the window has the computer, the recent ones its link.
        let other = rdpfile::catalog::Protocol::ALL[1];
        let (scheme, port) = (other.name(), other.default_port() + 1);
        assert_eq!(named(None, Some(&format!("{scheme}://wall.example:{port}"))), (format!("wall.example:{port}"), Some(format!("{scheme}://wall.example:{port}"))));
        let settings = format!("{}:s:{scheme}\nfull address:s:wall.example\n", rdpfile::catalog::PROTOCOL_KEY);
        assert_eq!(named(file(&settings), None), ("wall.example".to_string(), Some(format!("{scheme}://wall.example"))));
        // And a link over such a file's own address.
        assert_eq!(named(file(&settings), Some(&format!("{scheme}://other"))), ("other".to_string(), Some(format!("{scheme}://other"))));
    }
}
