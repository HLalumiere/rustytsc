//! Starting one `rustytsc-session` per connection: its command line, its socket for
//! prompts (`--prompt-fd=3`, crate `promptproto`), and its log file.

use std::ffi::OsString;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};

use crate::store::Trust;

/// The descriptor the session finds its socket on: the lowest from 3 up that isn't open
/// here, so descriptors this process was handed to pass on (the live test runner's 3, 4
/// and 5) reach the session untouched. Everything this process opens itself is
/// close-on-exec, so a number taken meanwhile by another thread is no loss to the child.
pub fn prompt_fd() -> i32 {
    free_fd(3)
}

/// The lowest descriptor from `from` up that isn't open here.
fn free_fd(from: i32) -> i32 {
    // SAFETY: F_GETFD only asks whether the descriptor is open.
    (from..1024).find(|&fd| unsafe { libc::fcntl(fd, libc::F_GETFD) } == -1).unwrap_or(1023)
}

/// What to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    /// The connection file (absent with `/v:` and no settings at all).
    pub file: Option<PathBuf>,
    /// How far the file is trusted: applied as written, or asked about first; and whether
    /// it is the user's own, or someone else's still.
    pub trust: Trust,
    /// The user's switches, in order.
    pub switches: Vec<String>,
}

impl Launch {
    /// The session's arguments: the user's switches, then ours, then the file after
    /// `--` (so no file name can be read as a switch).
    /// `host`: the app's host socket's descriptor, for a session shown in a tab.
    pub fn args_hosted(&self, fd: i32, host: Option<i32>) -> Vec<OsString> {
        let mut v: Vec<OsString> = self.switches.iter().map(OsString::from).collect();
        match self.trust {
            Trust::Own => v.push("--trust-file".into()),
            // Applied as written, but it isn't the user who chose the computers it names.
            Trust::Answered => v.extend(["--trust-file".into(), "--from-elsewhere".into()]),
            // (The session takes a file it isn't told to trust as someone else's.)
            Trust::None => {}
        }
        v.push(format!("{}={fd}", promptproto::OPTION).into());
        if let Some(h) = host {
            v.push(format!("{}={h}", hostproto::OPTION).into());
        }
        if let Some(f) = &self.file {
            v.push("--".into());
            v.push(f.clone().into_os_string());
        }
        v
    }
}

/// The session program: `explicit`, else `rustytsc-session` next to this program, else
/// the one on PATH.
pub fn session_binary(explicit: Option<&Path>) -> PathBuf {
    if let Some(p) = explicit {
        return p.to_path_buf();
    }
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("rustytsc-session")))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("rustytsc-session"))
}

/// A log file name for a session to `host`: the time, then the host with anything but
/// letters, digits, `.` and `-` dropped.
pub fn log_name(stamp: &str, host: &str) -> String {
    let host: String = host.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-')).take(64).collect();
    if host.is_empty() {
        format!("{stamp}.log")
    } else {
        format!("{stamp}-{host}.log")
    }
}

/// Remove all but the newest `keep` `.log` files in `dir` (names start with the time, so
/// they sort by age), except the logs of sessions still running, of this launcher or
/// another: the session holds a lock on its log ([`start`]).
pub fn prune_logs(dir: &Path, keep: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut logs: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|e| e == "log")).collect();
    logs.sort();
    let n = logs.len().saturating_sub(keep);
    for p in &logs[..n] {
        if !in_use(p) {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Whether a running process holds the file at `p` (its shared lock is taken): a session
/// its log, a launcher the connection file it wrote for one.
pub fn in_use(p: &Path) -> bool {
    let Ok(f) = std::fs::File::open(p) else { return false };
    // (A lock it gets goes with `f`.)
    matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock))
}

/// The last `n` lines of a log, for an error dialog when the session stopped without
/// saying why.
pub fn tail(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// A started session: the process and our end of its socket.
pub struct Started {
    pub child: Child,
    pub socket: UnixStream,
    /// Our end of the host socket, for a session shown in a tab.
    pub host: Option<UnixStream>,
}

/// Start the session: our end of a socket pair stays here, the other becomes the
/// child's descriptor [`prompt_fd`]; stdout and stderr go to `log` (created 0600), with
/// a shared lock the session holds as long as it runs, so that [`prune_logs`] keeps it.
/// `hosted`: a second pair for the host socket too (`--host-fd`, a session in a tab).
pub fn start(binary: &Path, launch: &Launch, log: Option<&Path>, hosted: bool) -> std::io::Result<Started> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::process::CommandExt;
    let (ours, theirs) = UnixStream::pair()?;
    let theirs = OwnedFd::from(theirs);
    let (host_ours, host_theirs) = match hosted {
        true => {
            let (a, b) = UnixStream::pair()?;
            (Some(a), Some(OwnedFd::from(b)))
        }
        false => (None, None),
    };
    let mut cmd = bundle::session(binary);
    // Both numbers are free here (chosen after the pairs exist), so neither copy below
    // lands on a descriptor the other still needs.
    let target = prompt_fd();
    let host_target = host_theirs.as_ref().map(|_| free_fd(target + 1));
    cmd.args(launch.args_hosted(target, host_target)).stdin(Stdio::null());
    if let Some(log) = log {
        let f = std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(log)?;
        // The lock belongs to the open file, which the session's stdout and stderr share:
        // it stays while the session (or anything it started with them) runs.
        let _ = f.try_lock_shared();
        cmd.stdout(f.try_clone()?).stderr(f);
    }
    let fd = theirs.as_raw_fd();
    let host_fd = host_theirs.as_ref().map(|f| f.as_raw_fd());
    // SAFETY: between fork and exec only async-signal-safe calls (dup2, fcntl). dup2
    // makes descriptor `target` a copy without close-on-exec; if the socket already is it, its
    // close-on-exec flag is cleared instead.
    unsafe {
        cmd.pre_exec(move || {
            for (fd, target) in [(Some(fd), Some(target)), (host_fd, host_target)] {
                let (Some(fd), Some(target)) = (fd, target) else { continue };
                let r = if fd == target { libc::fcntl(fd, libc::F_SETFD, 0) } else { libc::dup2(fd, target) };
                if r < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let child = cmd.spawn()?;
    drop(theirs);
    drop(host_theirs);
    Ok(Started { child, socket: ours, host: host_ours })
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    #[test]
    fn arguments_put_ours_last() {
        let l = Launch { file: Some("/run/user/1000/rustytsc/c1.rdp".into()), trust: Trust::Own, switches: vec!["/f".into(), "--allow=clipboard".into()] };
        assert_eq!(l.args_hosted(3, None), ["/f", "--allow=clipboard", "--trust-file", "--prompt-fd=3", "--", "/run/user/1000/rustytsc/c1.rdp"].map(OsString::from));
        // Review 2026-12-26 #6 (second round): trusted by the user's answer, and still
        // someone else's.
        let l = Launch { file: Some("/x.rdp".into()), trust: Trust::Answered, switches: vec![] };
        assert_eq!(l.args_hosted(3, None), ["--trust-file", "--from-elsewhere", "--prompt-fd=3", "--", "/x.rdp"].map(OsString::from));
        let l = Launch { file: None, trust: Trust::None, switches: vec!["/v:pc".into()] };
        assert_eq!(l.args_hosted(7, None), ["/v:pc", "--prompt-fd=7"].map(OsString::from));
        let l = Launch { file: Some("/x.rdp".into()), trust: Trust::None, switches: vec![] };
        assert_eq!(l.args_hosted(3, Some(4)), ["--prompt-fd=3", "--host-fd=4", "--", "/x.rdp"].map(OsString::from));
    }

    #[test]
    fn log_names_keep_only_safe_characters() {
        assert_eq!(log_name("20261208-101500", "pc.corp.example"), "20261208-101500-pc.corp.example.log");
        assert_eq!(log_name("t", "../../etc/passwd"), "t-....etcpasswd.log");
        assert_eq!(log_name("t", "日本"), "t.log");
    }

    #[test]
    fn tail_skips_blank_lines() {
        assert_eq!(tail("a\n\nb\nc\n\n", 2), "b\nc");
        assert_eq!(tail("", 3), "");
    }

    #[test]
    fn the_child_gets_its_socket_where_it_is_told() {
        // A shell stands in for the session (bash: dash redirects only to 0-9): it writes a line to the descriptor named in
        // --prompt-fd (its $0 here).
        let launch = Launch { file: None, trust: Trust::None, switches: vec![] };
        let mut s = start(Path::new("/bin/bash"), &Launch { switches: vec!["-c".into(), "eval \"echo hello >&${0#--prompt-fd=}\"".into()], ..launch.clone() }, None, false).unwrap();
        let mut r = promptproto::LineReader::new(s.socket.try_clone().unwrap());
        assert_eq!(r.read_line().unwrap().unwrap().as_str(), "hello");
        assert!(s.child.wait().unwrap().success());
        // Hosted: the host socket on the descriptor in --host-fd ($1 here).
        let script = "p=${0#--prompt-fd=}; h=${1#--host-fd=}; eval \"echo prompt >&$p; echo host >&$h\"";
        let mut s = start(Path::new("/bin/bash"), &Launch { switches: vec!["-c".into(), script.into()], ..launch }, None, true).unwrap();
        let mut r = promptproto::LineReader::new(s.socket.try_clone().unwrap());
        assert_eq!(r.read_line().unwrap().unwrap().as_str(), "prompt");
        let mut h = promptproto::LineReader::new(s.host.take().unwrap());
        assert_eq!(h.read_line().unwrap().unwrap().as_str(), "host");
        assert!(s.child.wait().unwrap().success());
    }

    #[test]
    fn old_logs_are_pruned() {
        let dir = std::env::temp_dir().join(format!("rustytsc-logs-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..5 {
            std::fs::write(dir.join(format!("2026120{i}-x.log")), "").unwrap();
        }
        std::fs::write(dir.join("keep.txt"), "").unwrap();
        prune_logs(&dir, 2);
        let mut left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["20261203-x.log", "20261204-x.log", "keep.txt"]);
        // A running session's log stays, however old: a process holding the lock as the
        // session does (its stdout and stderr), then gone.
        let log = dir.join("20261201-x.log");
        let mut child = {
            let f = std::fs::OpenOptions::new().create(true).append(true).open(&log).unwrap();
            f.try_lock_shared().unwrap();
            // The command goes with this block, and its copy of the log with it.
            Command::new("/bin/bash").args(["-c", "read _"]).stdin(Stdio::piped()).stdout(f).spawn().unwrap()
        };
        prune_logs(&dir, 2);
        assert!(log.exists(), "the running session's log was removed");
        drop(child.stdin.take());
        child.wait().unwrap();
        prune_logs(&dir, 2);
        assert!(!log.exists(), "once it ended, its log goes");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
