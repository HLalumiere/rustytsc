//! What the user said to remember, in a file of rustytsc's settings folder with one entry
//! a line: the answers to untrusted files ([`crate::remembered`]) and the servers
//! accepted ([`crate::pins`]). A change writes the other lines back as they were, also
//! those this build can't read, and takes turns with the other sessions' changes.

use std::io::ErrorKind;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a change waits for another session's to finish.
const TURN: Duration = Duration::from_secs(3);

/// rustytsc's folder of settings: `$XDG_CONFIG_HOME/rustytsc`, else `~/.config/rustytsc`.
#[cfg(not(test))]
pub fn folder() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("rustytsc"))
}

/// The tests' own: a developer's lists are neither read nor written.
#[cfg(test)]
pub fn folder() -> Option<PathBuf> {
    Some(std::env::temp_dir().join(format!("rustytsc-test-settings-{}", std::process::id())))
}

/// A file's path for telling the user, the home folder as `~` (the Flatpak and
/// `XDG_CONFIG_HOME` put the folder elsewhere than `~/.config`).
pub fn shown(p: &Path, home: Option<&Path>) -> String {
    match home.filter(|h| h.is_absolute() && h.parent().is_some()).and_then(|h| p.strip_prefix(h).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => p.display().to_string(),
    }
}

/// What the file holds: nothing when there is none. (Any other failure is an error, not
/// an empty list: a list taken for empty would be written back empty.)
fn read(p: &Path) -> Result<Vec<u8>, String> {
    match std::fs::read(p) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{}: {e}", p.display())),
    }
}

/// The lines of a file, each with its line break.
fn lines(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    text.split_inclusive(|b| *b == b'\n')
}

/// A line as text, without its line break; `None` for one that isn't UTF-8.
fn text(line: &[u8]) -> Option<&str> {
    std::str::from_utf8(line).ok().map(|l| l.trim_end_matches(['\r', '\n']))
}

/// The entries of the file `p`, by `parse`, which says `None` to a line it can't read:
/// such a line is no entry, and the others still are. A file that can't be read is said
/// in the log and has none.
pub fn load<T>(p: &Path, parse: impl Fn(&str) -> Option<T>) -> Vec<T> {
    match read(p) {
        Ok(file) => lines(&file).filter_map(text).filter_map(parse).collect(),
        Err(e) => {
            eprintln!("couldn't read what was remembered: {}", crate::prompt::clean(&e, false));
            Vec::new()
        }
    }
}

/// Change the file `p`: the lines `goes` says yes to are left out, `new` (whole lines)
/// comes last, and every other line stays as it is.
pub fn change(p: &Path, goes: impl Fn(&str) -> bool, new: &str) -> Result<(), String> {
    let dir = p.parent().ok_or("no folder")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let _turn = lock(dir)?;
    let old = read(p)?;
    let mut out = Vec::with_capacity(old.len() + new.len() + 1);
    for line in lines(&old).filter(|l| !text(l).is_some_and(&goes)) {
        out.extend_from_slice(line);
    }
    if !out.is_empty() && !out.ends_with(b"\n") {
        out.push(b'\n');
    }
    out.extend_from_slice(new.as_bytes());
    replace(p, &out)
}

/// Hold the settings folder for one change, until the result is dropped. Where the file
/// system has no locks, there is no waiting for turns.
fn lock(dir: &Path) -> Result<std::fs::File, String> {
    let f = std::fs::File::open(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let until = Instant::now() + TURN;
    // Safety: a descriptor we hold open.
    while unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        match std::io::Error::last_os_error().kind() {
            ErrorKind::Interrupted => {}
            ErrorKind::WouldBlock if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            ErrorKind::WouldBlock => return Err(format!("{}: another program is changing it", dir.display())),
            _ => break,
        }
    }
    Ok(f)
}

/// Random hex digits, for a name nothing else has. (Not our process id: two sandboxes
/// count theirs alike.)
pub fn random_name() -> std::io::Result<String> {
    let mut random = [0u8; 8];
    std::fs::File::open("/dev/urandom").and_then(|mut f| std::io::Read::read_exact(&mut f, &mut random))?;
    Ok(random.iter().map(|b| format!("{b:02x}")).collect())
}

/// Make `text` the file `p`: written to a new file, then renamed over the old one
/// (mode 0600).
fn replace(p: &Path, text: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = p.with_extension(format!("new-{}", random_name().map_err(|e| format!("/dev/urandom: {e}"))?));
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let res = f.write_all(text).and_then(|_| f.sync_all()).and_then(|_| std::fs::rename(&tmp, p));
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{}: {e}", p.display()));
    }
    Ok(())
}

/// A folder of a test's own, removed with it.
#[cfg(test)]
pub mod tests {
    use super::*;

    pub struct Folder(pub PathBuf);

    impl Folder {
        pub fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("rustytsc-{name}-{}", random_name().unwrap()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_file_is_named_where_it_is() {
        let home = Some(Path::new("/home/someone"));
        assert_eq!(shown(Path::new("/home/someone/.config/rustytsc/consent"), home), "~/.config/rustytsc/consent");
        assert_eq!(shown(Path::new("/home/someone/.var/app/io.github.hlalumiere.rustytsc/config/rustytsc/consent"), home), "~/.var/app/io.github.hlalumiere.rustytsc/config/rustytsc/consent");
        assert_eq!(shown(Path::new("/srv/cfg/rustytsc/consent"), home), "/srv/cfg/rustytsc/consent");
        // A home of "/" (or none) isn't abbreviated.
        assert_eq!(shown(Path::new("/cfg/rustytsc/consent"), Some(Path::new("/"))), "/cfg/rustytsc/consent");
        assert_eq!(shown(Path::new("/cfg/rustytsc/consent"), None), "/cfg/rustytsc/consent");
    }

    #[test]
    fn a_change_leaves_the_other_lines_as_they_were() {
        use std::os::unix::fs::PermissionsExt;
        let dir = Folder::new("kept");
        let p = dir.0.join("sub").join("list");
        // The first change makes the folder and the file, the user's alone.
        change(&p, |_| true, "one\n").unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        // A line that isn't text, one with a Windows line break, a last one without any:
        // none is lost, and none hides the others.
        std::fs::write(&p, b"one\n\xff\xfe\nold\r\nlast").unwrap();
        assert_eq!(load(&p, |l| Some(l.to_string())), ["one", "old", "last"]);
        change(&p, |l| l == "old", "new\n").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"one\n\xff\xfe\nlast\nnew\n");
        // Nothing but the list is left in the folder.
        assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn a_file_left_over_from_a_killed_session_stops_nothing() {
        let dir = Folder::new("leftover");
        let p = dir.0.join("list");
        std::fs::write(p.with_extension(format!("new{}", std::process::id())), "half").unwrap();
        change(&p, |_| false, "one\n").unwrap();
        assert_eq!(load(&p, |l| Some(l.to_string())), ["one"]);
    }

    #[test]
    fn a_list_that_cant_be_read_isnt_written_over() {
        // (A folder where the file should be: it can't be read by anyone, root included.)
        let dir = Folder::new("unreadable");
        let p = dir.0.join("list");
        std::fs::create_dir(&p).unwrap();
        assert!(read(&p).is_err() && change(&p, |_| false, "one\n").is_err());
        assert!(p.is_dir());
        assert_eq!(load(&p, |l| Some(l.to_string())), Vec::<String>::new());
    }

    #[test]
    fn changes_at_once_are_all_kept() {
        let dir = Folder::new("turns");
        let p = dir.0.join("list");
        std::thread::scope(|s| {
            for i in 0..4 {
                let p = &p;
                s.spawn(move || {
                    for j in 0..5 {
                        change(p, |_| false, &format!("{i}-{j}\n")).unwrap();
                    }
                });
            }
        });
        let mut got = load(&p, |l| Some(l.to_string()));
        got.sort();
        got.dedup();
        assert_eq!(got.len(), 20);
    }
}
