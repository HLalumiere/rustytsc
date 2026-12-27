//! The applications menu, for rustytsc's AppImage: a package installs its desktop entry,
//! its icon and its file types, and an AppImage nothing. The menu of the dialog and of the
//! manager adds them for the user (in `~/.local/share`) and takes them out again, and so do
//! `--add-to-menu` and `--remove-from-menu`. They are for more than the menu: GNOME asks
//! about the keyboard shortcuts for every window of a program without an entry.
//!
//! The entry names the AppImage's own file, wherever the user keeps it, and says so in a
//! line of ours ([`MARK`]): only an entry with it is changed when the file has moved, or
//! taken out.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::gio;
use gtk::prelude::*;

const NAME: &str = promptproto::APP_ID;
const MARK: &str = "X-rustytsc-AppImage=";

/// Where the parts go, and what they come from.
struct Place {
    /// `$XDG_DATA_HOME`, else `~/.local/share`.
    data: PathBuf,
    /// The AppImage's file.
    file: PathBuf,
}

/// This program's, when it runs from an AppImage.
fn place() -> Option<Place> {
    Some(Place { file: bundle::appimage()?, data: rdpfile::folders::xdg("XDG_DATA_HOME", ".local/share")? })
}

impl Place {
    fn entry(&self) -> PathBuf {
        self.data.join(format!("applications/{NAME}.desktop"))
    }

    /// The AppImage the entry there names, if it is one of ours.
    fn named(&self) -> Option<PathBuf> {
        let text = std::fs::read_to_string(self.entry()).ok()?;
        text.lines().find_map(|l| l.strip_prefix(MARK)).map(PathBuf::from)
    }

    fn added(&self) -> bool {
        self.named().is_some_and(|f| f == self.file)
    }

    /// The other parts: icons and file types, by their path in a `share` folder.
    fn parts(share: &Path) -> Vec<PathBuf> {
        let mut parts = vec![PathBuf::from(format!("mime/packages/{NAME}.xml"))];
        let sizes = std::fs::read_dir(share.join("icons/hicolor")).into_iter().flatten().flatten();
        for size in sizes {
            for kind in ["png", "svg"] {
                let part = Path::new("icons/hicolor").join(size.file_name()).join(format!("apps/{NAME}.{kind}"));
                if share.join(&part).is_file() {
                    parts.push(part);
                }
            }
        }
        parts
    }

    /// Add (or put right) everything, from the bundle's `share`.
    fn add(&self, share: &Path) -> Result<(), String> {
        let text = std::fs::read_to_string(share.join(format!("applications/{NAME}.desktop"))).map_err(|e| format!("the AppImage's desktop entry: {e}"))?;
        let text = entry(&text, &self.file)?;
        for part in Self::parts(share) {
            let bytes = std::fs::read(share.join(&part)).map_err(|e| format!("{}: {e}", part.display()))?;
            write(&self.data.join(part), &bytes)?;
        }
        // Last: the desktop finds the icon and the types there when it reads the entry.
        write(&self.entry(), text.as_bytes())?;
        self.tell();
        Ok(())
    }

    /// Take out what [`Self::add`] put there. The entry says whose they are: without our
    /// line in it they may be another installation's (`scripts/install-desktop.sh --user`).
    fn remove(&self) -> Result<(), String> {
        if self.named().is_none() {
            return Err("the applications menu has no entry of the AppImage's".into());
        }
        for part in std::iter::once(self.entry()).chain(Self::parts(&self.data).into_iter().map(|p| self.data.join(p))) {
            match std::fs::remove_file(&part) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("{}: {e}", part.display())),
                _ => {}
            }
        }
        self.tell();
        Ok(())
    }

    /// Have the desktop read the file types and entries again. Where the tools aren't
    /// installed, it does by itself, or at the next sign-in.
    fn tell(&self) {
        for (tool, folder) in [("update-mime-database", "mime"), ("update-desktop-database", "applications")] {
            let mut c = std::process::Command::new(tool);
            bundle::restore(&mut c);
            let _ = c.arg(self.data.join(folder)).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
        }
    }
}

/// `bytes` at `path`, whole or not at all.
fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let folder = path.parent().unwrap_or(Path::new("/"));
    let new = folder.join(format!(".{NAME}.{}", std::process::id()));
    std::fs::create_dir_all(folder).and_then(|()| std::fs::write(&new, bytes)).and_then(|()| std::fs::rename(&new, path)).map_err(|e| {
        let _ = std::fs::remove_file(&new);
        format!("{}: {e}", path.display())
    })
}

/// The package's desktop entry, for the AppImage at `file`. Not one with a `%` in its path:
/// GLib (GNOME) takes no such entry, however the `%` is written.
fn entry(package: &str, file: &Path) -> Result<String, String> {
    let path = file.to_str().filter(|p| !p.contains(|c: char| c.is_control() || c == '%')).ok_or_else(|| format!("a menu entry can't name {}: rename it or its folder", file.display()))?;
    let mut out = String::new();
    for line in package.lines() {
        match line.strip_prefix("Exec=rustytsc") {
            Some(rest) => out.push_str(&format!("Exec={}{rest}\n{MARK}{path}\n", quoted(path))),
            None => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    if !out.contains(MARK) {
        return Err("the AppImage's desktop entry starts no rustytsc".into());
    }
    Ok(out)
}

/// `path` as an entry's `Exec` names a program: in quotes, with the four characters a shell
/// reads in them escaped, and every backslash of that doubled again, as in any text of an
/// entry.
fn quoted(path: &str) -> String {
    let mut out = String::from("\"");
    for c in path.chars() {
        match c {
            '"' | '`' | '$' => out.extend(['\\', '\\', c]),
            '\\' => out.push_str("\\\\\\\\"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

const ADDED: &str = "rustytsc is in the applications menu now.";
const REMOVED: &str = "rustytsc is out of the applications menu.";

fn add() -> Result<&'static str, String> {
    let (Some(p), Some(share)) = (place(), bundle::usr_share()) else { return Err("only rustytsc's AppImage adds itself to the applications menu; a package does it when it is installed".into()) };
    p.add(&share).map(|()| ADDED)
}

fn remove() -> Result<&'static str, String> {
    let Some(p) = place() else { return Err("only rustytsc's AppImage has an entry to take out".into()) };
    p.remove().map(|()| REMOVED)
}

/// `--add-to-menu` and `--remove-from-menu`.
pub fn command(adds: bool) -> std::process::ExitCode {
    match if adds { add() } else { remove() } {
        Ok(done) => crate::dircli::print(&format!("{done}\n")),
        Err(e) => {
            eprintln!("rustytsc: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// At a start: an entry whose AppImage is gone (moved, or a new version in its place)
/// names this one from now on.
pub fn keep_up() {
    let (Some(p), Some(share)) = (place(), bundle::usr_share()) else { return };
    let Some(named) = p.named() else { return };
    if named != p.file && !named.exists() {
        match p.add(&share) {
            Ok(()) => eprintln!("rustytsc: the menu entry names {} now ({} is gone)", p.file.display(), named.display()),
            Err(e) => eprintln!("rustytsc: the menu entry names {}, which is gone: {e}", named.display()),
        }
    }
}

/// The two choices in a window's menu, one shown at a time; from a package, neither.
pub fn choices(menu: &gio::Menu, win: &impl IsA<gio::ActionMap>, toast: impl Fn(&str) + 'static) {
    let Some(p) = place() else { return };
    let section = gio::Menu::new();
    for (name, label) in [("menu-add", "A_dd to the Applications Menu"), ("menu-remove", "_Remove from the Applications Menu")] {
        let item = gio::MenuItem::new(Some(label), Some(&format!("win.{name}")));
        item.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
        section.append_item(&item);
    }
    menu.append_section(None, &section);
    let (adds, removes) = (gio::SimpleAction::new("menu-add", None), gio::SimpleAction::new("menu-remove", None));
    let show = {
        let (adds, removes) = (adds.downgrade(), removes.downgrade());
        move |added: bool| {
            for (action, on) in [(&adds, !added), (&removes, added)] {
                if let Some(a) = action.upgrade() {
                    a.set_enabled(on);
                }
            }
        }
    };
    show(p.added());
    let act = Rc::new(move |change: fn() -> Result<&'static str, String>| {
        match change() {
            Ok(done) => toast(done),
            Err(e) => toast(&format!("That didn't work: {e}.")),
        }
        show(place().is_some_and(|p| p.added()));
    });
    {
        let act = act.clone();
        adds.connect_activate(move |_, _| act(add));
    }
    removes.connect_activate(move |_, _| act(remove));
    win.add_action(&adds);
    win.add_action(&removes);
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACKAGE: &str = include_str!("../../../data/io.github.hlalumiere.rustytsc.desktop");

    #[test]
    fn the_entry_names_the_file() {
        let e = entry(PACKAGE, Path::new("/home/me/Apps/rustytsc-1.8.0-x86_64.AppImage")).unwrap();
        assert!(e.contains("\nExec=\"/home/me/Apps/rustytsc-1.8.0-x86_64.AppImage\" %u\nX-rustytsc-AppImage=/home/me/Apps/rustytsc-1.8.0-x86_64.AppImage\n"), "{e}");
        assert_eq!(e.lines().count(), PACKAGE.lines().count() + 1);
        assert_eq!(quoted("/a b/$x`\"\\"), "\"/a b/\\\\$x\\\\`\\\\\"\\\\\\\\\"");
        assert!(entry(PACKAGE, Path::new("/100%/r.AppImage")).is_err());
        // A line break would be a line of its own.
        assert!(entry(PACKAGE, Path::new("/a\nExec=evil/r.AppImage")).is_err());
        assert!(entry("[Desktop Entry]\nExec=other\n", Path::new("/r.AppImage")).is_err());
    }

    #[test]
    fn everything_added_is_taken_out_and_nothing_else() {
        let top = std::env::temp_dir().join(format!("rustytsc-appimage-{}", std::process::id()));
        let share = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data");
        // The bundle's share, as scripts/package.sh lays it out.
        let from = top.join("share");
        for (a, b) in [
            (format!("{NAME}.desktop"), format!("applications/{NAME}.desktop")),
            (format!("{NAME}.mime.xml"), format!("mime/packages/{NAME}.xml")),
            (format!("icons/{NAME}.svg"), format!("icons/hicolor/scalable/apps/{NAME}.svg")),
            (format!("icons/hicolor/48x48/apps/{NAME}.png"), format!("icons/hicolor/48x48/apps/{NAME}.png")),
        ] {
            write(&from.join(b), &std::fs::read(share.join(a)).unwrap()).unwrap();
        }
        let p = Place { data: top.join("data"), file: "/apps/r.AppImage".into() };
        // Another installation's entry isn't ours to take out, and adding takes its place.
        write(&p.entry(), PACKAGE.as_bytes()).unwrap();
        assert!(p.remove().is_err());
        assert!(!p.added());
        p.add(&from).unwrap();
        assert!(p.added());
        let there = |p: &Place| Place::parts(&p.data).iter().filter(|f| p.data.join(f).is_file()).count();
        assert_eq!(there(&p), 3);
        // Another program's icon beside ours stays.
        let other = p.data.join("icons/hicolor/48x48/apps/other.png");
        write(&other, b"x").unwrap();
        // The AppImage is another file now: its entry is known, and isn't this one's.
        let moved = Place { data: p.data.clone(), file: "/apps/r2.AppImage".into() };
        assert_eq!((moved.added(), moved.named()), (false, Some("/apps/r.AppImage".into())));
        moved.add(&from).unwrap();
        assert!(moved.added());
        moved.remove().unwrap();
        assert!(!moved.entry().exists() && other.exists());
        assert_eq!(there(&p), 0);
        std::fs::remove_dir_all(&top).unwrap();
    }
}
