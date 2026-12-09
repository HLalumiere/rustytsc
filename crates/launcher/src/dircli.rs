//! The connections directory from the terminal: `--list`, `--import` and
//! `--directory-password`. They run in the calling process, without a window; a
//! password is read from the terminal without echo.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use directory::keyring::Keyring;
use directory::{import, resolve, Directory, Error, Kind, NodeId, Store};
use zeroize::Zeroizing;

/// Whether a person can answer here: standard input is a terminal.
fn interactive() -> bool {
    // SAFETY: isatty only asks about descriptor 0.
    unsafe { libc::isatty(0) == 1 }
}

/// Read a line from the terminal with echo off. `None` without a terminal.
pub fn read_password(prompt: &str) -> Option<Zeroizing<String>> {
    if !interactive() {
        return None;
    }
    let tty = std::fs::OpenOptions::new().read(true).write(true).open("/dev/tty").ok()?;
    let fd = std::os::fd::AsRawFd::as_raw_fd(&tty);
    let mut out = &tty;
    let _ = write!(out, "{prompt}");
    let _ = out.flush();
    // SAFETY: termios on our own terminal descriptor; restored below.
    let mut old: libc::termios = unsafe { std::mem::zeroed() };
    let echo_off = unsafe { libc::tcgetattr(fd, &mut old) } == 0 && {
        let mut t = old;
        t.c_lflag &= !libc::ECHO;
        t.c_lflag |= libc::ECHONL;
        unsafe { libc::tcsetattr(fd, libc::TCSANOW, &t) == 0 }
    };
    let mut line = Zeroizing::new(String::new());
    let read = std::io::BufReader::new(&tty).read_line(&mut line);
    if echo_off {
        unsafe { libc::tcsetattr(fd, libc::TCSANOW, &old) };
    }
    read.ok()?;
    while line.ends_with(['\n', '\r']) {
        line.pop();
    }
    Some(line)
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
    let mut line = String::new();
    std::io::BufReader::new(&tty).read_line(&mut line).is_ok() && matches!(line.trim(), "y" | "Y" | "yes" | "Yes")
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
        let pw = read_password("Directory password: ").ok_or("the directory needs its password, and there is no terminal to ask on")?;
        match Store::open(path, Some(&Keyring), Some(&pw)) {
            Err(Error::WrongPassword) => eprintln!("That password is wrong."),
            other => return other.map_err(|e| e.to_string()),
        }
    }
    Err("the password was wrong three times".into())
}

/// A new password typed twice; `None` if they differ or no terminal.
fn new_password(prompt: &str) -> Option<Zeroizing<String>> {
    let a = read_password(prompt)?;
    let b = read_password("Again: ")?;
    if *a != *b {
        eprintln!("The two passwords differ.");
        return None;
    }
    Some(a)
}

/// Open the directory, or create it: with the keyring, else with a password typed here.
fn open_or_create(path: &Path) -> Result<Store, String> {
    if path.exists() {
        return open(path);
    }
    match Store::create(path, Directory::new(), Some(&Keyring), None) {
        Ok(s) => {
            eprintln!("Created the connections directory {}, opened by your desktop keyring.", path.display());
            Ok(s)
        }
        Err(Error::Keyring(why)) => {
            eprintln!("The desktop keyring can't hold the directory's key ({why}), so it needs a password.");
            let pw = new_password("New directory password: ").filter(|p| !p.is_empty()).ok_or("no password, no directory")?;
            let s = Store::create(path, Directory::new(), None, Some(&pw)).map_err(|e| e.to_string())?;
            eprintln!("Created the connections directory {}, opened by its password.", path.display());
            Ok(s)
        }
        Err(e) => Err(e.to_string()),
    }
}

fn save(s: &mut Store) -> Result<(), String> {
    match s.save() {
        Err(Error::ChangedOnDisk) => Err("the directory changed on disk meanwhile (another rustytsc?); nothing was saved, try again".into()),
        other => other.map_err(|e| e.to_string()),
    }
}

fn fail(e: String) -> ExitCode {
    eprintln!("rustytsc: {e}");
    ExitCode::FAILURE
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
        println!("(the directory is empty)");
    }
    print!("{out}");
    ExitCode::SUCCESS
}

fn print_tree(dir: &Directory, id: NodeId, depth: usize, out: &mut String) {
    for n in dir.children(id) {
        let indent = "  ".repeat(depth);
        match n.kind {
            Kind::Group => {
                out.push_str(&format!("{indent}{}/\n", n.name));
                print_tree(dir, n.id, depth + 1, out);
            }
            Kind::Connection => {
                let host = match resolve::setting(dir, n.id, "full address") {
                    Some((directory::Value::Str(h), _)) if !h.is_empty() => format!("  ({h})"),
                    _ => String::new(),
                };
                out.push_str(&format!("{indent}{}{host}\n", n.name));
            }
        }
    }
}

/// What an `.rdp` file the user didn't save in rustytsc may bring in: asked here, as
/// the session's consent dialog would ask before connecting it.
fn consent(path: &Path, file: &rdpfile::RdpFile) -> rdpfile::RdpFile {
    if crate::store::is_trusted(path) {
        return file.clone();
    }
    let a = rdpfile::trust::assess(file);
    let wanted: Vec<_> = a.redirections.clone();
    let allowed = if wanted.is_empty() {
        Vec::new()
    } else {
        let names: Vec<&str> = wanted.iter().map(|r| r.label()).collect();
        if confirm(&format!("{} asks for access to: {}. Allow it for this connection?", path.display(), names.join(", "))) {
            wanted
        } else {
            Vec::new()
        }
    };
    rdpfile::trust::restrict(file, &allowed)
}

/// `--import`: each path into `into` (a group path, else the top).
pub fn import(paths: &[PathBuf], into: Option<&str>) -> ExitCode {
    let path = directory::default_path();
    let mut s = match open_or_create(&path) {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    let group = match into.map(|g| s.dir.find(g)) {
        None => s.dir.root,
        Some(Ok(g)) if s.dir.get(g).is_some_and(|n| n.kind == Kind::Group) => g,
        Some(Ok(_)) => return fail(format!("{:?} is a connection, not a group", into.unwrap_or_default())),
        Some(Err(e)) => return fail(e.to_string()),
    };
    let mut total = 0;
    for p in paths {
        let r = if p.is_dir() {
            import::import_folder(&mut s.dir, group, p, &consent).map(|(g, n, skipped)| {
                for k in skipped {
                    eprintln!("skipped: {k}");
                }
                (g, n)
            })
        } else if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("rtd")) {
            import_rtd(&mut s.dir, group, p)
        } else {
            import::import_rdp(&mut s.dir, group, p, &consent).map(|c| (c, 1))
        };
        match r {
            Ok((id, n)) => {
                total += n;
                println!("{} → {}", p.display(), s.dir.path(id));
            }
            Err(e) => return fail(format!("{}: {e}", p.display())),
        }
    }
    if let Err(e) = save(&mut s) {
        return fail(e);
    }
    println!("{total} connection{} added.", if total == 1 { "" } else { "s" });
    ExitCode::SUCCESS
}

/// Another directory (exported with a password) as a group.
fn import_rtd(dir: &mut Directory, group: NodeId, p: &Path) -> Result<(NodeId, usize), Error> {
    let other = match Store::open(p, None, None) {
        Err(Error::NeedPassword) => {
            let pw = read_password(&format!("Password of {}: ", p.display())).ok_or(Error::NeedPassword)?;
            Store::open(p, None, Some(&pw))?
        }
        other => other?,
    };
    let n = other.dir.nodes().filter(|n| n.kind == Kind::Connection).count();
    let name = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    Ok((import::graft(dir, group, &other.dir, &name)?, n))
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
    let Some(pw) = new_password(prompt) else { return ExitCode::FAILURE };
    let r = if pw.is_empty() { s.set_password(None) } else { s.set_password(Some(&pw)) };
    if let Err(e) = r.map_err(|e| e.to_string()).and_then(|_| save(&mut s)) {
        return fail(e);
    }
    println!("{}", if pw.is_empty() { "The directory's password is removed; the keyring opens it." } else { "The directory's password is set." });
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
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
}
