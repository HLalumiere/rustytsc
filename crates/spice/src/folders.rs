//! This computer's folders, as the library shares them with the machine: it serves one, over
//! WebDAV, to a program in the machine (spice-webdavd). Several are links in a folder of
//! our own, which goes with the session; so is one that isn't there yet (removable drives).

use std::io;
use std::os::unix::fs::{symlink, DirBuilderExt};
use std::path::{Path, PathBuf};

/// The folder the library serves.
#[derive(Debug)]
pub struct Served {
    root: PathBuf,
    /// It is ours, with these links in it.
    own: bool,
    links: Vec<PathBuf>,
}

impl Served {
    /// `folders`, each with its name in the machine; `None` for none. Only its owner can
    /// look into the folder made for several, which is in `runtime`.
    pub fn new(folders: &[(String, PathBuf)], runtime: Option<&Path>) -> io::Result<Option<Self>> {
        match folders {
            [] => return Ok(None),
            [(_, one)] if one.is_dir() => return Ok(Some(Self { root: one.clone(), own: false, links: Vec::new() })),
            _ => {}
        }
        let runtime = runtime.ok_or_else(|| io::Error::other("there is no XDG_RUNTIME_DIR"))?;
        let root = (0..100)
            .map(|n| runtime.join(format!("rustytsc-folders-{}-{n}", std::process::id())))
            .find_map(|dir| match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => None,
                made => Some(made.map(|()| dir)),
            })
            .unwrap_or_else(|| Err(io::ErrorKind::AlreadyExists.into()))?;
        // (What was made goes again should one fail.)
        let mut shared = Self { root, own: true, links: Vec::new() };
        for (name, folder) in folders {
            let name: String = name.chars().map(|c| if c == '/' || c.is_control() { '_' } else { c }).collect();
            let name = if matches!(name.as_str(), "" | "." | "..") { "folder".to_string() } else { name };
            let link = (1..).map(|n| shared.root.join(if n == 1 { name.clone() } else { format!("{name} ({n})") })).find(|l| !shared.links.contains(l)).expect("a free name");
            symlink(folder, &link)?;
            shared.links.push(link);
        }
        Ok(Some(shared))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        if !self.own {
            return;
        }
        // The links alone, never what they lead to; and the folder if nothing else is in it
        // (the machine may have put a file there).
        for link in &self.links {
            let _ = std::fs::remove_file(link);
        }
        if let Err(e) = std::fs::remove_dir(&self.root) {
            eprintln!("note: {} is left: {e}", self.root.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn several_folders_are_links_that_go_with_the_session() {
        let dir = std::env::temp_dir().join(format!("rustytsc-shared-test-{}", std::process::id()));
        let (a, b) = (dir.join("a/data"), dir.join("b/data"));
        for d in [&a, &b] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("kept"), "x").unwrap();
        }
        let named = |name: &str, d: &PathBuf| (name.to_string(), d.clone());
        assert!(Served::new(&[], Some(&dir)).unwrap().is_none());
        // One that isn't there yet can come.
        let later = Served::new(&[named("drives", &dir.join("later"))], Some(&dir)).unwrap().unwrap();
        std::fs::create_dir(dir.join("later")).unwrap();
        assert!(later.root().join("drives").is_dir());
        drop(later);
        assert!(dir.join("later").is_dir());
        // One is served itself, and stays.
        let one = Served::new(&[named("data", &a)], None).unwrap().unwrap();
        assert_eq!(one.root(), a);
        drop(one);
        assert!(a.join("kept").exists());
        assert!(Served::new(&[named("data", &a), named("data", &b)], None).is_err());

        let shared = Served::new(&[named("data", &a), named("data", &b), named("../up", &a), named("..", &b)], Some(&dir)).unwrap().unwrap();
        let root = shared.root().to_path_buf();
        for link in ["data", "data (2)", ".._up", "folder"] {
            assert_eq!(std::fs::read_to_string(root.join(link).join("kept")).unwrap(), "x", "{link}");
        }
        drop(shared);
        assert!(!root.exists() && a.join("kept").exists() && b.join("kept").exists());
        // What the machine put beside them isn't thrown away.
        let shared = Served::new(&[named("a", &a), named("b", &b)], Some(&dir)).unwrap().unwrap();
        let root = shared.root().to_path_buf();
        std::fs::write(root.join("new"), "y").unwrap();
        drop(shared);
        assert!(root.join("new").exists() && !root.join("a").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
