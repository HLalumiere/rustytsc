//! The test server: FreeRDP's Sample server (`vendor/FreeRDP/server/Sample`), started by
//! the runner on this machine for the cases marked `test_server`. It takes any account
//! (TLS without NLA) and draws with RemoteFX or NSCodec, not the graphics pipeline; it
//! offers sound and the microphone, but no clipboard, drives, printers or RemoteApp. Its
//! certificate is made for the run and thrown away after.
//!
//! `scripts/test-server.sh --build-only` builds it once, outside the product's FreeRDP,
//! and with it the copy that is run: the Sample's sources with its listener bound to
//! 127.0.0.1 instead of every interface, since it takes any account.

use std::net::{TcpListener, TcpStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The port it listens on (on 127.0.0.1 only: see `binary`), unless `RUSTYTSC_LIVE_PORT` names another
/// (a smoke run beside a live one, or beside another smoke run). The keyring cases'
/// credentials are saved by host name alone, so they hold on either.
pub const PORT: u16 = 33890;

/// The port: `RUSTYTSC_LIVE_PORT`, else [`PORT`]. (A value that isn't a port stops the
/// run before this is asked: see [`check_port`].)
pub fn port() -> u16 {
    port_from(std::env::var("RUSTYTSC_LIVE_PORT").ok().as_deref()).unwrap_or(PORT)
}

/// `RUSTYTSC_LIVE_PORT` unset, empty or a port. Falling back to [`PORT`] on a typo would
/// put the run on the very port the variable was set to keep it off.
pub fn check_port() -> Result<u16, String> {
    port_from(std::env::var("RUSTYTSC_LIVE_PORT").ok().as_deref())
}

fn port_from(value: Option<&str>) -> Result<u16, String> {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(PORT),
        Some(v) => v.parse::<u16>().ok().filter(|p| *p > 0).ok_or_else(|| format!("RUSTYTSC_LIVE_PORT must be a port (1 to 65535), not {v:?}")),
    }
}
/// The VNC test server's port (on 127.0.0.1 only), unless `RUSTYTSC_LIVE_VNC_PORT` names
/// another. Its X display is the port less 5900, as a VNC server's display is counted,
/// so the port is one of 5901 to 5999.
pub const VNC_PORT: u16 = 5975;

/// The VNC port: `RUSTYTSC_LIVE_VNC_PORT`, else [`VNC_PORT`].
pub fn vnc_port() -> u16 {
    check_vnc_port().unwrap_or(VNC_PORT)
}

/// `RUSTYTSC_LIVE_VNC_PORT` unset, empty or a port a display has.
pub fn check_vnc_port() -> Result<u16, String> {
    vnc_port_from(std::env::var("RUSTYTSC_LIVE_VNC_PORT").ok().as_deref())
}

fn vnc_port_from(value: Option<&str>) -> Result<u16, String> {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(VNC_PORT),
        Some(v) => v.parse::<u16>().ok().filter(|p| (5901..=5999).contains(p)).ok_or_else(|| format!("RUSTYTSC_LIVE_VNC_PORT must be a port from 5901 to 5999, not {v:?}")),
    }
}

/// The password the VNC test server takes (VNC's own sign-in, which has no name). Known
/// to all, as the RDP one's account is: the server listens on this machine alone, for
/// the run, and shows an empty desktop.
pub const VNC_PASSWORD: &str = "xvnctest";

/// The VNC test server: TigerVNC's Xvnc (`tigervnc-standalone-server`) with a desktop of
/// its own, started by the runner for the VNC cases marked `test_server`. It isn't ours
/// to build: where there is none, those cases are skipped.
pub struct Xvnc {
    child: Child,
}

impl Xvnc {
    /// `host:port` for the cases' files.
    pub fn host() -> String {
        format!("127.0.0.1:{}", vnc_port())
    }

    /// Start it, its output in `work/vnc-test-server.log`. Waits until it accepts
    /// connections.
    pub fn start(work: &Path) -> Result<Self, String> {
        let port = vnc_port();
        if TcpListener::bind(("127.0.0.1", port)).is_err() {
            return Err(format!("port {port} is in use (another VNC test server?)"));
        }
        let dir = work.join("vnc-test-server");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        // The password as Xvnc wants it: vncpasswd's file, for us alone.
        let missing = |tool: &str, e: std::io::Error| match e.kind() {
            std::io::ErrorKind::NotFound => format!("no {tool} on this machine (tigervnc-standalone-server, tigervnc-tools)"),
            _ => format!("{tool}: {e}"),
        };
        let mut hasher = Command::new("vncpasswd").arg("-f").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| missing("vncpasswd", e))?;
        {
            use std::io::Write;
            let mut stdin = hasher.stdin.take().ok_or("vncpasswd: no input")?;
            writeln!(stdin, "{VNC_PASSWORD}").map_err(|e| format!("vncpasswd: {e}"))?;
        }
        let out = hasher.wait_with_output().map_err(|e| format!("vncpasswd: {e}"))?;
        if !out.status.success() || out.stdout.is_empty() {
            return Err(format!("vncpasswd -f failed ({})", out.status));
        }
        let passwd = dir.join("passwd");
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let _ = std::fs::remove_file(&passwd);
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&passwd).map_err(|e| format!("{}: {e}", passwd.display()))?;
            f.write_all(&out.stdout).map_err(|e| format!("{}: {e}", passwd.display()))?;
        }
        let log = std::fs::File::create(work.join("vnc-test-server.log")).map_err(|e| e.to_string())?;
        let mut cmd = Command::new("Xtigervnc");
        // An X server of its own: nothing of the desktop this runs in.
        cmd.env_remove("WAYLAND_DISPLAY")
            .arg(format!(":{}", port - 5900))
            .arg("-rfbport")
            .arg(port.to_string())
            .args(["-localhost=1", "-geometry", "1024x768", "-depth", "24", "-desktop", "rustytsc live test", "-noreset", "-SecurityTypes", "VncAuth", "-PasswordFile"])
            .arg(&passwd)
            .stdin(Stdio::null())
            .stdout(log.try_clone().map_err(|e| e.to_string())?)
            .stderr(log);
        // SAFETY: prctl only, between fork and exec: it goes when the runner does.
        unsafe {
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        let child = cmd.spawn().map_err(|e| missing("Xtigervnc", e))?;
        let mut server = Xvnc { child };
        let t0 = Instant::now();
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            if let Ok(Some(status)) = server.child.try_wait() {
                return Err(format!("it ended at once ({status}); see {}", work.join("vnc-test-server.log").display()));
            }
            if t0.elapsed() > Duration::from_secs(10) {
                return Err("it didn't start listening within 10 s".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(server)
    }
}

impl Drop for Xvnc {
    /// Asked to end, not killed: an X server removes its display's lock on its way out.
    fn drop(&mut self) {
        // SAFETY: a signal to our own child, which hasn't been waited for.
        unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM) };
        let t0 = Instant::now();
        while matches!(self.child.try_wait(), Ok(None)) && t0.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The account the cases sign in with: the server takes any.
pub const ACCOUNT: &str = "rustytsc-test";
pub const PASSWORD: &str = "test-server";

const SOURCE: &str = "vendor/FreeRDP/server/Sample";

pub struct TestServer {
    child: Child,
    /// `sha256:aa:bb:…`, as `--cert-fingerprint` takes it.
    pub fingerprint: String,
    /// The certificate in PEM, as FreeRDP's certificate store keeps it.
    pub pem: String,
    _key: KeyFile,
}

/// The server's private key on disk, for as long as the server runs: it reads it for each
/// connection. For us alone to read.
struct KeyFile(PathBuf);

impl KeyFile {
    fn write(path: PathBuf, pem: &[u8]) -> Result<Self, String> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let e = |e: std::io::Error| format!("{}: {e}", path.display());
        // One a killed run left has its own mode, which opening it wouldn't change.
        let _ = std::fs::remove_file(&path);
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path).map_err(e)?;
        f.write_all(pem).map_err(e)?;
        Ok(KeyFile(path))
    }
}

impl Drop for KeyFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The built server: the copy of the Sample that binds 127.0.0.1 only (the Sample itself
/// binds every interface; `scripts/test-server.sh` builds the copy).
fn binary() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(Path::new(&home).join(".cache/rustytsc/test-server/rustytsc-loopback/sfreerdp-server"))
}

impl TestServer {
    /// `host:port` for the cases' files.
    pub fn host() -> String {
        format!("127.0.0.1:{}", port())
    }

    /// Build it if needed (one built from another FreeRDP is refused), make its certificate in `work` and start it, its output in
    /// `work/test-server.log`. Waits until it accepts connections.
    pub fn start(work: &Path) -> Result<Self, String> {
        let bin = binary().ok_or("no HOME")?;
        if !bin.exists() {
            crate::say("Building the test server (FreeRDP's Sample server), once: a few minutes…");
        }
        // Also when it is there: the script sees that it was built from this checkout's
        // FreeRDP (at once), and says what to do when it wasn't.
        let build = Command::new("bash").args(["scripts/test-server.sh", "--build-only"]).stdin(Stdio::null()).output().map_err(|e| format!("scripts/test-server.sh: {e}"))?;
        if !build.status.success() || !bin.exists() {
            let said = String::from_utf8_lossy(&build.stdout);
            return Err(format!("building it failed (scripts/test-server.sh --build-only): {}", said.lines().last().unwrap_or_default()));
        }
        let port = port();
        if TcpListener::bind(("127.0.0.1", port)).is_err() {
            return Err(format!("port {port} is in use (another test server?)"));
        }
        let dir = work.join("test-server");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let (cert, key) = rdpfile::sign::self_signed("127.0.0.1")?;
        let e = |e: openssl::error::ErrorStack| e.to_string();
        let pem = String::from_utf8_lossy(&cert.to_pem().map_err(e)?).into_owned();
        let digest = cert.digest(openssl::hash::MessageDigest::sha256()).map_err(e)?;
        let fingerprint = format!("sha256:{}", digest.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":"));
        let (crt_path, key_path) = (dir.join("server.crt"), dir.join("server.key"));
        std::fs::write(&crt_path, &pem).map_err(|e| e.to_string())?;
        let key = KeyFile::write(key_path.clone(), &key.private_key_to_pem_pkcs8().map_err(e)?)?;
        let abs = |p: &Path| std::fs::canonicalize(p).map_err(|e| format!("{}: {e}", p.display()));
        let log = std::fs::File::create(work.join("test-server.log")).map_err(|e| e.to_string())?;
        let mut cmd = Command::new(&bin);
        // It loads its test icon from its own folder, and ends a connection without it.
        cmd.current_dir(SOURCE)
            .arg(format!("--port={port}"))
            .arg(format!("--cert={}", abs(&crt_path)?.display()))
            .arg(format!("--key={}", abs(&key_path)?.display()))
            .stdin(Stdio::null())
            .stdout(log.try_clone().map_err(|e| e.to_string())?)
            .stderr(log);
        // SAFETY: prctl only, between fork and exec: it goes when the runner does.
        unsafe {
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        let child = cmd.spawn().map_err(|e| format!("{}: {e}", bin.display()))?;
        let mut server = TestServer { child, fingerprint, pem, _key: key };
        let t0 = Instant::now();
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            if let Ok(Some(status)) = server.child.try_wait() {
                return Err(format!("it ended at once ({status}); see {}", work.join("test-server.log").display()));
            }
            if t0.elapsed() > Duration::from_secs(10) {
                return Err("it didn't start listening within 10 s".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(server)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_servers_key_is_ours_alone_and_goes_with_it() {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!("livetest-key-{}", std::process::id()));
        // One left behind, open to all.
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let key = super::KeyFile::write(path.clone(), b"new").unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        drop(key);
        assert!(!path.exists());
    }

    #[test]
    fn the_port_from_its_variable() {
        assert_eq!(super::port_from(None), Ok(super::PORT));
        assert_eq!(super::port_from(Some(" ")), Ok(super::PORT));
        assert_eq!(super::port_from(Some("33897")), Ok(33897));
        for bad in ["abc", "0", "70000", "-1", "3389x"] {
            assert!(super::port_from(Some(bad)).is_err(), "{bad}");
        }
        // The VNC one's is a display's: 5900 and the display's number.
        assert_eq!(super::vnc_port_from(None), Ok(super::VNC_PORT));
        assert_eq!(super::vnc_port_from(Some("5981")), Ok(5981));
        for bad in ["abc", "5900", "6000", "33890"] {
            assert!(super::vnc_port_from(Some(bad)).is_err(), "{bad}");
        }
    }
}
