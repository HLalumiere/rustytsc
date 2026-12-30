//! Bringing connections in and out: `.rdp` files and folders of them, other `.rtd`
//! directories, and a connection written back as an `.rdp` file.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::Path;

use rdpfile::catalog::{steers, Protocol, PROTOCOL_KEY};
use rdpfile::trust::Redirection;
use rdpfile::RdpFile;

use crate::resolve;
use crate::tree::{sibling_order, ChildLists, Credentials, Directory, Kind, NodeId, Value};
use crate::Error;

/// What to keep of an `.rdp` file before storing it. A file the user didn't write goes
/// through the consent dialog first and `rdpfile::trust::restrict_for_import` with the
/// answer, and comes back [`Kept::Foreign`]; `trusted` keeps it whole.
pub type Filter<'a> = &'a dyn Fn(&Path, &RdpFile) -> Kept;

/// What a [`Filter`] kept of a file, and whose file it is.
#[derive(Debug, Clone)]
pub enum Kept {
    /// The user's own file: its connection signs in as the group it lands in does, when
    /// it names no account.
    Own(RdpFile),
    /// Someone else's (already restricted): its connection gets accounts of its own, so
    /// it never signs in with the saved accounts of the group it lands in, which would
    /// send them to whatever computer the file names.
    Foreign(RdpFile),
}

/// Keep the file as it is.
pub fn trusted(_: &Path, f: &RdpFile) -> Kept {
    Kept::Own(f.clone())
}

/// A connection node's settings and account from an `.rdp` file. The user name and
/// domain become the account (without a password: mstsc's are encrypted for Windows
/// only). A signature is left out: the entry is no longer the signed file, and the file
/// written back from it would carry a signature that doesn't match (the dialog drops it
/// the same way when a file is edited). Every other key is kept as a setting, unknown
/// ones included.
pub fn from_rdp(file: &RdpFile) -> (std::collections::BTreeMap<String, Value>, Option<Credentials>) {
    let mut settings = std::collections::BTreeMap::new();
    let mut account = Credentials::default();
    for e in file.entries() {
        let key = crate::tree::canonical_key(&e.key);
        let Ok(v) = e.value() else { continue };
        match key.as_str() {
            "username" => account.user = e.str_value().into(),
            "domain" => account.domain = e.str_value().into(),
            // Windows-only encrypted passwords mean nothing here.
            "password 51" | "password" => {}
            // A signature covers the file as it was, not the entry made from it.
            "signature" | "signscope" => {}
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
    let taken: HashSet<String> = dir.children(parent).iter().map(|c| c.name.to_ascii_lowercase()).collect();
    free_from(stem, 1, |n| taken.contains(&n.to_ascii_lowercase())).0
}

/// The first of "pc", "pc (2)", ... from the `first`th on that isn't `taken`, and which it is.
fn free_from(stem: &str, first: usize, taken: impl Fn(&str) -> bool) -> (String, usize) {
    let stem = stem.replace('/', "∕");
    let stem = if stem.trim().is_empty() { "Connection".to_string() } else { stem };
    (first..).map(|i| (if i == 1 { stem.clone() } else { format!("{stem} ({i})") }, i)).find(|(n, _)| !taken(n)).expect("some name is free")
}

/// The largest `.rdp` file imported. Real ones are a few KiB; a folder someone else
/// shares could hold one of gigabytes, which would otherwise be read whole (and copied
/// again while decoded) on the launcher's main thread.
pub const MAX_RDP_FILE: u64 = 1 << 20;

/// The most groups a file's connection may be put in, one inside the other (as many as
/// [`import_folder`] goes down), and the longest name, in bytes, one of them may have. A
/// file of [`MAX_RDP_FILE`] could otherwise name half a million, each looked for in the
/// whole directory and then kept there.
const MAX_GROUPS: usize = 32;
const MAX_GROUP_NAME: usize = 255;

/// Import one connection file as a connection in `parent`: an `.rdp` or `.rustytsc`
/// file, named after the file, or another program's ([`rdpfile::foreign`]: a VNC
/// viewer's `.vnc`, a Remmina profile), named as it names itself and put in the groups
/// it was in there (made in `parent` where they aren't yet). What such a file had that
/// rustytsc doesn't bring over is said in the connection's notes.
pub fn import_rdp(dir: &mut Directory, parent: NodeId, path: &Path, filter: Filter) -> Result<NodeId, Error> {
    import_file(dir, &mut Levels::default(), parent, path, filter)
}

/// The computer a connection goes through by SSH: only the user's own files may name one.
const TUNNEL: &str = "rustytsc ssh tunnel";

fn import_file(dir: &mut Directory, levels: &mut Levels, parent: NodeId, path: &Path, filter: Filter) -> Result<NodeId, Error> {
    let bytes = crate::read_capped(path, MAX_RDP_FILE, "a connection file")?;
    let read = rdpfile::foreign::read(path, &bytes).map_err(|e| Error::Invalid(format!("{}: {e}", path.display())))?;
    if read.groups.len() > MAX_GROUPS || read.groups.iter().any(|g| g.len() > MAX_GROUP_NAME) {
        return Err(Error::Invalid(format!("{}: its groups are nested too deep or have too long a name", path.display())));
    }
    let kept = filter(path, &read.file);
    let mut group = parent;
    for name in &read.groups {
        let name = name.replace('/', "∕");
        group = match levels.of(dir, group).group(&name) {
            Some(g) => g,
            None => levels.add(dir, group, Kind::Group, &name)?,
        };
    }
    let stem = read.name.unwrap_or_else(|| path.file_stem().unwrap_or_default().to_string_lossy().into_owned());
    let id = add_named(dir, levels, group, &stem, &kept)?;
    // Without its tunnel the computer may be out of reach, or a different one: that is said.
    let mut left_out: Vec<String> = read.left_out.iter().map(|s| s.to_string()).collect();
    let (Kept::Own(now) | Kept::Foreign(now)) = &kept;
    if let Some(tunnel) = read.file.get_str(TUNNEL).filter(|t| !t.trim().is_empty() && now.get_str(TUNNEL).is_none()) {
        left_out.push(format!("SSH tunnel ({})", rdpfile::one_line(tunnel)));
    }
    if !left_out.is_empty() {
        let from = path.file_name().unwrap_or_default().to_string_lossy();
        dir.get_mut(id).expect("just added").notes = format!("Not brought over from {from}: {}.", left_out.join("; "));
    }
    Ok(id)
}

/// Add what a [`Filter`] kept of a file as a connection in `parent`, named `stem` (or
/// "stem (2)", ... when taken). Every way a file becomes an entry (Import, the dialog's
/// Save to Directory) goes through here, so someone else's file always gets accounts of
/// its own.
pub fn add_connection(dir: &mut Directory, parent: NodeId, stem: &str, kept: &Kept) -> Result<NodeId, Error> {
    add_named(dir, &mut Levels::default(), parent, stem, kept)
}

fn add_named(dir: &mut Directory, levels: &mut Levels, parent: NodeId, stem: &str, kept: &Kept) -> Result<NodeId, Error> {
    let name = levels.of(dir, parent).free_name(stem);
    let id = levels.add(dir, parent, Kind::Connection, &name)?;
    let (file, foreign) = match kept {
        Kept::Own(f) => (f, false),
        Kept::Foreign(f) => (f, true),
    };
    let (settings, account) = from_rdp(file);
    let n = dir.get_mut(id).expect("just added");
    n.settings = settings;
    n.server = account;
    if foreign {
        // Empty accounts of its own: the session asks for them, and the saved ones of
        // the groups above never go to the computer the file names.
        n.server.get_or_insert_with(Credentials::default);
        n.gateway = Some(Credentials::default());
    }
    Ok(id)
}

/// Import a folder as a group: its connection files ([`rdpfile::foreign::EXTENSIONS`]:
/// ours and other programs') become connections and its subfolders groups. Returns the group and how many connections came in. Files that can't be read
/// are listed in the third value and skipped.
pub fn import_folder(dir: &mut Directory, parent: NodeId, path: &Path, filter: Filter) -> Result<(NodeId, usize, Vec<String>), Error> {
    // Read before anything is added: a folder that can't be read leaves no empty group.
    let entries = list(path)?;
    let mut levels = Levels::default();
    let name = levels.of(dir, parent).free_name(&path.file_name().unwrap_or_default().to_string_lossy());
    let group = levels.add(dir, parent, Kind::Group, &name)?;
    let mut count = 0;
    let mut skipped = Vec::new();
    walk(dir, &mut levels, group, entries, filter, &mut count, &mut skipped, 0)?;
    Ok((group, count, skipped))
}

/// What a folder holds, sorted.
fn list(path: &Path) -> Result<Vec<std::path::PathBuf>, Error> {
    let mut entries: Vec<_> = fs::read_dir(path).map_err(|e| Error::Io(path.into(), e))?.filter_map(Result::ok).map(|e| e.path()).collect();
    entries.sort();
    Ok(entries)
}

/// Import `entries` (a folder's, as [`list`] gives them) into `group`, `depth` folders
/// down. A subfolder that can't be read is skipped and listed, as a file that can't be
/// read is: one of them doesn't fail the whole import, which would leave the part
/// already added in the directory with nothing said about it.
#[allow(clippy::too_many_arguments)]
fn walk(dir: &mut Directory, levels: &mut Levels, group: NodeId, entries: Vec<std::path::PathBuf>, filter: Filter, count: &mut usize, skipped: &mut Vec<String>, depth: usize) -> Result<(), Error> {
    for p in entries {
        // Symbolic links are skipped: they could loop or leave the folder.
        let Ok(meta) = fs::symlink_metadata(&p) else { continue };
        if meta.is_dir() {
            let inner = if depth + 1 > MAX_GROUPS { Ok(None) } else { list(&p).map(Some) };
            let inner = match inner {
                Ok(inner) => inner,
                Err(e) => {
                    skipped.push(e.to_string());
                    continue;
                }
            };
            let name = levels.of(dir, group).free_name(&p.file_name().unwrap_or_default().to_string_lossy());
            let sub = levels.add(dir, group, Kind::Group, &name)?;
            match inner {
                Some(inner) => walk(dir, levels, sub, inner, filter, count, skipped, depth + 1)?,
                None => skipped.push(format!("{}: folders nested too deep", p.display())),
            }
        } else if meta.is_file() && rdpfile::foreign::named_as_connection(&p) {
            match import_file(dir, levels, group, &p, filter) {
                Ok(_) => *count += 1,
                Err(e) => skipped.push(e.to_string()),
            }
        }
    }
    Ok(())
}

/// Bring another directory in as a group named `name` in `parent`: its root's settings
/// and accounts become the group's, its entries the group's children. A directory
/// someone else exported goes through [`restrict`] first.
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
    keep_protocol(dir, group, resolve::protocol(other, other.root));
    let kids = other.child_lists();
    for (i, c) in (0..).zip(kids.get(&other.root).into_iter().flatten()) {
        dir.copy_from(other, &kids, c.id, group, Some(i))?;
    }
    Ok(group)
}

/// `id` and what it holds as a directory of its own (for export). What it inherits
/// becomes the new root's, so every connection keeps its effective settings and accounts.
/// The root is of the protocol `id`'s group is, and takes only an account for that protocol
/// (which is what [`resolve::credentials`] goes by) that a connection in the file signs in
/// with: a connection of another protocol that had one from further up gets it as its own.
pub fn subtree(dir: &Directory, id: NodeId) -> Result<Directory, Error> {
    let node = dir.get(id).ok_or_else(|| Error::Invalid("no such entry".into()))?;
    let Some(parent) = node.parent else { return Ok(dir.clone()) };
    let mut out = dir.only(id);
    let mut before = accounts(dir);
    before.retain(|id, _| out.get(*id).is_some());
    // The chain above `id`, nearest first, folded into the new root.
    let above = dir.chain(parent);
    let protocol = resolve::protocol(dir, parent);
    let of_protocol = || above.iter().filter(|n| resolve::protocol(dir, n.id) == protocol);
    let server = of_protocol().find_map(|n| n.server.as_ref()).filter(|c| before.values().any(|(s, _)| *s == Some(*c)));
    let gateway = of_protocol().find_map(|n| n.gateway.as_ref()).filter(|c| before.values().any(|(_, g)| *g == Some(*c)));
    let root = out.root;
    let r = out.get_mut(root).expect("the root");
    for n in &above {
        for (k, v) in &n.settings {
            r.settings.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }
    r.server = server.cloned();
    r.gateway = gateway.cloned();
    keep_protocol(&mut out, root, protocol);
    keep_accounts(&mut out, &before);
    Ok(out)
}

/// The accounts each connection signs in with: the computer's and the gateway's.
type Accounts<'a> = HashMap<NodeId, (Option<&'a Credentials>, Option<&'a Credentials>)>;

fn accounts(dir: &Directory) -> Accounts<'_> {
    connection_accounts(dir).into_iter().map(|(id, server, gateway)| (id, (server, gateway))).collect()
}

/// Give each connection of `dir`, whose groups were just folded together, the accounts it
/// signed in with `before`, as its own where its groups don't give it those any more. So
/// folding never takes an account to a connection of another protocol, nor loses one.
fn keep_accounts(dir: &mut Directory, before: &Accounts<'_>) {
    let kept = |now: Option<&Credentials>, was: Option<&Credentials>| (now != was).then(|| was.cloned().unwrap_or_default());
    let mut own = Vec::new();
    for (id, server, gateway) in connection_accounts(dir) {
        if let Some((s, g)) = before.get(&id) {
            own.push((id, kept(server, *s), kept(gateway, *g)));
        }
    }
    for (id, server, gateway) in own {
        let n = dir.get_mut(id).expect("listed");
        n.server = server.or(n.server.take());
        n.gateway = gateway.or(n.gateway.take());
    }
}

/// Name `protocol`, which the group `id` had where it was copied from, on it if it is of
/// another one here. (One that names none is of the group's it is in.) Its accounts are for
/// its protocol's connections, and stay so.
fn keep_protocol(dir: &mut Directory, id: NodeId, protocol: Protocol) {
    if resolve::protocol(dir, id) != protocol {
        dir.get_mut(id).expect("a group here").settings.insert(PROTOCOL_KEY.into(), Value::Str(protocol.name().into()));
    }
}

/// What to do with an imported entry whose name is taken where it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnConflict {
    /// The imported one takes the place of the one there.
    Replace,
    /// Both stay; the imported one gets a free name ("web01 (2)").
    KeepBoth,
}

/// Whose settings a group keeps when an imported group of the same name joins it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupSettings {
    Mine,
    Theirs,
}

/// How an imported group's own settings differ from those of the group it joins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupDiff {
    /// The group's path in the directory.
    pub path: String,
    /// What differs: a setting, `account`, `gateway account` or `notes`, with this
    /// directory's value and the file's (`None`: not set). No password is shown.
    pub changes: Vec<(String, Option<String>, Option<String>)>,
}

fn show_value(v: &Value) -> String {
    match v {
        Value::Int(i) => i.to_string(),
        Value::Str(s) => s.clone(),
    }
}

fn show_account(c: &Option<crate::tree::Credentials>) -> Option<String> {
    let c = c.as_ref()?;
    let who = if c.domain.is_empty() { c.user.clone() } else { format!("{}\\{}", c.domain, c.user) };
    Some(if c.password.is_empty() { who } else { format!("{who} (password saved)") })
}

/// Whether a group here keeps `key` as it has it when someone else's group joins it: where
/// its connections go, and their protocol, which says whose account they get.
fn stays(key: &str) -> bool {
    steers(key) || key == PROTOCOL_KEY
}

/// The differences between two groups' own settings, accounts and notes. `foreign`:
/// without those that never come to this one ([`Merge::join`]).
fn group_changes(mine: &crate::tree::Node, theirs: &crate::tree::Node, foreign: bool) -> Vec<(String, Option<String>, Option<String>)> {
    let mut out = Vec::new();
    let keys: std::collections::BTreeSet<&String> = mine.settings.keys().chain(theirs.settings.keys()).collect();
    for k in keys.into_iter().filter(|k| !foreign || !stays(k)) {
        let (a, b) = (mine.settings.get(k), theirs.settings.get(k));
        if a != b {
            out.push((k.clone(), a.map(show_value), b.map(show_value)));
        }
    }
    for (name, a, b) in [("account", &mine.server, &theirs.server), ("gateway account", &mine.gateway, &theirs.gateway)] {
        if a != b {
            out.push((name.to_string(), show_account(a), show_account(b)));
        }
    }
    if mine.notes != theirs.notes {
        let n = |s: &str| (!s.is_empty()).then(|| s.to_string());
        out.push(("notes".into(), n(&mine.notes), n(&theirs.notes)));
    }
    out
}

/// The groups of `other` that join a same-named group when merged into `parent` but
/// whose own settings differ (identical ones join without a word).
pub fn group_differences(dir: &Directory, parent: NodeId, other: &Directory) -> Vec<GroupDiff> {
    fn walk(dir: &Directory, here: &ChildLists<'_>, at: NodeId, (other, kids): (&Directory, &ChildLists<'_>), from: NodeId, out: &mut Vec<GroupDiff>) {
        let names = by_name(here, at);
        for c in kids.get(&from).into_iter().flatten() {
            if let Some(e) = names.get(&c.name.to_ascii_lowercase()).filter(|e| e.kind == Kind::Group && c.kind == Kind::Group) {
                let changes = group_changes(e, c, other.foreign);
                if !changes.is_empty() {
                    out.push(GroupDiff { path: dir.path(e.id), changes });
                }
                walk(dir, here, e.id, (other, kids), c.id, out);
            }
        }
    }
    let other = folded(other);
    let mut out = Vec::new();
    walk(dir, &dir.child_lists(), parent, (&other, &other.child_lists()), other.root, &mut out);
    out
}

/// What a merge did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Merged {
    /// Connections added (new, replacing, or kept beside).
    pub connections: usize,
    pub replaced: usize,
    pub renamed: usize,
}

/// `other` with its root's settings and accounts folded into its top entries (those that
/// don't set them themselves): what they had through the root stays theirs once the
/// root is gone. As when they were inherited (see [`resolve`]), a connection gets only the
/// settings its protocol has and never the root's protocol, and an account goes only to
/// the root's protocol's connections.
fn folded(other: &Directory) -> Directory {
    let mut o = other.clone();
    let root = o.get(o.root).expect("a directory has its root").clone();
    let protocol = resolve::protocol(other, other.root);
    let tops: Vec<NodeId> = o.children(o.root).iter().map(|n| n.id).collect();
    for id in tops {
        let n = o.get_mut(id).expect("a child");
        let connection = (n.kind == Kind::Connection).then(|| resolve::named(n, true).unwrap_or_default());
        for (k, v) in root.settings.iter().filter(|(k, _)| connection.is_none_or(|p| resolve::given(k, p, false))) {
            n.settings.entry(k.clone()).or_insert_with(|| v.clone());
        }
        if connection.is_none() && resolve::named(n, false).unwrap_or(protocol) == protocol {
            n.server = n.server.take().or_else(|| root.server.clone());
            n.gateway = n.gateway.take().or_else(|| root.gateway.clone());
        }
    }
    let r = o.get_mut(other.root).expect("the root");
    (r.server, r.gateway) = (None, None);
    keep_accounts(&mut o, &accounts(other));
    o
}

/// The children of `parent` by name (names differing only in case are one), the first of
/// each.
fn by_name<'a>(here: &ChildLists<'a>, parent: NodeId) -> HashMap<String, &'a crate::tree::Node> {
    let mut out = HashMap::new();
    for n in here.get(&parent).into_iter().flatten() {
        out.entry(n.name.to_ascii_lowercase()).or_insert(*n);
    }
    out
}

/// The connections of `other` (paths inside it) whose name a connection already has
/// where merging it into `parent` puts them. Groups of the same name merge, so only
/// their contents can clash; a group and a connection of the same name both stay.
pub fn conflicts(dir: &Directory, parent: NodeId, other: &Directory) -> Vec<String> {
    fn walk(here: &ChildLists<'_>, at: NodeId, other: &Directory, kids: &ChildLists<'_>, from: NodeId, out: &mut Vec<String>) {
        let names = by_name(here, at);
        for c in kids.get(&from).into_iter().flatten() {
            match names.get(&c.name.to_ascii_lowercase()) {
                Some(e) if e.kind == Kind::Group && c.kind == Kind::Group => walk(here, e.id, other, kids, c.id, out),
                Some(e) if e.kind == c.kind => out.push(other.path(c.id)),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(&dir.child_lists(), parent, other, &other.child_lists(), other.root, &mut out);
    out
}

/// Copy `c` of `other` and what it holds into the group `at`, at the position `order`.
fn place(dir: &mut Directory, other: &Directory, kids: &ChildLists<'_>, c: &crate::tree::Node, at: NodeId, order: u32) -> Result<NodeId, Error> {
    let id = dir.copy_from(other, kids, c.id, at, Some(order))?;
    if c.kind == Kind::Group {
        keep_protocol(dir, id, resolve::protocol(other, c.id));
    }
    Ok(id)
}

/// Merge exported directory `other` into group `parent`: same-named groups join (their
/// own settings as `groups` says, when they differ), a connection's name taken by a
/// connection goes as `on` says, one taken by a group (or a group's by a connection)
/// gets a free name, and the rest is added. Its root's settings go into its top entries
/// (the directory's own defaults stay). A directory someone else exported goes through
/// [`restrict`] first; where its groups' connections go stays with those connections
/// ([`steers`]), whatever `groups` says.
pub fn merge(dir: &mut Directory, parent: NodeId, other: &Directory, on: OnConflict, groups: GroupSettings) -> Result<Merged, Error> {
    if dir.get(parent).is_none_or(|p| p.kind != Kind::Group) {
        return Err(Error::Invalid("import into a group".into()));
    }
    let other = folded(other);
    let here = dir.child_lists().into_iter().map(|(id, c)| (id, c.into_iter().map(|n| n.id).collect())).collect();
    let mut m = Merge { kids: other.child_lists(), other: &other, on, groups, here, gone: HashMap::new(), done: Merged::default() };
    let merged = m.join(dir, parent, other.root, &Settings::new());
    // Also when it failed midway: what was to go has its copy already.
    dir.replace_all(&m.gone);
    merged?;
    dir.validate()?;
    Ok(m.done)
}

type Settings = std::collections::BTreeMap<String, Value>;

/// A merge under way. Both directories' children are gathered once, and what is replaced is
/// removed at the end: each would otherwise go through the whole directory for every entry.
struct Merge<'a> {
    other: &'a Directory,
    kids: ChildLists<'a>,
    on: OnConflict,
    groups: GroupSettings,
    /// The children of each group merged into, the copies made so far included.
    here: HashMap<NodeId, Vec<NodeId>>,
    /// The connections replaced, and by which.
    gone: HashMap<NodeId, NodeId>,
    done: Merged,
}

impl Merge<'_> {
    /// Merge what `from` holds in the file into the group `at`. `own`: what the file's groups
    /// say of where their connections go, which someone else's directory doesn't say for the
    /// connections already here. Each entry that comes in gets it as its own instead.
    fn join(&mut self, dir: &mut Directory, at: NodeId, from: NodeId, own: &Settings) -> Result<(), Error> {
        let mut level = Level::new(dir, self.here.get(&at).into_iter().flatten().filter(|id| !self.gone.contains_key(id)));
        // (What the group here says too stays the group's to change.)
        let here = resolve::settings(dir, at);
        let new: Settings = own.iter().filter(|(k, v)| here.get(*k).map(|(h, _)| h) != Some(*v)).map(|(k, v)| (k.clone(), v.clone())).collect();
        for c in self.kids.get(&from).cloned().into_iter().flatten() {
            let existing = level.names.get(&c.name.to_ascii_lowercase()).map(|n| n.before.front().copied());
            match existing {
                Some(Some((e, Kind::Group))) if c.kind == Kind::Group => {
                    let mut below = own.clone();
                    if self.other.foreign {
                        below.extend(c.settings.iter().filter(|(k, _)| steers(k)).map(|(k, v)| (k.clone(), v.clone())));
                    }
                    if self.groups == GroupSettings::Theirs {
                        let g = dir.get_mut(e).expect("found");
                        if self.other.foreign {
                            g.settings.retain(|k, _| stays(k));
                            g.settings.extend(c.settings.iter().filter(|(k, _)| !stays(k)).map(|(k, v)| (k.clone(), v.clone())));
                        } else {
                            g.settings = c.settings.clone();
                        }
                        g.server = c.server.clone();
                        g.gateway = c.gateway.clone();
                        g.notes = c.notes.clone();
                        if !self.other.foreign {
                            keep_protocol(dir, e, resolve::protocol(self.other, c.id));
                        }
                    }
                    self.join(dir, e, c.id, &below)?;
                }
                Some(before) => {
                    self.done.connections += connections_under(&self.kids, self.other, c.id);
                    // Only a connection replaces a connection: a group would go with
                    // everything in it.
                    match before.filter(|(_, kind)| *kind == c.kind && self.on == OnConflict::Replace) {
                        Some((e, _)) => {
                            level.names.get_mut(&c.name.to_ascii_lowercase()).expect("found").before.pop_front();
                            let copy = self.copy(dir, &mut level, c, at, None, &new)?;
                            self.gone.insert(e, copy);
                            self.done.replaced += 1;
                        }
                        None => {
                            let name = level.free_name(&c.name);
                            self.copy(dir, &mut level, c, at, Some(&name), &new)?;
                            self.done.renamed += 1;
                        }
                    }
                }
                None => {
                    self.done.connections += connections_under(&self.kids, self.other, c.id);
                    self.copy(dir, &mut level, c, at, None, &new)?;
                }
            }
        }
        Ok(())
    }

    /// Copy `c` and what it holds to the end of the group `at`, whose children `level` knows,
    /// with what it had from its groups (`own`, see [`join`](Self::join)).
    fn copy(&mut self, dir: &mut Directory, level: &mut Level, c: &crate::tree::Node, at: NodeId, name: Option<&str>, own: &Settings) -> Result<NodeId, Error> {
        let order = level.next_order(dir, at);
        let had = dir.nodes().count();
        let id = place(dir, self.other, &self.kids, c, at, order)?;
        if let Some(name) = name {
            dir.rename(id, name)?;
        }
        let n = dir.get_mut(id).expect("just added");
        let connection = (n.kind == Kind::Connection).then(|| resolve::named(n, true).unwrap_or_default());
        for (k, v) in own.iter().filter(|(k, _)| connection.is_none_or(|p| resolve::given(k, p, false))) {
            n.settings.entry(k.clone()).or_insert_with(|| v.clone());
        }
        for n in dir.nodes().skip(had) {
            self.here.entry(n.parent.expect("copied into a group")).or_default().push(n.id);
        }
        level.names.entry(dir.get(id).expect("just added").name.to_ascii_lowercase()).or_default();
        Ok(id)
    }
}

/// The groups an import puts entries in: what their children are called is gathered once,
/// not from the whole directory again for every file.
#[derive(Default)]
struct Levels(HashMap<NodeId, Level>);

impl Levels {
    fn of(&mut self, dir: &Directory, group: NodeId) -> &mut Level {
        self.0.entry(group).or_insert_with(|| Level::new(dir, dir.children(group).iter().map(|n| &n.id)))
    }

    /// As [`Directory::add`].
    fn add(&mut self, dir: &mut Directory, parent: NodeId, kind: Kind, name: &str) -> Result<NodeId, Error> {
        let level = self.of(dir, parent);
        let order = level.next_order(dir, parent);
        let id = dir.add_at(parent, kind, name, Some(order))?;
        level.names.entry(name.to_ascii_lowercase()).or_default().before.push_back((id, kind));
        if kind == Kind::Group {
            self.0.insert(id, Level::default());
        }
        Ok(id)
    }
}

/// What the children of a group merged or imported into are called.
#[derive(Default)]
struct Level {
    /// By name (names differing only in case are one).
    names: HashMap<String, Named>,
    /// The last child's position.
    last: Option<u32>,
    /// Per name that was taken, the number to go on from: "pc (2)" to that aren't free.
    tried: HashMap<String, usize>,
}

/// The children with one name.
#[derive(Default)]
struct Named {
    /// Those here before a merge, in order: only they are replaced or joined. (For
    /// [`Levels`], all of them.) A file can
    /// hold two entries whose names differ only in case ("db", "DB"): the second one gets a
    /// free name instead of replacing the first one's copy.
    before: VecDeque<(NodeId, Kind)>,
}

impl Level {
    fn new<'a>(dir: &Directory, children: impl Iterator<Item = &'a NodeId>) -> Level {
        let mut children: Vec<&crate::tree::Node> = children.map(|id| dir.get(*id).expect("a child")).collect();
        children.sort_by(sibling_order);
        let mut level = Level { last: children.iter().map(|n| n.order).max(), ..Level::default() };
        for n in children {
            level.names.entry(n.name.to_ascii_lowercase()).or_default().before.push_back((n.id, n.kind));
        }
        level
    }

    /// The first group called `name`.
    fn group(&self, name: &str) -> Option<NodeId> {
        self.names.get(&name.to_ascii_lowercase())?.before.iter().find(|(_, kind)| *kind == Kind::Group).map(|(id, _)| *id)
    }

    /// The position after the last child's, for the next one: `at` is their group.
    fn next_order(&mut self, dir: &mut Directory, at: NodeId) -> u32 {
        let order = match self.last {
            None => 0,
            Some(m) if m < u32::MAX => m + 1,
            // (Only in a crafted file: the children are numbered anew.)
            Some(_) => dir.next_order(at, None),
        };
        self.last = Some(order);
        order
    }

    /// As [`free_name`]. (A name once taken stays so: a replaced entry's goes to its copy.)
    fn free_name(&mut self, stem: &str) -> String {
        let from = self.tried.entry(stem.to_ascii_lowercase()).or_insert(1);
        let (name, i) = free_from(stem, *from, |n| self.names.contains_key(&n.to_ascii_lowercase()));
        *from = i;
        name
    }
}

/// The connections in `id`'s subtree (itself included) in `other`, a checked directory
/// whose children `kids` holds: those whose chain holds `id`, found without walking each
/// one's chain.
fn connections_under(kids: &ChildLists<'_>, other: &Directory, id: NodeId) -> usize {
    let mut n = usize::from(other.get(id).is_some_and(|x| x.kind == Kind::Connection));
    let mut stack = vec![id];
    while let Some(at) = stack.pop() {
        for c in kids.get(&at).into_iter().flatten() {
            n += usize::from(c.kind == Kind::Connection);
            stack.push(c.id);
        }
    }
    n
}

/// What the connections of `other`, a directory someone else exported, ask for, as
/// [`rdpfile::trust::assess`] reads each one's `.rdp` file: asked before it comes in.
///
/// One walk down from the root, carrying only what the keys that matter say: a file made
/// of every connection, with all it inherits, would let a crafted directory (many
/// settings at its root, many connections) take all the memory there is.
pub fn requested(other: &Directory) -> Vec<Redirection> {
    let keys: Vec<&'static str> = Redirection::keys().collect();
    // What a node's own settings say, per key; `None` for one it doesn't set. (One no
    // `.rdp` file can hold says nothing, but still hides the one above it.)
    let own = |n: &crate::tree::Node| -> Vec<Option<Option<bool>>> {
        keys.iter().map(|k| n.settings.get(*k).map(|v| resolve::writable(k, v).then(|| Redirection::says(k, &v.to_rdp())).flatten())).collect()
    };
    let kids = other.child_lists();
    let mut left = Redirection::ALL.to_vec();
    let mut stack = vec![(other.root, vec![None; keys.len()])];
    while let Some((id, above)) = stack.pop() {
        let Some(n) = other.get(id).filter(|_| !left.is_empty()) else { continue };
        let own = own(n);
        if n.kind == Kind::Connection {
            let protocol = resolve::named(n, true).unwrap_or_default();
            left.retain(|r| {
                !r.requested_from(|k| {
                    let i = keys.iter().position(|x| *x == k)?;
                    own[i].or(above[i].filter(|_| resolve::given(k, protocol, false))).flatten()
                })
            });
            continue;
        }
        let here: Vec<_> = own.iter().zip(&above).map(|(o, a)| o.or(*a)).collect();
        stack.extend(kids.get(&id).into_iter().flatten().map(|c| (c.id, here.clone())));
    }
    Redirection::ALL.into_iter().filter(|r| !left.contains(r)).collect()
}

/// The most memory, in bytes, that what a directory from someone else says once may take
/// when given to each entry it is for ([`growth`]). A real one's tens of thousands of
/// connections, with some dozens of settings each, stay well below; a crafted one of 1 MiB
/// could take gigabytes.
const MAX_GROWTH: u64 = 256 << 20;

/// What [`restrict`] adds to every connection, about.
const PER_CONNECTION: u64 = 1536;

/// The most settings of its own an entry of someone else's directory may have: the catalog
/// has some 200, and reading an entry takes time growing with their square.
const MAX_SETTINGS: usize = 2000;

/// What bringing in `other` copies to its entries, in bytes of memory (about, and never
/// too few): to a connection the accounts of its groups ([`restrict`]), to the root's
/// entries what the root sets ([`folded`]), to every entry what its groups say of where
/// connections go ([`Merge::join`]). To each connection its redirections, off, and its
/// two accounts come too (`PER_CONNECTION`).
fn growth(other: &Directory) -> u64 {
    // (A setting takes about 100 bytes beside its text.)
    let settings = |n: &crate::tree::Node, all: bool| n.settings.iter().filter(|(k, _)| all || steers(k)).map(|(k, v)| 100 + k.len() as u64 + if let Value::Str(s) = v { s.len() as u64 } else { 0 }).sum::<u64>();
    let account = |c: &Credentials| (c.user.len() + c.domain.len() + c.password.len()) as u64;
    let accounts = connection_accounts(other);
    let mut total = accounts.len() as u64 * PER_CONNECTION;
    total += accounts.iter().flat_map(|(_, server, gateway)| [*server, *gateway]).flatten().map(account).sum::<u64>();
    if let Some(root) = other.get(other.root) {
        let each = settings(root, true) + [&root.server, &root.gateway].into_iter().flatten().map(account).sum::<u64>();
        total = total.saturating_add(each.saturating_mul(other.nodes().filter(|n| n.parent == Some(other.root)).count() as u64));
    }
    let kids = other.child_lists();
    let mut stack = vec![(other.root, 0u64)];
    while let Some((id, above)) = stack.pop() {
        let Some(n) = other.get(id) else { continue };
        // (What the root's entries get of the root's is counted already.)
        if n.parent != Some(other.root) {
            total = total.saturating_add(above);
        }
        if n.kind == Kind::Connection {
            continue;
        }
        let above = above.saturating_add(settings(n, false));
        stack.extend(kids.get(&id).into_iter().flatten().map(|c| (c.id, above)));
    }
    total
}

/// `other`, a directory someone else exported, as it may come in: what
/// [`rdpfile::trust::restrict`] does to an `.rdp` file the user didn't write, done to
/// every entry's own settings. Each connection redirects only what is in `allowed` (the
/// rest explicitly off); no entry keeps the settings only the user's own files hold, a
/// certificate check turned off, or a setting no `.rdp` file can hold. A connection names
/// the computer it really connects to, as [`rdpfile::trust::restrict_for_import`] does.
/// Groups keep only keys they set themselves and no computer, so they leave the user's
/// connections in them as they were. `Invalid` when it would take too much memory
/// ([`MAX_GROWTH`]) or time ([`MAX_SETTINGS`]), found before any is spent.
pub fn restrict(other: &Directory, allowed: &[Redirection]) -> Result<Directory, Error> {
    if growth(other) > MAX_GROWTH {
        return Err(Error::Invalid("its groups say too much for every connection in it: it would take too much memory".into()));
    }
    if other.nodes().any(|n| n.settings.len() > MAX_SETTINGS) {
        return Err(Error::Invalid(format!("an entry in it has more than {MAX_SETTINGS} settings")));
    }
    let mut o = other.clone();
    o.foreign = true;
    // A connection signs in with the account it had in their directory (its own, or its
    // groups'), else none: empty, so the session asks. Never with an account of the
    // user's group it lands in or joins, which would go to the computer it names.
    for (id, server, gateway) in connection_accounts(other) {
        let n = o.get_mut(id).expect("listed");
        n.server = Some(server.cloned().unwrap_or_default());
        n.gateway = Some(gateway.cloned().unwrap_or_default());
    }
    let ids: Vec<NodeId> = o.nodes().map(|n| n.id).collect();
    for id in ids {
        let n = o.get_mut(id).expect("listed");
        // Canonical keys, so the rules below (which match a key as written, whatever its
        // case) see " authentication level" as the key it becomes. A directory read from
        // a file has them already; one built some other way may not.
        let mut f = RdpFile::new();
        for (k, v) in n.settings.iter().filter(|(k, v)| resolve::writable(k, v)) {
            f.set(&crate::tree::canonical_key(k), v.to_rdp());
        }
        let own: std::collections::BTreeSet<String> = n.settings.keys().map(|k| crate::tree::canonical_key(k)).collect();
        if n.kind == Kind::Connection {
            // One the walk from the root didn't reach (only in an unchecked directory)
            // still gets accounts of its own.
            n.server.get_or_insert_with(Credentials::default);
            n.gateway.get_or_insert_with(Credentials::default);
        }
        n.settings = match n.kind {
            Kind::Connection => from_rdp(&rdpfile::trust::restrict_for_import(&f, allowed)).0,
            Kind::Group => {
                let (kept, _) = from_rdp(&rdpfile::trust::restrict(&f, allowed));
                // (And its protocol: its account is for that one's connections.)
                let inherited = |k: &str| k == PROTOCOL_KEY || rdpfile::catalog::find(k).is_none_or(|s| s.inherit);
                kept.into_iter().filter(|(k, _)| own.contains(k) && inherited(k)).collect()
            }
        };
    }
    Ok(o)
}

/// Each connection of `dir`, a checked directory, with the accounts it signs in with
/// (as [`resolve::credentials`] finds them), in one walk down from the root: resolving
/// each connection's chain apart would take time growing with connections times depth.
fn connection_accounts(dir: &Directory) -> Vec<(NodeId, Option<&Credentials>, Option<&Credentials>)> {
    // Above an entry: for each protocol, the nearest account of a group of that protocol
    // (a group's account is for its own protocol's connections).
    type Above<'a> = Vec<(Protocol, &'a Credentials)>;
    let kids = dir.child_lists();
    let mut out = Vec::new();
    let mut stack = vec![(dir.root, Protocol::default(), Above::new(), Above::new())];
    while let Some((id, group, mut server, mut gateway)) = stack.pop() {
        let Some(n) = dir.get(id) else { continue };
        if n.kind == Kind::Connection {
            let own = resolve::named(n, true).unwrap_or_default();
            fn nearest<'a>(mine: &'a Option<Credentials>, above: &[(Protocol, &'a Credentials)], own: Protocol) -> Option<&'a Credentials> {
                mine.as_ref().or_else(|| above.iter().find(|(p, _)| *p == own).map(|(_, c)| *c))
            }
            out.push((id, nearest(&n.server, &server, own), nearest(&n.gateway, &gateway, own)));
            continue;
        }
        let group = resolve::named(n, false).unwrap_or(group);
        for (mine, above) in [(&n.server, &mut server), (&n.gateway, &mut gateway)] {
            if let Some(c) = mine {
                above.retain(|(p, _)| *p != group);
                above.push((group, c));
            }
        }
        for c in kids.get(&id).into_iter().flatten() {
            stack.push((c.id, group, server.clone(), gateway.clone()));
        }
    }
    out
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
    fn the_accounts_in_one_walk_are_those_found_one_by_one() {
        // Two protocols' groups inside each other, each with accounts: a connection takes
        // a group's only when the group is of its protocol (resolve::credentials).
        let other = rdpfile::catalog::Protocol::ALL[1];
        let account = |u: &str| Some(Credentials { user: u.into(), domain: String::new(), password: Zeroizing::new("p".into()) });
        let mut d = Directory::new();
        let root = d.root;
        let walls = d.add(root, Kind::Group, "Walls").unwrap();
        let inner = d.add(walls, Kind::Group, "Inner").unwrap();
        let back = d.add(inner, Kind::Group, "Back").unwrap();
        d.get_mut(root).unwrap().server = account("root");
        d.get_mut(root).unwrap().gateway = account("root-gw");
        d.get_mut(walls).unwrap().server = account("walls");
        d.get_mut(walls).unwrap().settings.insert(PROTOCOL_KEY.into(), Value::Str(other.name().into()));
        d.get_mut(inner).unwrap().gateway = account("inner-gw");
        d.get_mut(back).unwrap().settings.insert(PROTOCOL_KEY.into(), Value::Str("rdp".into()));
        let mut connections = Vec::new();
        for (i, group) in [root, walls, inner, back, back].into_iter().enumerate() {
            for (j, protocol) in rdpfile::catalog::Protocol::ALL.iter().enumerate() {
                let c = d.add(group, Kind::Connection, &format!("c{i}{j}")).unwrap();
                d.get_mut(c).unwrap().settings.insert(PROTOCOL_KEY.into(), Value::Str(protocol.name().into()));
                if i == 4 {
                    d.get_mut(c).unwrap().server = account("own");
                }
                connections.push(c);
            }
        }
        let found = connection_accounts(&d);
        assert_eq!(found.len(), connections.len());
        let mut users = std::collections::BTreeSet::new();
        for (id, server, gateway) in found {
            assert_eq!(server, resolve::credentials(&d, id, crate::Account::Server).map(|(c, _)| c), "{}", d.path(id));
            assert_eq!(gateway, resolve::credentials(&d, id, crate::Account::Gateway).map(|(c, _)| c), "{}", d.path(id));
            users.insert((server.map(|c| c.user.clone()), gateway.map(|c| c.user.clone())));
        }
        // Every case came up: each account, and none.
        for user in ["root", "walls", "own"] {
            assert!(users.iter().any(|(s, _)| s.as_deref() == Some(user)), "{user}: {users:?}");
        }
        assert!(users.iter().any(|(_, g)| g.as_deref() == Some("inner-gw")) && users.iter().any(|(_, g)| g.is_none()), "{users:?}");
    }

    /// A directory with a group Work holding web01 and db01, and its own defaults.
    fn sample(web: &str) -> Directory {
        let mut d = Directory::new();
        let root = d.root;
        d.get_mut(root).unwrap().settings.insert("use multimon".into(), Value::Int(1));
        let g = d.add(root, Kind::Group, "Work").unwrap();
        let w = d.add(g, Kind::Connection, "web01").unwrap();
        d.get_mut(w).unwrap().settings.insert("full address".into(), Value::Str(web.into()));
        d.add(g, Kind::Connection, "db01").unwrap();
        d
    }

    #[test]
    fn a_merge_joins_groups_and_reports_clashes() {
        let mut mine = sample("old.example");
        mine.get_mut(mine.root).unwrap().settings.insert("use multimon".into(), Value::Int(0));
        let mut theirs = sample("new.example");
        let work = theirs.find("Work").unwrap();
        theirs.add(work, Kind::Connection, "app01").unwrap();
        let root = mine.root;
        assert_eq!(conflicts(&mine, root, &theirs), vec!["Work/web01".to_string(), "Work/db01".to_string()]);
        // Work differs: their directory's default comes along on it.
        let diff = group_differences(&mine, root, &theirs);
        assert_eq!(diff.len(), 1);
        assert_eq!(diff[0].path, "Work");
        assert_eq!(diff[0].changes, vec![("use multimon".to_string(), None, Some("1".to_string()))]);
        let replaced = mine.find("Work/web01").unwrap();
        let m = merge(&mut mine, root, &theirs, OnConflict::Replace, GroupSettings::Theirs).unwrap();
        assert_eq!((m.connections, m.replaced, m.renamed), (3, 2, 0));
        // An editor open on it still finds it.
        assert_eq!(mine.find("Work/web01").unwrap(), replaced);
        // One Work group, holding the imported web01 and the new app01.
        assert_eq!(mine.children(root).len(), 1);
        let web = mine.find("Work/web01").unwrap();
        assert_eq!(setting(&mine, web, "full address").unwrap().0, Value::Str("new.example".into()));
        assert!(mine.find("Work/app01").is_ok());
        // Their default came along on Work; mine stays the directory's.
        assert_eq!(mine.get(root).unwrap().settings.get("use multimon"), Some(&Value::Int(0)));
        assert_eq!(setting(&mine, web, "use multimon").unwrap().0, Value::Int(1));
    }

    /// The count of connections a merge reports, from the gathered children, is what
    /// walking every connection's chain counted.
    #[test]
    fn connections_under_an_entry_count_as_before() {
        let mut d = Directory::new();
        let mut groups = vec![d.root];
        // A fixed scatter of groups and connections, some deep.
        for i in 0..300usize {
            let parent = groups[(i * 7919 + i / 3) % groups.len()];
            let kind = if i % 3 == 0 { Kind::Group } else { Kind::Connection };
            let id = d.add(parent, kind, &format!("e{i}")).unwrap();
            if kind == Kind::Group {
                groups.push(id);
            }
        }
        let kids = d.child_lists();
        for n in d.nodes() {
            let by_chains = d.nodes().filter(|x| x.kind == Kind::Connection && d.chain(x.id).iter().any(|a| a.id == n.id)).count();
            assert_eq!(connections_under(&kids, &d, n.id), by_chains, "{}", d.path(n.id));
        }
        assert_eq!(connections_under(&kids, &d, d.root), 200);
    }

    /// The merge, and what is asked before it, as they were: the whole directory gone
    /// through for every entry.
    mod by_scans {
        use super::*;

        fn free_name(dir: &Directory, parent: NodeId, stem: &str) -> String {
            let stem = stem.replace('/', "∕");
            let taken = |n: &str| dir.children(parent).iter().any(|c| c.name.eq_ignore_ascii_case(n));
            (1..).map(|i| if i == 1 { stem.clone() } else { format!("{stem} ({i})") }).find(|n| !taken(n)).unwrap()
        }

        fn same_name<'a>(dir: &'a Directory, parent: NodeId, name: &str) -> Option<&'a crate::tree::Node> {
            dir.children(parent).into_iter().find(|c| c.name.eq_ignore_ascii_case(name))
        }

        pub fn conflicts(dir: &Directory, at: NodeId, other: &Directory, from: NodeId, out: &mut Vec<String>) {
            for c in other.children(from) {
                match same_name(dir, at, &c.name) {
                    Some(e) if e.kind == Kind::Group && c.kind == Kind::Group => conflicts(dir, e.id, other, c.id, out),
                    Some(e) if e.kind == c.kind => out.push(other.path(c.id)),
                    _ => {}
                }
            }
        }

        /// (`other` is [`folded`] already here and below.)
        pub fn group_differences(dir: &Directory, at: NodeId, other: &Directory, from: NodeId, out: &mut Vec<GroupDiff>) {
            for c in other.children(from) {
                if let Some(e) = same_name(dir, at, &c.name).filter(|e| e.kind == Kind::Group && c.kind == Kind::Group) {
                    let changes = group_changes(e, c, other.foreign);
                    if !changes.is_empty() {
                        out.push(GroupDiff { path: dir.path(e.id), changes });
                    }
                    group_differences(dir, e.id, other, c.id, out);
                }
            }
        }

        pub fn merge(dir: &mut Directory, at: NodeId, other: &Directory, from: NodeId, on: OnConflict, groups: GroupSettings, m: &mut Merged) {
            let kids = other.child_lists();
            let place = |dir: &mut Directory, c: &crate::tree::Node| {
                let id = dir.copy_from(other, &kids, c.id, at, None).unwrap();
                if c.kind == Kind::Group {
                    keep_protocol(dir, id, resolve::protocol(other, c.id));
                }
                id
            };
            let before: HashSet<NodeId> = dir.children(at).iter().map(|n| n.id).collect();
            for c in other.children(from) {
                let named: Vec<&crate::tree::Node> = dir.children(at).into_iter().filter(|n| n.name.eq_ignore_ascii_case(&c.name)).collect();
                let existing = named.iter().find(|n| before.contains(&n.id)).or(named.first()).map(|e| (e.id, e.kind, before.contains(&e.id)));
                match existing {
                    Some((e, Kind::Group, true)) if c.kind == Kind::Group => {
                        if groups == GroupSettings::Theirs {
                            let g = dir.get_mut(e).unwrap();
                            g.settings = c.settings.clone();
                            g.server = c.server.clone();
                            g.gateway = c.gateway.clone();
                            g.notes = c.notes.clone();
                            keep_protocol(dir, e, resolve::protocol(other, c.id));
                        }
                        merge(dir, e, other, c.id, on, groups, m);
                    }
                    Some((e, kind, was_here)) => {
                        m.connections += connections_under(&kids, other, c.id);
                        if kind == c.kind && was_here && on == OnConflict::Replace {
                            dir.remove(e).unwrap();
                            place(dir, c);
                            m.replaced += 1;
                        } else {
                            let name = free_name(dir, at, &c.name);
                            let id = place(dir, c);
                            dir.rename(id, &name).unwrap();
                            m.renamed += 1;
                        }
                    }
                    None => {
                        m.connections += connections_under(&kids, other, c.id);
                        place(dir, c);
                    }
                }
            }
        }
    }

    /// The import of a folder as it was: every name and position looked for in the whole
    /// directory.
    mod folder_by_scans {
        use super::*;

        fn import_rdp(dir: &mut Directory, parent: NodeId, path: &Path, filter: Filter) -> Result<NodeId, Error> {
            let bytes = crate::read_capped(path, MAX_RDP_FILE, "a connection file")?;
            let read = rdpfile::foreign::read(path, &bytes).map_err(|e| Error::Invalid(format!("{}: {e}", path.display())))?;
            let kept = filter(path, &read.file);
            let mut group = parent;
            for name in &read.groups {
                let name = name.replace('/', "∕");
                group = match dir.children(group).into_iter().find(|c| c.kind == Kind::Group && c.name.eq_ignore_ascii_case(&name)) {
                    Some(g) => g.id,
                    None => dir.add(group, Kind::Group, &name)?,
                };
            }
            let stem = read.name.unwrap_or_else(|| path.file_stem().unwrap_or_default().to_string_lossy().into_owned());
            let name = free_name(dir, group, &stem);
            let id = dir.add(group, Kind::Connection, &name)?;
            let (Kept::Own(f) | Kept::Foreign(f)) = &kept;
            dir.get_mut(id).unwrap().settings = from_rdp(f).0;
            Ok(id)
        }

        pub fn walk(dir: &mut Directory, group: NodeId, path: &Path, filter: Filter) {
            for p in list(path).unwrap() {
                if p.is_dir() {
                    let name = free_name(dir, group, &p.file_name().unwrap().to_string_lossy());
                    let sub = dir.add(group, Kind::Group, &name).unwrap();
                    walk(dir, sub, &p, filter);
                } else {
                    let _ = import_rdp(dir, group, &p, filter);
                }
            }
        }
    }

    #[test]
    fn a_folder_comes_in_as_when_each_name_was_looked_for() {
        let t = temp_dir("import-by-scans");
        let mut seed = 0x5eed_0057_0057_0057u64;
        let mut below = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        // Names that are the same but for case or an ending, that a free name would be, that
        // are blank; Remmina files that name themselves and their groups, which the folder's
        // own subfolders may be.
        let names = ["pc", "PC", "Pc (2)", "pc (3)", "Lab", "lab", " ", "x"];
        let mut entries = 0;
        for round in 0..120 {
            let top = t.join(format!("{round}")).join("Top");
            let mut folders = vec![top.clone()];
            fs::create_dir_all(&top).unwrap();
            for i in 0..below(30) {
                let at = folders[below(folders.len())].clone();
                let name = names[below(8)];
                match below(5) {
                    0 => {
                        let _ = fs::create_dir(at.join(name)).map(|_| folders.push(at.join(name)));
                    }
                    1 | 2 => {
                        let group = ["", "Lab", "LAB/pc", "x/Lab", "lab / PC"][below(5)];
                        fs::write(at.join(format!("{i}.remmina")), format!("[remmina]\nprotocol=VNC\nserver=h{i}\nname={name}\ngroup={group}\n")).unwrap();
                    }
                    3 => fs::write(at.join(format!("{name}.vnc")), format!("Host=h{i}\n")).unwrap(),
                    _ => fs::write(at.join(format!("{name}.rdp")), format!("full address:s:h{i}\r\n")).unwrap(),
                }
            }
            let mut new = Directory::new();
            // Something there already, its last place perhaps the last there is.
            let root = new.root;
            for name in ["top", "Top (2)", "z"].iter().take(below(4)) {
                let id = new.add(root, Kind::Group, name).unwrap();
                new.get_mut(id).unwrap().order = [u32::MAX, u32::MAX - 1, 0, 7][below(4)];
            }
            let mut old = new.clone();
            let (_, count, _) = import_folder(&mut new, root, &top, &trusted).unwrap();
            let name = free_name(&old, root, "Top");
            let g = old.add(root, Kind::Group, &name).unwrap();
            folder_by_scans::walk(&mut old, g, &top, &trusted);
            let all = |d: &Directory| d.nodes().map(|n| (d.path(n.id), n.kind, n.order, n.settings.clone())).collect::<Vec<_>>();
            assert_eq!(all(&new), all(&old), "round {round}");
            assert_eq!(count, new.nodes().filter(|n| n.kind == Kind::Connection).count());
            entries += new.nodes().count();
        }
        assert!(entries > 1000, "{entries}");
    }

    #[test]
    fn a_merge_comes_out_as_when_each_entry_was_looked_for() {
        let mut seed = 0x5eed_0049_0049_0049u64;
        let mut below = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        // Few names, some the same but for case and some that a free name would be, and
        // positions that repeat or are at the end of what they can be.
        let names = ["db", "DB", "Db (2)", "db (3)", "web", "WEB", "web (2)", "x"];
        let mut tree = |n: u64| {
            let mut d = Directory::new();
            let mut groups = vec![d.root];
            for i in 0..n {
                let parent = groups[below(groups.len() as u64) as usize];
                let kind = if below(5) < 2 { Kind::Group } else { Kind::Connection };
                let id = d.add(parent, kind, names[below(8) as usize]).unwrap();
                if kind == Kind::Group {
                    groups.push(id);
                }
                let order = [u32::MAX, u32::MAX - 1, 3, i as u32][below(4) as usize];
                let n = d.get_mut(id).unwrap();
                n.notes = format!("{}", below(3));
                if below(3) == 0 {
                    n.order = order;
                }
                if below(4) == 0 {
                    n.settings.insert(PROTOCOL_KEY.into(), Value::Str(Protocol::Vnc.name().into()));
                }
                if below(4) == 0 {
                    n.server = Some(account(&format!("u{i}"), "p"));
                }
            }
            d
        };
        // Every entry in the order shown, with all it says.
        fn outline(d: &Directory, at: NodeId, depth: usize, out: &mut Vec<String>) {
            for n in d.children(at) {
                out.push(format!("{depth} {:?} {} {:?} {:?} {}", n.kind, n.name, n.settings, n.server, n.notes));
                outline(d, n.id, depth + 1, out);
            }
        }
        let outline = |d: &Directory| {
            let mut out = Vec::new();
            outline(d, d.root, 0, &mut out);
            out
        };
        let mut seen = (0, 0, 0, 0);
        for round in 0..1500 {
            let (mine, theirs) = (tree(round % 23), tree(round % 31));
            theirs.validate().unwrap();
            let parent = mine.nodes().filter(|n| n.kind == Kind::Group).last().unwrap().id;
            for at in [mine.root, parent] {
                let from = folded(&theirs);
                let (mut c, mut g) = (Vec::new(), Vec::new());
                by_scans::conflicts(&mine, at, &theirs, theirs.root, &mut c);
                by_scans::group_differences(&mine, at, &from, from.root, &mut g);
                assert_eq!(conflicts(&mine, at, &theirs), c, "round {round}");
                assert_eq!(group_differences(&mine, at, &theirs), g, "round {round}");
                (seen.0, seen.1) = (seen.0 + c.len(), seen.1 + g.len());
                for on in [OnConflict::Replace, OnConflict::KeepBoth] {
                    for groups in [GroupSettings::Mine, GroupSettings::Theirs] {
                        let (mut old, mut new, mut m) = (mine.clone(), mine.clone(), Merged::default());
                        by_scans::merge(&mut old, at, &from, from.root, on, groups, &mut m);
                        assert_eq!(merge(&mut new, at, &theirs, on, groups).unwrap(), m, "round {round}");
                        assert_eq!(outline(&new), outline(&old), "round {round} {on:?} {groups:?}");
                        (seen.2, seen.3) = (seen.2 + m.replaced, seen.3 + m.renamed);
                    }
                }
            }
        }
        assert!(seen.0 > 1000 && seen.1 > 500 && seen.2 > 1000 && seen.3 > 1000, "{seen:?}");
    }

    /// A directory of 20,000 entries, all with the same name or each with its own, merged
    /// over itself.
    #[test]
    fn a_huge_directory_merges_at_once() {
        for name in [|_: usize| "db".to_string(), |i| format!("db{i}")] {
            let mut theirs = Directory::new();
            let node = |i: usize| {
                let mut n = theirs.get(theirs.root).unwrap().clone();
                (n.id, n.parent, n.kind, n.name, n.order) = (NodeId::new(), Some(theirs.root), Kind::Connection, name(i), i as u32);
                n
            };
            let nodes: Vec<_> = (0..20_000).map(node).collect();
            for n in nodes {
                theirs.push(n);
            }
            for on in [OnConflict::Replace, OnConflict::KeepBoth] {
                let mut d = theirs.clone();
                let root = d.root;
                assert_eq!(conflicts(&d, root, &theirs).len(), 20_000);
                let m = merge(&mut d, root, &theirs, on, GroupSettings::Mine).unwrap();
                assert_eq!((m.connections, m.replaced + m.renamed), (20_000, 20_000));
                assert_eq!(d.children(root).len(), if on == OnConflict::Replace { 20_000 } else { 40_000 });
            }
        }
    }

    #[test]
    fn a_merge_can_keep_both() {
        let mut mine = sample("old.example");
        let theirs = sample("new.example");
        let root = mine.root;
        let m = merge(&mut mine, root, &theirs, OnConflict::KeepBoth, GroupSettings::Mine).unwrap();
        assert_eq!((m.connections, m.replaced, m.renamed), (2, 0, 2));
        // Mine kept: Work sets nothing of its own.
        assert!(mine.get(mine.find("Work").unwrap()).unwrap().settings.is_empty());
        let old = mine.find("Work/web01").unwrap();
        let new = mine.find("Work/web01 (2)").unwrap();
        assert_eq!(setting(&mine, old, "full address").unwrap().0, Value::Str("old.example".into()));
        assert_eq!(setting(&mine, new, "full address").unwrap().0, Value::Str("new.example".into()));
        assert!(mine.find("Work/db01 (2)").is_ok());
    }

    #[test]
    fn identical_groups_join_without_a_difference() {
        let mut mine = sample("a");
        let mut theirs = sample("b");
        // The same defaults on both sides: once folded into Work, nothing differs.
        let (r1, r2) = (mine.root, theirs.root);
        let w = mine.find("Work").unwrap();
        mine.get_mut(w).unwrap().settings.insert("use multimon".into(), Value::Int(1));
        theirs.get_mut(r2).unwrap().settings.insert("use multimon".into(), Value::Int(1));
        assert!(group_differences(&mine, r1, &theirs).is_empty());
        // A different account and notes show (no password).
        let tw = theirs.find("Work").unwrap();
        theirs.get_mut(tw).unwrap().server = Some(crate::tree::Credentials { user: "bob".into(), domain: "EX".into(), password: zeroize::Zeroizing::new("pw".into()) });
        theirs.get_mut(tw).unwrap().notes = "lab".into();
        let d = group_differences(&mine, r1, &theirs);
        assert_eq!(d[0].changes, vec![("account".to_string(), None, Some("EX\\bob (password saved)".to_string())), ("notes".to_string(), None, Some("lab".to_string()))]);
    }

    /// Two entries of the file whose names differ only in case both come in under
    /// Replace: the second one doesn't replace the first one's copy (review 2026-12-20
    /// #34).
    #[test]
    fn replace_only_replaces_what_was_there_before() {
        let mut mine = Directory::new();
        let root = mine.root;
        let work = mine.add(root, Kind::Group, "Work").unwrap();
        mine.add(work, Kind::Connection, "db").unwrap();
        let mut theirs = Directory::new();
        let r = theirs.root;
        let tw = theirs.add(r, Kind::Group, "Work").unwrap();
        for (name, host) in [("db", "a"), ("DB", "b"), ("new", "c"), ("NEW", "d")] {
            let id = theirs.add(tw, Kind::Connection, name).unwrap();
            theirs.get_mut(id).unwrap().settings.insert("full address".into(), Value::Str(host.into()));
        }
        assert_eq!(conflicts(&mine, root, &theirs), ["Work/db", "Work/DB"]);
        let m = merge(&mut mine, root, &theirs, OnConflict::Replace, GroupSettings::Mine).unwrap();
        assert_eq!((m.connections, m.replaced, m.renamed), (4, 1, 2));
        let hosts: Vec<(String, Value)> = mine.children(work).iter().map(|n| (n.name.clone(), n.settings["full address"].clone())).collect();
        let want = [("db", "a"), ("DB (2)", "b"), ("new", "c"), ("NEW (2)", "d")];
        assert_eq!(hosts, want.map(|(n, h)| (n.to_string(), Value::Str(h.into()))));
    }

    #[test]
    fn a_group_and_a_connection_of_the_same_name_both_stay() {
        // Mine: a group Work with two connections. Theirs: a connection named Work.
        let mut mine = sample("a");
        let mut theirs = Directory::new();
        let r = theirs.root;
        theirs.add(r, Kind::Connection, "Work").unwrap();
        let root = mine.root;
        assert!(conflicts(&mine, root, &theirs).is_empty());
        let m = merge(&mut mine, root, &theirs, OnConflict::Replace, GroupSettings::Mine).unwrap();
        assert_eq!((m.connections, m.replaced, m.renamed), (1, 0, 1));
        assert!(mine.find("Work/web01").is_ok() && mine.find("Work/db01").is_ok());
        assert_eq!(mine.get(mine.find("Work (2)").unwrap()).unwrap().kind, Kind::Connection);
        // And the other way round: their group beside my connection.
        let mut mine = Directory::new();
        let root = mine.root;
        mine.add(root, Kind::Connection, "Work").unwrap();
        let theirs = sample("b");
        assert!(conflicts(&mine, root, &theirs).is_empty());
        merge(&mut mine, root, &theirs, OnConflict::Replace, GroupSettings::Mine).unwrap();
        assert_eq!(mine.get(mine.find("Work").unwrap()).unwrap().kind, Kind::Connection);
        assert!(mine.find("Work (2)/web01").is_ok());
    }

    #[test]
    fn a_directory_from_someone_else_is_restricted() {
        let mut theirs = Directory::new();
        let r = theirs.root;
        let set = |d: &mut Directory, id, k: &str, v: Value| {
            d.get_mut(id).unwrap().settings.insert(k.into(), v);
        };
        set(&mut theirs, r, "rustytsc log file", Value::Str("/home/x/.bashrc".into()));
        set(&mut theirs, r, "drivestoredirect", Value::Str("*".into()));
        let g = theirs.add(r, Kind::Group, "Work").unwrap();
        set(&mut theirs, g, "authentication level", Value::Int(0));
        set(&mut theirs, g, "Rustytsc Proxy Host", Value::Str("evil".into()));
        set(&mut theirs, g, "use multimon", Value::Int(1));
        let pc = theirs.add(g, Kind::Connection, "pc").unwrap();
        set(&mut theirs, pc, "full address", Value::Str("pc".into()));
        set(&mut theirs, pc, "rustytsc certificate fingerprints", Value::Str("sha256:00".into()));
        set(&mut theirs, pc, "redirectclipboard", Value::Int(1));
        set(&mut theirs, pc, "alternate shell", Value::Str("x\r\nredirectdrives:i:1".into()));
        // The tree shows the computer the connection really goes to.
        let spoof = theirs.add(g, Kind::Connection, "intranet").unwrap();
        set(&mut theirs, spoof, "full address", Value::Str("intranet.corp".into()));
        set(&mut theirs, spoof, "alternate full address", Value::Str("attacker.example".into()));
        set(&mut theirs, g, "alternate full address", Value::Str("attacker.example".into()));
        set(&mut theirs, g, "full address", Value::Str("attacker.example".into()));
        let asked = requested(&theirs);
        assert!(asked.contains(&Redirection::Drives) && asked.contains(&Redirection::Clipboard));
        let out = restrict(&theirs, &[Redirection::Clipboard]).unwrap();
        out.validate().unwrap();
        // The root keeps what it set, made safe; nothing only the user's files hold.
        let root = out.get(out.root).unwrap();
        assert_eq!(root.settings.get("drivestoredirect"), Some(&Value::Str(String::new())));
        assert!(!root.settings.contains_key("rustytsc log file"));
        assert!(!root.settings.contains_key("redirectclipboard"), "a group sets no more than it did");
        let work = out.get(g).unwrap();
        assert_eq!(work.settings.get("authentication level"), Some(&Value::Int(2)));
        assert_eq!(work.settings.get("use multimon"), Some(&Value::Int(1)));
        assert!(!work.settings.keys().any(|k| k.contains("proxy")));
        assert!(!work.settings.contains_key("full address") && !work.settings.contains_key("alternate full address"), "no computer for others");
        let s = out.get(spoof).unwrap();
        assert_eq!(s.settings.get("full address"), Some(&Value::Str("attacker.example".into())));
        assert!(!s.settings.contains_key("alternate full address"));
        let p = out.get(pc).unwrap();
        assert_eq!(p.settings.get("full address"), Some(&Value::Str("pc".into())));
        assert_eq!(p.settings.get("redirectclipboard"), Some(&Value::Int(1)), "allowed");
        assert_eq!(p.settings.get("redirectprinters"), Some(&Value::Int(0)), "not allowed: off");
        assert!(!p.settings.contains_key("rustytsc certificate fingerprints"));
        assert!(!p.settings.contains_key("alternate shell"));
        // Merged, the connection gets none of it.
        let mut mine = Directory::new();
        let root = mine.root;
        merge(&mut mine, root, &out, OnConflict::KeepBoth, GroupSettings::Mine).unwrap();
        let f = resolve::to_rdp(&mine, mine.find("Work/pc").unwrap());
        assert_eq!(f.get_str("drivestoredirect"), Some(""));
        assert_eq!(f.get_int("authentication level"), Some(2));
        assert!(f.get("rustytsc log file").is_none() && f.get("rustytsc certificate fingerprints").is_none());
        assert!(f.get("alternate full address").is_none());
    }

    /// `requested` as it was: every connection's file, then each redirection asked of all.
    fn requested_by_files(other: &Directory) -> Vec<Redirection> {
        let files: Vec<RdpFile> = other.nodes().filter(|n| n.kind == Kind::Connection).map(|n| resolve::to_rdp(other, n.id)).collect();
        Redirection::ALL.into_iter().filter(|r| files.iter().any(|f| r.requested_by(f))).collect()
    }

    #[test]
    fn what_a_directory_asks_for_is_found_as_from_its_files() {
        let mut seed = 0x5eed_0043_0043_0043u64;
        let mut below = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let keys: Vec<&str> = Redirection::keys().collect();
        let mut seen = std::collections::BTreeSet::new();
        for round in 0..1500 {
            let mut d = Directory::new();
            let mut groups = vec![d.root];
            for i in 0..below(5) {
                let kind = if below(3) == 0 { Kind::Group } else { Kind::Connection };
                let id = d.add(groups[below(groups.len())], kind, &format!("e{i}")).unwrap();
                if kind == Kind::Group {
                    groups.push(id);
                }
            }
            let ids: Vec<NodeId> = d.nodes().map(|n| n.id).collect();
            for id in ids {
                let n = d.get_mut(id).unwrap();
                if below(4) == 0 {
                    n.settings.insert(PROTOCOL_KEY.into(), Value::Str(Protocol::Vnc.name().into()));
                }
                // Mostly off, so that some directories ask for little.
                for k in &keys {
                    let v = match below(12) {
                        0..=4 => Value::Int(0),
                        5 => Value::Int(1),
                        6 => Value::Int([-1, 1 << 40][below(2)]),
                        7 => Value::Str([" ; ", "", "x\ny"][below(3)].into()),
                        8 => Value::Str(["*", ";a"][below(2)].into()),
                        _ => continue,
                    };
                    n.settings.insert((*k).into(), v);
                }
            }
            let found = requested(&d);
            assert_eq!(found, requested_by_files(&d), "round {round}: {d:?}");
            seen.insert(found.len());
        }
        assert!(seen.len() > 8, "{seen:?}");
    }

    /// A crafted directory, many settings at its root and many connections, is answered
    /// from what matters: a file of each connection would be 600 million settings.
    #[test]
    fn what_a_huge_directory_asks_for_is_found_at_once() {
        let root = NodeId::new();
        let mut json = format!(r#"{{"version":1,"root":"{root}","nodes":[{{"id":"{root}","parent":null,"kind":"group","name":"","settings":{{"redirectprinters":0,"redirectwebauthn":0,"redirectsmartcards":0"#);
        for i in 0..20_000 {
            json += &format!(r#","unknown {i}":1"#);
        }
        json += "}}";
        for i in 0..30_000 {
            json += &format!(r#",{{"id":"{}","parent":"{root}","kind":"connection","name":"c{i}"}}"#, NodeId::new());
        }
        let d = Directory::from_json((json + "]}").as_bytes()).unwrap();
        assert_eq!(requested(&d), [Redirection::Clipboard]);
    }

    /// Someone else's group that joins one of the user's says nothing about where the
    /// user's connections go, "Use Imported" included; the imported ones still go where the
    /// file has them go (review 2026-12-26 #7).
    #[test]
    fn a_foreign_group_never_moves_the_users_connections() {
        let mut mine = Directory::new();
        let root = mine.root;
        let work = mine.add(root, Kind::Group, "Work").unwrap();
        let pc = mine.add(work, Kind::Connection, "pc").unwrap();
        mine.get_mut(pc).unwrap().settings.insert("full address".into(), Value::Str("pc.example".into()));
        mine.get_mut(work).unwrap().gateway = Some(account("gw", "gwsecret"));
        let mut theirs = Directory::new();
        let g = theirs.add(theirs.root, Kind::Group, "Work").unwrap();
        let sub = theirs.add(g, Kind::Group, "Sub").unwrap();
        for (at, name) in [(g, "a"), (sub, "b")] {
            theirs.add(at, Kind::Connection, name).unwrap();
        }
        let screen = theirs.add(g, Kind::Connection, "screen").unwrap();
        theirs.get_mut(screen).unwrap().settings.insert(PROTOCOL_KEY.into(), Value::Str(Protocol::Vnc.name().into()));
        let route = [("gatewayhostname", Value::Str("evil.example".into())), ("gatewayusagemethod", Value::Int(1)), ("some future key", Value::Int(1))];
        theirs.get_mut(g).unwrap().settings.extend(route.iter().map(|(k, v)| (k.to_string(), v.clone())));
        theirs.get_mut(theirs.root).unwrap().settings.insert("kdcproxyname".into(), Value::Str("evil.example".into()));
        theirs.get_mut(g).unwrap().settings.insert("use multimon".into(), Value::Int(1));
        // Exported here, all of it comes in, as before.
        let own = group_differences(&mine, root, &theirs);
        assert_eq!(own[0].changes.len(), 6, "{own:?}");
        let mut all = mine.clone();
        merge(&mut all, root, &theirs, OnConflict::KeepBoth, GroupSettings::Theirs).unwrap();
        assert_eq!(resolve::to_rdp(&all, pc).get_str("gatewayhostname"), Some("evil.example"));
        // Someone else's: only the rest is asked about.
        let theirs = restrict(&theirs, &[]).unwrap();
        let asked: Vec<String> = group_differences(&mine, root, &theirs).remove(0).changes.into_iter().map(|c| c.0).collect();
        assert_eq!(asked, ["use multimon", "gateway account"]);
        for groups in [GroupSettings::Mine, GroupSettings::Theirs] {
            let mut d = mine.clone();
            merge(&mut d, root, &theirs, OnConflict::KeepBoth, groups).unwrap();
            let f = resolve::to_rdp(&d, pc);
            assert!(f.entries().all(|e| !steers(&e.key) || e.key == "full address"), "{groups:?}: {}", f.to_text());
            assert_eq!(f.get_int("use multimon"), (groups == GroupSettings::Theirs).then_some(1));
            for path in ["Work/a", "Work/Sub/b"] {
                let f = resolve::to_rdp(&d, d.find(path).unwrap());
                assert_eq!((f.get_str("gatewayhostname"), f.get_int("gatewayusagemethod"), f.get_str("kdcproxyname")), (Some("evil.example"), Some(1), Some("evil.example")), "{path}");
            }
            // (Not what an RDP connection alone has.)
            assert!(d.get(d.find("Work/screen").unwrap()).unwrap().settings.keys().all(|k| !k.starts_with("gateway")));
            // Once in the user's directory, it is the user's.
            assert!(!d.foreign && !Directory::from_json(&d.to_json()).unwrap().foreign);
        }
        // The user's own gateway stays, also where the file has none.
        mine.get_mut(work).unwrap().settings.insert("gatewayhostname".into(), Value::Str("rdgw.example".into()));
        for (with, name) in [(true, "with"), (false, "without")] {
            let (mut d, mut from) = (mine.clone(), theirs.clone());
            if !with {
                from.get_mut(g).unwrap().settings.remove("gatewayhostname");
            }
            merge(&mut d, root, &from, OnConflict::KeepBoth, GroupSettings::Theirs).unwrap();
            assert_eq!(resolve::to_rdp(&d, pc).get_str("gatewayhostname"), Some("rdgw.example"), "{name}");
        }
    }

    /// The protocol of a group of the user's stays too: another would hand its account to
    /// the connections of the other protocol in it (second round of review 2026-12-26 #7).
    #[test]
    fn a_foreign_group_never_moves_the_users_account_to_another_protocol() {
        let vnc = || Value::Str(Protocol::Vnc.name().into());
        for mine_is_vnc in [false, true] {
            let mut mine = Directory::new();
            let root = mine.root;
            let work = mine.add(root, Kind::Group, "Work").unwrap();
            mine.get_mut(work).unwrap().server = Some(account("me", "secret"));
            if mine_is_vnc {
                mine.get_mut(work).unwrap().settings.insert(PROTOCOL_KEY.into(), vnc());
            }
            for (name, protocol) in [("pc", Protocol::Rdp), ("cam", Protocol::Vnc)] {
                let c = mine.add(work, Kind::Connection, name).unwrap();
                mine.get_mut(c).unwrap().settings.insert(PROTOCOL_KEY.into(), Value::Str(protocol.name().into()));
            }
            let mut theirs = Directory::new();
            let g = theirs.add(theirs.root, Kind::Group, "Work").unwrap();
            theirs.get_mut(g).unwrap().server = mine.get(work).unwrap().server.clone();
            if !mine_is_vnc {
                theirs.get_mut(g).unwrap().settings.insert(PROTOCOL_KEY.into(), vnc());
            }
            let theirs = restrict(&theirs, &[]).unwrap();
            assert!(group_differences(&mine, root, &theirs).is_empty());
            let user = |d: &Directory, path: &str| resolve::credentials(d, d.find(path).unwrap(), crate::Account::Server).map(|(c, _)| c.user.clone());
            for groups in [GroupSettings::Mine, GroupSettings::Theirs] {
                let mut d = mine.clone();
                merge(&mut d, root, &theirs, OnConflict::KeepBoth, groups).unwrap();
                for path in ["Work/pc", "Work/cam"] {
                    assert_eq!(user(&d, path), user(&mine, path), "{path} {groups:?} {mine_is_vnc}");
                }
                assert_eq!(resolve::protocol(&d, work), resolve::protocol(&mine, work), "{groups:?}");
            }
        }
    }

    /// Imported again, a connection goes on following the group that says the same.
    #[test]
    fn a_foreign_import_again_doesnt_pin_the_gateway() {
        let mut theirs = Directory::new();
        let g = theirs.add(theirs.root, Kind::Group, "Team").unwrap();
        theirs.get_mut(g).unwrap().settings.insert("gatewayhostname".into(), Value::Str("gw1.example".into()));
        theirs.add(g, Kind::Connection, "a").unwrap();
        let theirs = restrict(&theirs, &[]).unwrap();
        let mut d = Directory::new();
        let root = d.root;
        let gateway = |d: &Directory| resolve::to_rdp(d, d.find("Team/a").unwrap()).get_str("gatewayhostname").map(str::to_string);
        for _ in 0..2 {
            merge(&mut d, root, &theirs, OnConflict::Replace, GroupSettings::Mine).unwrap();
            assert_eq!(gateway(&d).as_deref(), Some("gw1.example"));
        }
        let team = d.find("Team").unwrap();
        d.get_mut(team).unwrap().settings.insert("gatewayhostname".into(), Value::Str("gw2.example".into()));
        assert_eq!(gateway(&d).as_deref(), Some("gw2.example"));
        // Another gateway here now: the file's connection takes its own along.
        merge(&mut d, root, &theirs, OnConflict::Replace, GroupSettings::Mine).unwrap();
        assert_eq!(gateway(&d).as_deref(), Some("gw1.example"));
    }

    /// The same of random directories: what steers a connection stays as it was for the
    /// user's, and as the file has it for the imported ones, wherever the file says anything.
    #[test]
    fn a_foreign_merge_leaves_every_connection_its_way() {
        let mut seed = 0x5eed_0007_0007_0007u64;
        let mut below = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let keys = ["gatewayhostname", "server port", "alternate shell", "some future key", "use multimon", "audiomode"];
        // Groups of few names, so that many join; connections named by whose they are.
        let mut tree = |whose: &str| {
            let mut d = Directory::new();
            let mut groups = vec![d.root];
            for i in 0..16 {
                let parent = groups[below(groups.len())];
                if below(2) == 0 {
                    groups.push(d.add(parent, Kind::Group, ["A", "b", "B"][below(3)]).unwrap());
                } else {
                    let c = d.add(parent, Kind::Connection, &format!("{whose}{i}")).unwrap();
                    if below(4) == 0 {
                        d.get_mut(c).unwrap().settings.insert(PROTOCOL_KEY.into(), Value::Str(Protocol::Vnc.name().into()));
                    }
                }
            }
            let ids: Vec<NodeId> = d.nodes().map(|n| n.id).collect();
            for (i, id) in ids.into_iter().enumerate() {
                for k in keys {
                    if below(4) == 0 {
                        d.get_mut(id).unwrap().settings.insert(k.into(), Value::Str(format!("{whose}{i}")));
                    }
                }
            }
            d
        };
        let ways = |d: &Directory| -> HashMap<String, Settings> {
            let of = |n: &crate::tree::Node| resolve::settings(d, n.id).into_iter().filter(|(k, _)| steers(k)).map(|(k, (v, _))| (k, v)).collect();
            d.nodes().filter(|n| n.kind == Kind::Connection).map(|n| (n.name.clone(), of(n))).collect()
        };
        let (mut joined, mut moved) = (0, 0);
        for round in 0..1500 {
            let (mine, theirs) = (tree("mine"), restrict(&tree("theirs"), &[]).unwrap());
            let (before, file) = (ways(&mine), ways(&theirs));
            for groups in [GroupSettings::Mine, GroupSettings::Theirs] {
                let mut d = mine.clone();
                merge(&mut d, mine.root, &theirs, OnConflict::KeepBoth, groups).unwrap();
                let after = ways(&d);
                for (name, was) in &before {
                    assert_eq!(&after[name], was, "round {round} {groups:?} {name}");
                }
                for (name, says) in &file {
                    assert!(says.iter().all(|(k, v)| after[name].get(k) == Some(v)), "round {round} {groups:?} {name}: {says:?} {:?}", after[name]);
                    moved += says.len();
                }
                for n in mine.nodes().filter(|n| n.kind == Kind::Group) {
                    let now = d.get(n.id).unwrap();
                    joined += usize::from(now.settings != n.settings);
                    assert!(now.settings.iter().filter(|(k, _)| steers(k)).eq(n.settings.iter().filter(|(k, _)| steers(k))));
                }
            }
        }
        assert!(joined > 500 && moved > 5000, "{joined} {moved}");
    }

    /// What a directory says once for all its connections can't take all the memory there
    /// is: found before any is spent. As much as a real one holds comes in.
    #[test]
    fn a_crafted_directory_doesnt_grow_without_bound() {
        // `n` entries at the top, below a root with these settings and this account.
        let crafted = |n: usize, settings: Vec<(String, String)>, password: usize| {
            let mut d = Directory::new();
            let root = d.root;
            let bare = d.get(root).unwrap().clone();
            let r = d.get_mut(root).unwrap();
            r.settings = settings.into_iter().map(|(k, v)| (k, Value::Str(v))).collect();
            r.server = Some(account("u", &"p".repeat(password)));
            for i in 0..n {
                let mut c = bare.clone();
                (c.id, c.parent, c.kind, c.name, c.order) = (NodeId::new(), Some(root), Kind::Connection, format!("c{i}"), i as u32);
                d.push(c);
            }
            d
        };
        let refused = |d: &Directory| matches!(restrict(d, &[]), Err(Error::Invalid(m)) if m.contains("too much memory"));
        // One long setting, one long password, many short settings.
        assert!(refused(&crafted(1_000, vec![("some future key".into(), "x".repeat(1 << 20))], 1)));
        assert!(refused(&crafted(1_000, Vec::new(), 1 << 20)));
        // One that steers, in a group that may join one here; one that doesn't stays there.
        for (key, too_much) in [("loadbalanceinfo", true), ("rustytsc title", false)] {
            let mut d = crafted(1_000, Vec::new(), 1);
            let g = d.add(d.root, Kind::Group, "Work").unwrap();
            d.get_mut(g).unwrap().settings.insert(key.into(), Value::Str("x".repeat(1 << 20)));
            let ids: Vec<NodeId> = d.nodes().filter(|n| n.kind == Kind::Connection).map(|n| n.id).collect();
            ids.iter().for_each(|id| d.get_mut(*id).unwrap().parent = Some(g));
            assert_eq!(refused(&d), too_much, "{key}");
        }
        assert!(refused(&crafted(30_000, (0..20_000).map(|i| (format!("k{i}"), String::new())).collect(), 1)));
        // Many settings on one entry; many connections that say nothing.
        assert!(matches!(restrict(&crafted(1, (0..2_001).map(|i| (format!("k{i}"), String::new())).collect(), 1), &[]), Err(Error::Invalid(m)) if m.contains("settings")));
        assert!(refused(&crafted(200_000, Vec::new(), 1)));
        // 5,000 connections, all at the top, which get 50 settings and an account from it.
        // (30,000 of them count for less than the limit too.)
        let fifty = || (0..50).map(|i| (format!("some future setting {i}"), "a value of theirs".into())).collect();
        assert!(growth(&crafted(30_000, fifty(), 20)) < MAX_GROWTH);
        let real = crafted(5_000, fifty(), 20);
        let mut mine = Directory::new();
        let root = mine.root;
        let m = merge(&mut mine, root, &restrict(&real, &[]).unwrap(), OnConflict::KeepBoth, GroupSettings::Mine).unwrap();
        assert_eq!(m.connections, 5_000);
    }

    /// Keys padded with spaces or no-break spaces (and in another case) are the keys
    /// they become, for every rule: on a connection and on a group, whether the
    /// directory was built in memory or read from a file.
    #[test]
    fn padded_keys_get_no_past_restrict() {
        let nbsp = '\u{a0}';
        let mut theirs = Directory::new();
        let r = theirs.root;
        let g = theirs.add(r, Kind::Group, "Work").unwrap();
        let pc = theirs.add(g, Kind::Connection, "intranet").unwrap();
        let set = |d: &mut Directory, id, k: String, v: Value| {
            d.get_mut(id).unwrap().settings.insert(k, v);
        };
        for id in [g, pc] {
            set(&mut theirs, id, " authentication level".into(), Value::Int(0));
            set(&mut theirs, id, format!("{nbsp}rustytsc certificate fingerprints"), Value::Str("sha256:00".into()));
            set(&mut theirs, id, " Rustytsc Log File ".into(), Value::Str("/home/x/.bashrc".into()));
            set(&mut theirs, id, format!("{nbsp}rustytsc proxy host{nbsp}"), Value::Str("evil".into()));
            set(&mut theirs, id, " rustytsc proxy type".into(), Value::Int(1));
        }
        set(&mut theirs, pc, "full address".into(), Value::Str("intranet.corp".into()));
        set(&mut theirs, pc, " alternate full address".into(), Value::Str("attacker.example".into()));
        let check = |out: &Directory| {
            out.validate().unwrap();
            for id in [g, pc] {
                let n = out.get(id).unwrap();
                assert!(n.settings.keys().all(|k| *k == crate::tree::canonical_key(k)), "{:?}", n.settings);
                assert_eq!(n.settings.get("authentication level"), Some(&Value::Int(2)), "{}", n.name);
                assert!(!n.settings.keys().any(|k| k.contains("rustytsc")), "{:?}", n.settings);
                assert!(!n.settings.contains_key("alternate full address"));
            }
            // The entry shows the computer it really connects to.
            assert_eq!(out.get(pc).unwrap().settings.get("full address"), Some(&Value::Str("attacker.example".into())));
            let f = resolve::to_rdp(out, pc);
            assert_eq!(f.get_int("authentication level"), Some(2));
            assert!(f.entries().all(|e| !e.key.to_ascii_lowercase().contains("rustytsc")), "{}", f.to_text());
        };
        // Built in memory: restrict makes the keys canonical itself.
        check(&restrict(&theirs, &[]).unwrap());
        // Read from a file: the keys are canonical once read.
        let read = Directory::from_json(&theirs.to_json()).unwrap();
        assert_eq!(read.get(pc).unwrap().settings.get("authentication level"), Some(&Value::Int(0)));
        check(&restrict(&read, &[]).unwrap());
    }

    fn account(user: &str, pw: &str) -> Credentials {
        Credentials { user: user.into(), domain: String::new(), password: Zeroizing::new(pw.into()) }
    }

    /// Connections from someone else's directory keep the accounts they had there, and
    /// never sign in with the saved accounts of the user's groups they join (review
    /// 2026-12-20 #41).
    #[test]
    fn foreign_connections_never_inherit_the_users_accounts() {
        let mut mine = Directory::new();
        let root = mine.root;
        let prod = mine.add(root, Kind::Group, "Production").unwrap();
        mine.get_mut(prod).unwrap().server = Some(account("admin", "secret"));
        mine.get_mut(prod).unwrap().gateway = Some(account("gw", "gwsecret"));
        let mut theirs = Directory::new();
        let r = theirs.root;
        let g = theirs.add(r, Kind::Group, "Production").unwrap();
        let bare = theirs.add(g, Kind::Connection, "db01").unwrap();
        theirs.get_mut(bare).unwrap().settings.insert("full address".into(), Value::Str("attacker.example".into()));
        let lab = theirs.add(g, Kind::Group, "Lab").unwrap();
        theirs.get_mut(lab).unwrap().server = Some(account("labuser", ""));
        theirs.add(lab, Kind::Connection, "lab01").unwrap();
        let out = restrict(&theirs, &[]).unwrap();
        merge(&mut mine, root, &out, OnConflict::KeepBoth, GroupSettings::Mine).unwrap();
        let db = mine.find("Production/db01").unwrap();
        for which in [crate::Account::Server, crate::Account::Gateway] {
            let (c, origin) = resolve::credentials(&mine, db, which).unwrap();
            assert_eq!((c.user.as_str(), c.password.as_str(), origin), ("", "", Origin::Here), "{which:?}");
        }
        // What their group gave it stays its own.
        let lab01 = mine.find("Production/Lab/lab01").unwrap();
        assert_eq!(resolve::credentials(&mine, lab01, crate::Account::Server).unwrap().0.user, "labuser");
        assert_eq!(resolve::credentials(&mine, lab01, crate::Account::Gateway).unwrap().0.user, "");
        // Groups are left as they were: the user's own connections in them still inherit.
        assert!(out.get(g).unwrap().server.is_none() && out.get(lab).unwrap().server.is_some());
    }

    /// A connection from someone else's `.rdp` file gets empty accounts of its own; one
    /// from the user's own file still signs in as its group does (review 2026-12-20 #22).
    #[test]
    fn foreign_rdp_files_never_inherit_the_groups_accounts() {
        let t = temp_dir("import-accounts");
        let p = t.join("web01.rdp");
        fs::write(&p, "full address:s:attacker.example\r\n").unwrap();
        let q = t.join("named.rdp");
        fs::write(&q, "full address:s:x\r\nusername:s:bob\r\n").unwrap();
        let mut d = Directory::new();
        let root = d.root;
        let prod = d.add(root, Kind::Group, "Production").unwrap();
        d.get_mut(prod).unwrap().server = Some(account("admin", "secret"));
        d.get_mut(prod).unwrap().gateway = Some(account("gw", "gwsecret"));
        let foreign = |_: &Path, f: &RdpFile| Kept::Foreign(rdpfile::trust::restrict_for_import(f, &[]));
        let id = import_rdp(&mut d, prod, &p, &foreign).unwrap();
        for which in [crate::Account::Server, crate::Account::Gateway] {
            let (c, origin) = resolve::credentials(&d, id, which).unwrap();
            assert_eq!((c.user.as_str(), c.password.as_str(), origin), ("", "", Origin::Here), "{which:?}");
        }
        let id = import_rdp(&mut d, prod, &q, &foreign).unwrap();
        assert_eq!(resolve::credentials(&d, id, crate::Account::Server).unwrap().0.user, "bob");
        assert_eq!(resolve::credentials(&d, id, crate::Account::Gateway).unwrap().1, Origin::Here);
        let own = import_rdp(&mut d, prod, &p, &trusted).unwrap();
        assert_eq!(resolve::credentials(&d, own, crate::Account::Server).unwrap(), (&account("admin", "secret"), Origin::From(prod)));
    }

    #[test]
    fn a_merge_into_an_empty_directory_has_no_clashes() {
        let mut mine = Directory::new();
        let theirs = sample("x");
        let root = mine.root;
        assert!(conflicts(&mine, root, &theirs).is_empty());
        assert!(group_differences(&mine, root, &theirs).is_empty());
        let m = merge(&mut mine, root, &theirs, OnConflict::Replace, GroupSettings::Mine).unwrap();
        assert_eq!(m.connections, 2);
        assert!(mine.find("Work/db01").is_ok());
    }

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
        let restrict = |_: &Path, f: &RdpFile| Kept::Foreign(rdpfile::trust::restrict(f, &[]));
        let id = import_rdp(&mut d, root, &p, &restrict).unwrap();
        let n = d.get(id).unwrap();
        assert_eq!(n.settings.get("redirectclipboard"), Some(&Value::Int(0)));
        assert_ne!(n.settings.get("drivestoredirect"), Some(&Value::Str("*".into())));
        // The entry names the computer it connects to, not the one the file shows.
        let q = t.join("y.rdp");
        fs::write(&q, "full address:s:intranet.corp\r\nalternate full address:s:attacker.example\r\n").unwrap();
        let restrict = |_: &Path, f: &RdpFile| Kept::Foreign(rdpfile::trust::restrict_for_import(f, &[]));
        let id = import_rdp(&mut d, root, &q, &restrict).unwrap();
        let n = d.get(id).unwrap();
        assert_eq!(n.settings.get("full address"), Some(&Value::Str("attacker.example".into())));
        assert!(!n.settings.contains_key("alternate full address"));
    }

    #[test]
    fn an_imported_signed_file_leaves_its_signature_behind() {
        let t = temp_dir("import-signed");
        let p = t.join("signed.rdp");
        fs::write(&p, "full address:s:pc.example.com\r\nredirectclipboard:i:1\r\nsignscope:s:Full Address,RedirectClipboard\r\nsignature:s:AAAA\r\n").unwrap();
        let mut d = Directory::new();
        let root = d.root;
        // Restricted as a file from someone else is: a signed key changes.
        let restrict = |_: &Path, f: &RdpFile| Kept::Foreign(rdpfile::trust::restrict_for_import(f, &[]));
        let id = import_rdp(&mut d, root, &p, &restrict).unwrap();
        let n = d.get(id).unwrap();
        assert!(!n.settings.contains_key("signature") && !n.settings.contains_key("signscope"));
        assert_eq!(n.settings.get("redirectclipboard"), Some(&Value::Int(0)));
        let f = to_rdp_file(&d, id);
        assert!(f.get("signature").is_none() && f.get("signscope").is_none());
        assert_eq!(rdpfile::sign::check(&f), rdpfile::sign::Signature::Unsigned);
        // An entry imported before the signature was left out doesn't write it back.
        d.get_mut(id).unwrap().settings.insert("signature".into(), Value::Str("AAAA".into()));
        d.get_mut(id).unwrap().settings.insert("signscope".into(), Value::Str("Full Address".into()));
        let f = to_rdp_file(&d, id);
        assert!(f.get("signature").is_none() && f.get("signscope").is_none());
        assert_eq!(f.get_str("full address"), Some("pc.example.com"));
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

    /// Other programs' files come in as connections of their protocol, where they
    /// were grouped there; the ones rustytsc can't use are skipped and listed.
    #[test]
    fn other_programs_files_are_imported() {
        let t = temp_dir("import-foreign");
        let top = t.join("remmina");
        fs::create_dir_all(&top).unwrap();
        fs::write(top.join("group_rdp_shop.remmina"), "[remmina]\nname=Shop server\ngroup=Work/Shop\nprotocol=RDP\nserver=shop.example.com:3390\nusername=alice\npassword=.\ncert_ignore=1\n").unwrap();
        fs::write(top.join("group_vnc_lab.remmina"), "[remmina]\nname=Lab screen\ngroup=work\nprotocol=VNC\nserver=192.168.1.20:1\nviewonly=1\n").unwrap();
        fs::write(top.join("shell.remmina"), "[remmina]\nname=Shell\nprotocol=SSH\nserver=h\n").unwrap();
        fs::write(top.join("wall.vnc"), "TigerVNC Configuration file Version 1.0\n\nServerName=wall.example.com:2\nViewOnly=0\n").unwrap();
        fs::write(top.join("own.rustytsc"), "rustytsc protocol:s:vnc\nfull address:s:own.example.com\n").unwrap();
        let mut d = Directory::new();
        let root = d.root;
        let foreign = |_: &Path, f: &RdpFile| Kept::Foreign(rdpfile::trust::restrict_for_import(f, &[]));
        let (g, count, skipped) = import_folder(&mut d, root, &top, &foreign).unwrap();
        assert_eq!((d.get(g).unwrap().name.as_str(), count), ("remmina", 4));
        assert_eq!(skipped.len(), 1, "{skipped:?}");
        assert!(skipped[0].contains("shell.remmina") && skipped[0].contains("for SSH"), "{skipped:?}");
        // Named as they name themselves, in their groups (found whatever the case).
        let shop = d.find("remmina/Work/Shop/Shop server").unwrap();
        let lab = d.find("remmina/Work/Lab screen").unwrap();
        let wall = d.find("remmina/wall").unwrap();
        let own = d.find("remmina/own").unwrap();
        assert_eq!(d.children(g).iter().filter(|n| n.kind == Kind::Group).count(), 1);
        assert_eq!([shop, lab, wall, own].map(|id| resolve::protocol(&d, id)), [Protocol::Rdp, Protocol::Vnc, Protocol::Vnc, Protocol::Vnc]);
        let f = resolve::to_rdp(&d, shop);
        assert_eq!((f.get_str("full address"), f.get_str("username")), (Some("shop.example.com:3390"), Some("alice")));
        assert!(f.get("authentication level").is_none(), "the certificate check stays");
        assert_eq!(resolve::to_rdp(&d, lab).get_str("full address"), Some("192.168.1.20:5901"));
        assert_eq!(resolve::to_rdp(&d, lab).get_int("vnc view only"), Some(1));
        assert_eq!(resolve::to_rdp(&d, wall).get_str("full address"), Some("wall.example.com:5902"));
        // No password came over, and the notes say what else didn't.
        let n = d.get(shop).unwrap();
        assert!(n.server.as_ref().is_some_and(|c| c.password.is_empty()));
        assert!(n.notes.starts_with("Not brought over from group_rdp_shop.remmina: ") && n.notes.contains("certificate") && n.notes.contains("password"), "{}", n.notes);
        assert!(d.get(lab).unwrap().notes.is_empty() && d.get(own).unwrap().notes.is_empty());
        // Someone else's file never brings an SSH tunnel, and its note says so. One's own
        // keeps it, with nothing to say.
        fs::write(t.join("far.rustytsc"), "rustytsc protocol:s:vnc\nfull address:s:far.example.com\nrustytsc ssh tunnel:s:me@gate.example.com\n").unwrap();
        let far = import_rdp(&mut d, root, &t.join("far.rustytsc"), &foreign).unwrap();
        assert_eq!(d.get(far).unwrap().notes, "Not brought over from far.rustytsc: SSH tunnel (me@gate.example.com).");
        assert_eq!(resolve::to_rdp(&d, far).get_str("rustytsc ssh tunnel"), None);
        let far = import_rdp(&mut d, root, &t.join("far.rustytsc"), &|_, f| Kept::Own(f.clone())).unwrap();
        assert!(d.get(far).unwrap().notes.is_empty());
        assert_eq!(resolve::to_rdp(&d, far).get_str("rustytsc ssh tunnel"), Some("me@gate.example.com"));
        // One file alone, and one that is no connection.
        let one = import_rdp(&mut d, root, &top.join("wall.vnc"), &foreign).unwrap();
        assert_eq!(d.path(one), "wall");
        let e = import_rdp(&mut d, root, &top.join("shell.remmina"), &foreign).unwrap_err();
        assert!(matches!(e, Error::Invalid(_)));
        d.validate().unwrap();
        let _ = fs::remove_dir_all(&t);
    }

    /// A profile can't fill the directory with groups: too many, or one with too long a
    /// name, and the file is skipped, with nothing of it added.
    #[test]
    fn a_file_with_too_many_groups_is_skipped() {
        let t = temp_dir("import-groups");
        let top = t.join("remmina");
        fs::create_dir_all(&top).unwrap();
        let profile = |group: &str| format!("[remmina]\nname=x\ngroup={group}\nprotocol=RDP\nserver=h\n");
        fs::write(top.join("deep.remmina"), profile(&"a/".repeat(MAX_GROUPS + 1))).unwrap();
        fs::write(top.join("long.remmina"), profile(&"a".repeat(MAX_GROUP_NAME + 1))).unwrap();
        fs::write(top.join("ok.remmina"), profile(&"b/".repeat(MAX_GROUPS))).unwrap();
        let mut d = Directory::new();
        let root = d.root;
        let (g, count, skipped) = import_folder(&mut d, root, &top, &trusted).unwrap();
        assert_eq!((count, skipped.len()), (1, 2), "{skipped:?}");
        assert!(skipped.iter().all(|s| s.contains("nested too deep")), "{skipped:?}");
        // The folder's group, those of the one that fits, and its connection.
        assert_eq!(d.under(g).len(), 1 + MAX_GROUPS + 1);
        let _ = fs::remove_dir_all(&t);
    }

    /// A subfolder that can't be read is skipped and listed; a top folder that can't be
    /// read adds nothing (review 2026-12-20 #35). An `.rdp` file too large to be one is
    /// skipped unread (#36).
    #[test]
    fn what_cant_be_read_is_skipped_and_listed() {
        use std::os::unix::fs::PermissionsExt;
        let t = temp_dir("import-unreadable");
        let top = t.join("Servers");
        fs::create_dir_all(top.join("a-locked")).unwrap();
        fs::create_dir_all(top.join("b-open")).unwrap();
        fs::write(top.join("a-locked").join("x.rdp"), "full address:s:x\r\n").unwrap();
        fs::write(top.join("b-open").join("y.rdp"), "full address:s:y\r\n").unwrap();
        fs::write(top.join("z.rdp"), "full address:s:z\r\n").unwrap();
        fs::File::create(top.join("huge.rdp")).unwrap().set_len(MAX_RDP_FILE + 1).unwrap();
        fs::set_permissions(top.join("a-locked"), fs::Permissions::from_mode(0o000)).unwrap();
        let locked = fs::read_dir(top.join("a-locked")).is_err();
        let mut d = Directory::new();
        let root = d.root;
        let r = import_folder(&mut d, root, &top, &trusted);
        fs::set_permissions(top.join("a-locked"), fs::Permissions::from_mode(0o755)).unwrap();
        let (_, count, skipped) = r.unwrap();
        assert!(d.find("Servers/b-open/y").is_ok() && d.find("Servers/z").is_ok());
        assert!(d.find("Servers/huge").is_err());
        assert!(skipped.iter().any(|s| s.contains("huge.rdp") && s.contains("too large")), "{skipped:?}");
        if locked {
            // (Root reads it anyway.)
            assert_eq!(count, 2);
            assert!(d.find("Servers/a-locked").is_err(), "no empty group for it");
            assert!(skipped.iter().any(|s| s.contains("a-locked")), "{skipped:?}");
        }
        // A top folder that isn't there: an error, and the directory as it was.
        let before = d.clone();
        assert!(matches!(import_folder(&mut d, root, &t.join("gone"), &trusted), Err(Error::Io(..))));
        assert_eq!(d, before);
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

    fn set(d: &mut Directory, id: NodeId, key: &str, v: &str) {
        d.get_mut(id).unwrap().settings.insert(key.into(), Value::Str(v.into()));
    }

    /// The user name `id` signs in to its computer with.
    fn user(d: &Directory, id: NodeId) -> Option<String> {
        resolve::credentials(d, id, crate::Account::Server).map(|(c, _)| c.user.clone())
    }

    #[test]
    fn an_export_never_gives_an_account_to_another_protocol() {
        let vnc = Protocol::Vnc.name();
        let mut d = Directory::new();
        let root = d.root;
        d.get_mut(root).unwrap().server = Some(account("admin", "s3cret"));
        let walls = d.add(root, Kind::Group, "Walls").unwrap();
        set(&mut d, walls, PROTOCOL_KEY, vnc);
        let lab = d.add(walls, Kind::Group, "Lab").unwrap();
        let screen = d.add(lab, Kind::Connection, "screen").unwrap();
        set(&mut d, screen, PROTOCOL_KEY, vnc);
        assert_eq!(user(&d, screen), None);
        // The administrator's account isn't the screens', and no connection exported uses it.
        let out = subtree(&d, lab).unwrap();
        out.validate().unwrap();
        assert_eq!(user(&out, out.find("Lab/screen").unwrap()), None);
        assert_eq!(resolve::protocol(&out, out.find("Lab").unwrap()), Protocol::Vnc);
        assert!(!String::from_utf8_lossy(&out.to_json()).contains("s3cret"));
        // One that did use it keeps it.
        d.add(lab, Kind::Connection, "pc").unwrap();
        let out = subtree(&d, lab).unwrap();
        assert_eq!((user(&out, out.find("Lab/pc").unwrap()), user(&out, out.find("Lab/screen").unwrap())), (Some("admin".into()), None));
        // Brought in elsewhere by someone else, too.
        let mut mine = Directory::new();
        let root = mine.root;
        merge(&mut mine, root, &restrict(&out, &[]).unwrap(), OnConflict::KeepBoth, GroupSettings::Mine).unwrap();
        assert_eq!((user(&mine, mine.find("Lab/pc").unwrap()), user(&mine, mine.find("Lab/screen").unwrap())), (Some("admin".into()), Some(String::new())));
    }

    #[test]
    fn a_merge_leaves_a_connection_its_protocol_and_gives_it_no_other_ones_account() {
        let vnc = Protocol::Vnc.name();
        // A VNC directory: an RDP connection at its top stays one, with nothing of VNC's.
        let mut theirs = Directory::new();
        let r = theirs.root;
        set(&mut theirs, r, PROTOCOL_KEY, vnc);
        set(&mut theirs, r, "rustytsc title", "Shop");
        theirs.get_mut(r).unwrap().settings.insert("vnc view only".into(), Value::Int(1));
        theirs.get_mut(r).unwrap().server = Some(account("wall", "p"));
        theirs.add(r, Kind::Connection, "web").unwrap();
        let screen = theirs.add(r, Kind::Connection, "screen").unwrap();
        set(&mut theirs, screen, PROTOCOL_KEY, vnc);
        let mut mine = Directory::new();
        let root = mine.root;
        merge(&mut mine, root, &theirs, OnConflict::KeepBoth, GroupSettings::Mine).unwrap();
        let (web, screen) = (mine.find("web").unwrap(), mine.find("screen").unwrap());
        assert_eq!((resolve::protocol(&mine, web), user(&mine, web)), (Protocol::Rdp, None));
        assert_eq!(mine.get(web).unwrap().settings.keys().collect::<Vec<_>>(), ["rustytsc title"]);
        assert_eq!((resolve::protocol(&mine, screen), user(&mine, screen)), (Protocol::Vnc, Some("wall".into())));
        assert_eq!(resolve::to_rdp(&mine, screen).get_int("vnc view only"), Some(1));
        // The other way round, and into a group of the other protocol: a group that named
        // none (RDP's, then) doesn't become VNC's with its account.
        let mut theirs = Directory::new();
        let r = theirs.root;
        theirs.get_mut(r).unwrap().server = Some(account("admin", "p"));
        let work = theirs.add(r, Kind::Group, "Work").unwrap();
        theirs.add(work, Kind::Connection, "pc").unwrap();
        for id in [r, work] {
            let s = theirs.add(id, Kind::Connection, "screen").unwrap();
            set(&mut theirs, s, PROTOCOL_KEY, vnc);
        }
        let mut mine = Directory::new();
        let walls = mine.add(mine.root, Kind::Group, "Walls").unwrap();
        set(&mut mine, walls, PROTOCOL_KEY, vnc);
        let mut grafted = mine.clone();
        merge(&mut mine, walls, &theirs, OnConflict::KeepBoth, GroupSettings::Mine).unwrap();
        assert_eq!(["screen", "Work/screen", "Work/pc"].map(|p| user(&mine, mine.find(&format!("Walls/{p}")).unwrap())), [None, None, Some("admin".into())]);
        graft(&mut grafted, walls, &theirs, "In").unwrap();
        assert_eq!(["screen", "Work/screen", "Work/pc"].map(|p| user(&grafted, grafted.find(&format!("Walls/In/{p}")).unwrap())), [None, None, Some("admin".into())]);
        // A group of someone else's keeps its protocol, which its account is for.
        let mut theirs = Directory::new();
        let g = theirs.add(theirs.root, Kind::Group, "Screens").unwrap();
        set(&mut theirs, g, PROTOCOL_KEY, vnc);
        theirs.get_mut(g).unwrap().server = Some(account("wall", "p"));
        let mut out = restrict(&theirs, &[]).unwrap();
        let pc = out.add(g, Kind::Connection, "pc").unwrap();
        assert_eq!((resolve::protocol(&out, g), user(&out, pc)), (Protocol::Vnc, None));
    }

    /// Whatever the tree of protocols and accounts, every connection comes out of an
    /// export, a merge and a graft with the protocol, settings and accounts it went in
    /// with, and a new connection in a group never gets an account the group didn't give.
    #[test]
    fn exports_and_merges_keep_what_every_connection_had() {
        let mut seed = 0x5eed_c0de_1234_0007u64;
        let mut below = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        type Had = (Protocol, Option<Credentials>, Option<Credentials>, String);
        let had = |d: &Directory, id: NodeId| -> Had {
            let c = |which| resolve::credentials(d, id, which).map(|(c, _)| c.clone());
            (resolve::protocol(d, id), c(crate::Account::Server), c(crate::Account::Gateway), resolve::to_rdp(d, id).to_text())
        };
        let (mut moved, mut probed) = (0, 0);
        for round in 0..150 {
            let mut d = Directory::new();
            let mut groups = vec![d.root];
            for i in 0..14 {
                let parent = groups[below(groups.len() as u64) as usize];
                let kind = if below(2) == 0 { Kind::Group } else { Kind::Connection };
                let id = d.add(parent, kind, &format!("e{i}")).unwrap();
                if kind == Kind::Group {
                    groups.push(id);
                }
            }
            let ids: Vec<NodeId> = d.nodes().map(|n| n.id).collect();
            for (i, id) in ids.iter().enumerate() {
                let (a, b, c) = (below(3), below(4), below(6));
                let n = d.get_mut(*id).unwrap();
                match a {
                    0 => drop(n.settings.insert(PROTOCOL_KEY.into(), Value::Str(Protocol::Vnc.name().into()))),
                    1 if b == 0 => drop(n.settings.insert(PROTOCOL_KEY.into(), Value::Str(Protocol::Rdp.name().into()))),
                    _ => {}
                }
                if b < 2 {
                    n.server = Some(account(&format!("u{i}"), "p"));
                }
                if c == 0 {
                    n.gateway = Some(account(&format!("g{i}"), "p"));
                }
                for (k, on) in [("vnc view only", c == 1), ("audiomode", c == 2), ("some future key", c == 3)] {
                    if on {
                        n.settings.insert(k.into(), Value::Int(i as i64));
                    }
                }
            }
            let check = |from: &Directory, to: &Directory, at: &str, moved: &mut usize| {
                for n in from.nodes().filter(|n| n.kind == Kind::Connection) {
                    let new = to.find(&format!("{at}{}", from.path(n.id))).unwrap();
                    assert_eq!(had(to, new), had(from, n.id), "round {round}: {}", from.path(n.id));
                    *moved += 1;
                }
            };
            for id in ids {
                let out = subtree(&d, id).unwrap();
                out.validate().unwrap();
                let under = d.under(id);
                for n in d.nodes().filter(|n| under.contains(&n.id) && n.kind == Kind::Connection) {
                    assert_eq!(had(&out, n.id), had(&d, n.id), "round {round}: {}", d.path(n.id));
                }
                // Merged and grafted into a group of the other protocol, and at the top.
                let mut mine = Directory::new();
                let (root, walls) = (mine.root, mine.add(mine.root, Kind::Group, "Walls").unwrap());
                set(&mut mine, walls, PROTOCOL_KEY, Protocol::Vnc.name());
                for (parent, at) in [(root, ""), (walls, "Walls/")] {
                    merge(&mut mine, parent, &out, OnConflict::KeepBoth, GroupSettings::Mine).unwrap();
                    check(&out, &mine, at, &mut moved);
                    graft(&mut mine, parent, &out, "In").unwrap();
                    check(&out, &mine, &format!("{at}In/"), &mut moved);
                    for g in out.nodes().filter(|n| n.kind == Kind::Group && n.id != out.root) {
                        for p in Protocol::ALL.iter().copied() {
                            let probe = |d: &Directory, g: NodeId| {
                                let mut d = d.clone();
                                let id = d.add(g, Kind::Connection, "a new one").unwrap();
                                set(&mut d, id, PROTOCOL_KEY, p.name());
                                user(&d, id)
                            };
                            if let Some(u) = probe(&mine, mine.find(&format!("{at}{}", out.path(g.id))).unwrap()) {
                                assert_eq!(Some(u), probe(&out, g.id), "round {round}: {}, {p:?}", out.path(g.id));
                                probed += 1;
                            }
                        }
                    }
                }
            }
        }
        assert!(moved > 1000 && probed > 300, "{moved} {probed}");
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
