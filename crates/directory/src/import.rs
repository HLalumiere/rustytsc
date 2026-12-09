//! Bringing connections in and out: `.rdp` files and folders of them, other `.rtd`
//! directories, and a connection written back as an `.rdp` file.

use std::fs;
use std::path::Path;

use rdpfile::RdpFile;

use crate::resolve;
use crate::tree::{Credentials, Directory, Kind, NodeId, Value};
use crate::Error;

/// What to keep of an `.rdp` file before storing it. A file the user didn't write goes
/// through the consent dialog first and `rdpfile::trust::restrict` with the answer;
/// `trusted` keeps it whole.
pub type Filter<'a> = &'a dyn Fn(&Path, &RdpFile) -> RdpFile;

/// Keep the file as it is.
pub fn trusted(_: &Path, f: &RdpFile) -> RdpFile {
    f.clone()
}

/// A connection node's settings and account from an `.rdp` file. The user name and
/// domain become the account (without a password: mstsc's are encrypted for Windows
/// only); every other key is kept as a setting, unknown ones included.
pub fn from_rdp(file: &RdpFile) -> (std::collections::BTreeMap<String, Value>, Option<Credentials>) {
    let mut settings = std::collections::BTreeMap::new();
    let mut account = Credentials::default();
    for e in file.entries() {
        let key = e.key.trim().to_ascii_lowercase();
        let Ok(v) = e.value() else { continue };
        match key.as_str() {
            "username" => account.user = e.str_value().into(),
            "domain" => account.domain = e.str_value().into(),
            // Windows-only encrypted passwords mean nothing here.
            "password 51" | "password" => {}
            _ => {
                if let Some(v) = Value::from_rdp(&v) {
                    settings.insert(key, v);
                }
            }
        }
    }
    let account = (!account.user.is_empty() || !account.domain.is_empty()).then_some(account);
    (settings, account)
}

/// A name for `stem` that no child of `parent` has yet ("pc", "pc (2)", ...).
fn free_name(dir: &Directory, parent: NodeId, stem: &str) -> String {
    let stem = stem.replace('/', "∕");
    let stem = if stem.trim().is_empty() { "Connection".to_string() } else { stem };
    let taken = |n: &str| dir.children(parent).iter().any(|c| c.name.eq_ignore_ascii_case(n));
    (1..).map(|i| if i == 1 { stem.clone() } else { format!("{stem} ({i})") }).find(|n| !taken(n)).expect("some name is free")
}

/// Import one `.rdp` file as a connection in `parent`, named after the file.
pub fn import_rdp(dir: &mut Directory, parent: NodeId, path: &Path, filter: Filter) -> Result<NodeId, Error> {
    let file = RdpFile::read(path).map_err(|e| Error::Invalid(format!("{}: {e}", path.display())))?;
    let file = filter(path, &file);
    let name = free_name(dir, parent, &path.file_stem().unwrap_or_default().to_string_lossy());
    let id = dir.add(parent, Kind::Connection, &name)?;
    let (settings, account) = from_rdp(&file);
    let n = dir.get_mut(id).expect("just added");
    n.settings = settings;
    n.server = account;
    Ok(id)
}

/// Import a folder as a group: its `.rdp` files become connections and its subfolders
/// groups. Returns the group and how many connections came in. Files that can't be read
/// are listed in the third value and skipped.
pub fn import_folder(dir: &mut Directory, parent: NodeId, path: &Path, filter: Filter) -> Result<(NodeId, usize, Vec<String>), Error> {
    let name = free_name(dir, parent, &path.file_name().unwrap_or_default().to_string_lossy());
    let group = dir.add(parent, Kind::Group, &name)?;
    let mut count = 0;
    let mut skipped = Vec::new();
    walk(dir, group, path, filter, &mut count, &mut skipped, 0)?;
    Ok((group, count, skipped))
}

fn walk(dir: &mut Directory, group: NodeId, path: &Path, filter: Filter, count: &mut usize, skipped: &mut Vec<String>, depth: usize) -> Result<(), Error> {
    if depth > 32 {
        skipped.push(format!("{}: folders nested too deep", path.display()));
        return Ok(());
    }
    let mut entries: Vec<_> = fs::read_dir(path).map_err(|e| Error::Io(path.into(), e))?.filter_map(Result::ok).map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        // Symbolic links are skipped: they could loop or leave the folder.
        let Ok(meta) = fs::symlink_metadata(&p) else { continue };
        if meta.is_dir() {
            let name = free_name(dir, group, &p.file_name().unwrap_or_default().to_string_lossy());
            let sub = dir.add(group, Kind::Group, &name)?;
            walk(dir, sub, &p, filter, count, skipped, depth + 1)?;
        } else if meta.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("rdp")) {
            match import_rdp(dir, group, &p, filter) {
                Ok(_) => *count += 1,
                Err(e) => skipped.push(e.to_string()),
            }
        }
    }
    Ok(())
}

/// Bring another directory in as a group named `name` in `parent`: its root's settings
/// and accounts become the group's, its entries the group's children.
pub fn graft(dir: &mut Directory, parent: NodeId, other: &Directory, name: &str) -> Result<NodeId, Error> {
    let name = free_name(dir, parent, name);
    let group = dir.add(parent, Kind::Group, &name)?;
    let root = other.get(other.root).expect("a directory has its root");
    {
        let g = dir.get_mut(group).expect("just added");
        g.settings = root.settings.clone();
        g.server = root.server.clone();
        g.gateway = root.gateway.clone();
        g.notes = root.notes.clone();
    }
    for c in other.children(other.root) {
        dir.copy_subtree(other.clone(), c.id, group)?;
    }
    Ok(group)
}

/// `id` and what it holds as a directory of its own (for export). What it inherits
/// becomes the new root's, so every connection keeps its effective settings.
pub fn subtree(dir: &Directory, id: NodeId) -> Result<Directory, Error> {
    dir.get(id).ok_or_else(|| Error::Invalid("no such entry".into()))?;
    let mut out = Directory::new();
    let root = out.root;
    // The chain above `id`, nearest first, folded into the new root.
    let above: Vec<_> = dir.chain(id).into_iter().skip(1).collect();
    {
        let r = out.get_mut(root).expect("the root");
        for n in &above {
            for (k, v) in &n.settings {
                r.settings.entry(k.clone()).or_insert_with(|| v.clone());
            }
            if r.server.is_none() {
                r.server = n.server.clone();
            }
            if r.gateway.is_none() {
                r.gateway = n.gateway.clone();
            }
        }
    }
    if id == dir.root {
        return Ok(dir.clone());
    }
    out.copy_subtree(dir.clone(), id, root)?;
    Ok(out)
}

/// A connection as an `.rdp` file (its effective settings and user name, no password).
pub fn to_rdp_file(dir: &Directory, id: NodeId) -> RdpFile {
    resolve::to_rdp(dir, id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolve::{setting, Origin};
    use crate::store::tests::temp_dir;
    use zeroize::Zeroizing;

    #[test]
    fn an_rdp_file_becomes_a_connection() {
        let t = temp_dir("import-rdp");
        let p = t.join("web01.rdp");
        fs::write(&p, "full address:s:web01.example.com\r\nusername:s:EXAMPLE\\alice\r\nuse multimon:i:1\r\npassword 51:b:0102\r\nsome future key:s:kept\r\n").unwrap();
        let mut d = Directory::new();
        let root = d.root;
        let id = import_rdp(&mut d, root, &p, &trusted).unwrap();
        let n = d.get(id).unwrap();
        assert_eq!(n.name, "web01");
        assert_eq!(n.kind, Kind::Connection);
        assert_eq!(n.settings.get("full address"), Some(&Value::Str("web01.example.com".into())));
        assert_eq!(n.settings.get("use multimon"), Some(&Value::Int(1)));
        assert_eq!(n.settings.get("some future key"), Some(&Value::Str("kept".into())));
        assert!(!n.settings.contains_key("password 51") && !n.settings.contains_key("username"));
        assert_eq!(n.server.as_ref().unwrap().user, "EXAMPLE\\alice");
        // Again: a second name.
        let again = import_rdp(&mut d, root, &p, &trusted).unwrap();
        assert_eq!(d.get(again).unwrap().name, "web01 (2)");
    }

    #[test]
    fn the_filter_decides_what_is_kept() {
        let t = temp_dir("import-filter");
        let p = t.join("x.rdp");
        fs::write(&p, "full address:s:x\r\nredirectclipboard:i:1\r\ndrivestoredirect:s:*\r\n").unwrap();
        let mut d = Directory::new();
        let root = d.root;
        let restrict = |_: &Path, f: &RdpFile| rdpfile::trust::restrict(f, &[]);
        let id = import_rdp(&mut d, root, &p, &restrict).unwrap();
        let n = d.get(id).unwrap();
        assert_eq!(n.settings.get("redirectclipboard"), Some(&Value::Int(0)));
        assert_ne!(n.settings.get("drivestoredirect"), Some(&Value::Str("*".into())));
    }

    #[test]
    fn a_folder_becomes_groups() {
        let t = temp_dir("import-folder");
        let top = t.join("Servers");
        fs::create_dir_all(top.join("EU")).unwrap();
        fs::write(top.join("a.rdp"), "full address:s:a\r\n").unwrap();
        fs::write(top.join("EU").join("b.RDP"), "full address:s:b\r\n").unwrap();
        fs::write(top.join("notes.txt"), "ignored").unwrap();
        fs::write(top.join("bad.rdp"), [0xffu8, 0xfe, 0x00]).unwrap();
        std::os::unix::fs::symlink(&top, top.join("loop")).unwrap();
        let mut d = Directory::new();
        let root = d.root;
        let (g, count, _skipped) = import_folder(&mut d, root, &top, &trusted).unwrap();
        assert_eq!(d.get(g).unwrap().name, "Servers");
        assert!(count >= 2);
        assert!(d.find("Servers/a").is_ok());
        assert!(d.find("Servers/EU/b").is_ok());
        assert!(d.find("Servers/loop").is_err());
        d.validate().unwrap();
    }

    #[test]
    fn a_grafted_directory_keeps_its_defaults() {
        let mut other = Directory::new();
        let r = other.root;
        other.get_mut(r).unwrap().settings.insert("gatewayhostname".into(), Value::Str("gw".into()));
        let c = other.add(r, Kind::Connection, "pc").unwrap();
        other.get_mut(c).unwrap().settings.insert("full address".into(), Value::Str("pc".into()));
        let mut d = Directory::new();
        let root = d.root;
        let g = graft(&mut d, root, &other, "Theirs").unwrap();
        let pc = d.find("Theirs/pc").unwrap();
        assert_eq!(setting(&d, pc, "gatewayhostname"), Some((Value::Str("gw".into()), Origin::From(g))));
        assert_ne!(pc, c, "fresh ids");
        d.validate().unwrap();
    }

    #[test]
    fn an_exported_group_keeps_what_it_inherited() {
        let mut d = Directory::new();
        let root = d.root;
        d.get_mut(root).unwrap().settings.insert("audiomode".into(), Value::Int(2));
        let prod = d.add(root, Kind::Group, "Production").unwrap();
        d.get_mut(prod).unwrap().server = Some(Credentials { user: "admin".into(), domain: String::new(), password: Zeroizing::new("pw".into()) });
        let eu = d.add(prod, Kind::Group, "EU").unwrap();
        let web = d.add(eu, Kind::Connection, "web").unwrap();
        d.get_mut(web).unwrap().settings.insert("full address".into(), Value::Str("web".into()));
        let out = subtree(&d, eu).unwrap();
        out.validate().unwrap();
        let w = out.find("EU/web").unwrap();
        assert_eq!(setting(&out, w, "audiomode").unwrap().0, Value::Int(2));
        assert_eq!(crate::resolve::credentials(&out, w, crate::Account::Server).unwrap().0.user, "admin");
        assert!(out.find("Production").is_err());
    }

    #[test]
    fn a_connection_back_to_an_rdp_file() {
        let t = temp_dir("export-rdp");
        let p = t.join("pc.rdp");
        fs::write(&p, "full address:s:pc.example.com\r\nusername:s:alice\r\naudiomode:i:2\r\n").unwrap();
        let mut d = Directory::new();
        let root = d.root;
        let id = import_rdp(&mut d, root, &p, &trusted).unwrap();
        let f = to_rdp_file(&d, id);
        assert_eq!(f.get_str("full address"), Some("pc.example.com"));
        assert_eq!(f.get_str("username"), Some("alice"));
        assert_eq!(f.get_int("audiomode"), Some(2));
    }
}
