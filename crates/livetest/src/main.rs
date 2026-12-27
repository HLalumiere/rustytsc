//! rustytsc's live test runner (see `docs/LIVE-TESTS.md`).
//!
//! `livetest run [--only A1,D2] [--area graphics] [--resume] [--force ID,...]`:
//! interactive, in a terminal. It asks for the host and credentials once, probes the
//! machine (`rustytsc-session --capabilities`), asks which monitors to use, then runs the
//! catalogue group by group (`docs/LIVE-TEST-GROUPS.md`). A group is a `[[session]]`'s
//! cases, which share one connection, or a case alone. It writes the group's `.rdp` file
//! from scratch and connects once; each case shows its steps and pass criteria, checks the
//! log, and asks for your verdict while the session keeps running. The last case of a
//! group is judged after the session ends. If a session ends early, the runner connects
//! again for the rest of its group. Cases whose needs aren't met are skipped with the
//! reason. Full results and logs go to `local/livetest/`; a copy without host or account
//! goes to `docs/live-results/<date>_<time>.md` and `.json`.
//!
//! `livetest run --unattended [--results-dir DIR] [--only …] [--area …]`: with no one
//! there (a smoke test, CI). Only the automatic cases that need no remote computer and no
//! hands run (`Case::runs_unattended`); nothing is asked and nothing reads the terminal.
//! Progress goes to stdout, the results to `DIR` (default `local/livetest/`), never to
//! `docs/live-results`. Monitors come from `RUSTYTSC_LIVE_MONITORS` (ids, comma-separated;
//! all when unset). It exits 1 if a case failed or the test server didn't start.
//! `RUSTYTSC_LIVE_PORT` moves the test server off 33890 (either kind of run), so a smoke
//! run can go on beside another; `RUSTYTSC_LIVE_VNC_PORT` moves the VNC one off 5975.
//!
//! `livetest check`: parse the catalogue and report problems (no connection).

mod cases;
mod sanitize;
mod testserver;

use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use cases::{Case, Catalogue, Target};
use panelproto::{ToRunner, ToSession};

const CATALOGUE: &str = "tests/live/cases.toml";
const WORK: &str = "local/livetest";
/// The launcher cases' settings folder (`XDG_CONFIG_HOME`): emptied at the start of each
/// run, so their remembered answers, recent computers and Default.rdp are the run's own
/// and never the user's.
const LAUNCHER_CONFIG: &str = "local/livetest/launcher-config";
/// The settings folders cases name with `config` (one under it each): emptied at the
/// start of each run too.
const CASE_CONFIGS: &str = "local/livetest/config";
/// The directory cases' `XDG_DATA_HOME`: emptied at the start of each run, the keyring
/// entry of the directory it held removed, so a run never touches the user's directory.
const DIRECTORY_DATA: &str = "local/livetest/directory-data";
const PUBLISHED: &str = "docs/live-results";

/// One case's outcome.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CaseResult {
    id: String,
    area: String,
    title: String,
    /// The shared session it ran in, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session: Option<String>,
    /// It ran against the test server, not the remote computer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    test_server: bool,
    /// `pass`, `fail` or `skip`.
    status: String,
    /// Why it was skipped (or your note).
    reason: Option<String>,
    note: Option<String>,
    checks: Vec<Check>,
    seconds: u64,
    cpu_percent: Option<f64>,
}

/// One automatic check on a case's log or exit.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Check {
    name: String,
    ok: bool,
    detail: String,
}

/// A whole run.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Run {
    /// `YYYY-MM-DD_HHMMSS`, local time (`_HHMM` in runs before 2026-12-01).
    stamp: String,
    /// The local time's offset from UTC when the run ended, e.g. `-05:00`.
    #[serde(default)]
    utc_offset: String,
    commit: String,
    capabilities: Vec<(String, bool, String)>,
    /// Chosen monitors, as `/l` lists them (sizes and positions only).
    monitors: Vec<String>,
    results: Vec<CaseResult>,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("check") => match Catalogue::load(Path::new(CATALOGUE)) {
            Ok(c) => {
                let count = |f: &dyn Fn(&Case) -> bool| c.cases.iter().filter(|x| f(x)).count();
                println!(
                    "{} cases in {} groups, all valid: {} on the test server, {} automatic, {} unattended",
                    c.cases.len(),
                    c.units().len(),
                    count(&|x| x.test_server),
                    count(&|x| x.auto),
                    count(&|x| x.runs_unattended() && c.unattended_blocker(x).is_none()),
                );
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        },
        Some("run") => match run(&args[1..]) {
            // An unattended run fails when a case failed; you read an interactive one.
            Ok(failed) => i32::from(failed > 0 && unattended()),
            Err(e) => {
                eprintln!("livetest: {e}");
                1
            }
        },
        _ => {
            eprintln!("usage: livetest run [--only IDS] [--area AREA] [--resume] [--force IDS] [--unattended [--results-dir DIR]] | livetest check");
            2
        }
    };
    std::process::exit(code);
}

/// Options for `run`.
#[derive(Default)]
struct Opts {
    only: Vec<String>,
    area: Option<String>,
    resume: bool,
    force: Vec<String>,
    unattended: bool,
    /// Where an unattended run writes its results.
    results_dir: Option<PathBuf>,
}

fn parse_opts(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts::default();
    let mut it = args.iter();
    let list = |v: Option<&String>| -> Result<Vec<String>, String> {
        Ok(v.ok_or("a value is missing")?.split(',').map(|s| s.trim().to_ascii_uppercase()).filter(|s| !s.is_empty()).collect())
    };
    while let Some(a) = it.next() {
        match a.as_str() {
            "--only" => o.only = list(it.next())?,
            "--force" => o.force = list(it.next())?,
            "--area" => o.area = Some(it.next().ok_or("--area needs a value")?.to_lowercase()),
            "--resume" => o.resume = true,
            "--unattended" => o.unattended = true,
            "--results-dir" => o.results_dir = Some(PathBuf::from(it.next().ok_or("--results-dir needs a folder")?)),
            other => match other.strip_prefix("--results-dir=") {
                Some(dir) => o.results_dir = Some(PathBuf::from(dir)),
                None => return Err(format!("unknown option {other}")),
            },
        }
    }
    if o.results_dir.is_some() && !o.unattended {
        return Err("--results-dir is for --unattended".into());
    }
    if o.unattended && o.resume {
        return Err("--resume asks nothing of an unattended run: leave it out".into());
    }
    Ok(o)
}

/// An error naming what `--only` and `--force` list that is no case: left out in silence,
/// a mistyped id would pass for a case that ran.
fn known_ids(catalogue: &Catalogue, opts: &Opts) -> Result<(), String> {
    for (option, ids) in [("--only", &opts.only), ("--force", &opts.force)] {
        let unknown: Vec<&str> = ids.iter().filter(|id| !catalogue.cases.iter().any(|c| c.id.eq_ignore_ascii_case(id))).map(String::as_str).collect();
        if !unknown.is_empty() {
            return Err(format!("{option}: no case named {}", unknown.join(", ")));
        }
    }
    Ok(())
}

/// An error naming what the cases require that no capability is called: skipped for it, a
/// case with a mistyped `requires` would never run and nothing would say so. (A `vnc-`
/// kind's name is checked with the catalogue.)
fn known_requirements<'a>(cases: impl IntoIterator<Item = &'a Case>, caps: &[(String, bool, String)]) -> Result<(), String> {
    for case in cases {
        if let Some(r) = case.requires.iter().find(|r| !r.starts_with("vnc-") && !caps.iter().any(|(n, _, _)| n == *r)) {
            return Err(format!("case {} requires {r:?}, which no capability is named (rustytsc-session --capabilities, or the runner's own)", case.id));
        }
    }
    Ok(())
}

/// Set once, by `run --unattended`: say() prints, ask() refuses.
static UNATTENDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn unattended() -> bool {
    UNATTENDED.load(std::sync::atomic::Ordering::Relaxed)
}

// ---------------------------------------------------------------------------------------
// Terminal

/// The controlling terminal: prompts go there even when output is captured.
fn tty() -> Result<std::fs::File, String> {
    std::fs::OpenOptions::new().read(true).write(true).open("/dev/tty").map_err(|e| format!("no terminal: {e}"))
}

/// Ask a question; `echo` false hides the answer (passwords). Anything typed before the
/// question showed (a stray Enter while a session ran) is dropped first.
/// While it reads, IUTF8 is on so Backspace erases a whole UTF-8 character (terminals
/// under WSL start with it off and would erase one byte of an accented letter); a line
/// that still isn't valid UTF-8 is asked again.
fn ask(label: &str, echo: bool) -> Result<String, String> {
    ask_wiped(label, echo).map(|a| a.to_string())
}

/// [`ask`], for a password: the answer, and every copy made of it on the way, is wiped
/// once dropped.
fn ask_wiped(label: &str, echo: bool) -> Result<Zeroizing<String>, String> {
    use std::os::fd::AsRawFd;
    if unattended() {
        return Err(format!("an unattended run can't ask {:?}", label.trim()));
    }
    let mut t = tty()?;
    let fd = t.as_raw_fd();
    unsafe { libc::tcflush(fd, libc::TCIFLUSH) };
    let mut reader = tty()?;
    loop {
        let _ = write!(t, "{label}");
        let _ = t.flush();
        // Safety: termios is plain data, filled by tcgetattr before use; the saved
        // settings are put back right after the read.
        let mut saved: libc::termios = unsafe { std::mem::zeroed() };
        let have = unsafe { libc::tcgetattr(fd, &mut saved) } == 0;
        if have {
            let mut m = saved;
            m.c_iflag |= libc::IUTF8;
            if !echo {
                m.c_lflag &= !libc::ECHO;
            }
            unsafe { libc::tcsetattr(fd, libc::TCSANOW, &m) };
        }
        let r = read_line(&mut reader);
        if have {
            unsafe { libc::tcsetattr(fd, libc::TCSANOW, &saved) };
        }
        if !echo {
            let _ = writeln!(t);
        }
        let mut bytes = r.map_err(|e| e.to_string())?;
        // Moved, not copied, into the string (and back out if it isn't text).
        match String::from_utf8(std::mem::take(&mut *bytes)) {
            Ok(line) => return Ok(Zeroizing::new(line)),
            Err(e) => {
                drop(Zeroizing::new(e.into_bytes()));
                let _ = writeln!(t, "That wasn't valid text (part of a character left after erasing?). Type it again.");
            }
        }
    }
}

/// One line from `from`, without its line end, in a buffer wiped when dropped. Read a
/// byte at a time, with no reader's buffer to keep a copy, into room made up front; a
/// longer line moves to a bigger buffer, and the one it leaves is wiped too.
fn read_line(from: &mut impl Read) -> std::io::Result<Zeroizing<Vec<u8>>> {
    let mut line = Zeroizing::new(Vec::with_capacity(1024));
    let mut byte = Zeroizing::new([0u8; 1]);
    loop {
        match from.read(&mut *byte) {
            Ok(0) => break,
            Ok(_) if byte[0] == b'\n' => break,
            Ok(_) => {
                if line.len() == line.capacity() {
                    let mut bigger = Zeroizing::new(Vec::with_capacity(2 * line.capacity()));
                    bigger.extend_from_slice(&line);
                    line = bigger;
                }
                line.push(byte[0]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    while line.last() == Some(&b'\r') {
        line.pop();
    }
    Ok(line)
}

/// Show `text` in the terminal; an unattended run prints it on stdout.
fn say(text: &str) {
    if unattended() {
        println!("{text}");
        return;
    }
    if let Ok(mut t) = tty() {
        let _ = writeln!(t, "{text}");
    }
}

// ---------------------------------------------------------------------------------------
// The machine

/// Where the session binaries are.
fn binary(build: &str) -> PathBuf {
    let var = |name| std::env::var(name).ok().filter(|v: &String| !v.is_empty());
    binary_in(build, &var("HOME").unwrap_or_default(), var("CARGO_TARGET_DIR"), var("RUSTYTSC_SYSTEM_TARGET_DIR"))
}

/// [`binary`] from its environment: the debug and release builds in the target folder
/// (`CARGO_TARGET_DIR`, else `~/.cache/rustytsc/target`); the `--features system` build in
/// a folder of its own (the same binary, built otherwise): `RUSTYTSC_SYSTEM_TARGET_DIR`,
/// else the target folder's name with `-system` (`~/.cache/rustytsc/target-system`).
fn binary_in(build: &str, home: &str, target: Option<String>, system: Option<String>) -> PathBuf {
    let target = target.unwrap_or_else(|| format!("{home}/.cache/rustytsc/target"));
    match build {
        "release" => PathBuf::from(format!("{target}/release/rustytsc-session")),
        "system" => PathBuf::from(format!("{}/debug/rustytsc-session", system.unwrap_or_else(|| format!("{}-system", target.trim_end_matches('/'))))),
        _ => PathBuf::from(format!("{target}/debug/rustytsc-session")),
    }
}

/// The launcher (`rustytsc`), next to the debug session.
fn launcher_binary() -> PathBuf {
    binary("debug").with_file_name("rustytsc")
}

/// The newest source file under `dirs` (from the repository's root) changed after
/// `bin` was built, if any.
fn older_than_sources(bin: &Path, dirs: &[&str]) -> Option<String> {
    let built = std::fs::metadata(bin).and_then(|m| m.modified()).ok()?;
    let mut stack: Vec<PathBuf> = dirs.iter().map(PathBuf::from).collect();
    let mut newest: Option<(std::time::SystemTime, PathBuf)> = None;
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let path = e.path();
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(path),
                Ok(_) if path.extension().is_some_and(|x| x == "rs") => {
                    if let Ok(m) = e.metadata().and_then(|m| m.modified()) {
                        if newest.as_ref().is_none_or(|(t, _)| m > *t) {
                            newest = Some((m, path));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    newest.filter(|(t, _)| *t > built).map(|(_, p)| p.display().to_string())
}

/// `--capabilities` from the session, plus the runner's own.
fn capabilities(monitors: usize, gateway: bool, usb: Option<&str>) -> Result<Vec<(String, bool, String)>, String> {
    let out = Command::new(binary("debug")).arg("--capabilities").stderr(Stdio::null()).output().map_err(|e| format!("rustytsc-session --capabilities: {e} (build it first)"))?;
    let mut caps: Vec<(String, bool, String)> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let rest = l.strip_prefix("capability ")?;
            let (name, rest) = rest.split_once(": ")?;
            let (yes, why) = rest.split_once(' ').unwrap_or((rest, ""));
            Some((name.to_string(), yes == "yes", why.strip_prefix('(').and_then(|w| w.strip_suffix(')')).unwrap_or(why).to_string()))
        })
        .collect();
    let has = |name: &str| caps.iter().any(|(n, ok, _)| n == name && *ok);
    let gpu_decode = has("decode-cuda") || has("decode-vaapi");
    caps.push(("gpu-decode".into(), gpu_decode, if gpu_decode { "NVDEC or VA-API".into() } else { "neither NVDEC nor VA-API opens".into() }));
    let release = binary("release").exists();
    caps.push(("release-build".into(), release, if release { "built".into() } else { "not built (scripts/cargo.sh build --release -p rustytsc-session)".into() }));
    let system = binary("system").exists();
    caps.push(("system-freerdp".into(), system, if system { "the --features system build is there".into() } else { "no --features system build (needs FreeRDP 3 from the system)".into() }));
    // A launcher older than its sources would test old code (it happened: a session
    // speaking a newer host protocol than the launcher).
    let launcher_stale = older_than_sources(&launcher_binary(), &["crates/launcher/src", "crates/hostproto/src", "crates/promptproto/src"]);
    let launcher = launcher_binary().exists() && launcher_stale.is_none();
    caps.push((
        "launcher".into(),
        launcher,
        match (launcher_binary().exists(), launcher_stale) {
            (false, _) => "not built (scripts/cargo.sh build -p rustytsc)".into(),
            (true, Some(f)) => format!("older than {f}: rebuild it (scripts/cargo.sh build -p rustytsc)"),
            (true, None) => "built".into(),
        },
    ));
    if let Some(f) = older_than_sources(&binary("debug"), &["crates/session/src", "crates/hostproto/src", "crates/promptproto/src"]) {
        eprintln!("warning: the debug session is older than {f}: rebuild it (scripts/cargo.sh build -p rustytsc-session)");
    }
    caps.push(("gateway".into(), gateway, if gateway { "a gateway was entered".into() } else { "no gateway entered".into() }));
    caps.push(("monitors2".into(), monitors >= 2, format!("{monitors} monitor(s) selected")));
    caps.push(("monitors3".into(), monitors >= 3, format!("{monitors} monitor(s) selected")));
    // Local print queues (only how many: their names stay out of the results).
    let queues = Command::new("lpstat").arg("-e").stderr(Stdio::null()).output().ok().map_or(0, |o| String::from_utf8_lossy(&o.stdout).lines().filter(|l| !l.trim().is_empty()).count());
    caps.push((
        "printers".into(),
        queues > 0,
        if queues > 0 { format!("{queues} CUPS printer(s)") } else { "no CUPS printer (install cups and printer-driver-cups-pdf)".into() },
    ));
    // A camera (Video4Linux), and a USB device that isn't a hub (only whether: no names).
    let camera = std::fs::read_dir("/dev").map(|d| d.flatten().any(|e| e.file_name().to_string_lossy().starts_with("video"))).unwrap_or(false);
    caps.push(("camera".into(), camera, if camera { "a /dev/video device".into() } else { "no /dev/video device (on WSL: usbipd attach --wsl)".into() }));
    caps.push((
        "usb-device".into(),
        usb.is_some(),
        match usb {
            // Not which one: this text is published.
            Some(_) => "a USB device for L3 to share".into(),
            None => "no USB device besides input, storage, hubs and smart cards (on WSL: usbipd attach --wsl)".into(),
        },
    ));
    caps.push(("not-built".into(), false, "not built yet".into()));
    Ok(caps)
}

/// USB classes L3 must never take from you: HID (keyboards, mice), storage, hubs, smart
/// cards, wireless adapters (Bluetooth). A device named by its ID is shared whatever its
/// class.
const NOT_FOR_L3: [&str; 5] = ["03", "08", "09", "0b", "e0"];

/// `vid:pid` of the first USB device here with none of [`NOT_FOR_L3`]'s classes, on the
/// device or any interface, for `{usb_device}`.
fn usb_device() -> Option<String> {
    usb_devices().into_iter().find(|(_, classes)| !classes.iter().any(|c| NOT_FOR_L3.contains(&c.as_str()))).map(|(id, _)| id)
}

/// Every USB device here (sysfs), by its place: `vid:pid`, and the classes of the device
/// and its interfaces.
fn usb_devices() -> Vec<(String, Vec<String>)> {
    let Ok(dir) = std::fs::read_dir("/sys/bus/usb/devices") else { return Vec::new() };
    let mut found: Vec<(String, String, Vec<String>)> = dir
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let p = e.path();
            let read = |p: &std::path::Path, f: &str| std::fs::read_to_string(p.join(f)).ok().map(|s| s.trim().to_ascii_lowercase());
            let mut classes = vec![read(&p, "bDeviceClass")?];
            for i in std::fs::read_dir(&p).ok()?.flatten() {
                if i.file_name().to_string_lossy().starts_with(&format!("{name}:")) {
                    classes.extend(read(&i.path(), "bInterfaceClass"));
                }
            }
            Some((name, format!("{}:{}", read(&p, "idVendor")?, read(&p, "idProduct")?), classes))
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, id, classes)| (id, classes)).collect()
}

/// `/l`'s lines.
fn monitor_list() -> Result<Vec<String>, String> {
    let out = Command::new(binary("debug")).arg("/l").stderr(Stdio::null()).output().map_err(|e| format!("rustytsc-session /l: {e}"))?;
    Ok(String::from_utf8_lossy(&out.stdout).lines().map(str::to_string).filter(|l| !l.trim().is_empty()).collect())
}

fn commit() -> String {
    Command::new("git").args(["rev-parse", "--short", "HEAD"]).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

/// Local `YYYY-MM-DD_HHMMSS`: with seconds, so two short runs in the same minute don't
/// write over each other's results.
fn stamp() -> String {
    date("+%Y-%m-%d_%H%M%S")
}

/// The local offset from UTC, `-05:00`.
fn utc_offset() -> String {
    date("+%:z")
}

/// `date` with `format`, in the local time zone.
fn date(format: &str) -> String {
    let out = Command::new("date").arg(format).output().ok();
    out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_else(|| "unknown".into())
}

// ---------------------------------------------------------------------------------------
// Running one case

/// A child's CPU time so far, in clock ticks.
fn cpu_ticks(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after = stat.rsplit_once(')')?.1;
    let f: Vec<&str> = after.split_whitespace().collect();
    Some(f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?)
}

/// A launched session: its process, the threads copying its output to the log, and the
/// test panel's pipes (none for a case without a window, like `/l`).
struct Running {
    child: std::process::Child,
    pumps: Vec<std::thread::JoinHandle<()>>,
    /// To the panel ([`ToSession`] lines).
    panel_out: Option<std::fs::File>,
    /// From the panel ([`ToRunner`] lines), and what's been read of a line so far.
    panel_in: Option<std::fs::File>,
    panel_buf: Vec<u8>,
    /// The session a killed app left running (`kill = "app"`), ended with the case.
    orphan: Option<i32>,
}

/// What came in while waiting on a case.
enum Input {
    Panel(ToRunner),
    /// A line typed in the runner's terminal.
    Line(String),
    /// The session ended.
    Ended(std::process::ExitStatus),
}

impl Running {
    /// Tell the panel something (ignored if the session is gone).
    fn tell(&mut self, m: &ToSession) {
        if let Some(out) = self.panel_out.as_mut() {
            let _ = out.write_all(m.encode().as_bytes());
            let _ = out.flush();
        }
    }

    /// Wait for a panel click, a line in the terminal, or the end of the session.
    fn input(&mut self) -> Result<Input, String> {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;
        // Non-blocking: the session reads this terminal too (its certificate question),
        // and may take a line first. A blocking read then waited for the next line and
        // missed the panel's Done.
        let mut tty = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open("/dev/tty")
            .map_err(|e| format!("no terminal: {e}"))?;
        unsafe { libc::tcflush(tty.as_raw_fd(), libc::TCIFLUSH) };
        let mut typed = Vec::new();
        loop {
            if let Some(m) = self.panel_line() {
                return Ok(Input::Panel(m));
            }
            if let Some(status) = self.ended() {
                return Ok(Input::Ended(status));
            }
            let mut fds = vec![libc::pollfd { fd: tty.as_raw_fd(), events: libc::POLLIN, revents: 0 }];
            if let Some(p) = &self.panel_in {
                fds.push(libc::pollfd { fd: p.as_raw_fd(), events: libc::POLLIN, revents: 0 });
            }
            let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 200) };
            if n <= 0 {
                continue;
            }
            if fds[0].revents & libc::POLLIN != 0 {
                let mut chunk = [0u8; 512];
                match tty.read(&mut chunk) {
                    Ok(0) => return Ok(Input::Line(String::from_utf8_lossy(&typed).trim().to_string())),
                    Ok(got) => {
                        typed.extend_from_slice(&chunk[..got]);
                        if let Some(end) = typed.iter().position(|&b| b == b'\n') {
                            return Ok(Input::Line(String::from_utf8_lossy(&typed[..end]).trim().to_string()));
                        }
                    }
                    // Taken by the session before us.
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e.to_string()),
                }
            }
            if fds.len() > 1 && fds[1].revents & (libc::POLLIN | libc::POLLHUP) != 0 {
                let mut chunk = [0u8; 512];
                let got = self.panel_in.as_mut().map_or(0, |p| p.read(&mut chunk).unwrap_or(0));
                if got == 0 {
                    self.panel_in = None; // closed: the session is ending
                } else {
                    self.panel_buf.extend_from_slice(&chunk[..got]);
                }
            }
        }
    }

    /// A whole message from the panel, if one has come in.
    fn panel_line(&mut self) -> Option<ToRunner> {
        while let Some(end) = self.panel_buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.panel_buf.drain(..=end).collect();
            if let Some(m) = ToRunner::decode(&String::from_utf8_lossy(&line)) {
                return Some(m);
            }
        }
        None
    }

    /// Ask the session to disconnect (as closing its window does) and wait up to `limit`;
    /// stop it if it doesn't go. Returns how it ended, unless it had to be stopped.
    fn close(&mut self, limit: Duration) -> Option<std::process::ExitStatus> {
        self.tell(&ToSession::Close);
        let t0 = Instant::now();
        while t0.elapsed() < limit {
            if let Some(s) = self.ended() {
                return Some(s);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        self.stop();
        None
    }

    fn join(&mut self) {
        for p in self.pumps.drain(..) {
            let _ = p.join();
        }
    }

    /// How the session ended, once it has, without waiting.
    fn ended(&mut self) -> Option<std::process::ExitStatus> {
        let status = self.child.try_wait().ok().flatten()?;
        self.join();
        Some(status)
    }

    /// `kill = "app"` or `"session"`: SIGKILL to the app (the runner's child) or to its
    /// first session (its pid from the app's log), noted in the log.
    fn kill_part(&mut self, what: &str, text: &str, log: &Path) {
        let session = session_pid(text);
        let (name, pid) = if what == "app" { ("the app", Some(self.child.id() as i32)) } else { ("session 1", session) };
        let note = match pid {
            Some(p) => {
                // SAFETY: a signal to a process of this case.
                unsafe { libc::kill(p, libc::SIGKILL) };
                if what == "app" {
                    self.orphan = session;
                }
                format!("runner: killed {name} (pid {p})")
            }
            None => format!("runner: couldn't kill {name}: no pid in the log"),
        };
        if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(log) {
            use std::io::Write;
            let _ = writeln!(f, "{note}");
        }
    }

    /// End the session a killed app left: Close over its panel, then Ctrl+C, then a kill.
    fn end_orphan(&mut self) {
        let Some(pid) = self.orphan.take() else { return };
        self.tell(&ToSession::Close);
        for (signal, wait) in [(None, 15), (Some(libc::SIGINT), 5), (Some(libc::SIGKILL), 1)] {
            if let Some(s) = signal {
                // SAFETY: as in kill_part.
                unsafe { libc::kill(pid, s) };
            }
            let t0 = Instant::now();
            while alive(pid) && t0.elapsed() < Duration::from_secs(wait) {
                std::thread::sleep(Duration::from_millis(100));
            }
            if !alive(pid) {
                return;
            }
        }
    }

    /// Wait for the session to end.
    fn wait(&mut self) -> Option<std::process::ExitStatus> {
        let status = self.child.wait().ok();
        self.join();
        status
    }

    /// Whether our child still runs. (Once it has been waited for, its pid may be
    /// another process's.)
    fn runs(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// End the session (Ctrl+C, then a kill if it doesn't go within 5 s), and what it
    /// started: a launcher that ends by a signal leaves its sessions running, with our
    /// pipes open, and join() would wait for them.
    fn stop(&mut self) {
        let mut started = Vec::new();
        if self.runs() {
            let pid = self.child.id() as i32;
            started = descendants(pid);
            for p in std::iter::once(pid).chain(started.iter().filter(|p| p.runs()).map(|p| p.pid)) {
                // SAFETY: a signal to processes of this case.
                unsafe { libc::kill(p, libc::SIGINT) };
            }
        }
        let t0 = Instant::now();
        while (self.runs() || started.iter().any(Process::runs)) && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(100));
        }
        self.kill(started);
    }

    /// SIGKILL to what still runs of the child, what it started and `more`; then the
    /// output's end.
    fn kill(&mut self, more: Vec<Process>) {
        let mut started = more;
        if self.runs() {
            started.extend(descendants(self.child.id() as i32));
            let _ = self.child.kill();
        }
        for p in started.iter().filter(|p| p.runs()) {
            // SAFETY: a signal to a process of this case.
            unsafe { libc::kill(p.pid, libc::SIGKILL) };
        }
        let _ = self.child.wait();
        self.join();
        // Its pipes close a moment before a killed process is gone.
        let t0 = Instant::now();
        while started.iter().any(Process::runs) && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// A process that isn't our child, told from a later one with its pid by when it started.
struct Process {
    pid: i32,
    started: u64,
}

impl Process {
    fn runs(&self) -> bool {
        parent_and_start(self.pid).is_some_and(|(_, started)| started == self.started) && alive(self.pid)
    }
}

/// A process's parent and start time (`/proc/PID/stat`).
fn parent_and_start(pid: i32) -> Option<(i32, u64)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let f: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    Some((f.get(1)?.parse().ok()?, f.get(19)?.parse().ok()?))
}

/// What `pid` started and still runs, and what those did.
fn descendants(pid: i32) -> Vec<Process> {
    let all: Vec<(i32, i32, u64)> = std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok())
        .filter_map(|p| parent_and_start(p).map(|(parent, started)| (p, parent, started)))
        .collect();
    let mut out: Vec<Process> = Vec::new();
    let mut parents = vec![pid];
    while let Some(parent) = parents.pop() {
        for &(p, _, started) in all.iter().filter(|(_, of, _)| *of == parent) {
            out.push(Process { pid: p, started });
            parents.push(p);
        }
    }
    out
}

/// The first session's pid, from the app's `session 1: started … (pid N)`.
fn session_pid(text: &str) -> Option<i32> {
    let line = text.lines().find(|l| l.starts_with("session 1: started "))?;
    line.rsplit_once("(pid ")?.1.trim_end_matches(')').trim().parse().ok()
}

/// Whether a process that isn't our child (a killed app's session) still runs. A zombie
/// doesn't count: the session's parent died, so init reaps it, but not at once.
fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks.
    let exists = unsafe { libc::kill(pid, 0) } == 0;
    exists && !std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| s.rsplit_once(')').is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')))
}

/// "exit 0", "exit 1" or "killed by signal 11".
fn describe(status: &std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    match (status.code(), status.signal()) {
        (Some(c), _) => format!("exit {c}"),
        (None, Some(sig)) => format!("killed by signal {sig}"),
        _ => "ended".into(),
    }
}

/// The last few lines of `window` that aren't FreeRDP's INFO or DEBUG chatter.
fn last_lines(window: &str, n: usize) -> Vec<&str> {
    let mut v: Vec<&str> = window.lines().filter(|l| !l.trim().is_empty() && !l.contains("[INFO]") && !l.contains("[DEBUG]")).collect();
    let skip = v.len().saturating_sub(n);
    v.drain(..skip);
    v
}

/// The session's line once the server has signed it in (our own, so it shows whatever
/// FreeRDP's log levels are).
const SIGNED_IN: &str = "signed in to the remote computer";

/// Wait until the session has signed in and every line `case` requires is in `log` (then
/// 3 s more, for late lines), the session ends, or `limit` passes. Returns how it ended,
/// if it did.
///
/// With `kill`, the runner kills that part once the app says the session connected, and
/// waits for the lines after that; a killed app's end doesn't count.
fn wait_for_lines(r: &mut Running, case: &Case, log: &Path, limit: Duration) -> Option<std::process::ExitStatus> {
    let t0 = Instant::now();
    let mut seen: Option<Instant> = None;
    let mut killed = case.kill.is_none();
    loop {
        let app_killed = killed && case.kill.as_deref() == Some("app");
        if !app_killed {
            if let Some(status) = r.ended() {
                return Some(status);
            }
        }
        if seen.is_none() {
            let text = String::from_utf8_lossy(&std::fs::read(log).unwrap_or_default()).into_owned();
            if !killed && text.contains("session 1: connected") {
                r.kill_part(case.kill.as_deref().unwrap_or_default(), &text, log);
                killed = true;
                continue;
            }
            if killed && text.contains(SIGNED_IN) && case.require_log.iter().all(|w| text.contains(w.as_str())) {
                seen = Some(Instant::now());
            }
        }
        if seen.is_some_and(|t| t.elapsed() >= Duration::from_secs(3)) || t0.elapsed() >= limit {
            return None;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(pid) = self.orphan.take() {
            // SAFETY: as in kill_part.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        self.kill(Vec::new());
    }
}

/// Remove the last run's throwaway directory and its key in the keyring.
fn forget_directory() {
    let file = Path::new(DIRECTORY_DATA).join("rustytsc/connections.rtd");
    if let Ok(bytes) = std::fs::read(&file) {
        if let Ok((h, _)) = directory::format::parse_header(&bytes) {
            let _ = directory::Secrets::clear(&directory::keyring::Keyring, &h.id);
        }
    }
    let _ = std::fs::remove_dir_all(DIRECTORY_DATA);
}

/// The settings folder (`XDG_CONFIG_HOME`, absolute) a case's launcher or session gets:
/// its own (`config`), else the launcher cases' shared one; `None` for a session that
/// keeps the runner's.
fn settings_folder(case: &Case) -> Option<PathBuf> {
    let rel = match (&case.config, case.launcher) {
        (Some(name), _) => Path::new(CASE_CONFIGS).join(name),
        (None, true) => PathBuf::from(LAUNCHER_CONFIG),
        (None, false) => return None,
    };
    Some(std::env::current_dir().map(|d| d.join(&rel)).unwrap_or(rel))
}

/// The case's extra environment. A folder it names for the XDG variables is written
/// relative to the repository and passed absolute: the launcher ignores a relative one
/// (the XDG specification says to) and would use the user's own connections instead.
fn environment(case: &Case) -> Vec<(String, PathBuf)> {
    let here = std::env::current_dir().unwrap_or_default();
    let mut env: Vec<(String, PathBuf)> = case.env.iter().map(|(k, v)| (k.clone(), if k.starts_with("XDG_") && !v.is_empty() { here.join(v) } else { PathBuf::from(v) })).collect();
    // The case's own data folder has no icons: rustytsc's, installed for this user only,
    // stays found in the usual one.
    if case.env.contains_key("XDG_DATA_HOME") && !case.env.contains_key("XDG_DATA_DIRS") {
        if let Some(usual) = rdpfile::folders::xdg("XDG_DATA_HOME", ".local/share") {
            let others = std::env::var("XDG_DATA_DIRS").ok().filter(|d| !d.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
            env.push(("XDG_DATA_DIRS".into(), format!("{}:{others}", usual.display()).into()));
        }
    }
    env
}

/// Run a launcher case's `before` command, its output added to the case's log.
fn prepare(case: &Case, target: &Target, file: &Path, log: &Path) -> Result<(), String> {
    use std::io::Write;
    let args: Vec<String> = case.before.iter().map(|a| target.fill(a).replace("{file}", &file.to_string_lossy())).collect();
    let config = settings_folder(case).ok_or("a preparation is for launcher cases")?;
    let out = Command::new(launcher_binary()).args(&args).envs(environment(case)).env("XDG_CONFIG_HOME", config).stdin(Stdio::null()).output().map_err(|e| format!("couldn't run the case's preparation: {e}"))?;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
        let _ = writeln!(f, "before: rustytsc {}", args.join(" "));
        let _ = f.write_all(&out.stdout);
        let _ = f.write_all(&out.stderr);
    }
    if !out.status.success() {
        return Err(format!("the case's preparation (rustytsc {}) failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(())
}

/// Launch `case`'s setup, its output appended to `log` (not shown: the session's prompts
/// use the terminal directly).
fn launch(case: &Case, target: &Target, file: &Path, log: &Path, account: &str, password: &str) -> Result<Running, String> {
    let mut cmd = if case.launcher {
        let mut c = Command::new(launcher_binary());
        c.arg(format!("--session-binary={}", binary(&case.build).display())).arg("--session-output=inherit");
        if !case.shared_instance {
            c.arg("--new-instance");
        }
        c
    } else {
        Command::new(binary(&case.build))
    };
    let config = settings_folder(case);
    if let Some(dir) = &config {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        cmd.env("XDG_CONFIG_HOME", dir);
    }
    if case.launcher && !case.before.is_empty() {
        prepare(case, target, file, log)?;
    }
    if case.no_connect {
        cmd.args(case.args(target));
    } else {
        cmd.arg(file).args(case.args(target));
        if !case.consent {
            cmd.arg("--connect-untrusted");
        }
    }
    if let (true, Some((fingerprint, pem))) = (case.test_server, &target.server_certificate) {
        if let (true, Some(dir)) = (case.launcher, &config) {
            // The launcher's own config folder: its sessions find the certificate in
            // FreeRDP's store there, imported entries included (an import drops a file's
            // accepted certificates).
            let store = dir.join("freerdp/server");
            let name = store.join(format!("{}.pem", target.host.replace(':', "_")));
            if case.certificate_question {
                let _ = std::fs::remove_file(&name);
            } else {
                std::fs::create_dir_all(&store).and_then(|_| std::fs::write(&name, pem)).map_err(|e| format!("{}: {e}", name.display()))?;
            }
        } else if !case.certificate_question && !case.no_connect {
            cmd.arg(format!("--cert-fingerprint={fingerprint}"));
        }
    }
    cmd.envs(environment(case)).stdout(Stdio::piped()).stderr(Stdio::piped());
    // The runner answers the session's terminal questions: a terminal of its own.
    let tty = if case.answers.is_empty() { None } else { Some(pty()?) };
    if tty.is_none() && unattended() {
        // No one to answer: no terminal at all, so a question the case didn't expect
        // fails at once, as it does in CI, instead of waiting on the terminal it was run from.
        cmd.stdin(Stdio::null());
        // SAFETY: setsid only, between fork and exec.
        unsafe {
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(|| if libc::setsid() < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
        }
    }
    if let Some((_, slave)) = &tty {
        let slave = std::os::fd::AsRawFd::as_raw_fd(slave);
        // SAFETY: setsid, ioctl and dup2 only, between fork and exec.
        unsafe {
            use std::os::unix::process::CommandExt;
            // Also its stdin, so the terminal stays open in the session: with no
            // descriptor on it, the runner's side would end at once and hang it up.
            cmd.pre_exec(move || {
                if libc::setsid() < 0 || libc::ioctl(slave, libc::TIOCSCTTY, 0) < 0 || libc::dup2(slave, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    // Descriptors for the child: (ours, the number it gets there). Ours are closed after
    // the spawn; every pipe is close-on-exec, so only the dup'd copies reach the session.
    let mut give: Vec<(i32, i32)> = Vec::new();
    let pipe = || -> Result<(i32, i32), String> {
        let mut fds = [0i32; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return Err("pipe failed".into());
        }
        Ok((fds[0], fds[1]))
    };
    // Credentials through a pipe on descriptor 3 (read once by the session).
    if matches!(case.credentials.as_str(), "normal" | "wrong-first" | "wrong-then-right") {
        let (r, w) = pipe()?;
        // VNC's own sign-in reads a password's first eight characters: the wrong part first.
        let wrong = Zeroizing::new(if case.is_vnc() { format!("wrong-{password}") } else { format!("{password}-wrong") });
        let payload = Zeroizing::new(match case.credentials.as_str() {
            "wrong-first" => format!("{account}\n{}\n", wrong.as_str()),
            "wrong-then-right" => format!("{account}\n{}\n{account}\n{password}\n", wrong.as_str()),
            _ => format!("{account}\n{password}\n"),
        });
        let n = unsafe { libc::write(w, payload.as_ptr().cast(), payload.len()) };
        unsafe { libc::close(w) };
        if n != payload.len() as isize {
            unsafe { libc::close(r) };
            return Err("writing the credentials pipe failed".into());
        }
        cmd.arg("--credentials-fd=3");
        give.push((r, 3));
    }
    // The test panel: our commands on 4, its replies on 5.
    let mut panel = None;
    if !case.no_connect {
        let (cmd_r, cmd_w) = pipe()?;
        let (rep_r, rep_w) = pipe()?;
        cmd.arg(format!("{}=4,5", panelproto::OPTION));
        give.push((cmd_r, 4));
        give.push((rep_w, 5));
        use std::os::fd::FromRawFd;
        panel = Some(unsafe { (std::fs::File::from_raw_fd(cmd_w), std::fs::File::from_raw_fd(rep_r)) });
    }
    if !give.is_empty() {
        let fds = give.clone();
        unsafe {
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(move || {
                // First out of the way (above 10), then into place: a source may already
                // sit on another's target number.
                let mut high = Vec::with_capacity(fds.len());
                for &(src, dst) in &fds {
                    let h = libc::fcntl(src, libc::F_DUPFD_CLOEXEC, 10);
                    if h < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    high.push((h, dst));
                }
                for (h, dst) in high {
                    if libc::dup2(h, dst) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
    }
    let spawned = cmd.spawn();
    for (fd, _) in give {
        unsafe { libc::close(fd) };
    }
    // Only the session keeps the terminal's other end: the runner sees it close.
    let tty = tty.map(|(master, _slave)| master);
    let mut child = spawned.map_err(|e| format!("{}: {e}", binary(&case.build).display()))?;
    // The run goes on after a case that couldn't start: none of its program stays behind.
    let out = match std::fs::OpenOptions::new().create(true).append(true).open(log) {
        Ok(f) => f,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{}: {e}", log.display()));
        }
    };
    let file = Arc::new(Mutex::new(out));
    let mut pumps = Vec::new();
    for stream in [child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>)].into_iter().flatten() {
        let file = file.clone();
        pumps.push(std::thread::spawn(move || {
            let mut r = std::io::BufReader::new(stream);
            let mut line = Vec::new();
            while r.read_until(b'\n', &mut line).unwrap_or(0) > 0 {
                if let Ok(mut f) = file.lock() {
                    let _ = f.write_all(&line);
                }
                line.clear();
            }
        }));
    }
    if let Some(master) = tty {
        let file = file.clone();
        let answers = case.answers.clone();
        pumps.push(std::thread::spawn(move || answer(master, &answers, &file)));
    }
    let (panel_out, panel_in) = match panel {
        Some((o, i)) => (Some(o), Some(i)),
        None => (None, None),
    };
    Ok(Running { child, pumps, panel_out, panel_in, panel_buf: Vec::new(), orphan: None })
}

/// A new terminal (master, slave), both close-on-exec.
fn pty() -> Result<(std::os::fd::OwnedFd, std::os::fd::OwnedFd), String> {
    use std::os::fd::FromRawFd;
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: openpty fills in two descriptors we then own.
    if unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null(), std::ptr::null()) } < 0 {
        return Err(format!("openpty: {}", std::io::Error::last_os_error()));
    }
    for fd in [master, slave] {
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    Ok(unsafe { (std::os::fd::OwnedFd::from_raw_fd(master), std::os::fd::OwnedFd::from_raw_fd(slave)) })
}

/// Read the session's terminal into its log (`tty:` lines) and type each answer once its
/// question shows, whatever their order (each once). Ends when the session's side closes.
fn answer(master: std::os::fd::OwnedFd, answers: &[(String, String)], log: &Mutex<std::fs::File>) {
    let mut r = std::fs::File::from(master);
    let Ok(mut w) = r.try_clone() else { return };
    let write_log = |text: &str| {
        if let Ok(mut f) = log.lock() {
            let _ = f.write_all(text.as_bytes());
        }
    };
    let (mut line, mut since, mut used) = (String::new(), String::new(), vec![false; answers.len()]);
    let mut buf = [0u8; 1024];
    while let Ok(n @ 1..) = r.read(&mut buf) {
        let text = String::from_utf8_lossy(&buf[..n]).into_owned();
        since.push_str(&text);
        for c in text.chars() {
            match c {
                '\n' => write_log(&format!("tty: {}\n", std::mem::take(&mut line))),
                '\r' => {}
                c => line.push(c),
            }
        }
        if let Some(i) = (0..answers.len()).find(|&i| !used[i] && since.contains(answers[i].0.as_str())) {
            let reply = &answers[i].1;
            write_log(&format!("tty: {} [the runner typed {reply:?}]\n", std::mem::take(&mut line).trim_end()));
            since.clear();
            used[i] = true;
            let _ = w.write_all(format!("{reply}\n").as_bytes());
        }
    }
    if !line.is_empty() {
        write_log(&format!("tty: {line}\n"));
    }
}

/// Sample `pid`'s CPU for 15 s, as a share of one core.
fn sample_cpu(pid: u32) -> Result<Option<f64>, String> {
    say("  Sampling CPU for 15 s…");
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
    let Some(t0) = cpu_ticks(pid) else { return Ok(None) };
    let s0 = Instant::now();
    std::thread::sleep(Duration::from_secs(15));
    let Some(t1) = cpu_ticks(pid) else { return Ok(None) };
    let cpu = (t1 - t0) as f64 / ticks / s0.elapsed().as_secs_f64() * 100.0;
    say(&format!("  CPU: {cpu:.1}% of one core."));
    Ok(Some(cpu))
}

/// The exit check for `case`.
/// `exit` is `None` when a signal ended it: a crash, which no setting allows.
fn exit_check(case: &Case, exit: Option<i32>) -> Check {
    let ok = match case.exit.as_str() {
        "zero" => exit == Some(0),
        "nonzero" => exit.is_some_and(|c| c != 0),
        _ => exit.is_some(),
    };
    Check { name: format!("exit {}", case.exit), ok, detail: exit.map_or_else(|| "killed by a signal".into(), |c| format!("exit {c}")) }
}

/// The failed check of a session that had to be stopped: it didn't end when asked to close.
fn not_closed(limit: Duration) -> Check {
    Check { name: "the session closes when asked".into(), ok: false, detail: format!("it was still there after {} s and was stopped", limit.as_secs()) }
}

/// The automatic checks on a case. `log` is the session's whole log so far (for the
/// required and forbidden lines), `window` the part written during this case (for panics
/// and errors). `exit` is the session's exit code if it has ended; `last` says whether
/// this is the group's last case, the only one whose exit counts.
fn checks(case: &Case, log: &str, window: &str, exit: Option<Option<i32>>, stopped: bool, last: bool, cpu: Option<f64>) -> Vec<Check> {
    let mut out = Vec::new();
    for want in &case.require_log {
        let ok = log.contains(want.as_str());
        out.push(Check { name: format!("log has \"{want}\""), ok, detail: if ok { String::new() } else { "not found".into() } });
    }
    for bad in &case.forbid_log {
        let hit = log.lines().find(|l| l.contains(bad.as_str()));
        out.push(Check { name: format!("log lacks \"{bad}\""), ok: hit.is_none(), detail: hit.unwrap_or_default().to_string() });
    }
    let panic = window.lines().find(|l| l.contains("panicked"));
    out.push(Check { name: "no panic".into(), ok: panic.is_none(), detail: panic.unwrap_or_default().to_string() });
    // A refusal of what you typed, before saved credentials signed in, is reported by
    // itself (SignIn::heard) and says nothing of the case.
    let mistyped = case.uses_typed_sign_in() && typed_sign_in(window) == Some(false) && window.contains(SIGNED_IN);
    let before = window.lines().position(|l| l.contains(SIGNED_IN)).filter(|_| mistyped).unwrap_or(0);
    let errors: Vec<&str> = window
        .lines()
        .enumerate()
        .filter(|(i, l)| *i >= before || !sign_in_error(l))
        .map(|(_, l)| l)
        .filter(|l| l.contains("[ERROR]"))
        .filter(|l| !case.allow_errors.iter().any(|a| l.contains(a.as_str())))
        // FreeRDP's own certificate banners and transport retries are expected noise.
        .filter(|l| !l.contains("com.freerdp.crypto") && !l.contains("BIO_should_retry") && !l.contains("NLA begin failed") && !l.contains("ERRCONNECT_CONNECT_TRANSPORT_FAILED"))
        .collect();
    out.push(Check { name: "no unexpected ERROR lines".into(), ok: errors.is_empty(), detail: errors.iter().take(3).copied().collect::<Vec<_>>().join(" | ") });
    match (exit, last) {
        (Some(exit), true) => out.push(exit_check(case, exit)),
        (Some(exit), false) => out.push(Check { name: "session still open (not the group's last case)".into(), ok: false, detail: format!("it ended, exit {exit:?}") }),
        (None, true) if stopped => {} // the runner closed it: no exit status to judge
        (None, _) => {}
    }
    if let Some(max) = case.max_cpu {
        let ok = cpu.is_some_and(|c| c <= max);
        out.push(Check { name: format!("CPU ≤ {max}% of one core"), ok, detail: cpu.map_or("not sampled".into(), |c| format!("{c:.1}%")) });
    }
    out
}

// ---------------------------------------------------------------------------------------
// The run

/// Returns how many cases failed.
fn run(args: &[String]) -> Result<usize, String> {
    let opts = parse_opts(args)?;
    UNATTENDED.store(opts.unattended, std::sync::atomic::Ordering::Relaxed);
    testserver::check_port()?;
    let mut catalogue = Catalogue::load(Path::new(CATALOGUE))?;
    testserver::check_vnc_port()?;
    catalogue.fill_test_server_logs(&testserver::TestServer::host(), &testserver::Xvnc::host());
    catalogue.fill_steps(&std::env::current_dir().map_err(|e| e.to_string())?);
    let catalogue = catalogue;
    known_ids(&catalogue, &opts)?;
    let work = PathBuf::from(WORK);
    std::fs::create_dir_all(work.join("logs")).map_err(|e| e.to_string())?;
    let state = work.join("state.json");

    // Only what the chosen cases need is asked: the launcher's own cases (the dialog,
    // the share buttons) need no computer, account or monitors.
    // With what they run after (A29 needs A25's saved credentials), added if left out.
    // Unattended, only cases that need no one, and not those after one that does.
    let blocked = |c: &Case| opts.unattended && catalogue.unattended_blocker(c).is_some();
    let asked = |c: &&Case| {
        (opts.only.is_empty() || opts.only.contains(&c.id.to_ascii_uppercase()))
            && opts.area.as_ref().is_none_or(|a| &c.area == a)
            && (!opts.unattended || c.runs_unattended())
            && !blocked(c)
    };
    if opts.unattended {
        for c in catalogue.cases.iter().filter(|c| c.runs_unattended() && blocked(c)) {
            say(&format!("Left out {}: it runs after {}, which needs someone there.", c.id, catalogue.unattended_blocker(c).unwrap_or_default()));
        }
    }
    let wanted = catalogue.with_prerequisites(catalogue.cases.iter().filter(asked));
    let added: Vec<&Case> = catalogue.cases.iter().filter(|c| wanted.contains(c.id.as_str()) && !asked(c)).collect();
    let chosen = |c: &Case| wanted.contains(c.id.as_str());
    let units = catalogue.units();
    let picked: Vec<&Case> = units.iter().flat_map(|u| u.cases.iter().copied()).filter(|c| chosen(c)).collect();
    let remote = picked.iter().any(|c| c.needs_host());
    let vnc = picked.iter().any(|c| c.needs_vnc_server());
    let local = picked.iter().any(|c| c.needs_sample_server());
    let xvnc = picked.iter().any(|c| c.needs_xvnc());
    let multi = picked.iter().any(|c| c.needs_monitors());
    if picked.is_empty() {
        return Err("no case to run (check --only and --area; --unattended runs only automatic cases that need no remote computer)".into());
    }

    // The verdicts of the latest unfinished run: a resumed run goes on with them, and any
    // other asks before it replaces them, so running one case again after stopping a run
    // doesn't lose the rest.
    let mut done = if opts.unattended { Vec::new() } else { unfinished(&state) };
    if !opts.resume && !done.is_empty() {
        let ids = done.iter().map(|r| r.id.as_str()).collect::<Vec<_>>().join(", ");
        say(&format!("The last run was stopped before its end, with verdicts for {ids}."));
        if ask("Keep them in this run's report? [Y/n] ", true)?.trim().to_ascii_lowercase().starts_with('n') {
            done.clear();
        }
        done = without(done, &picked);
    }
    // The settings folders hold what a case leaves for those after it (U2's consent for
    // U3, A33's "don't ask again" for A34): a run that keeps verdicts keeps them too, as
    // those cases aren't run again.
    if done.is_empty() {
        let _ = std::fs::remove_dir_all(LAUNCHER_CONFIG);
        let _ = std::fs::remove_dir_all(CASE_CONFIGS);
    }
    forget_directory();

    say(if opts.unattended { "rustytsc live test, unattended.\n" } else { "rustytsc live test. Nothing you type here is stored or shown to Claude.\n" });
    let (host, gateway, account, password) = if remote {
        let host = ask("Remote computer (host or host:port): ", true)?;
        if host.is_empty() {
            return Err("no remote computer".into());
        }
        let gateway = Some(ask("RD Gateway (Enter for none): ", true)?).filter(|g| !g.is_empty());
        let (account, password) = ask_account()?;
        (host, gateway, account, password)
    } else {
        if !vnc {
            say(if local || xvnc { "These cases connect to the test server on this machine: no computer or account needed." } else { "These cases don't connect: no computer or account needed." });
        }
        (String::new(), None, String::new(), Zeroizing::new(String::new()))
    };
    // The VNC cases' server, apart from the RDP computer. None is fine: they are skipped.
    let vnc_server = if vnc { ask_vnc_server()? } else { None };
    // The names to keep out of the published results, with the addresses they have now: by
    // the run's end a name may have moved, or a VPN that resolves it be down.
    let secrets = sanitize::Secrets::new(&host, gateway.as_deref(), &account).with_local();
    let secrets = match &vnc_server {
        Some(s) => secrets.with_vnc(&s.host, &s.user),
        None => secrets,
    };
    let with_addresses = |mut secrets: sanitize::Secrets| {
        if !host.is_empty() {
            secrets = secrets.with_addresses(&host);
        }
        if let Some(s) = &vnc_server {
            secrets = secrets.with_vnc_addresses(&s.host);
        }
        if let Some(g) = gateway.as_deref() {
            secrets = secrets.with_gateway_addresses(g);
        }
        secrets
    };
    let secrets = with_addresses(secrets);
    // The test server, for the cases marked so; if it can't start, they're skipped.
    let server = if local {
        match testserver::TestServer::start(&work) {
            Ok(s) => {
                say(&format!("Test server: FreeRDP's Sample server on {} (log: {WORK}/test-server.log).", testserver::TestServer::host()));
                Ok(s)
            }
            // With no one there, skipping its cases would pass for nothing.
            Err(e) if opts.unattended => return Err(format!("the test server didn't start: {e}")),
            Err(e) => {
                say(&format!("The test server didn't start: {e}. Its cases are skipped."));
                Err(e)
            }
        }
    } else {
        Err("not needed".to_string())
    };

    // The VNC test server, the same way. An Xvnc isn't ours to build: on a machine
    // without one its cases are skipped, except where SMOKE_REQUIRE_XVNC says the machine
    // has it (CI's runner: scripts/smoke.sh --ci), as the smoke scripts do.
    let xvnc_server = if xvnc {
        match testserver::Xvnc::start(&work) {
            Ok(s) => {
                say(&format!("VNC test server: TigerVNC's Xvnc on {} (log: {WORK}/vnc-test-server.log).", testserver::Xvnc::host()));
                Ok(s)
            }
            Err(e) if opts.unattended && std::env::var_os("SMOKE_REQUIRE_XVNC").is_some_and(|v| !v.is_empty()) => return Err(format!("the VNC test server didn't start: {e}")),
            Err(e) => {
                say(&format!("The VNC test server didn't start: {e}. Its cases are skipped."));
                Err(e)
            }
        }
    } else {
        Err("not needed".to_string())
    };

    let list = monitor_list()?;
    let pick = if multi && opts.unattended {
        std::env::var("RUSTYTSC_LIVE_MONITORS").unwrap_or_default()
    } else if multi {
        say("\nMonitors (/l):");
        for l in &list {
            say(&format!("  {l}"));
        }
        ask("Monitors to use for the multi-monitor cases (ids, comma-separated; Enter for all): ", true)?
    } else {
        String::new()
    };
    let ids: Vec<u32> = list.iter().filter_map(|l| l.split(':').next()?.trim().parse().ok()).collect();
    let monitors: Vec<u32> = if pick.trim().is_empty() { ids.clone() } else { pick.split(',').filter_map(|s| s.trim().parse().ok()).filter(|i| ids.contains(i)).collect() };
    let chosen_lines: Vec<String> = list.iter().filter(|l| l.split(':').next().and_then(|s| s.trim().parse::<u32>().ok()).is_some_and(|i| monitors.contains(&i))).cloned().collect();

    let usb = usb_device();
    let mut caps = capabilities(monitors.len(), gateway.is_some(), usb.as_deref())?;
    known_requirements(picked.iter().copied(), &caps)?;
    say("\nThis machine:");
    for (n, ok, why) in &caps {
        say(&format!("  {n:<17} {} ({why})", if *ok { "yes" } else { "no " }));
    }
    if let Some(id) = usb.as_ref().filter(|_| picked.iter().any(|c| c.args.iter().chain(c.rdp.values()).any(|v| v.contains("{usb_device}")))) {
        say(&format!("  (The USB device L3 shares is {id}.)"));
    }
    // What the VNC server was said to be, for the cases that are one kind's.
    if vnc {
        let kind = vnc_server.as_ref().and_then(|s| s.kind);
        caps.extend(cases::VNC_KINDS.iter().map(|(name, words)| {
            let why = match kind {
                Some(k) if k == *name => format!("the VNC server is {words}"),
                Some(_) => format!("the VNC server isn't {words}"),
                None => format!("the VNC server wasn't said to be {words}"),
            };
            (format!("vnc-{name}"), kind == Some(*name), why)
        }));
    }
    // A throwaway certificate for the signed-file cases (made fresh each run, never stored).
    let signer = Some(rdpfile::sign::self_signed("rustytsc live test")?);
    let target = Target { host: host.clone(), gateway: gateway.clone(), monitors: monitors.clone(), usb_device: usb.clone(), signer, server_certificate: None };
    let local_target = Target {
        host: testserver::TestServer::host(),
        gateway: None,
        server_certificate: server.as_ref().ok().map(|s| (s.fingerprint.clone(), s.pem.clone())),
        ..target.clone()
    };

    let total = units.iter().flat_map(|u| &u.cases).filter(|c| chosen(c)).count();
    let cert = if remote { " Answer the remote computer's first certificate question with 'a' (always)." } else { "" };
    say(&format!("\n{total} case(s) in {} group(s) (docs/LIVE-TEST-GROUPS.md).{cert}\n", units.len()));
    for case in &added {
        let for_whom: Vec<&str> = catalogue.cases.iter().filter(|c| chosen(c) && c.after.contains(&case.id)).map(|c| c.id.as_str()).collect();
        say(&format!("Added {}: {} runs after it.\n", case.id, for_whom.join(", ")));
    }

    let vnc_target = Target { host: vnc_server.as_ref().map(|s| s.host.clone()).unwrap_or_default(), gateway: None, ..target.clone() };
    let xvnc_target = Target { host: testserver::Xvnc::host(), gateway: None, ..target.clone() };
    let sign_in = SignIn::new(account, password);
    let ctx = Ctx {
        target: &target,
        local_target: &local_target,
        vnc: vnc_server.as_ref().map(|s| (&vnc_target, s.user.as_str(), s.password.as_str())),
        xvnc: xvnc_server.as_ref().ok().map(|_| &xvnc_target),
        work: &work,
        sign_in: &sign_in,
        state: &state,
        total,
        launch,
        limits: Limits { lines: Duration::from_secs(120), close: Duration::from_secs(15) },
    };
    let mut n = 0;
    // The last group with a case that asks something of you: the rest runs alone.
    let yours = units.iter().rposition(|u| u.cases.iter().any(|c| chosen(c) && c.needs_someone() && !done.iter().any(|r| r.id == c.id)));
    for (g, unit) in units.iter().enumerate() {
        if !opts.unattended && g > 0 && yours == Some(g - 1) {
            say("Nothing more needs you: the rest is automatic. Leave this running, and don't lock the screen.\n");
        }
        let mut todo = Vec::new();
        for case in unit.cases.iter().copied().filter(|c| chosen(c)) {
            n += 1;
            if done.iter().any(|r| r.id == case.id) {
                continue;
            }
            let mut missing: Vec<(String, String)> = case
                .requires
                .iter()
                .filter_map(|r| match caps.iter().find(|(n, _, _)| n == r) {
                    Some((_, true, _)) => None,
                    Some((n, false, why)) => Some((n.clone(), why.clone())),
                    None => Some((r.clone(), "unknown capability".into())),
                })
                .collect();
            if case.needs_sample_server() {
                if let Err(e) = &server {
                    missing.push(("the test server".into(), e.clone()));
                }
            }
            if case.needs_xvnc() {
                if let Err(e) = &xvnc_server {
                    missing.push(("the VNC test server".into(), e.clone()));
                }
            }
            if case.needs_vnc_server() && vnc_server.is_none() {
                missing.push(("a VNC server".into(), "none was entered".into()));
            }
            missing.extend(unmet_prerequisites(case, &done));
            if !missing.is_empty() && !opts.force.contains(&case.id.to_ascii_uppercase()) {
                let reason = missing.iter().map(|(n, why)| format!("needs {n} ({why})")).collect::<Vec<_>>().join("; ");
                say(&format!("[{n}/{total}] {} — {} ({})\n    skipped: {reason}\n", case.id, case.title, case.area));
                done.push(CaseResult { id: case.id.clone(), area: case.area.clone(), title: case.title.clone(), session: case.session.clone(), test_server: case.needs_test_server(), status: "skip".into(), reason: Some(reason), note: None, checks: Vec::new(), seconds: 0, cpu_percent: None });
                save(&state, &done)?;
                continue;
            }
            todo.push((n, case));
        }
        if todo.is_empty() {
            continue;
        }
        if unit.shared {
            let ids = todo.iter().map(|(_, c)| c.id.as_str()).collect::<Vec<_>>().join(", ");
            say(&format!("=== Group {}/{}: {} ({}): {ids}, one connection ===\n", g + 1, units.len(), unit.id, unit.title));
        } else {
            say(&format!("=== Group {}/{}: {} ({}) ===\n", g + 1, units.len(), unit.id, unit.cases[0].id));
        }
        run_group(&ctx, unit, &todo, &mut done)?;
    }

    let run = Run { stamp: stamp(), utc_offset: utc_offset(), commit: commit(), capabilities: caps, monitors: chosen_lines, results: done };
    let full = serde_json::to_string_pretty(&run).map_err(|e| e.to_string())?;
    let count = |s: &str| run.results.iter().filter(|r| r.status == s).count();
    if opts.unattended {
        // Nothing to publish: no host or account, and a smoke run isn't a live run.
        let dir = opts.results_dir.clone().unwrap_or_else(|| work.clone());
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let md = dir.join(format!("results-{}.md", run.stamp));
        std::fs::write(dir.join(format!("results-{}.json", run.stamp)), &full).map_err(|e| e.to_string())?;
        std::fs::write(&md, markdown(&run)).map_err(|e| e.to_string())?;
        for r in run.results.iter().filter(|r| r.status == "fail") {
            say(&format!("FAIL: {} {}", r.id, r.title));
            for c in r.checks.iter().filter(|c| !c.ok) {
                say(&format!("    ✗ {}{}", c.name, if c.detail.is_empty() { String::new() } else { format!(": {}", c.detail) }));
            }
        }
        say(&format!("Done: {} passed, {} failed, {} skipped. Results: {}; logs: {WORK}/logs.", count("pass"), count("fail"), count("skip"), md.display()));
        return Ok(count("fail"));
    }
    std::fs::write(work.join(format!("results-{}.json", run.stamp)), &full).map_err(|e| e.to_string())?;
    std::fs::write(work.join(format!("results-{}.md", run.stamp)), markdown(&run)).map_err(|e| e.to_string())?;
    // The committed copy, without host, gateway, account or this machine's names, and
    // never with the password.
    let SignIn { account, password, old, .. } = sign_in.into_inner();
    let mut secrets = with_addresses(secrets).with_password(&password).with_account(&account);
    for (account, password) in &old {
        secrets = secrets.with_password(password).with_account(account);
    }
    let secrets = match &vnc_server {
        Some(s) => secrets.with_password(&s.password),
        None => secrets,
    };
    // Every device here: a session that shares them all names others than L3's.
    let secrets = usb.iter().cloned().chain(usb_devices().into_iter().map(|(id, _)| id)).fold(secrets, |s, id| s.with_usb_device(&id));
    let (json, md) = published(&run, &secrets).map_err(|e| format!("{e}; the full results are in {WORK}/results-{}.md", run.stamp))?;
    std::fs::create_dir_all(PUBLISHED).map_err(|e| e.to_string())?;
    std::fs::write(Path::new(PUBLISHED).join(format!("{}.json", run.stamp)), json).map_err(|e| e.to_string())?;
    std::fs::write(Path::new(PUBLISHED).join(format!("{}.md", run.stamp)), md).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&state);
    say(&format!(
        "Done: {} passed, {} failed, {} skipped. Results: {PUBLISHED}/{}.md (sanitised) and {WORK}/results-{}.md. Tell Claude the run is finished.",
        count("pass"),
        count("fail"),
        count("skip"),
        run.stamp,
        run.stamp
    ));
    Ok(count("fail"))
}

/// The run as it is committed, as JSON and Markdown, without what `secrets` holds.
fn published(run: &Run, secrets: &sanitize::Secrets) -> Result<(String, String), String> {
    let run = scrubbed(run, secrets)?;
    let json = serde_json::to_string_pretty(&run).map_err(|e| e.to_string())?;
    let md = markdown(&run);
    secrets.refuse_password(&json)?;
    secrets.refuse_password(&md)?;
    Ok((json, md))
}

/// `run` with every text that can name a computer or a person scrubbed: what the session,
/// the machine or you wrote. What the catalogue or the runner wrote (ids, titles, the
/// verdicts) stays, or an account named "test" would take that word out of each. Every
/// field is named here, so a new one can't be left out without a thought.
fn scrubbed(run: &Run, secrets: &sanitize::Secrets) -> Result<Run, String> {
    let some = |text: &Option<String>| text.as_deref().map(|t| secrets.scrub(t)).transpose();
    let Run { stamp, utc_offset, commit, capabilities, monitors, results } = run;
    Ok(Run {
        stamp: stamp.clone(),
        utc_offset: utc_offset.clone(),
        commit: commit.clone(),
        capabilities: capabilities.iter().map(|(name, ok, why)| Ok((name.clone(), *ok, secrets.scrub(why)?))).collect::<Result<_, String>>()?,
        monitors: monitors.iter().map(|m| secrets.scrub(m)).collect::<Result<_, _>>()?,
        results: results
            .iter()
            .map(|r| {
                let CaseResult { id, area, title, session, test_server, status, reason, note, checks, seconds, cpu_percent } = r;
                Ok(CaseResult {
                    id: id.clone(),
                    area: area.clone(),
                    title: title.clone(),
                    session: session.clone(),
                    test_server: *test_server,
                    status: status.clone(),
                    reason: some(reason)?,
                    note: some(note)?,
                    checks: checks
                        .iter()
                        .map(|Check { name, ok, detail }| Ok(Check { name: secrets.scrub(name)?, ok: *ok, detail: secrets.scrub(detail)? }))
                        .collect::<Result<_, String>>()?,
                    seconds: *seconds,
                    cpu_percent: *cpu_percent,
                })
            })
            .collect::<Result<_, String>>()?,
    })
}

/// What `case` runs after that didn't pass (in this run, or the one resumed), as a
/// missing need: a case after one that failed would test nothing (A35 asked again only
/// because A33 kept no answer) or wait on what was never left for it. `--force` runs it
/// all the same.
fn unmet_prerequisites(case: &Case, done: &[CaseResult]) -> Vec<(String, String)> {
    case.after
        .iter()
        .filter_map(|id| done.iter().find(|r| &r.id == id))
        .filter(|r| r.status != "pass")
        .map(|r| (format!("{} to pass first", r.id), if r.status == "fail" { "it failed".into() } else { "it was skipped".into() }))
        .collect()
}

/// What every group needs.
struct Ctx<'a> {
    target: &'a Target,
    /// For the cases marked `test_server`.
    local_target: &'a Target,
    /// For the VNC cases: the server you named (none: they are skipped), with its user
    /// name and password.
    vnc: Option<(&'a Target, &'a str, &'a str)>,
    /// For the VNC cases marked `test_server`: the Xvnc on this machine, if it runs.
    xvnc: Option<&'a Target>,
    work: &'a Path,
    sign_in: &'a std::cell::RefCell<SignIn>,
    state: &'a Path,
    total: usize,
    /// How a group's session starts: [`launch`] (the tests give one that fails).
    launch: Launcher,
    limits: Limits,
}

/// How long the runner waits (the tests don't want to).
struct Limits {
    /// For an automatic case's lines.
    lines: Duration,
    /// For a session to end once asked to close.
    close: Duration,
}

impl Ctx<'_> {
    /// Where `case` connects, and the account and password it signs in with.
    fn endpoint(&self, case: &Case) -> Result<(&Target, String, Zeroizing<String>), String> {
        // The session's pipe takes a name and a password; a server that asks for a
        // password alone never sees the name.
        fn named(user: &str) -> &str {
            if user.is_empty() { "vnc" } else { user }
        }
        let (target, user, password) = match (case.is_vnc(), case.test_server) {
            (false, false) => {
                let s = self.sign_in.borrow();
                return Ok((self.target, s.account.clone(), s.password.clone()));
            }
            (false, true) => Ok((self.local_target, testserver::ACCOUNT, testserver::PASSWORD)),
            (true, false) => self.vnc.map(|(t, user, password)| (t, named(user), password)).ok_or_else(|| "no VNC server was entered".to_string()),
            (true, true) => self.xvnc.map(|t| (t, named(""), testserver::VNC_PASSWORD)).ok_or_else(|| "the VNC test server isn't running".to_string()),
        }?;
        Ok((target, user.to_string(), Zeroizing::new(password.to_string())))
    }

    /// Before a session: ask again for a sign-in that was refused.
    fn sign_in_again(&self, case: &Case) -> Result<(), String> {
        if !case.uses_typed_sign_in() || !self.sign_in.borrow().refused {
            return Ok(());
        }
        say("The remote computer refused what you typed before.");
        let (account, password) = ask_account()?;
        let mut s = self.sign_in.borrow_mut();
        let old = (std::mem::replace(&mut s.account, account), std::mem::replace(&mut s.password, password));
        s.old.push(old);
        s.refused = false;
        Ok(())
    }
}

/// What you sign in to the remote computer with, as typed.
struct SignIn {
    account: String,
    password: Zeroizing<String>,
    /// The remote computer refused it: asked again before the next session, so a mistyped
    /// password isn't offered case after case (an account is locked after a few).
    refused: bool,
    /// It signed a session in: a refusal after that is the case's own.
    proven: bool,
    /// What was typed before and refused, which no result may hold either.
    old: Vec<(String, Zeroizing<String>)>,
}

impl SignIn {
    fn new(account: String, password: Zeroizing<String>) -> std::cell::RefCell<Self> {
        std::cell::RefCell::new(Self { account, password, refused: false, proven: false, old: Vec::new() })
    }

    /// What a session's log says of it.
    fn heard(&mut self, log: &str) {
        match typed_sign_in(log) {
            Some(false) if !self.proven && !self.refused => {
                self.refused = true;
                say("  The remote computer refused the user name or password you typed. You are asked for them again before the next session.");
            }
            Some(true) => self.proven = true,
            _ => {}
        }
    }
}


/// Whether the remote computer took what the runner gave the session first (`None`: the
/// log doesn't say). Signed in after a refusal, it was with saved credentials or with
/// what was typed in the session.
fn typed_sign_in(log: &str) -> Option<bool> {
    log.lines().find_map(|l| {
        if l.contains("ERRCONNECT_LOGON_FAILURE") {
            Some(false)
        } else {
            l.contains(SIGNED_IN).then_some(true)
        }
    })
}

/// FreeRDP's error lines for a refused sign-in.
fn sign_in_error(line: &str) -> bool {
    ["ERRCONNECT_LOGON_FAILURE", "nla_recv_pdu() fail", "CONNECTION_STATE_NLA status STATE_RUN_FAILED", "transport->ReceiveCallback() - STATE_RUN_FAILED"].iter().any(|m| line.contains(m))
}

/// Ask for the remote computer's user name and password.
fn ask_account() -> Result<(String, Zeroizing<String>), String> {
    let account = ask("Username (DOMAIN\\user): ", true)?;
    let password = ask_wiped("Password: ", false)?;
    if account.is_empty() || password.is_empty() {
        return Err("username and password are needed".into());
    }
    Ok((account, password))
}

/// The VNC server asked for: its address, what it was said to be (one of
/// `cases::VNC_KINDS`), and what to sign in with (either may be empty).
struct VncServer {
    host: String,
    kind: Option<&'static str>,
    user: String,
    password: Zeroizing<String>,
}

/// Ask for the VNC cases' server. An empty address is none: its cases are skipped.
fn ask_vnc_server() -> Result<Option<VncServer>, String> {
    let host = ask("VNC server, for the VNC cases (host or host:port; Enter for none): ", true)?;
    if host.is_empty() {
        say("No VNC server: its cases are skipped.");
        return Ok(None);
    }
    say("What it is (some cases are one kind's):");
    for (name, words) in cases::VNC_KINDS {
        say(&format!("  {name:<9} {words}"));
    }
    let kind = loop {
        let typed = ask("Which (Enter for another kind): ", true)?;
        if typed.is_empty() {
            break None;
        }
        match cases::VNC_KINDS.iter().find(|(k, _)| k.eq_ignore_ascii_case(&typed)) {
            Some((k, _)) => break Some(*k),
            None => say("One of the names above, or Enter."),
        }
    };
    let user = ask("Its user name (Enter where it asks for a password alone): ", true)?;
    let password = ask_wiped("Its password (Enter for none): ", false)?;
    Ok(Some(VncServer { host, kind, user, password }))
}

/// [`launch`]'s shape: case, target, its file, its log, account and password.
type Launcher = fn(&Case, &Target, &Path, &Path, &str, &str) -> Result<Running, String>;

/// The result of a case whose session couldn't start (its file not written, its
/// `before` command failed, the program not run): a failure, with the reason as its
/// check.
fn not_started(case: &Case, error: &str, seconds: u64) -> CaseResult {
    CaseResult {
        id: case.id.clone(),
        area: case.area.clone(),
        title: case.title.clone(),
        session: case.session.clone(),
        test_server: case.needs_test_server(),
        status: "fail".into(),
        reason: None,
        note: None,
        checks: vec![Check { name: "the session started".into(), ok: false, detail: error.into() }],
        seconds,
        cpu_percent: None,
    }
}

/// Run one group's cases (`todo`: number and case, in order) over as few connections as
/// it takes: one, unless the session ends before its last case.
///
/// - A case that needs you shows in the session's test panel (and in the terminal): its
///   button, or Enter here, says you're done; the checks follow, then the verdict buttons
///   (or `p`/`f`/`s`/`r` here). As the group's last, the runner then closes the session.
/// - A `terminal` case (one that tests closing the session, or has no window) is judged
///   here only: the last one after the session ends.
/// - An `auto` case asks nothing: the runner waits for its log lines and decides from the
///   checks, closing the session when it's the group's last.
fn run_group(ctx: &Ctx, unit: &cases::Unit, todo: &[(usize, &Case)], done: &mut Vec<CaseResult>) -> Result<(), String> {
    let logs = ctx.work.join("logs");
    let log = if unit.shared { logs.join(format!("session-{}.log", unit.id)) } else { logs.join(format!("{}.log", unit.cases[0].id)) };
    std::fs::write(&log, b"").map_err(|e| format!("{}: {e}", log.display()))?;
    let mut running: Option<Running> = None;
    let mut launched = false;
    let mut i = 0;
    while i < todo.len() {
        let (n, case) = todo[i];
        let last = i + 1 == todo.len();
        let panel = !case.auto && !case.terminal && !case.no_connect;
        let auto = if case.auto { ": automatic" } else { "" };
        say(&format!("[{n}/{}] {} — {} ({}){auto}", ctx.total, case.id, case.title, case.area));
        say(&checklist(&case.expect, true));
        if !case.auto {
            if panel {
                say(if last && unit.shared {
                    "  (In the session's panel: click the button when done, then the verdict. Last case: the runner closes the session.)"
                } else {
                    "  (In the session's panel: click the button when done, then the verdict. Or press Enter here.)"
                });
            } else if unit.shared {
                say(if last { "  (Last case of this group: close the session when you're done.)" } else { "  (The session stays open for the next case: don't close it.)" });
            }
        }
        let start = std::fs::metadata(&log).map(|m| m.len() as usize).unwrap_or(0);
        let started = Instant::now();
        if running.is_none() {
            if launched {
                say("  (The session had ended: connecting again for the rest of the group.)");
            }
            ctx.sign_in_again(case)?;
            match ctx.endpoint(case).and_then(|(target, account, password)| case.write(target, ctx.work).and_then(|file| (ctx.launch)(case, target, &file, &log, &account, &password))) {
                Ok(r) => {
                    running = Some(r);
                    launched = true;
                }
                // The case fails and the run goes on: a `before` command that fails is
                // what the case is there to catch, and stopping here would stop a
                // resumed run at the same case again. The next case connects anew.
                Err(e) => {
                    say(&format!("  The session didn't start: {e}\n  Verdict: fail\n"));
                    if unit.shared {
                        let bytes = std::fs::read(&log).unwrap_or_default();
                        let _ = std::fs::write(logs.join(format!("{}.log", case.id)), &bytes[start.min(bytes.len())..]);
                    }
                    done.push(not_started(case, &e, started.elapsed().as_secs()));
                    save(ctx.state, done)?;
                    i += 1;
                    continue;
                }
            }
        }
        let r = running.as_mut().expect("launched");
        if panel || case.auto {
            let button = if case.auto { "" } else if case.max_cpu.is_some() { "Sample CPU (15 s)" } else { "Done" };
            r.tell(&ToSession::Case {
                id: case.id.clone(),
                title: if case.auto { format!("{} (automatic)", case.title) } else { case.title.clone() },
                progress: format!("{n}/{}", ctx.total),
                button: button.into(),
                expect: case.expect.iter().map(|c| c.lines()).collect(),
            });
        } else {
            r.tell(&ToSession::Hide);
        }

        // Until you're done (or the session ends, or the automatic case has its lines).
        let mut cpu = None;
        let mut stopped = false;
        let mut survived = None;
        // The session was asked to close and didn't.
        let mut stuck = false;
        let mut status = if case.auto && case.kill.is_some() {
            // The other part must still run once the lines came (and the 3 s after).
            let ended = wait_for_lines(r, case, &log, ctx.limits.lines);
            survived = Some(if case.kill.as_deref() == Some("app") {
                ("the session outlived the app", r.orphan.is_some_and(alive))
            } else {
                ("the app outlived its session", ended.is_none() && matches!(r.child.try_wait(), Ok(None)))
            });
            r.end_orphan();
            match ended {
                // The app, after its session was killed: Ctrl+C now. So too the app that was
                // to be killed, when the session never connected and nothing was: it stays
                // open. (A killed app's own end isn't judged.)
                None => {
                    r.stop();
                    stopped = true;
                    None
                }
                s => s,
            }
        } else if case.auto {
            let ended = wait_for_lines(r, case, &log, ctx.limits.lines);
            if ended.is_none() && last {
                let s = r.close(ctx.limits.close);
                stopped = s.is_none();
                stuck = stopped;
                s
            } else {
                ended
            }
        } else if panel {
            match r.input()? {
                Input::Ended(s) => Some(s),
                _ => {
                    if case.max_cpu.is_some() {
                        cpu = sample_cpu(r.child.id())?;
                    }
                    r.ended()
                }
            }
        } else if last {
            if case.max_cpu.is_some() {
                let _ = ask("\n>>> When the video plays fullscreen on the remote, press Enter to sample CPU for 15 s… ", true)?;
                cpu = sample_cpu(r.child.id())?;
            }
            r.wait()
        } else {
            let _ = ask("\n>>> Done with this case? Press Enter here for its checks and verdict… ", true)?;
            r.ended()
        };

        let report = |status: &Option<std::process::ExitStatus>, window: &str| {
            if let Some(st) = status {
                say(&format!("  The session ended ({}).", describe(st)));
                if !(last && st.success()) {
                    for l in last_lines(window, 5) {
                        say(&format!("    | {l}"));
                    }
                }
            }
        };
        let read = |start: usize| {
            let bytes = std::fs::read(&log).unwrap_or_default();
            let window = String::from_utf8_lossy(&bytes[start.min(bytes.len())..]).into_owned();
            (String::from_utf8_lossy(&bytes).into_owned(), window)
        };
        let (text, window) = read(start);
        report(&status, &window);
        if case.uses_typed_sign_in() {
            ctx.sign_in.borrow_mut().heard(&window);
            // It never got in: nothing of the case was tested.
            if ctx.sign_in.borrow().refused && status.is_some() && typed_sign_in(&window) == Some(false) && !window.contains(SIGNED_IN) {
                say("  This case again.\n");
                running = None;
                continue;
            }
        }
        let mut checks = self::checks(case, &text, &window, status.map(|s| s.code()), stopped, last, cpu);
        if let Some((name, ok)) = survived {
            checks.push(Check { name: name.into(), ok, detail: if ok { String::new() } else { "it had ended".into() } });
        }
        if stuck {
            checks.push(not_closed(ctx.limits.close));
        }
        let show = |checks: &[Check]| {
            let failed: Vec<&Check> = checks.iter().filter(|c| !c.ok).collect();
            if failed.is_empty() {
                say("  Automatic checks: all passed.");
            } else {
                say("  Automatic checks FAILED:");
                for c in &failed {
                    say(&format!("    ✗ {}{}", c.name, if c.detail.is_empty() { String::new() } else { format!(": {}", c.detail) }));
                }
            }
        };
        show(&checks);

        // The verdict: decided, from the panel, or typed here (only then is a note asked).
        let mut by_panel = false;
        let alive = status.is_none() && !stopped;
        let verdict = if case.auto {
            if checks.iter().all(|c| c.ok) { 'p' } else { 'f' }
        } else {
            say(&checklist(&case.expect, false));
            let mut from_panel = None;
            let mut clicked = false;
            if panel && alive {
                let lines = checks.iter().map(|c| (c.ok, if c.detail.is_empty() { c.name.clone() } else { format!("{}: {}", c.name, c.detail) })).collect();
                r.tell(&ToSession::Checks { checks: lines });
                say("  Verdict — in the panel, or [p]ass, [f]ail, [s]kip, [r]etry here: ");
                loop {
                    match r.input()? {
                        Input::Panel(ToRunner::Verdict(c)) => {
                            clicked = true;
                            break from_panel = Some(c);
                        }
                        Input::Line(l) => match l.to_ascii_lowercase().chars().next() {
                            Some(c @ ('p' | 'f' | 's' | 'r')) => break from_panel = Some(c),
                            _ => say("    (Type p, f, s or r, then Enter, or use the panel.)"),
                        },
                        Input::Panel(ToRunner::Done) => {}
                        Input::Ended(s) => {
                            // Checked again: the session's end is part of the case.
                            let (text, window) = read(start);
                            report(&Some(s), &window);
                            checks = self::checks(case, &text, &window, Some(s.code()), stopped, last, cpu);
                            show(&checks);
                            status = Some(s);
                            break;
                        }
                    }
                }
            }
            by_panel = clicked;
            match from_panel {
                Some(c) => c,
                None => loop {
                    let v = ask("  Verdict — [p]ass, [f]ail, [s]kip, [r]etry: ", true)?.to_ascii_lowercase();
                    match v.trim().chars().next() {
                        Some(c @ ('p' | 'f' | 's' | 'r')) => break c,
                        _ => say("    (Type p, f, s or r, then Enter.)"),
                    }
                },
            }
        };
        if verdict == 'r' {
            if status.is_some() {
                running = None;
            }
            continue; // this case again, reconnecting if the session ended
        }
        let status_s = match verdict {
            'p' => "pass",
            'f' => "fail",
            _ => "skip",
        };
        if case.auto {
            say(&format!("  Verdict: {status_s} (automatic)\n"));
        }
        // A panel case that was the group's last: close the session now, and judge its exit.
        if panel && last && status.is_none() {
            match r.close(ctx.limits.close) {
                Some(s) => {
                    checks.retain(|c| !c.name.starts_with("exit "));
                    checks.push(exit_check(case, s.code()));
                    if !s.success() {
                        report(&Some(s), &read(start).1);
                    }
                }
                None => {
                    let check = not_closed(ctx.limits.close);
                    say(&format!("  ({}: {}.)", check.name, check.detail));
                    checks.push(check);
                }
            }
            status = Some(std::process::ExitStatus::default());
        }
        if status.is_some() || stopped {
            running = None;
        }
        let note = if case.auto || by_panel { None } else { Some(ask("  Note (Enter for none): ", true)?).filter(|s| !s.is_empty()) };
        if !case.auto {
            say("");
        }
        if unit.shared {
            let _ = std::fs::write(logs.join(format!("{}.log", case.id)), read(start).1);
        }
        let reason = if status_s == "skip" { note.clone().or(Some("skipped by you".into())) } else { None };
        done.push(CaseResult { id: case.id.clone(), area: case.area.clone(), title: case.title.clone(), session: case.session.clone(), test_server: case.needs_test_server(), status: status_s.into(), reason, note, checks, seconds: started.elapsed().as_secs(), cpu_percent: cpu });
        save(ctx.state, done)?;
        i += 1;
    }
    Ok(())
}

/// The verdicts a run that didn't reach its end left ([`save`]).
fn unfinished(state: &Path) -> Vec<CaseResult> {
    std::fs::read_to_string(state).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// `done` without the cases `picked` runs again.
fn without(mut done: Vec<CaseResult>, picked: &[&Case]) -> Vec<CaseResult> {
    done.retain(|r| !picked.iter().any(|c| c.id == r.id));
    done
}

/// Write the verdicts so far (for `--resume`). Not in an unattended run: it can't be
/// resumed, and the file is a live run's, which may be waiting for its `--resume`.
fn save(path: &Path, done: &[CaseResult]) -> Result<(), String> {
    if unattended() {
        return Ok(());
    }
    std::fs::write(path, serde_json::to_string_pretty(done).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

/// The results as a Markdown report.
fn markdown(run: &Run) -> String {
    let count = |s: &str| run.results.iter().filter(|r| r.status == s).count();
    let mut md = format!(
        "# Live test {}\n\nCommit `{}`. {} passed, {} failed, {} skipped.\n\n## Machine\n",
        when(&run.stamp) + &if run.utc_offset.is_empty() { String::new() } else { format!(" (UTC{})", run.utc_offset) },
        run.commit,
        count("pass"),
        count("fail"),
        count("skip")
    );
    for (n, ok, why) in &run.capabilities {
        md.push_str(&format!("- {n}: {} ({why})\n", if *ok { "yes" } else { "no" }));
    }
    md.push_str("\n## Monitors used\n");
    for m in &run.monitors {
        md.push_str(&format!("- {m}\n"));
    }
    md.push_str("\n## Cases\n| Case | Area | Result | Details |\n|---|---|---|---|\n");
    for r in &run.results {
        let mut details = Vec::new();
        if let Some(why) = &r.reason {
            details.push(why.clone());
        }
        for c in r.checks.iter().filter(|c| !c.ok) {
            details.push(format!("✗ {}: {}", c.name, c.detail));
        }
        if let Some(cpu) = r.cpu_percent {
            details.push(format!("CPU {cpu:.1}%"));
        }
        if let (Some(n), "pass" | "fail") = (&r.note, r.status.as_str()) {
            details.push(format!("note: {n}"));
        }
        let mark = match r.status.as_str() {
            "pass" => "✅ pass",
            "fail" => "❌ fail",
            _ => "⏭ skip",
        };
        let area = if r.test_server { format!("{} (test server)", r.area) } else { r.area.clone() };
        md.push_str(&format!("| {} {} | {area} | {mark} | {} |\n", r.id, r.title, details.join("; ").replace('|', "/")));
    }
    md
}

/// `2026-11-30_1125` as `2026-11-30 11:25` (local time, as stamped).
fn when(stamp: &str) -> String {
    match stamp.split_once('_') {
        Some((day, hm)) if hm.len() == 4 => format!("{day} {}:{}", &hm[..2], &hm[2..]),
        Some((day, t)) if t.len() == 6 => format!("{day} {}:{}:{}", &t[..2], &t[2..4], &t[4..]),
        _ => stamp.replace('_', " "),
    }
}

/// The case's checks for the terminal, in the order to do them: each one's steps (–), what
/// to see (→), then what to do after, a blank line between checks with steps. Without
/// `steps` (at the verdict), what to see alone.
fn checklist(expect: &[cases::Check], steps: bool) -> String {
    if !steps {
        return std::iter::once("  Check:".to_string()).chain(expect.iter().map(|c| format!("\n    → {}", c.see))).collect();
    }
    let mut out = String::from("  Do (–), then check (→):");
    let mut spaced = false;
    for (i, check) in expect.iter().enumerate() {
        let lines = check.lines();
        // Checks with nothing to do stay together.
        if i > 0 && (spaced || lines.len() > 1) {
            out.push('\n');
        }
        spaced = lines.len() > 1;
        for (see, text) in lines {
            out.push_str(&format!("\n    {} {text}", if see { "→" } else { "–" }));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    /// An answer is read up to its line end and no further (nothing of the next line is
    /// left in a buffer), its line end dropped, however long it is.
    #[test]
    fn a_typed_line_is_read_to_its_end_only() {
        let mut typed = std::io::Cursor::new(b"p\xc3\xa9ss\r\nnext\n".to_vec());
        assert_eq!(super::read_line(&mut typed).unwrap().as_slice(), "péss".as_bytes());
        assert_eq!(typed.position(), 7);
        assert_eq!(super::read_line(&mut typed).unwrap().as_slice(), b"next");
        assert!(super::read_line(&mut typed).unwrap().is_empty());
        let long = vec![b'x'; 5000];
        let mut typed = std::io::Cursor::new([long.as_slice(), b"\n"].concat());
        assert_eq!(*super::read_line(&mut typed).unwrap(), long);
    }

    #[test]
    fn the_first_sessions_pid_comes_from_the_apps_log() {
        let log = "x\nsession 1: started /a/rustytsc-session (pid 42)\nsession 2: started /a/rustytsc-session (pid 7)\n";
        assert_eq!(super::session_pid(log), Some(42));
        assert_eq!(super::session_pid("session 1: connecting to h\n"), None);
        assert!(super::alive(std::process::id() as i32));
    }

    #[test]
    fn checks_print_after_their_steps() {
        let check = |see: &str, steps: &[&str], then: &[&str]| {
            let v = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
            super::cases::Check { see: see.into(), steps: v(steps), then: v(then) }
        };
        let expect = [check("It connects.", &["Click Connect.", "Answer y."], &["Close it."]), check("No error.", &[], &[]), check("No beep.", &[], &[])];
        assert_eq!(
            super::checklist(&expect, true),
            "  Do (–), then check (→):\n    – Click Connect.\n    – Answer y.\n    → It connects.\n    – Close it.\n\n    → No error.\n    → No beep."
        );
        assert_eq!(super::checklist(&expect, false), "  Check:\n    → It connects.\n    → No error.\n    → No beep.");
    }

    #[test]
    fn unattended_options() {
        let parse = |a: &[&str]| super::parse_opts(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let o = parse(&["--unattended", "--results-dir", "/tmp/r", "--only", "a3,A4"]).unwrap();
        assert!(o.unattended && o.results_dir.as_deref() == Some(std::path::Path::new("/tmp/r")) && o.only == ["A3", "A4"]);
        assert_eq!(parse(&["--unattended", "--results-dir=/tmp/s"]).unwrap().results_dir.unwrap(), std::path::Path::new("/tmp/s"));
        assert!(parse(&["--results-dir", "/tmp/r"]).is_err(), "only unattended runs take it");
        assert!(parse(&["--unattended", "--resume"]).is_err());
    }

    /// A crash fails even a case whose exit code doesn't matter.
    #[test]
    fn death_by_a_signal_fails_every_exit_check() {
        let mut case = super::cases::Catalogue::parse("[[case]]\nid=\"X\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"g\"\nexit=\"any\"\nexpect=[\"p\"]\n").unwrap().cases.remove(0);
        assert!(super::exit_check(&case, Some(3)).ok);
        assert!(!super::exit_check(&case, None).ok);
        case.exit = "nonzero".into();
        assert!(!super::exit_check(&case, None).ok);
        assert_eq!(super::exit_check(&case, None).detail, "killed by a signal");
    }

    /// A case after one that didn't pass is skipped, saying which and why.
    #[test]
    fn a_case_after_one_that_failed_is_skipped() {
        let text = "[[case]]\nid=\"A\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"a\"\nexpect=[\"p\"]\n[[case]]\nid=\"B\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"b\"\nafter=[\"A\"]\nexpect=[\"p\"]\n";
        let c = super::cases::Catalogue::parse(text).unwrap();
        let result = |status: &str| super::CaseResult { id: "A".into(), area: "a".into(), title: "t".into(), session: None, test_server: false, status: status.into(), reason: None, note: None, checks: Vec::new(), seconds: 0, cpu_percent: None };
        assert!(super::unmet_prerequisites(&c.cases[1], &[result("pass")]).is_empty());
        assert!(super::unmet_prerequisites(&c.cases[1], &[]).is_empty(), "not run yet");
        assert_eq!(super::unmet_prerequisites(&c.cases[1], &[result("fail")]), [("A to pass first".to_string(), "it failed".to_string())]);
        assert_eq!(super::unmet_prerequisites(&c.cases[1], &[result("skip")])[0].1, "it was skipped");
        assert!(super::unmet_prerequisites(&c.cases[0], &[result("fail")]).is_empty(), "A runs after nothing");
    }

    /// The launcher ignores a relative XDG folder and would open the user's own
    /// connections: every case's is passed absolute, the throwaway one.
    #[test]
    fn a_case_never_gets_the_users_own_directory() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(super::CATALOGUE);
        let c = super::cases::Catalogue::load(&path).unwrap();
        let here = std::env::current_dir().unwrap();
        let mut seen = 0;
        for case in &c.cases {
            for (k, v) in super::environment(case).into_iter().filter(|(k, _)| k.starts_with("XDG_")) {
                assert!(v.is_absolute(), "{} {k}", case.id);
                assert!(k != "XDG_DATA_HOME" || v == here.join(super::DIRECTORY_DATA), "{} {}", case.id, v.display());
                seen += 1;
            }
        }
        assert!(seen > 0);
        let debug = c.cases.iter().find(|c| c.env.contains_key("RUSTYTSC_DEBUG")).unwrap();
        assert!(super::environment(debug).contains(&("RUSTYTSC_DEBUG".to_string(), debug.env["RUSTYTSC_DEBUG"].clone().into())));
    }

    /// Verdicts of a run that was stopped stay, but for the cases run again.
    #[test]
    fn verdicts_of_a_stopped_run_are_kept() {
        let text = "[[case]]\nid=\"A\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"a\"\nexpect=[\"p\"]\n[[case]]\nid=\"B\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"b\"\nexpect=[\"p\"]\n";
        let c = super::cases::Catalogue::parse(text).unwrap();
        let result = |id: &str| super::CaseResult { id: id.into(), area: "a".into(), title: "t".into(), session: None, test_server: false, status: "pass".into(), reason: None, note: None, checks: Vec::new(), seconds: 0, cpu_percent: None };
        let state = std::env::temp_dir().join(format!("livetest-state-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&state);
        assert!(super::unfinished(&state).is_empty());
        super::save(&state, &[result("A"), result("B")]).unwrap();
        let kept = super::without(super::unfinished(&state), &[&c.cases[1]]);
        assert_eq!(kept.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["A"]);
        let _ = std::fs::remove_file(&state);
    }

    /// A case whose session doesn't start (its file not written, its `before` command
    /// failed) fails with the reason, is saved for --resume, and the group and the run go on.
    #[test]
    fn a_case_that_does_not_start_fails_and_the_run_goes_on() {
        let text = "[[session]]\nid=\"S\"\ntitle=\"s\"\ncases=[\"A\",\"B\"]\n\
                    [[case]]\nid=\"A\"\narea=\"a\"\ntitle=\"t\"\nauto=true\nexpect=[\"p\"]\n\
                    [[case]]\nid=\"B\"\narea=\"a\"\ntitle=\"t\"\nauto=true\nexpect=[\"p\"]\n\
                    [[case]]\nid=\"C\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"c\"\nauto=true\nsign=\"valid\"\nexpect=[\"p\"]\n";
        let catalogue = super::cases::Catalogue::parse(text).unwrap();
        let work = std::env::temp_dir().join(format!("livetest-not-started-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(work.join("logs")).unwrap();
        let state = work.join("state.json");
        // No signing certificate: C's file can't be written. A and B's preparation fails.
        let target = super::cases::Target { host: "pc.invalid".into(), ..Default::default() };
        fn failing(_: &super::Case, _: &super::Target, file: &std::path::Path, _: &std::path::Path, _: &str, _: &str) -> Result<super::Running, String> {
            assert!(file.exists(), "the file is written first");
            Err("the case's preparation (rustytsc --import) failed: no".into())
        }
        // Where each kind of case connects, and what it signs in with.
        let kinds = "[[case]]\nid=\"R\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"r\"\nexpect=[\"p\"]\n\
                     [[case]]\nid=\"S\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"s\"\ntest_server=true\nexpect=[\"p\"]\n\
                     [[case]]\nid=\"V\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"v\"\nprotocol=\"vnc\"\nexpect=[\"p\"]\n\
                     [[case]]\nid=\"W\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"w\"\nprotocol=\"vnc\"\ntest_server=true\nexpect=[\"p\"]\n";
        let kinds = super::cases::Catalogue::parse(kinds).unwrap();
        let at = |host: &str| super::cases::Target { host: host.into(), ..Default::default() };
        let (sample, mac, xvnc) = (at("127.0.0.1:33890"), at("mac.invalid:5901"), at("127.0.0.1:5975"));
        let mut ctx = super::Ctx { target: &target, local_target: &sample, vnc: Some((&mac, "", "apple-pw")), xvnc: Some(&xvnc), work: &work, sign_in: &super::SignIn::new("CORP\\alice".into(), "pc-pw".to_string().into()), state: &state, total: 4, launch: failing, limits: super::Limits { lines: std::time::Duration::ZERO, close: std::time::Duration::ZERO } };
        let ends = |ctx: &super::Ctx| kinds.cases.iter().map(|c| ctx.endpoint(c).map(|(t, user, password)| format!("{} {user} {}", t.host, password.as_str()))).collect::<Vec<_>>();
        // A VNC server asked for with no name gets the pipe's stand-in for one.
        assert_eq!(
            ends(&ctx),
            [Ok("pc.invalid CORP\\alice pc-pw".to_string()), Ok("127.0.0.1:33890 rustytsc-test test-server".into()), Ok("mac.invalid:5901 vnc apple-pw".into()), Ok("127.0.0.1:5975 vnc xvnctest".into())]
        );
        ctx.vnc = Some((&mac, "carol", "apple-pw"));
        assert_eq!(ends(&ctx)[2], Ok("mac.invalid:5901 carol apple-pw".into()));
        // Without its server a VNC case starts nothing (and never falls back on the
        // remote computer or its account).
        (ctx.vnc, ctx.xvnc) = (None, None);
        assert!(ends(&ctx)[2].is_err() && ends(&ctx)[3].is_err() && ends(&ctx)[0].is_ok());

        let ctx = super::Ctx { target: &target, local_target: &target, vnc: None, xvnc: None, work: &work, sign_in: &super::SignIn::new(String::new(), String::new().into()), state: &state, total: 3, launch: failing, limits: super::Limits { lines: std::time::Duration::ZERO, close: std::time::Duration::ZERO } };
        let mut done = Vec::new();
        for unit in catalogue.units() {
            let todo: Vec<(usize, &super::Case)> = unit.cases.iter().enumerate().map(|(i, c)| (i + 1, *c)).collect();
            super::run_group(&ctx, &unit, &todo, &mut done).unwrap();
        }
        assert_eq!(done.iter().map(|r| (r.id.as_str(), r.status.as_str())).collect::<Vec<_>>(), [("A", "fail"), ("B", "fail"), ("C", "fail")]);
        assert!(done[0].checks.iter().any(|c| !c.ok && c.detail.contains("preparation")));
        assert!(done[2].checks.iter().any(|c| !c.ok && c.detail.contains("signing certificate")));
        // Saved: a resumed run counts them as done and doesn't stop at them again.
        let saved: Vec<super::CaseResult> = serde_json::from_str(&std::fs::read_to_string(&state).unwrap()).unwrap();
        assert_eq!(saved.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["A", "B", "C"]);
        // The shared session's cases have their own logs, as when they run.
        assert!(work.join("logs/A.log").exists() && work.join("logs/B.log").exists());
        let _ = std::fs::remove_dir_all(&work);
    }

    /// A refused sign-in is heard once, from the log's first word on it, and isn't an
    /// error of the case that saved credentials then signed in; a later one is.
    #[test]
    fn a_refused_sign_in_is_not_the_cases_failure() {
        let refused = "[1] [ERROR][com.freerdp.core] - [nla_recv_pdu]: ERRCONNECT_LOGON_FAILURE [0x00020014]\n\
                       [1] [ERROR][com.freerdp.core.rdp] - [rdp_recv_callback_int][0x7]: CONNECTION_STATE_NLA - nla_recv_pdu() fail\n\
                       [1] [ERROR][com.freerdp.core.rdp] - [rdp_recv_callback_int][0x7]: CONNECTION_STATE_NLA status STATE_RUN_FAILED [-1]\n\
                       [1] [ERROR][com.freerdp.core.transport] - [transport_check_fds]: transport_check_fds: transport->ReceiveCallback() - STATE_RUN_FAILED [-1]\n";
        let signed_in = "signed in to the remote computer\n";
        let case = |more: &str| super::cases::Catalogue::parse(&format!("[[case]]\nid=\"A\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"a\"\nauto=true\nexpect=[\"p\"]\n{more}")).unwrap();
        let clean = |more: &str, log: &str| super::checks(&case(more).cases[0], log, log, None, false, false, None).iter().find(|c| c.name.contains("ERROR")).unwrap().ok;
        assert!(clean("", &format!("{refused}{signed_in}")));
        assert!(!clean("", refused), "it never signed in");
        assert!(!clean("", &format!("{signed_in}{refused}")), "refused when it reconnected");
        assert!(!clean("", &format!("[1] [ERROR][com.x] - other\n{refused}{signed_in}")));
        assert!(!clean("test_server=true\n", &format!("{refused}{signed_in}")), "not what you typed");

        let s = super::SignIn::new("CORP\\alice".into(), "x".to_string().into());
        let heard = |log: &str| {
            s.borrow_mut().heard(log);
            s.borrow().refused
        };
        assert!(!heard("nothing of it"));
        assert!(heard(&format!("{refused}{signed_in}")));
        s.borrow_mut().refused = false;
        assert!(!heard(signed_in));
        assert!(!heard(refused), "it had signed in before: the case's own refusal");
    }

    /// `script` in bash, once it has written `up`.
    fn running(script: &str) -> super::Running {
        use std::io::BufRead;
        let mut child = std::process::Command::new("bash").args(["-c", script]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).spawn().unwrap();
        let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        assert_eq!(line, "up\n");
        let pump = std::thread::spawn(move || while out.read_line(&mut line).unwrap_or(0) > 0 {});
        super::Running { child, pumps: vec![pump], panel_out: None, panel_in: None, panel_buf: Vec::new(), orphan: None }
    }

    /// A launcher stopped or dropped takes its session with it: the session has the
    /// runner's pipes, whose end the runner waits for.
    #[test]
    fn what_a_launcher_started_ends_with_it() {
        for stop in [true, false] {
            let t0 = std::time::Instant::now();
            // (Bash has what it puts in the background ignore Ctrl+C.)
            let mut r = running("(trap - INT; exec sleep 60) & echo up; wait");
            let started = super::descendants(r.child.id() as i32);
            assert_eq!(started.len(), 1);
            assert!(started[0].runs());
            if stop {
                r.stop();
            }
            drop(r);
            assert!(!started[0].runs());
            assert!(t0.elapsed().as_secs() < 30, "it waited for the session's own end");
        }
    }

    /// An automatic case fails, and the run goes on, when the session doesn't close, and
    /// when the app it was to kill never connects.
    #[test]
    fn an_automatic_case_that_hangs_fails() {
        let text = "[[case]]\nid=\"A\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"a\"\nauto=true\nexit=\"any\"\nexpect=[\"p\"]\n\
                    [[case]]\nid=\"B\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"b\"\nauto=true\nlauncher=true\nkill=\"app\"\nexpect=[\"p\"]\n";
        let catalogue = super::cases::Catalogue::parse(text).unwrap();
        let work = std::env::temp_dir().join(format!("livetest-hangs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(work.join("logs")).unwrap();
        let state = work.join("state.json");
        let target = super::cases::Target { host: "pc.invalid".into(), ..Default::default() };
        fn hanging(_: &super::Case, _: &super::Target, _: &std::path::Path, _: &std::path::Path, _: &str, _: &str) -> Result<super::Running, String> {
            Ok(running("echo up; sleep 60"))
        }
        let limit = std::time::Duration::from_millis(1);
        let ctx = super::Ctx { target: &target, local_target: &target, vnc: None, xvnc: None, work: &work, sign_in: &super::SignIn::new(String::new(), String::new().into()), state: &state, total: 2, launch: hanging, limits: super::Limits { lines: limit, close: limit } };
        let t0 = std::time::Instant::now();
        let mut done = Vec::new();
        for unit in catalogue.units() {
            super::run_group(&ctx, &unit, &[(1, unit.cases[0])], &mut done).unwrap();
        }
        assert!(t0.elapsed().as_secs() < 30, "it waited for the app's own end");
        let failed = |r: &super::CaseResult| r.checks.iter().filter(|c| !c.ok).map(|c| c.name.clone()).collect::<Vec<_>>();
        assert_eq!(done.iter().map(|r| (r.id.as_str(), r.status.as_str())).collect::<Vec<_>>(), [("A", "fail"), ("B", "fail")]);
        assert_eq!(failed(&done[0]), ["the session closes when asked"]);
        assert_eq!(failed(&done[1]), ["the session outlived the app"]);
        let _ = std::fs::remove_dir_all(&work);
    }

    /// The published results lose the names, never their shape: an account named as a key
    /// or a verdict takes neither away.
    #[test]
    fn published_results_keep_their_shape() {
        let run = super::Run {
            stamp: "2026-12-24_101112".into(),
            utc_offset: "-05:00".into(),
            commit: "abc1234".into(),
            capabilities: vec![("gpu".into(), true, "on pass.example".into())],
            monitors: vec!["0: 1920x1080".into()],
            results: vec![super::CaseResult {
                id: "A1".into(),
                area: "sign-in".into(),
                title: "A test".into(),
                session: None,
                test_server: true,
                status: "pass".into(),
                reason: None,
                note: Some("TEST at 203.0.113.9".into()),
                checks: vec![super::Check { name: "no panic".into(), ok: false, detail: "pass.example refused test".into() }],
                seconds: 1,
                cpu_percent: None,
            }],
        };
        let secrets = super::sanitize::Secrets::new("pass.example", None, "NOTE\\test").with_password("hunter2!");
        let (json, md) = super::published(&run, &secrets).unwrap();
        let back: super::Run = serde_json::from_str(&json).unwrap();
        let r = &back.results[0];
        assert!(r.test_server && r.status == "pass" && r.title == "A test");
        assert_eq!(r.note.as_deref(), Some("<user> at <address>"));
        assert_eq!(r.checks[0].detail, "<host> refused <user>");
        assert_eq!(back.capabilities[0].2, "on <host>");
        assert!(!md.contains("pass.example") && !md.contains("203.0.113.9"), "{md}");
        // The password, in whatever field.
        let mut typed = run.clone();
        typed.results[0].reason = Some("typed hunter2! here".into());
        assert!(super::published(&typed, &secrets).unwrap_err().contains("password"));
        let mut typed = run.clone();
        typed.results[0].title = "hunter2!".into();
        assert!(super::published(&typed, &secrets).unwrap_err().contains("password"));
    }

    #[test]
    fn mistyped_ids_and_requirements_are_refused() {
        let text = "[[case]]\nid=\"A3\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"a\"\nrequires=[\"gpu\"]\nexpect=[\"p\"]\n\
                    [[case]]\nid=\"A4\"\narea=\"a\"\ntitle=\"t\"\ngroup=\"b\"\nrequires=[\"lancher\"]\nexpect=[\"p\"]\n";
        let c = super::cases::Catalogue::parse(text).unwrap();
        let opts = |a: &[&str]| super::parse_opts(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap();
        assert_eq!(super::known_ids(&c, &opts(&["--only", "a3,A4", "--force", "a4"])), Ok(()));
        assert_eq!(super::known_ids(&c, &opts(&["--only", "A3,A44,x"])).unwrap_err(), "--only: no case named A44, X");
        assert!(super::known_ids(&c, &opts(&["--force", "A5"])).unwrap_err().contains("--force"));
        // A capability this machine lacks is known all the same.
        let caps = [("gpu".to_string(), false, "none".to_string()), ("launcher".into(), true, "built".into())];
        assert_eq!(super::known_requirements([&c.cases[0]], &caps), Ok(()));
        let e = super::known_requirements(&c.cases, &caps).unwrap_err();
        assert!(e.contains("A4") && e.contains("lancher"), "{e}");
    }

    /// The system build follows CARGO_TARGET_DIR (a folder of its own beside it), unless
    /// RUSTYTSC_SYSTEM_TARGET_DIR says where it is.
    #[test]
    fn the_system_build_follows_the_target_folder() {
        let at = |build, target: Option<&str>, system: Option<&str>| super::binary_in(build, "/h", target.map(Into::into), system.map(Into::into)).display().to_string();
        assert_eq!(at("system", None, None), "/h/.cache/rustytsc/target-system/debug/rustytsc-session");
        assert_eq!(at("debug", None, None), "/h/.cache/rustytsc/target/debug/rustytsc-session");
        assert_eq!(at("system", Some("/w/target/"), None), "/w/target-system/debug/rustytsc-session");
        assert_eq!(at("release", Some("/w/target"), None), "/w/target/release/rustytsc-session");
        assert_eq!(at("system", Some("/w/target"), Some("/s")), "/s/debug/rustytsc-session");
        assert_eq!(at("debug", Some("/w/target"), Some("/s")), "/w/target/debug/rustytsc-session");
    }

    #[test]
    fn stamps_read_as_local_times() {
        assert_eq!(super::when("2026-11-30_1125"), "2026-11-30 11:25");
        assert_eq!(super::when("2026-11-30_112507"), "2026-11-30 11:25:07");
        assert_eq!(super::when("odd"), "odd");
    }
}
