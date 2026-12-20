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

    /// Build it if needed, make its certificate in `work` and start it, its output in
    /// `work/test-server.log`. Waits until it accepts connections.
    pub fn start(work: &Path) -> Result<Self, String> {
        let bin = binary().ok_or("no HOME")?;
        if !bin.exists() {
            crate::say("Building the test server (FreeRDP's Sample server), once: a few minutes…");
            let ok = Command::new("bash").args(["scripts/test-server.sh", "--build-only"]).status().map_err(|e| format!("scripts/test-server.sh: {e}"))?.success();
            if !ok || !bin.exists() {
                return Err("building it failed (scripts/test-server.sh --build-only)".into());
            }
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
        std::fs::write(&key_path, key.private_key_to_pem_pkcs8().map_err(e)?).map_err(|e| e.to_string())?;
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
        let mut server = TestServer { child, fingerprint, pem };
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
    fn the_port_from_its_variable() {
        assert_eq!(super::port_from(None), Ok(super::PORT));
        assert_eq!(super::port_from(Some(" ")), Ok(super::PORT));
        assert_eq!(super::port_from(Some("33897")), Ok(33897));
        for bad in ["abc", "0", "70000", "-1", "3389x"] {
            assert!(super::port_from(Some(bad)).is_err(), "{bad}");
        }
    }
}
