//! `rustytsc`: mstsc's connection dialog, and the launcher that starts one
//! `rustytsc-session` per connection and shows its prompts as GTK dialogs (the session
//! itself has no GTK dependency; see crate `promptproto`).
//!
//! `rustytsc` opens the dialog; `rustytsc file.rdp` and `rustytsc /v:host` connect at
//! once; `rustytsc /edit file.rdp` opens the file in the dialog (see [`args`]).

mod app;
mod args;
mod devices;
mod model;
mod prompts;
mod spawn;
mod store;
mod window;
mod wslg;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use adw::prelude::*;
use gtk::gio;

use crate::args::Action;
use crate::spawn::Launch;

fn main() -> ExitCode {
    let a = match args::parse(std::env::args().skip(1)) {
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
        _ => {}
    }
    quiet_driver_probing();
    let binary = spawn::session_binary(a.session_binary.as_deref());
    // One launcher per start for now; every window and question of its sessions is its.
    let app = adw::Application::builder().application_id(promptproto::APP_ID).flags(gio::ApplicationFlags::NON_UNIQUE).build();
    let action = a.action.clone();
    let pass = a.pass.clone();
    let inherit = a.inherit_output;
    app.connect_activate(move |app| {
        gtk::Window::set_default_icon_name(promptproto::APP_ID);
        let launcher = app::Launcher::new(app.clone(), binary.clone(), inherit);
        match &action {
            Action::Dialog(file) => {
                let d = window::Dialog::new(&launcher, file.clone(), pass.clone());
                d.window().present();
                *launcher.window.borrow_mut() = Some(d);
            }
            Action::Connect(file) => connect_now(&launcher, file.as_deref(), &pass),
            Action::Help | Action::Version => unreachable!(),
        }
        // Kept alive by its sessions and windows (`Launcher` holds the app for each session).
        std::mem::forget(launcher);
    });
    // GTK must not parse our arguments (mstsc's switches aren't its).
    let code = app.run_with_args(&["rustytsc"]);
    ExitCode::from(code)
}

/// GTK draws with OpenGL: as the session does, keep Mesa's harmless driver-probing
/// warnings quiet and, on WSL, go straight to the D3D12 driver (each only if unset).
/// Called before any thread exists; the sessions inherit the same values.
fn quiet_driver_probing() {
    if std::env::var_os("EGL_LOG_LEVEL").is_none() {
        std::env::set_var("EGL_LOG_LEVEL", "fatal");
    }
    if std::env::var_os("GALLIUM_DRIVER").is_none() && promptproto::is_wsl() {
        std::env::set_var("GALLIUM_DRIVER", "d3d12");
    }
}

/// `rustytsc file.rdp` or `rustytsc /v:host`: connect without the dialog, as mstsc. A
/// file rustytsc saved is applied as written; any other asks first (in the session's
/// consent dialog). With `/v:` and no file, the dialog's last settings (Default.rdp)
/// come along when they are rustytsc's own.
fn connect_now(launcher: &std::rc::Rc<app::Launcher>, file: Option<&Path>, pass: &[String]) {
    let server = pass.iter().rev().find_map(|s| {
        let l = s.to_ascii_lowercase();
        (l.starts_with("/v:") || l.starts_with("-v:")).then(|| s[3..].to_string())
    });
    let (launch, host, temp) = match file {
        Some(f) => {
            let abs: PathBuf = std::fs::canonicalize(f).unwrap_or_else(|_| f.to_path_buf());
            let host = server.clone().or_else(|| rdpfile::RdpFile::read(&abs).ok().and_then(|r| model::computer(&r))).unwrap_or_default();
            let trusted = store::is_trusted(&abs);
            (Launch { file: Some(abs), trusted, switches: pass.to_vec() }, host, None)
        }
        None => {
            let default = store::default_rdp().filter(|p| store::is_trusted(p));
            let temp = default.and_then(|p| {
                let bytes = std::fs::read(p).ok()?;
                let t = store::runtime_dir()?.join(format!("connect-{}-0.rdp", std::process::id()));
                store::write_private(&t, &bytes).ok()?;
                Some(t)
            });
            let launch = Launch { file: temp.clone(), trusted: temp.is_some(), switches: pass.to_vec() };
            (launch, server.clone().unwrap_or_default(), temp)
        }
    };
    if !host.is_empty() {
        let mut r = store::Recent::load();
        let user = r.user_for(&host).unwrap_or_default().to_string();
        r.push(&host, &user);
        let _ = r.save();
    }
    launcher.start(launch, &host, temp, false);
}
