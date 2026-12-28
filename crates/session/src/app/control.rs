//! `--app-control=PATH`: more programs in an open RemoteApp session. Windows allows one
//! session per user on its client editions, so a second connection for a second program
//! would end the first; this starts it in the session there is, as mstsc does.
//!
//! PATH is a Unix datagram socket, made before connecting. A datagram is `PROGRAM`, or
//! `PROGRAM NUL ARGUMENTS`, as `--app` and `--app-args` take them. Those that come before
//! the server is ready wait for it.

use std::io::{Error, ErrorKind};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};

use smithay_client_toolkit::reexports::calloop::{generic::Generic, Interest, Mode, PostAction};

use super::App;

/// The socket; its file goes with it.
pub struct Control {
    path: PathBuf,
    /// Until it is listened to.
    socket: Option<UnixDatagram>,
}

impl Control {
    /// Make the socket, for this user alone. One that an ended session left is replaced;
    /// one in use, or a file of another kind, is an error.
    pub fn bind(path: &Path) -> Result<Self, String> {
        let bad = |e: Error| format!("--app-control: {}: {e}", path.display());
        match std::fs::symlink_metadata(path) {
            Ok(m) if !m.file_type().is_socket() => return Err(bad(Error::new(ErrorKind::AlreadyExists, "not a socket"))),
            Ok(_) => match UnixDatagram::unbound().and_then(|s| s.connect(path)) {
                Err(e) if e.kind() == ErrorKind::ConnectionRefused => std::fs::remove_file(path).map_err(bad)?,
                Err(e) => return Err(bad(e)),
                Ok(()) => return Err(bad(ErrorKind::AddrInUse.into())),
            },
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(bad(e)),
        }
        let socket = UnixDatagram::bind(path).map_err(bad)?;
        let control = Self { path: path.to_path_buf(), socket: Some(socket) };
        std::fs::set_permissions(path, PermissionsExt::from_mode(0o600)).map_err(bad)?;
        control.socket.as_ref().expect("just made").set_nonblocking(true).map_err(bad)?;
        Ok(control)
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// A datagram's program and arguments. Control characters are refused, as in `--app`.
fn request(data: &[u8]) -> Option<(String, String)> {
    let text = std::str::from_utf8(data).ok()?;
    let (program, arguments) = text.split_once('\0').unwrap_or((text, ""));
    (!program.is_empty() && !program.chars().chain(arguments.chars()).any(char::is_control)).then(|| (program.to_string(), arguments.to_string()))
}

impl App {
    /// The server takes programs from now on: start those asked for. (It says so again in
    /// a new session after a reconnect; the socket is listened to once.)
    pub(super) fn control_listen(&mut self) {
        let Some(socket) = self.app_control.as_mut().and_then(|c| c.socket.take()) else { return };
        let added = self.loop_handle.insert_source(Generic::new(socket, Interest::READ, Mode::Level), |_, socket, app: &mut App| {
            // More than Windows takes of a program and its arguments together.
            let mut buf = vec![0u8; 65536];
            while let Ok(n) = socket.recv(&mut buf) {
                match request(&buf[..n]) {
                    Some((program, arguments)) => {
                        eprintln!("remoteapp: starting another program: {program}");
                        app.rail_start_program(program, arguments);
                    }
                    None => eprintln!("remoteapp: --app-control: a request that names no program, or holds control characters"),
                }
            }
            Ok(PostAction::Continue)
        });
        if let Err(e) = added {
            eprintln!("remoteapp: --app-control: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_name_a_program_and_its_arguments() {
        let some = |p: &str, a: &str| Some((p.to_string(), a.to_string()));
        assert_eq!(request(b"||excel"), some("||excel", ""));
        assert_eq!(request(b"C:\\a b.exe\0\"x y\""), some("C:\\a b.exe", "\"x y\""));
        for bad in [&b""[..], b"\0x", b"a\nb", b"a\0b\0c", b"\xff"] {
            assert_eq!(request(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_socket_replaces_only_a_dead_one() {
        let dir = std::env::temp_dir().join(format!("rustytsc-control-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("socket");
        let live = Control::bind(&path).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(Control::bind(&path).is_err(), "in use");
        drop(live);
        assert!(!path.exists(), "it goes with the session");
        drop(UnixDatagram::bind(&path).unwrap());
        assert!(path.exists());
        drop(Control::bind(&path).expect("a dead one is replaced"));
        std::fs::write(&path, "mine").unwrap();
        assert!(Control::bind(&path).is_err(), "a file");
        assert_eq!(std::fs::read(&path).unwrap(), b"mine");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
