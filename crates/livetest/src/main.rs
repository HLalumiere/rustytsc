//! rustytsc's live test runner (see `docs/LIVE-TESTS.md`).
//!
//! `livetest run [--only A1,D2] [--area graphics] [--resume] [--force ID,...]`:
//! interactive, in a terminal. It asks for the host and credentials once, probes the
//! machine (`rustytsc-session --capabilities`), asks which monitors to use, generates
//! every case's `.rdp` file from scratch, then runs the cases one by one. Each case shows
//! its steps and pass criteria, launches the session with its log captured, checks the
//! log, and asks for your verdict. Cases whose needs aren't met are skipped with the
//! reason. Full results and logs go to `local/livetest/`; a copy without host or account
//! goes to `docs/live-results/<date>_<time>.md` and `.json`.
//!
//! `livetest check`: parse the catalogue and report problems (no connection).

mod cases;
mod sanitize;

use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use cases::{Case, Catalogue, Target};

const CATALOGUE: &str = "tests/live/cases.toml";
const WORK: &str = "local/livetest";
const PUBLISHED: &str = "docs/live-results";

/// One case's outcome.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CaseResult {
    id: String,
    area: String,
    title: String,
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
    /// `YYYY-MM-DD_HHMM`, local time.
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
                println!("{} cases, all valid", c.cases.len());
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        },
        Some("export") => match export(args.get(1).map(String::as_str).unwrap_or("local/live-cases.json")) {
            Ok(n) => {
                println!("{n} rows");
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        },
        Some("run") => match run(&args[1..]) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("livetest: {e}");
                1
            }
        },
        _ => {
            eprintln!("usage: livetest run [--only IDS] [--area AREA] [--resume] [--force IDS] | livetest check");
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
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok(o)
}

// ---------------------------------------------------------------------------------------
// Terminal

/// The controlling terminal: prompts go there even when output is captured.
fn tty() -> Result<std::fs::File, String> {
    std::fs::OpenOptions::new().read(true).write(true).open("/dev/tty").map_err(|e| format!("no terminal: {e}"))
}

/// Ask a question; `echo` false hides the answer (passwords).
fn ask(label: &str, echo: bool) -> Result<String, String> {
    let mut t = tty()?;
    let _ = write!(t, "{label}");
    let _ = t.flush();
    if !echo {
        let _ = Command::new("stty").arg("-echo").stdin(tty()?).status();
    }
    let mut line = String::new();
    let r = std::io::BufReader::new(tty()?).read_line(&mut line);
    if !echo {
        let _ = Command::new("stty").arg("echo").stdin(tty()?).status();
        let _ = writeln!(t);
    }
    r.map_err(|e| e.to_string())?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

fn say(text: &str) {
    if let Ok(mut t) = tty() {
        let _ = writeln!(t, "{text}");
    }
}

// ---------------------------------------------------------------------------------------
// The machine

/// Where the session binaries are.
fn binary(build: &str) -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    let target = std::env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| format!("{home}/.cache/rustytsc/target"));
    match build {
        "release" => PathBuf::from(format!("{target}/release/rustytsc-session")),
        "system" => PathBuf::from(format!("{home}/.cache/rustytsc/target-system/debug/rustytsc-session")),
        _ => PathBuf::from(format!("{target}/debug/rustytsc-session")),
    }
}

/// `--capabilities` from the session, plus the runner's own.
fn capabilities(monitors: usize, gateway: bool) -> Result<Vec<(String, bool, String)>, String> {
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
    caps.push(("gateway".into(), gateway, if gateway { "a gateway was entered".into() } else { "no gateway entered".into() }));
    caps.push(("monitors2".into(), monitors >= 2, format!("{monitors} monitor(s) selected")));
    caps.push(("monitors3".into(), monitors >= 3, format!("{monitors} monitor(s) selected")));
    caps.push(("not-built".into(), false, "not built yet".into()));
    Ok(caps)
}

/// `/l`'s lines.
fn monitor_list() -> Result<Vec<String>, String> {
    let out = Command::new(binary("debug")).arg("/l").stderr(Stdio::null()).output().map_err(|e| format!("rustytsc-session /l: {e}"))?;
    Ok(String::from_utf8_lossy(&out.stdout).lines().map(str::to_string).filter(|l| !l.trim().is_empty()).collect())
}

fn commit() -> String {
    Command::new("git").args(["rev-parse", "--short", "HEAD"]).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

/// Local `YYYY-MM-DD_HHMM`.
fn stamp() -> String {
    date("+%Y-%m-%d_%H%M")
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

/// Launch `case`, capture its output (also shown) into `log`, wait for it to end.
/// Returns the exit code and the CPU sample, if asked for.
fn launch(case: &Case, target: &Target, file: &Path, log: &Path, account: &str, password: &str) -> Result<(Option<i32>, Option<f64>), String> {
    let mut cmd = Command::new(binary(&case.build));
    if case.no_connect {
        cmd.args(case.args(target));
    } else {
        cmd.arg(file).args(case.args(target));
    }
    cmd.envs(&case.env).stdout(Stdio::piped()).stderr(Stdio::piped());
    // Credentials through a pipe on descriptor 3 (read once by the session).
    let mut keep = None;
    if case.credentials == "normal" || case.credentials == "wrong-first" {
        let mut fds = [0i32; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err("pipe failed".into());
        }
        let wrong = Zeroizing::new(format!("{password}-wrong"));
        let pw = if case.credentials == "wrong-first" { wrong.as_str() } else { password };
        let payload = Zeroizing::new(format!("{account}\n{pw}\n"));
        let n = unsafe { libc::write(fds[1], payload.as_ptr().cast(), payload.len()) };
        unsafe { libc::close(fds[1]) };
        if n != payload.len() as isize {
            unsafe { libc::close(fds[0]) };
            return Err("writing the credentials pipe failed".into());
        }
        let rfd = fds[0];
        cmd.env("RUSTYTSC_CREDENTIALS_FD", "3");
        unsafe {
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(move || {
                if libc::dup2(rfd, 3) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        keep = Some(rfd);
    }
    let spawned = cmd.spawn();
    if let Some(fd) = keep {
        unsafe { libc::close(fd) };
    }
    let mut child = spawned.map_err(|e| format!("{}: {e}", binary(&case.build).display()))?;
    let file = Arc::new(Mutex::new(std::fs::File::create(log).map_err(|e| e.to_string())?));
    let mut pumps = Vec::new();
    for stream in [child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>)].into_iter().flatten() {
        let file = file.clone();
        pumps.push(std::thread::spawn(move || {
            let mut r = std::io::BufReader::new(stream);
            let mut line = Vec::new();
            while r.read_until(b'\n', &mut line).unwrap_or(0) > 0 {
                let _ = std::io::stderr().write_all(&line);
                if let Ok(mut f) = file.lock() {
                    let _ = f.write_all(&line);
                }
                line.clear();
            }
        }));
    }
    let mut cpu = None;
    if case.max_cpu.is_some() {
        let _ = ask("\n>>> When the video plays fullscreen on the remote, press Enter to sample CPU for 15 s… ", true)?;
        let pid = child.id();
        let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
        if let Some(t0) = cpu_ticks(pid) {
            let s0 = Instant::now();
            std::thread::sleep(Duration::from_secs(15));
            if let Some(t1) = cpu_ticks(pid) {
                cpu = Some((t1 - t0) as f64 / ticks / s0.elapsed().as_secs_f64() * 100.0);
                say(&format!(">>> CPU: {:.1}% of one core. Close the session when done.", cpu.unwrap_or(0.0)));
            }
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    for p in pumps {
        let _ = p.join();
    }
    Ok((status.code(), cpu))
}

/// The automatic checks on a finished case.
fn checks(case: &Case, log: &str, exit: Option<i32>, cpu: Option<f64>) -> Vec<Check> {
    let mut out = Vec::new();
    for want in &case.require_log {
        let ok = log.contains(want.as_str());
        out.push(Check { name: format!("log has \"{want}\""), ok, detail: if ok { String::new() } else { "not found".into() } });
    }
    for bad in &case.forbid_log {
        let hit = log.lines().find(|l| l.contains(bad.as_str()));
        out.push(Check { name: format!("log lacks \"{bad}\""), ok: hit.is_none(), detail: hit.unwrap_or_default().to_string() });
    }
    let panic = log.lines().find(|l| l.contains("panicked"));
    out.push(Check { name: "no panic".into(), ok: panic.is_none(), detail: panic.unwrap_or_default().to_string() });
    let errors: Vec<&str> = log
        .lines()
        .filter(|l| l.contains("[ERROR]"))
        .filter(|l| !case.allow_errors.iter().any(|a| l.contains(a.as_str())))
        // FreeRDP's own certificate banners and transport retries are expected noise.
        .filter(|l| !l.contains("com.freerdp.crypto") && !l.contains("BIO_should_retry") && !l.contains("NLA begin failed") && !l.contains("ERRCONNECT_CONNECT_TRANSPORT_FAILED"))
        .collect();
    out.push(Check { name: "no unexpected ERROR lines".into(), ok: errors.is_empty(), detail: errors.iter().take(3).copied().collect::<Vec<_>>().join(" | ") });
    let exit_ok = match case.exit.as_str() {
        "zero" => exit == Some(0),
        "nonzero" => exit.is_some_and(|c| c != 0),
        _ => true,
    };
    out.push(Check { name: format!("exit {}", case.exit), ok: exit_ok, detail: format!("{exit:?}") });
    if let Some(max) = case.max_cpu {
        let ok = cpu.is_some_and(|c| c <= max);
        out.push(Check { name: format!("CPU ≤ {max}% of one core"), ok, detail: cpu.map_or("not sampled".into(), |c| format!("{c:.1}%")) });
    }
    out
}

// ---------------------------------------------------------------------------------------
// The run

fn run(args: &[String]) -> Result<(), String> {
    let opts = parse_opts(args)?;
    let catalogue = Catalogue::load(Path::new(CATALOGUE))?;
    let work = PathBuf::from(WORK);
    std::fs::create_dir_all(work.join("logs")).map_err(|e| e.to_string())?;

    say("rustytsc live test. Nothing you type here is stored or shown to Claude.\n");
    let host = ask("Remote computer (host or host:port): ", true)?;
    if host.is_empty() {
        return Err("no remote computer".into());
    }
    let gateway = Some(ask("RD Gateway (Enter for none): ", true)?).filter(|g| !g.is_empty());
    let account = ask("Username (DOMAIN\\user): ", true)?;
    let password = Zeroizing::new(ask("Password: ", false)?);
    if account.is_empty() || password.is_empty() {
        return Err("username and password are needed".into());
    }

    let list = monitor_list()?;
    say("\nMonitors (/l):");
    for l in &list {
        say(&format!("  {l}"));
    }
    let pick = ask("Monitors to use for the multi-monitor cases (ids, comma-separated; Enter for all): ", true)?;
    let ids: Vec<u32> = list.iter().filter_map(|l| l.split(':').next()?.trim().parse().ok()).collect();
    let monitors: Vec<u32> = if pick.trim().is_empty() { ids.clone() } else { pick.split(',').filter_map(|s| s.trim().parse().ok()).filter(|i| ids.contains(i)).collect() };
    let chosen_lines: Vec<String> = list.iter().filter(|l| l.split(':').next().and_then(|s| s.trim().parse::<u32>().ok()).is_some_and(|i| monitors.contains(&i))).cloned().collect();

    let caps = capabilities(monitors.len(), gateway.is_some())?;
    say("\nThis machine:");
    for (n, ok, why) in &caps {
        say(&format!("  {n:<17} {} ({why})", if *ok { "yes" } else { "no " }));
    }
    let target = Target { host: host.clone(), gateway: gateway.clone(), monitors: monitors.clone() };

    // Resume: keep the verdicts of the latest unfinished run.
    let state = work.join("state.json");
    let mut done: Vec<CaseResult> = if opts.resume { std::fs::read_to_string(&state).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default() } else { Vec::new() };
    let selected: Vec<&Case> = catalogue
        .cases
        .iter()
        .filter(|c| opts.only.is_empty() || opts.only.contains(&c.id.to_ascii_uppercase()))
        .filter(|c| opts.area.as_ref().is_none_or(|a| &c.area == a))
        .collect();
    say(&format!("\n{} case(s) to run. Answer the first certificate question with 'a' (always).\n", selected.len()));

    for (n, case) in selected.iter().enumerate() {
        if done.iter().any(|r| r.id == case.id) {
            continue;
        }
        let header = format!("[{}/{}] {} — {} ({})", n + 1, selected.len(), case.id, case.title, case.area);
        let missing: Vec<(String, String)> = case
            .requires
            .iter()
            .filter_map(|r| match caps.iter().find(|(n, _, _)| n == r) {
                Some((_, true, _)) => None,
                Some((n, false, why)) => Some((n.clone(), why.clone())),
                None => Some((r.clone(), "unknown capability".into())),
            })
            .collect();
        if !missing.is_empty() && !opts.force.contains(&case.id.to_ascii_uppercase()) {
            let reason = missing.iter().map(|(n, why)| format!("needs {n} ({why})")).collect::<Vec<_>>().join("; ");
            say(&format!("{header}\n    skipped: {reason}\n"));
            done.push(CaseResult { id: case.id.clone(), area: case.area.clone(), title: case.title.clone(), status: "skip".into(), reason: Some(reason), note: None, checks: Vec::new(), seconds: 0, cpu_percent: None });
            save(&state, &done)?;
            continue;
        }
        loop {
            say(&format!("{header}\n  Do:   {}\n  Pass: {}\n", case.steps.trim(), case.pass.trim()));
            let file = case.write(&target, &work)?;
            let log = work.join("logs").join(format!("{}.log", case.id));
            let started = Instant::now();
            let (exit, cpu) = launch(case, &target, &file, &log, &account, &password)?;
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            let checks = checks(case, &text, exit, cpu);
            let failed: Vec<&Check> = checks.iter().filter(|c| !c.ok).collect();
            say("");
            if failed.is_empty() {
                say("  Automatic checks: all passed.");
            } else {
                say("  Automatic checks FAILED:");
                for c in &failed {
                    say(&format!("    ✗ {}{}", c.name, if c.detail.is_empty() { String::new() } else { format!(": {}", c.detail) }));
                }
            }
            say(&format!("  Pass criteria: {}", case.pass.trim()));
            let v = ask("  Verdict — [p]ass, [f]ail, [s]kip, [r]etry: ", true)?.to_ascii_lowercase();
            let status = match v.chars().next() {
                Some('p') => "pass",
                Some('f') => "fail",
                Some('s') => "skip",
                _ => continue, // retry (or anything else): run it again
            };
            let note = Some(ask("  Note (Enter for none): ", true)?).filter(|s| !s.is_empty());
            let reason = if status == "skip" { note.clone().or(Some("skipped by you".into())) } else { None };
            done.push(CaseResult { id: case.id.clone(), area: case.area.clone(), title: case.title.clone(), status: status.into(), reason, note, checks, seconds: started.elapsed().as_secs(), cpu_percent: cpu });
            save(&state, &done)?;
            say("");
            break;
        }
    }

    let run = Run { stamp: stamp(), utc_offset: utc_offset(), commit: commit(), capabilities: caps, monitors: chosen_lines, results: done };
    let full = serde_json::to_string_pretty(&run).map_err(|e| e.to_string())?;
    std::fs::write(work.join(format!("results-{}.json", run.stamp)), &full).map_err(|e| e.to_string())?;
    std::fs::write(work.join(format!("results-{}.md", run.stamp)), markdown(&run)).map_err(|e| e.to_string())?;
    // The committed copy, without host or account.
    let secrets = sanitize::Secrets::new(&host, gateway.as_deref(), &account).with_addresses(&host);
    let json = secrets.scrub(&full)?;
    let md = secrets.scrub(&markdown(&run))?;
    std::fs::create_dir_all(PUBLISHED).map_err(|e| e.to_string())?;
    std::fs::write(Path::new(PUBLISHED).join(format!("{}.json", run.stamp)), json).map_err(|e| e.to_string())?;
    std::fs::write(Path::new(PUBLISHED).join(format!("{}.md", run.stamp)), md).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&state);
    let count = |s: &str| run.results.iter().filter(|r| r.status == s).count();
    say(&format!(
        "Done: {} passed, {} failed, {} skipped. Results: {PUBLISHED}/{}.md (sanitised) and {WORK}/results-{}.md. Tell Claude the run is finished.",
        count("pass"),
        count("fail"),
        count("skip"),
        run.stamp,
        run.stamp
    ));
    Ok(())
}

/// Every published (sanitised) run as one row per case, oldest run first, for the results
/// artifact: `run`, `commit`, `case`, `area`, `title`, `status`, `reason`, `note`, `cpu`.
fn export(out: &str) -> Result<usize, String> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(PUBLISHED)
        .map_err(|e| format!("{PUBLISHED}: {e}"))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    let mut rows = Vec::new();
    for f in files {
        let run: Run = serde_json::from_str(&std::fs::read_to_string(&f).map_err(|e| e.to_string())?).map_err(|e| format!("{}: {e}", f.display()))?;
        let when = when(&run.stamp);
        for r in &run.results {
            rows.push(serde_json::json!({
                "run": when, "commit": run.commit, "case": r.id, "area": r.area, "title": r.title,
                "status": r.status, "reason": r.reason.clone().unwrap_or_default(),
                "note": r.note.clone().unwrap_or_default(), "cpu": r.cpu_percent,
            }));
        }
    }
    let n = rows.len();
    std::fs::write(out, serde_json::to_string(&rows).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    Ok(n)
}

/// Write the verdicts so far (for `--resume`).
fn save(path: &Path, done: &[CaseResult]) -> Result<(), String> {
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
        md.push_str(&format!("| {} {} | {} | {mark} | {} |\n", r.id, r.title, r.area, details.join("; ").replace('|', "/")));
    }
    md
}

/// `2026-11-30_1125` as `2026-11-30 11:25` (local time, as stamped).
fn when(stamp: &str) -> String {
    match stamp.split_once('_') {
        Some((day, hm)) if hm.len() == 4 => format!("{day} {}:{}", &hm[..2], &hm[2..]),
        _ => stamp.replace('_', " "),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn stamps_read_as_local_times() {
        assert_eq!(super::when("2026-11-30_1125"), "2026-11-30 11:25");
        assert_eq!(super::when("odd"), "odd");
    }
}
