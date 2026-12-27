//! The connections directory from the terminal: `--list`, `--import` and
//! `--directory-password`. They run in the calling process, without a window; a
//! password is read from the terminal without echo.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use directory::keyring::Keyring;
use directory::{import, Directory, Error, Kind, NodeId, Secrets, Store};
use rdpfile::trust::Redirection;
use zeroize::{Zeroize, Zeroizing};

/// Whether a person can answer here: standard input is a terminal.
fn interactive() -> bool {
    // SAFETY: isatty only asks about descriptor 0.
    unsafe { libc::isatty(0) == 1 }
}

/// Read a line from the terminal with echo off. `None` without a terminal, and when it is
/// cancelled: Ctrl+C, or Ctrl+D with nothing typed (an empty line is an empty password).
pub fn read_password(prompt: &str) -> Option<Zeroizing<String>> {
    if !interactive() {
        return None;
    }
    let tty = std::fs::OpenOptions::new().read(true).write(true).open("/dev/tty").ok()?;
    let fd = std::os::fd::AsRawFd::as_raw_fd(&tty);
    let mut out = &tty;
    // SAFETY: termios on our own terminal descriptor; restored below.
    let mut old: libc::termios = unsafe { std::mem::zeroed() };
    let have_old = unsafe { libc::tcgetattr(fd, &mut old) } == 0;
    let mut bytes = Zeroizing::new(Vec::new());
    loop {
        let _ = write!(out, "{prompt}");
        let _ = out.flush();
        // Echo off, and Ctrl+C and Ctrl+Z read as keys: as signals, the terminal would
        // stop or end rustytsc with echo still off, and bring it back (fg) with echo on.
        let echo_off = have_old && unsafe { libc::tcsetattr(fd, libc::TCSANOW, &prompt_mode(&old)) } == 0;
        let ends = if echo_off { [old.c_cc[libc::VINTR], old.c_cc[libc::VSUSP]] } else { [b'\n'; 2] };
        let read = read_secret_line(&tty, &mut bytes, &ends.map(|c| if c == 0 { b'\n' } else { c }));
        if echo_off {
            unsafe { libc::tcsetattr(fd, libc::TCSANOW, &old) };
        }
        if !read.ok()? {
            let _ = writeln!(out);
            return None;
        }
        let end = if echo_off { line_end(&bytes, &old) } else { End::Line };
        if end == End::Line {
            break;
        }
        // With echo back on, the signal the key stands for: Ctrl+C ends rustytsc as it
        // would have; after Ctrl+Z and fg, the prompt is asked again.
        bytes.zeroize();
        let _ = writeln!(out);
        // SAFETY: raise only sends this process a signal.
        unsafe { libc::raise(if end == End::Interrupt { libc::SIGINT } else { libc::SIGTSTP }) };
        if end == End::Interrupt {
            // SIGINT ignored here (nohup, a parent's choice): a cancel.
            return None;
        }
    }
    while bytes.last().is_some_and(|b| matches!(b, b'\n' | b'\r')) {
        bytes.pop();
    }
    // The same buffer becomes the String (no copy); not text: wiped and refused.
    match String::from_utf8(std::mem::take(&mut *bytes)) {
        Ok(s) => Some(Zeroizing::new(s)),
        Err(e) => {
            e.into_bytes().zeroize();
            None
        }
    }
}

/// How a line typed at the password prompt ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Line,
    /// The terminal's interrupt key (Ctrl+C).
    Interrupt,
    /// Its suspend key (Ctrl+Z).
    Suspend,
}

/// The terminal's mode at the password prompt, from its mode `old`: no echo (but the
/// final newline), no signals from keys, and the interrupt and suspend keys ending the
/// line, so that [`line_end`] sees them as soon as they are typed. The second line end
/// (VEOL2) counts only with IEXTEN, which a terminal set to `-iexten` doesn't have.
fn prompt_mode(old: &libc::termios) -> libc::termios {
    let mut t = *old;
    t.c_lflag &= !(libc::ECHO | libc::ISIG);
    t.c_lflag |= libc::ECHONL | libc::IEXTEN;
    t.c_cc[libc::VEOL] = old.c_cc[libc::VINTR];
    t.c_cc[libc::VEOL2] = old.c_cc[libc::VSUSP];
    t
}

/// How `line`, read in [`prompt_mode`] made from `old`, ended.
fn line_end(line: &[u8], old: &libc::termios) -> End {
    // A key set to 0 is disabled (_POSIX_VDISABLE on Linux).
    let key = |i: usize| Some(old.c_cc[i]).filter(|&c| c != 0);
    match line.last().copied() {
        Some(c) if Some(c) == key(libc::VINTR) => End::Interrupt,
        Some(c) if Some(c) == key(libc::VSUSP) => End::Suspend,
        // The quit key (Ctrl+\) has no line end left to take it, so it is seen when the
        // line ends: it cancels as the interrupt key does, rather than going into the
        // password. Not SIGQUIT: its core dump would hold what was typed before.
        _ if key(libc::VQUIT).is_some_and(|q| line.contains(&q)) => End::Interrupt,
        _ => End::Line,
    }
}

/// One line from the terminal into `out`, as the session's prompt reads it: straight
/// from the descriptor (no BufReader buffer left behind) into a buffer reserved up front
/// (no regrowth leaving copies), the chunk wiped after.
/// `ends`: other bytes that end a line ([`prompt_mode`]'s keys). False when the input
/// ended (Ctrl+D) before anything was typed.
fn read_secret_line(mut tty: &std::fs::File, out: &mut Vec<u8>, ends: &[u8]) -> std::io::Result<bool> {
    const MAX: usize = 4096; // a terminal's line editor holds no more
    out.reserve_exact(MAX);
    let mut chunk = [0u8; 256];
    let res = loop {
        match std::io::Read::read(&mut tty, &mut chunk) {
            Ok(0) => break Ok(!out.is_empty()),
            Ok(n) => {
                let room = MAX - out.len();
                out.extend_from_slice(&chunk[..n.min(room)]);
                // A read in canonical mode returns at most one line, so whatever ended
                // it (a newline, or a key `ends` names) is its last byte.
                if chunk[..n].contains(&b'\n') || ends.contains(&chunk[n - 1]) || out.len() == MAX {
                    break Ok(true);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => break Err(e),
        }
    };
    chunk.zeroize();
    res
}

/// A line answering a question on `tty`; `None` when no more comes (Ctrl+D, or a terminal
/// that has gone, which would be asked again for good).
fn answer(tty: impl std::io::Read) -> Option<String> {
    let mut line = String::new();
    match std::io::BufReader::new(tty).read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line),
    }
}

/// Ask a yes/no question on the terminal (no terminal: no).
fn confirm(question: &str) -> bool {
    if !interactive() {
        eprintln!("{question} No (nobody to ask: standard input isn't a terminal).");
        return false;
    }
    let Ok(tty) = std::fs::OpenOptions::new().read(true).write(true).open("/dev/tty") else { return false };
    let mut out = &tty;
    let _ = write!(out, "{question} [y/N] ");
    let _ = out.flush();
    answer(&tty).is_some_and(|line| matches!(line.trim(), "y" | "Y" | "yes" | "Yes"))
}

/// Group setting differences as lines for a question: `Work: Use all my monitors (use
/// multimon): not set → 1`. Those that matter come first, up to [`MOST_THAT_MATTER`]
/// (accounts, the protocol, what is shared with the computer, security, where a connection
/// goes and what it starts), then others up to `max` lines: a file can hold any number of
/// settings nobody knows, which would otherwise fill the list.
pub fn describe_group_differences(diffs: &[directory::import::GroupDiff], max: usize) -> Vec<String> {
    let all = || diffs.iter().flat_map(|d| d.changes.iter().map(move |c| (d, c)));
    let (first, rest): (Vec<_>, Vec<_>) = all().partition(|(_, c)| matters(&c.0));
    let (total, room) = (first.len() + rest.len(), max.saturating_sub(first.len()));
    let unseen = first.len().saturating_sub(MOST_THAT_MATTER);
    let mut lines: Vec<String> = first
        .into_iter()
        .take(MOST_THAT_MATTER)
        .chain(rest.into_iter().take(room))
        .map(|(d, (key, mine, theirs))| {
            let name = match rdpfile::catalog::find(key) {
                Some(s) => format!("{} ({key})", s.label),
                None => brief(key),
            };
            let v = |x: &Option<String>| x.as_deref().map_or("not set".into(), brief);
            format!("{}: {name}: {} → {}", shown(&d.path), v(mine), v(theirs))
        })
        .collect();
    if unseen > 0 {
        lines.push(format!("… and {} more, {unseen} of them about accounts, sharing, security or routes", total - lines.len()));
    } else if total > lines.len() {
        lines.push(format!("… and {} more", total - lines.len()));
    }
    lines
}

/// The most differences that matter shown in a question.
const MOST_THAT_MATTER: usize = 40;

/// Whether a difference between groups in `key` may hand over an account, share something
/// of this computer, weaken a check, or lead a connection elsewhere.
fn matters(key: &str) -> bool {
    use rdpfile::catalog::{find, steers, Page, Trust, PROTOCOL_KEY};
    matches!(key, "account" | "gateway account")
        || key == PROTOCOL_KEY
        || rdpfile::trust::Redirection::keys().any(|k| k == key)
        || find(key).is_some_and(|s| s.trust != Trust::Applied || s.page == Page::Security || steers(key))
}

/// Whether more differences matter than a question shows: someone else's group settings
/// then don't come in, as nobody could see what they are.
pub fn too_many_to_judge(diffs: &[import::GroupDiff]) -> bool {
    diffs.iter().flat_map(|d| &d.changes).filter(|c| matters(&c.0)).count() > MOST_THAT_MATTER
}

/// What is said then.
pub const TOO_MANY: &str = "That is too much to look through, so your groups can only keep their own settings.";

/// A file's text as part of a line of a question: on one line, and not so long that it
/// pushes the other lines out of sight.
fn brief(s: &str) -> String {
    const MOST: usize = 200;
    let mut out = shown(s.chars().take(MOST).collect::<String>());
    if s.chars().nth(MOST).is_some() {
        out.push('…');
    }
    out
}

/// What isn't asked about groups in someone else's directory ([`import::merge`]).
pub const FOREIGN_GROUPS: &str = "The protocol, gateways, ports and programs your groups set stay as they are either way.";

/// Ask whose settings same-named groups keep when they differ: `None` skips the file.
/// With no terminal, this directory's are kept. `foreign`: the file is someone else's.
fn ask_group_settings(file: &Path, diffs: &[import::GroupDiff], foreign: bool) -> Option<import::GroupSettings> {
    eprintln!("Groups in {} have other settings than the same groups here (here → in the file):", shown(file.display()));
    for l in describe_group_differences(diffs, 30) {
        eprintln!("  {}", shown(l));
    }
    let only_mine = foreign && too_many_to_judge(diffs);
    if foreign {
        eprintln!("{}", if only_mine { TOO_MANY } else { FOREIGN_GROUPS });
    }
    if !interactive() {
        eprintln!("Keeping this directory's group settings (nobody to ask: standard input isn't a terminal).");
        return Some(import::GroupSettings::Mine);
    }
    let Ok(tty) = std::fs::OpenOptions::new().read(true).write(true).open("/dev/tty") else { return Some(import::GroupSettings::Mine) };
    loop {
        let mut out = &tty;
        let theirs = if only_mine { "" } else { " [t]heirs (use the file's)," };
        let _ = write!(out, "[m]ine (keep these groups' settings),{theirs} or [s]kip this file? ");
        let _ = out.flush();
        match answer(&tty)?.trim() {
            "m" | "M" => return Some(import::GroupSettings::Mine),
            "t" | "T" if !only_mine => return Some(import::GroupSettings::Theirs),
            "s" | "S" => return None,
            _ => {}
        }
    }
}

/// Ask how to merge entries that are already there: `None` skips the file. With no
/// terminal, both are kept.
fn ask_conflict(file: &Path, clash: &[String]) -> Option<import::OnConflict> {
    eprintln!("{} {} in {} {} already in the directory:", clash.len(), if clash.len() == 1 { "entry" } else { "entries" }, shown(file.display()), if clash.len() == 1 { "is" } else { "are" });
    for c in clash.iter().take(20) {
        eprintln!("  {}", shown(c));
    }
    if clash.len() > 20 {
        eprintln!("  … and {} more", clash.len() - 20);
    }
    if !interactive() {
        eprintln!("Keeping both (nobody to ask: standard input isn't a terminal); the imported ones get a number.");
        return Some(import::OnConflict::KeepBoth);
    }
    let Ok(tty) = std::fs::OpenOptions::new().read(true).write(true).open("/dev/tty") else { return Some(import::OnConflict::KeepBoth) };
    loop {
        let mut out = &tty;
        let _ = write!(out, "[r]eplace them, [k]eep both (the imported ones get a number), or [s]kip this file? ");
        let _ = out.flush();
        match answer(&tty)?.trim() {
            "r" | "R" => return Some(import::OnConflict::Replace),
            "k" | "K" => return Some(import::OnConflict::KeepBoth),
            "s" | "S" => return None,
            _ => {}
        }
    }
}

/// Open the directory at `path`: by the keyring, else by a password typed here.
pub fn open(path: &Path) -> Result<Store, String> {
    if !path.exists() {
        return Err(format!("there is no connections directory yet ({}); rustytsc --import=FILE.rdp or --import=FOLDER creates one", path.display()));
    }
    match Store::open(path, Some(&Keyring), None) {
        Err(Error::NeedPassword) => {}
        other => return other.map_err(|e| e.to_string()),
    }
    for _ in 0..3 {
        let Some(pw) = read_password("Directory password: ") else {
            return Err(if interactive() { "the directory needs its password, and none was given" } else { "the directory needs its password, and there is no terminal to ask on" }.into());
        };
        match Store::open(path, Some(&Keyring), Some(&pw)) {
            Err(Error::WrongPassword) => eprintln!("That password is wrong."),
            other => return other.map_err(|e| e.to_string()),
        }
    }
    Err("the password was wrong three times".into())
}

/// A new password typed twice; `None` if they differ, it was cancelled, or no terminal.
fn new_password(prompt: &str) -> Option<Zeroizing<String>> {
    let a = read_password(prompt)?;
    let b = read_password("Again: ")?;
    if *a != *b {
        eprintln!("The two passwords differ.");
        return None;
    }
    Some(a)
}

/// Open the directory, or make a new one: with the keyring, else with a password typed
/// here. A new one isn't there until it is saved: what opens it comes with it, for
/// [`settle_new`] once that is tried.
fn open_or_create(path: &Path) -> Result<(Store, Option<&'static str>), String> {
    if path.exists() {
        return open(path).map(|s| (s, None));
    }
    match Store::create(path, Directory::new(), Some(&Keyring), None) {
        Ok(s) => Ok((s, Some("your desktop keyring"))),
        Err(Error::Keyring(why)) => {
            eprintln!("The desktop keyring can't hold the directory's key ({why}), so it needs a password.");
            let pw = new_password("New directory password: ").filter(|p| !p.is_empty()).ok_or("no password, no directory")?;
            let s = Store::create(path, Directory::new(), None, Some(&pw)).map_err(|e| e.to_string())?;
            Ok((s, Some("its password")))
        }
        Err(e) => Err(e.to_string()),
    }
}

/// A new directory that `opener` opens was `saved`, or not: say that it is there, or take
/// the key made for it out of the keyring again, where nothing would ever use it.
fn settle_new(s: &Store, opener: &str, saved: bool, keyring: &dyn Secrets) -> Option<String> {
    if saved {
        return Some(format!("Created the connections directory {}, opened by {opener}.", s.path().display()));
    }
    if s.has_keyring() {
        if let Err(e) = keyring.clear(&s.id()) {
            eprintln!("rustytsc: couldn't remove the key of a directory that wasn't created from the keyring: {}", shown(e));
        }
    }
    None
}

fn save(s: &mut Store) -> Result<(), String> {
    match s.save() {
        Err(Error::ChangedOnDisk) => Err("the directory changed on disk meanwhile (another rustytsc?); nothing was saved, try again".into()),
        // The directory itself was saved: what the caller did stands, and says so.
        Err(e @ Error::BackupsNotRekeyed(_)) => {
            eprintln!("rustytsc: warning: {}", shown(e));
            Ok(())
        }
        other => other.map_err(|e| e.to_string()),
    }
}

/// Text from files or the directory as safe to print on a terminal: control characters
/// (escape sequences, line breaks that would forge lines) and direction-changing ones as
/// `?`. Names come from imported files, which anyone may have written.
fn shown(s: impl std::fmt::Display) -> String {
    s.to_string()
        .chars()
        .map(|c| if c.is_control() || matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}') { '?' } else { c })
        .collect()
}

fn fail(e: String) -> ExitCode {
    eprintln!("rustytsc: {}", shown(e));
    ExitCode::FAILURE
}

/// Print `text` (whole lines), as the last thing a command does. What reads it may stop
/// before the end (`rustytsc --list | head`): that is no failure.
pub fn print(text: &str) -> ExitCode {
    match write_to(std::io::stdout().lock(), text) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(format!("couldn't write the output: {e}")),
    }
}

fn write_to(mut out: impl Write, text: &str) -> std::io::Result<()> {
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        r => r,
    }
}

/// `--list`: the tree, one entry a line, groups ending in `/`, connections with their
/// computer.
pub fn list() -> ExitCode {
    let s = match open(&directory::default_path()) {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    let mut out = String::new();
    print_tree(&s.dir, s.dir.root, 0, &mut out);
    if out.is_empty() {
        out.push_str("(the directory is empty)\n");
    }
    print(&out)
}

fn print_tree(dir: &Directory, id: NodeId, depth: usize, out: &mut String) {
    for n in dir.children(id) {
        let indent = "  ".repeat(depth);
        match n.kind {
            Kind::Group => {
                out.push_str(&format!("{indent}{}/\n", shown(&n.name)));
                print_tree(dir, n.id, depth + 1, out);
            }
            Kind::Connection => {
                // (With its protocol, where the address alone wouldn't say it: vnc://host.)
                let host = crate::model::entry_address(dir, n.id).map_or_else(String::new, |h| format!("  ({})", shown(h)));
                out.push_str(&format!("{indent}{}{host}\n", shown(&n.name)));
            }
        }
    }
}

/// What an `.rdp` file the user didn't save in rustytsc may bring in: asked here, as
/// the session's consent dialog would ask before connecting it. The redirections in
/// `allow` (`--allow=`) need no asking; without a terminal the others are refused.
/// `saved`: the files rustytsc saved.
fn consent(saved: &crate::store::SavedFiles, path: &Path, file: &rdpfile::RdpFile, allow: &[Redirection]) -> import::Kept {
    if let Some(kept) = crate::store::kept(crate::store::trust_of_content(saved, path, file), file) {
        return kept;
    }
    let (mut allowed, asked): (Vec<_>, Vec<_>) = rdpfile::trust::requested(file).into_iter().partition(|r| allow.contains(r));
    if !asked.is_empty() {
        let names: Vec<&str> = asked.iter().map(|r| r.label()).collect();
        if confirm(&format!("{} asks for access to: {}. Allow it for this connection?", shown(path.display()), names.join(", "))) {
            allowed.extend(asked);
        }
    }
    import::Kept::Foreign(rdpfile::trust::restrict_for_import(file, &allowed))
}

/// The redirections `--allow=a,b` switches name (the session's switch, here for
/// imports); an unknown name is an error.
pub fn allowed(switches: &[String]) -> Result<Vec<Redirection>, String> {
    let mut out = Vec::new();
    for s in switches {
        let Some(v) = s.strip_prefix("--allow=") else { continue };
        for name in v.split(',').filter(|n| !n.trim().is_empty()) {
            out.push(Redirection::from_name(name).ok_or_else(|| format!("--allow: unknown redirection {}", name.trim()))?);
        }
    }
    Ok(out)
}

/// `--import`: each path into `into` (a group path, else the top).
pub fn import(paths: &[PathBuf], into: Option<&str>, allow: &[Redirection]) -> ExitCode {
    let (mut s, new) = match open_or_create(&directory::default_path()) {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    let r = import_into(&mut s, paths, into, allow);
    if let Some(line) = new.and_then(|opener| settle_new(&s, opener, r.is_ok(), &Keyring)) {
        eprintln!("{line}");
    }
    match r {
        Ok(out) => print(&out),
        Err(e) => fail(e),
    }
}

/// [`import`] into the open directory, saved: what to print.
fn import_into(s: &mut Store, paths: &[PathBuf], into: Option<&str>, allow: &[Redirection]) -> Result<String, String> {
    let saved = crate::store::SavedFiles::load();
    let consent = |p: &Path, f: &rdpfile::RdpFile| consent(&saved, p, f, allow);
    let group = match into.map(|g| s.dir.find(g)) {
        None => s.dir.root,
        Some(Ok(g)) if s.dir.get(g).is_some_and(|n| n.kind == Kind::Group) => g,
        Some(Ok(_)) => return Err(format!("{:?} is a connection, not a group", into.unwrap_or_default())),
        Some(Err(e)) => return Err(e.to_string()),
    };
    let one = |dir: &mut Directory, p: &Path| {
        if p.is_dir() {
            import::import_folder(dir, group, p, &consent).map(|(g, n, skipped)| {
                for k in skipped {
                    eprintln!("skipped: {}", shown(k));
                }
                Some(Added::Group(g, n))
            })
        } else if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("rtd")) {
            import_rtd(dir, group, p, allow, &Keyring).map(|r| r.map(|m| Added::Merged(group, m)))
        } else {
            import::import_rdp(dir, group, p, &consent).map(|c| Some(Added::Connection(c)))
        }
    };
    // All or nothing: a path that fails saves none of them, so no line says otherwise.
    let (lines, total) = import_all(&mut s.dir, paths, one)?;
    save(s).map_err(|e| format!("{e} (nothing was imported)"))?;
    let mut out: String = lines.iter().map(|l| format!("{l}\n")).collect();
    out.push_str(&format!("{total} connection{} added.\n", if total == 1 { "" } else { "s" }));
    Ok(out)
}

/// Each of `paths` into `dir` by `one`: the line to print for each, and how many
/// connections came in; on the first failure, why, saying that nothing was imported.
fn import_all(dir: &mut Directory, paths: &[PathBuf], mut one: impl FnMut(&mut Directory, &Path) -> Result<Option<Added>, Error>) -> Result<(Vec<String>, usize), String> {
    let mut lines = Vec::new();
    let mut total = 0;
    for p in paths {
        match one(dir, p) {
            Ok(Some(added)) => {
                total += added.connections();
                lines.push(import_line(dir, &p.display().to_string(), added));
            }
            Ok(None) => lines.push(format!("{}: skipped", shown(p.display()))),
            Err(e) => return Err(format!("{}: {e} (nothing was imported)", p.display())),
        }
    }
    Ok((lines, total))
}

/// What one path given to `--import` added.
#[derive(Debug, Clone)]
enum Added {
    /// An `.rdp` file: its new connection.
    Connection(NodeId),
    /// A folder: its new group, and how many connections came in.
    Group(NodeId, usize),
    /// An `.rtd` file: the group it was merged into (one already there, the top level
    /// without `--into`), and what that did.
    Merged(NodeId, import::Merged),
}

impl Added {
    fn connections(&self) -> usize {
        match self {
            Added::Connection(_) => 1,
            Added::Group(_, n) => *n,
            Added::Merged(_, m) => m.connections,
        }
    }
}

/// The line `--import` prints for `file`. A file or folder that made an entry of its own
/// names it, a group with a slash as `--list` shows it. An `.rtd` file is merged into a
/// group that was already there: a sentence names that group, or the top level, which
/// has no name (#31: the line used to end in an arrow with nothing after it).
fn import_line(dir: &Directory, file: &str, added: Added) -> String {
    let file = shown(file);
    match added {
        Added::Connection(c) => format!("{file} → {}", shown(dir.path(c))),
        Added::Group(g, _) => format!("{file} → {}/", shown(dir.path(g))),
        Added::Merged(g, m) => {
            let what = if m.connections == 1 { "1 connection".to_string() } else { format!("{} connections", m.connections) };
            let place = if g == dir.root { "the top level".to_string() } else { format!("the group {}", shown(dir.path(g))) };
            let how = if m.replaced + m.renamed > 0 { format!(" ({} replaced, {} kept beside)", m.replaced, m.renamed) } else { String::new() };
            format!("{file}: {what} merged into {place}{how}.")
        }
    }
}

/// Another directory (exported with a password, or a copy of this one), merged into
/// `group`: what that did, `None` if skipped.
fn import_rtd(dir: &mut Directory, group: NodeId, p: &Path, allow: &[Redirection], keyring: &dyn directory::Secrets) -> Result<Option<import::Merged>, Error> {
    // One read: whether it is an export of ours is decided on the bytes opened, not on a
    // second read that may find another file.
    let (bytes, trust) = crate::store::read_trusted(p, crate::store::RTD_MAX).map_err(|e| Error::Io(p.into(), e))?;
    // The keyring first: a copy saved when the password changed elsewhere opens only by
    // it. It opens no one else's file: a keyring slot must unwrap under the key this
    // user's keyring keeps. An export has no keyring slot, so the keyring isn't asked.
    let mut other = match Store::open_bytes(p, &bytes, Some(keyring), None) {
        Err(Error::NeedPassword) => {
            let pw = read_password(&format!("Password of {}: ", shown(p.display()))).ok_or(Error::NeedPassword)?;
            Store::open_bytes(p, &bytes, None, Some(&pw))?
        }
        other => other?,
    };
    // Not exported here: someone else's, so asked about as an .rdp file from elsewhere.
    if trust != crate::store::Trust::Own {
        let (mut allowed, asked): (Vec<_>, Vec<_>) = import::requested(&other.dir).into_iter().partition(|r| allow.contains(r));
        if !asked.is_empty() {
            let names: Vec<&str> = asked.iter().map(|r| r.label()).collect();
            if confirm(&format!("The connections in {} ask for access to: {}. Allow it for them?", shown(p.display()), names.join(", "))) {
                allowed.extend(asked);
            }
        }
        other.dir = import::restrict(&other.dir, &allowed)?;
    }
    let diffs = import::group_differences(dir, group, &other.dir);
    let groups = if diffs.is_empty() { Some(import::GroupSettings::Mine) } else { ask_group_settings(p, &diffs, trust != crate::store::Trust::Own) };
    let Some(groups) = groups else { return Ok(None) };
    let clash = import::conflicts(dir, group, &other.dir);
    let on = if clash.is_empty() { Some(import::OnConflict::KeepBoth) } else { ask_conflict(p, &clash) };
    let Some(on) = on else { return Ok(None) };
    import::merge(dir, group, &other.dir, on, groups).map(Some)
}

/// `--directory-password`: set or change it; an empty one removes it (if the keyring
/// opens the directory).
pub fn set_password() -> ExitCode {
    let path = directory::default_path();
    let mut s = match open(&path) {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    let prompt = if s.has_password() { "New directory password (empty removes it): " } else { "Directory password: " };
    let Some(pw) = new_password(prompt) else { return fail("the directory's password wasn't changed".into()) };
    let keyring = Some(&Keyring as &dyn directory::Secrets);
    let r = if pw.is_empty() { s.set_password(None, keyring) } else { s.set_password(Some(&pw), keyring) };
    if let Err(e) = r.map_err(|e| e.to_string()).and_then(|_| save(&mut s)) {
        return fail(e);
    }
    print(if pw.is_empty() { "The directory's password is removed; the keyring opens it.\n" } else { "The directory's password is set.\n" })
}

#[cfg(test)]
mod tests {
    #[test]
    fn ctrl_c_and_ctrl_z_end_the_password_line_as_keys() {
        let mut old: libc::termios = unsafe { std::mem::zeroed() };
        // A terminal set to -iexten.
        old.c_lflag = libc::ECHO | libc::ISIG | libc::ICANON;
        old.c_cc[libc::VINTR] = 0x03;
        old.c_cc[libc::VQUIT] = 0x1c;
        old.c_cc[libc::VSUSP] = 0x1a;
        let t = super::prompt_mode(&old);
        assert_eq!(t.c_lflag & (libc::ECHO | libc::ISIG), 0, "no echo, no signals from keys");
        assert_ne!(t.c_lflag & libc::ECHONL, 0);
        // Review 2026-12-20 #91 (fix review): VEOL2 ends a line only with IEXTEN.
        assert_ne!(t.c_lflag & libc::IEXTEN, 0, "Ctrl+Z (VEOL2) ends the line");
        assert_ne!(t.c_lflag & libc::ICANON, 0, "still a line editor");
        assert_eq!((t.c_cc[libc::VEOL], t.c_cc[libc::VEOL2]), (0x03, 0x1a));
        assert_eq!(super::line_end(b"secret\n", &old), super::End::Line);
        assert_eq!(super::line_end(b"secr\x03", &old), super::End::Interrupt);
        assert_eq!(super::line_end(b"\x1a", &old), super::End::Suspend);
        // Ctrl+\ doesn't go into the password: the line it is in cancels.
        assert_eq!(super::line_end(b"se\x1ccret\n", &old), super::End::Interrupt);
        // A disabled key ends nothing.
        old.c_cc[libc::VSUSP] = 0;
        old.c_cc[libc::VQUIT] = 0;
        assert_eq!(super::line_end(b"a\0", &old), super::End::Line);
    }

    #[test]
    fn the_end_of_the_input_is_not_an_empty_password() {
        // Review 2026-12-24 R98: Ctrl+D at "New directory password (empty removes it)"
        // removed the password.
        use std::io::Write;
        let read = |typed: &[u8]| {
            let (r, mut w) = std::io::pipe().unwrap();
            w.write_all(typed).unwrap();
            drop(w);
            let mut out = Vec::new();
            let some = super::read_secret_line(&std::fs::File::from(std::os::fd::OwnedFd::from(r)), &mut out, b"\n").unwrap();
            (some, out)
        };
        assert_eq!(read(b""), (false, vec![]));
        assert_eq!(read(b"\n"), (true, b"\n".to_vec()), "Enter alone is an empty one");
        assert_eq!(read(b"secret\n"), (true, b"secret\n".to_vec()));
        assert_eq!(read(b"secret"), (true, b"secret".to_vec()));
    }

    #[test]
    fn the_end_of_the_input_answers_a_question() {
        // Review 2026-12-24 R99: it was asked again, without end.
        assert_eq!(super::answer(&b""[..]), None);
        assert_eq!(super::answer(&b"\n"[..]).as_deref(), Some("\n"));
        assert_eq!(super::answer(&b"t\nm\n"[..]).as_deref(), Some("t\n"));
    }

    #[test]
    fn a_reader_that_stops_early_is_no_failure() {
        // Review 2026-12-24 R100: `rustytsc --list | head -n 1` ended in a panic.
        let (r, w) = std::io::pipe().unwrap();
        drop(r);
        assert!(super::write_to(w, "a\n").is_ok());
        // Another error is one. (Nobody can write to a descriptor open for reading.)
        assert!(super::write_to(std::fs::File::open("/dev/null").unwrap(), "a\n").is_err());
    }

    #[test]
    fn names_from_files_reach_the_terminal_without_escapes() {
        assert_eq!(super::shown("Lab\x1b]52;c;ZWNobw==\x07/pc\n1\u{202E}"), "Lab?]52;c;ZWNobw==?/pc?1?");
        assert_eq!(super::shown("Büro/web01"), "Büro/web01");
    }

    #[test]
    fn allow_switches_name_redirections() {
        let a = |v: &[&str]| super::allowed(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(a(&[]).unwrap(), []);
        assert_eq!(a(&["/f", "--allow=clipboard,Drives", "--allow=microphone"]).unwrap(), [Redirection::Clipboard, Redirection::Drives, Redirection::Microphone]);
        assert!(a(&["--allow=floppy"]).is_err());
    }

    #[test]
    fn group_differences_read_as_lines() {
        let d = vec![directory::import::GroupDiff { path: "Lab".into(), changes: vec![("use multimon".into(), None, Some("1".into())), ("notes".into(), Some("a".into()), Some("b".into()))] }];
        let lines = describe_group_differences(&d, 10);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("Lab: ") && lines[0].contains("(use multimon): not set → 1"), "{}", lines[0]);
        assert_eq!(lines[1], "Lab: notes: a → b");
        let cut = describe_group_differences(&d, 1);
        assert_eq!(cut, vec![lines[0].clone(), "… and 1 more".to_string()]);
        // Any number of keys nobody knows hide none that matters, nor does a long value or
        // one with lines of its own.
        let set = |k: &str, v: &str| (k.to_string(), None, Some(v.to_string()));
        let mut changes: Vec<_> = (0..50).map(|i| set(&format!("a{i}"), "1")).collect();
        changes.extend([set("notes", &"x\n".repeat(5000)), set("redirectclipboard", "1"), set("gatewayhostname", "rdgw.example"), set("authentication level", "2"), set("gateway account", "bob")]);
        let d = vec![directory::import::GroupDiff { path: "Lab".into(), changes }];
        for (max, others) in [(10, 6), (2, 0)] {
            let lines = describe_group_differences(&d, max);
            assert_eq!(lines.len(), 4 + others + 1);
            for (l, has) in lines.iter().zip(["redirectclipboard", "rdgw.example", "authentication level", "gateway account: not set → bob"]) {
                assert!(l.contains(has), "{l}");
            }
            assert_eq!(lines.last().unwrap(), &format!("… and {} more", 51 - others));
        }
        // What turns the clipboard or printers back on, and whose account it is, too.
        assert!(["disableclipboardredirection", "disableprinterredirection", "rustytsc protocol", "account"].into_iter().all(super::matters));
        // Of a great many that matter, not all are shown, and that is said.
        let many = |n: usize| (0..n).map(|i| directory::import::GroupDiff { path: format!("G{i}"), changes: vec![set("account", "x")] }).collect::<Vec<_>>();
        assert!(!too_many_to_judge(&many(40)) && too_many_to_judge(&many(41)) && !too_many_to_judge(&d));
        let lines = describe_group_differences(&many(3000), 10);
        assert_eq!((lines.len(), lines[40].as_str()), (41, "… and 2960 more, 2960 of them about accounts, sharing, security or routes"));
        let all = describe_group_differences(&d, 100);
        assert!(all.len() == 55 && all.iter().all(|l| l.len() < 300 && !l.contains('\n')));
    }

    use super::*;

    #[test]
    fn the_tree_prints_groups_and_hosts() {
        let mut d = Directory::new();
        let g = d.add(d.root, Kind::Group, "Production").unwrap();
        let c = d.add(g, Kind::Connection, "web01").unwrap();
        d.get_mut(c).unwrap().settings.insert("full address".into(), directory::Value::Str("web01.example.com".into()));
        d.add(d.root, Kind::Connection, "laptop").unwrap();
        let mut out = String::new();
        print_tree(&d, d.root, 0, &mut out);
        assert_eq!(out, "Production/\n  web01  (web01.example.com)\nlaptop\n");
    }

    #[test]
    fn each_import_names_what_it_added() {
        let mut d = Directory::new();
        let lab = d.add(d.root, Kind::Group, "Lab").unwrap();
        let sub = d.add(lab, Kind::Group, "Servers").unwrap();
        let c = d.add(lab, Kind::Connection, "U25").unwrap();
        assert_eq!(import_line(&d, "/tmp/U25.rdp", Added::Connection(c)), "/tmp/U25.rdp → Lab/U25");
        assert_eq!(import_line(&d, "/tmp/Servers", Added::Group(sub, 3)), "/tmp/Servers → Lab/Servers/");
        // An .rtd file names the group it was merged into, the top level included.
        let merged = |connections, replaced, renamed| import::Merged { connections, replaced, renamed };
        assert_eq!(import_line(&d, "/tmp/U25.rtd", Added::Merged(d.root, merged(1, 0, 0))), "/tmp/U25.rtd: 1 connection merged into the top level.");
        assert_eq!(import_line(&d, "/tmp/U25.rtd", Added::Merged(sub, merged(2, 0, 0))), "/tmp/U25.rtd: 2 connections merged into the group Lab/Servers.");
        // What it did to the entries already there is said with it, once it is saved
        // (review 2026-12-24 R101: it was printed before, whatever came of the import).
        assert_eq!(import_line(&d, "/tmp/U25.rtd", Added::Merged(lab, merged(5, 3, 1))), "/tmp/U25.rtd: 5 connections merged into the group Lab (3 replaced, 1 kept beside).");
        assert_eq!(import_line(&d, "/tmp/a\nb.rtd", Added::Merged(lab, merged(0, 0, 0))), "/tmp/a?b.rtd: 0 connections merged into the group Lab.");
        assert_eq!(Added::Merged(lab, merged(4, 0, 0)).connections() + Added::Connection(c).connections(), 5);
    }

    /// A keyring in memory.
    #[derive(Default)]
    struct MemKeyring(std::cell::RefCell<std::collections::HashMap<[u8; 16], [u8; directory::crypto::KEY_LEN]>>);

    impl directory::Secrets for MemKeyring {
        fn get(&self, id: &[u8; 16]) -> Result<Option<zeroize::Zeroizing<[u8; directory::crypto::KEY_LEN]>>, String> {
            Ok(self.0.borrow().get(id).map(|k| zeroize::Zeroizing::new(*k)))
        }
        fn put(&self, id: &[u8; 16], key: &[u8; directory::crypto::KEY_LEN]) -> Result<(), String> {
            self.0.borrow_mut().insert(*id, *key);
            Ok(())
        }
        fn clear(&self, id: &[u8; 16]) -> Result<(), String> {
            self.0.borrow_mut().remove(id);
            Ok(())
        }
    }

    #[test]
    fn a_copy_only_the_keyring_opens_can_be_imported() {
        // Review 2026-12-20 #5 (fix review 2): the copy saved when the password changed
        // elsewhere was opened without the keyring, so no import could bring it back.
        let t = std::env::temp_dir().join(format!("rustytsc-dircli-copy-{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        let k = MemKeyring::default();
        let mut mine = Directory::new();
        mine.add(mine.root, Kind::Connection, "web01").unwrap();
        let s = Store::create(&t.join("connections.rtd"), mine, Some(&k), None).unwrap();
        let copy = t.join("connections.copy.rtd");
        s.save_copy_keyring_only(&copy, &k).unwrap();
        let mut d = Directory::new();
        let root = d.root;
        assert_eq!(import_rtd(&mut d, root, &copy, &[], &k).unwrap(), Some(import::Merged { connections: 1, replaced: 0, renamed: 0 }));
        assert!(d.find("web01").is_ok());
        // Another keyring doesn't open it (and no password is asked for: it has none).
        assert!(matches!(import_rtd(&mut Directory::new(), root, &copy, &[], &MemKeyring::default()), Err(Error::Keyring(_))));
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn a_new_directory_is_said_once_it_is_there() {
        // Review 2026-12-26 #50: `--import=missing.rdp` with no directory yet said that it
        // created one, and left the key of none in the keyring.
        let t = std::env::temp_dir().join(format!("rustytsc-dircli-new-{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        let path = t.join("connections.rtd");
        let k = MemKeyring::default();
        let mut s = Store::create(&path, Directory::new(), Some(&k), None).unwrap();
        let e = import_into(&mut s, &[t.join("missing.rdp")], None, &[]).unwrap_err();
        assert!(e.ends_with("(nothing was imported)"), "{e}");
        assert_eq!(settle_new(&s, "your desktop keyring", false, &k), None);
        assert!(k.0.borrow().is_empty() && !path.exists());
        // A group that isn't there.
        assert!(import_into(&mut s, &[], Some("Lab"), &[]).is_err());
        // Saved: said, and its key stays.
        let mut s = Store::create(&path, Directory::new(), Some(&k), None).unwrap();
        import_into(&mut s, &[], None, &[]).unwrap();
        let line = settle_new(&s, "your desktop keyring", true, &k).unwrap();
        assert!(line.starts_with("Created the connections directory ") && path.exists(), "{line}");
        assert!(Store::open(&path, Some(&k), None).is_ok());
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn an_import_that_fails_reports_nothing_as_imported() {
        let one = |d: &mut Directory, p: &Path| match p.to_str() {
            Some("broken.rtd") => Err(Error::Invalid("not a directory".into())),
            Some("skip.rtd") => Ok(None),
            _ => d.add(d.root, Kind::Connection, &p.display().to_string()).map(|c| Some(Added::Connection(c))),
        };
        let paths = |v: &[&str]| v.iter().map(PathBuf::from).collect::<Vec<_>>();
        let mut d = Directory::new();
        let (lines, total) = import_all(&mut d, &paths(&["a.rdp", "skip.rtd", "b.rdp"]), one).unwrap();
        assert_eq!(lines, ["a.rdp → a.rdp", "skip.rtd: skipped", "b.rdp → b.rdp"]);
        assert_eq!(total, 2);
        // A later failure: no lines to print, only why, and that nothing was imported.
        let e = import_all(&mut Directory::new(), &paths(&["a.rdp", "b.rdp", "broken.rtd"]), one).unwrap_err();
        assert!(e.starts_with("broken.rtd: ") && e.ends_with("(nothing was imported)"), "{e}");
    }
}
