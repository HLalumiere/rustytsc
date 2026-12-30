//! This computer's folders, as the library shares them with the machine: it serves one, over
//! WebDAV, to a program in the machine (spice-webdavd). Several are attached to the virtual
//! folder at the top of its server (libphodav's), and so is one that isn't there yet
//! (removable drives). Not links in a folder of our own: libphodav follows none since 3.1.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gio::prelude::*;
use glib::Object;
use glib::translate::{from_glib_full, ToGlibPtr};
use spice_sys::Phodav;

/// How often a folder that isn't there is looked for.
const LOOK: Duration = Duration::from_secs(2);

/// Where the machine finds a folder of ours.
#[derive(Debug, PartialEq)]
struct Place {
    path: PathBuf,
    /// A folder has its own name in libphodav's. One that is to have another is in a
    /// virtual folder of that name.
    inside: Option<String>,
}

/// `folders`, each with the name it is to have in the machine, and no name twice.
fn places(folders: &[(String, PathBuf)]) -> Vec<Place> {
    // (The library's own, for files on the clipboard.)
    let mut taken = vec![".spice-clipboard".to_string()];
    folders
        .iter()
        .map(|(name, path)| {
            let name: String = name.chars().map(|c| if c == '/' || c.is_control() { '_' } else { c }).collect();
            let name = if matches!(name.as_str(), "" | "." | "..") { "folder".to_string() } else { name };
            let free = (1..).map(|n| if n == 1 { name.clone() } else { format!("{name} ({n})") }).find(|n| !taken.contains(n)).expect("a free name");
            taken.push(free.clone());
            Place { path: path.clone(), inside: (path.file_name() != Some(free.as_ref())).then_some(free) }
        })
        .collect()
}

/// The folders the library serves, for as long as the session runs.
pub struct Served {
    /// What attaches folders, where the one folder isn't served itself.
    phodav: Option<Phodav>,
    /// Those that aren't there yet, each with the virtual folder it goes into.
    missing: Vec<(Object, PathBuf)>,
    looked: Instant,
}

impl Served {
    /// Has `session` serve `folders`; `None` for none.
    pub fn new(session: &Object, phodav: Result<Phodav, String>, folders: &[(String, PathBuf)]) -> Result<Option<Self>, String> {
        // (Set in any case: ~/Public by default.)
        let itself = match folders {
            [(_, one)] if one.is_dir() => Some(one.to_str().ok_or("its name isn't text")?),
            _ => None,
        };
        session.set_property("shared-dir", itself);
        if folders.is_empty() {
            return Ok(None);
        }
        if itself.is_some() {
            return Ok(Some(Self { phodav: None, missing: Vec::new(), looked: Instant::now() }));
        }
        let phodav = phodav?;
        let property = |of: &Object, name: &str| of.find_property(name).and_then(|_| of.property::<Option<Object>>(name));
        let top = property(session, "webdav-server").and_then(|server| property(&server, "root-file")).ok_or("the library shares none")?;
        Self::at(&top, phodav, folders).map(Some)
    }

    /// `folders` in the virtual folder `top`.
    fn at(top: &Object, phodav: Phodav, folders: &[(String, PathBuf)]) -> Result<Self, String> {
        let mut served = Self { phodav: Some(phodav), missing: Vec::new(), looked: Instant::now() };
        for Place { path, inside } in places(folders) {
            let parent = match inside {
                Some(name) => folder(&phodav, top, &name)?,
                None => top.clone(),
            };
            served.missing.push((parent, path));
        }
        served.attach();
        Ok(served)
    }

    /// Attaches those that have come since, from time to time. (One that isn't there would
    /// end the list the machine gets.)
    pub fn look(&mut self) {
        if !self.missing.is_empty() && self.looked.elapsed() >= LOOK {
            self.attach();
        }
    }

    fn attach(&mut self) {
        self.looked = Instant::now();
        let Some(phodav) = &self.phodav else { return };
        self.missing.retain(|(parent, path)| {
            if !path.is_dir() {
                return true;
            }
            if path.file_name().is_some() {
                put(phodav, parent, path);
            } else {
                // The whole computer has no name to be attached by: what is in it.
                for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
                    if entry.file_type().is_ok_and(|t| t.is_dir()) {
                        put(phodav, parent, &entry.path());
                    }
                }
            }
            false
        });
    }
}

/// A virtual folder at the top.
fn folder(phodav: &Phodav, top: &Object, name: &str) -> Result<Object, String> {
    let mut error = std::ptr::null_mut();
    // SAFETY: the server's virtual folder, a path of ours, and a new object or an error.
    unsafe {
        let made = (phodav.new_dir)(top.to_glib_none().0, format!("/{name}").to_glib_none().0, &mut error);
        if !error.is_null() {
            return Err(from_glib_full::<_, glib::Error>(error).to_string());
        }
        if made.is_null() {
            return Err(format!("no folder {name}"));
        }
        Ok(from_glib_full(made))
    }
}

/// Attaches a folder under its own name. (Nothing is done where that is taken.)
fn put(phodav: &Phodav, parent: &Object, path: &Path) {
    let file = gio::File::for_path(path);
    // SAFETY: a virtual folder of the server's, and a file, of which it takes a reference.
    unsafe { (phodav.attach)(parent.to_glib_none().0, file.to_glib_none().0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_folder_has_a_name_of_its_own() {
        let at = |name: &str, path: &str| (name.to_string(), PathBuf::from(path));
        let all = places(&[at("data", "/a/data"), at("data", "/b/data"), at("work", "/srv/x"), at("../up", "/a"), at("..", "/b"), at("Computer", "/"), at(".spice-clipboard", "/c/.spice-clipboard")]);
        let inside: Vec<_> = all.iter().map(|p| p.inside.as_deref()).collect();
        assert_eq!(inside, [None, Some("data (2)"), Some("work"), Some(".._up"), Some("folder"), Some("Computer"), Some(".spice-clipboard (2)")]);
        assert_eq!(all[1].path, Path::new("/b/data"));
        assert!(places(&[]).is_empty());
    }

    /// The names in a folder of the server's, sorted.
    fn names(top: &Object, path: &str) -> Vec<String> {
        let file = top.clone().dynamic_cast::<gio::File>().unwrap().resolve_relative_path(path);
        let all = file.enumerate_children("standard::*", gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS, gio::Cancellable::NONE).unwrap();
        let mut names: Vec<_> = std::iter::from_fn(|| all.next_file(gio::Cancellable::NONE).unwrap()).map(|i| i.name().to_str().unwrap().to_string()).collect();
        names.sort();
        names
    }

    #[test]
    fn a_folder_that_comes_later_is_found() {
        let Ok(library) = spice_sys::library() else { return eprintln!("skipped: no spice-client-glib") };
        let phodav = library.phodav().unwrap();
        // SAFETY: libphodav's own, which `library` keeps loaded: a new object, ours.
        let top: Object = unsafe {
            let of = libloading::Library::new(spice_sys::SONAME).unwrap();
            let root = of.get::<unsafe extern "C" fn() -> *mut glib::gobject_ffi::GObject>(b"phodav_virtual_dir_new_root\0").unwrap();
            from_glib_full(root())
        };
        let dir = std::env::temp_dir().join(format!("rustytsc-shared-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("data/in it")).unwrap();
        let at = |name: &str, path: &str| (name.to_string(), dir.join(path));
        let mut served = Served::at(&top, phodav, &[at("later", "later"), at("data", "data"), at("Removable media", "me"), at("Computer", "/")]).unwrap();
        assert_eq!(names(&top, ""), ["Computer", "Removable media", "data"]);
        assert_eq!((names(&top, "data"), names(&top, "Removable media")), (vec!["in it".to_string()], vec![]));
        assert!(names(&top, "Computer").contains(&"usr".to_string()));
        for d in ["later", "me/STICK"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        served.look();
        assert_eq!(served.missing.len(), 2, "not before its time");
        served.looked -= LOOK;
        served.look();
        assert!(served.missing.is_empty());
        assert_eq!(names(&top, ""), ["Computer", "Removable media", "data", "later"]);
        assert_eq!(names(&top, "Removable media/me"), ["STICK"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
