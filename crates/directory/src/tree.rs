//! The directory's contents: a tree of groups and connections, each with its own
//! settings (`.rdp` keys) and credentials; what a node doesn't set it inherits.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::Error;

/// The plaintext's format version (the JSON's `version`).
pub const VERSION: u32 = 1;

/// A node's id: 16 random bytes, written as a UUID (version 4).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub [u8; 16]);

impl NodeId {
    pub fn new() -> NodeId {
        let mut b: [u8; 16] = crate::crypto::random();
        b[6] = (b[6] & 0x0f) | 0x40;
        b[8] = (b[8] & 0x3f) | 0x80;
        NodeId(b)
    }

    pub fn parse(s: &str) -> Option<NodeId> {
        let hex: String = s.chars().filter(|c| *c != '-').collect();
        if hex.len() != 32 || s.len() != 36 {
            return None;
        }
        let mut b = [0u8; 16];
        for (i, out) in b.iter_mut().enumerate() {
            *out = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
        }
        Some(NodeId(b))
    }
}

impl Default for NodeId {
    fn default() -> Self {
        NodeId::new()
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, b) in self.0.iter().enumerate() {
            if matches!(i, 4 | 6 | 8 | 10) {
                f.write_str("-")?;
            }
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl Serialize for NodeId {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for NodeId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        NodeId::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("not a node id: {s:?}")))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Group,
    Connection,
}

/// A setting's value, as an `.rdp` file has it: a number (`i`) or text (`s`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    Int(i64),
    Str(String),
}

impl Value {
    pub fn to_rdp(&self) -> rdpfile::Value {
        match self {
            Value::Int(i) => rdpfile::Value::Int(*i),
            Value::Str(s) => rdpfile::Value::Str(s.clone()),
        }
    }

    /// An `.rdp` value; binary ones aren't kept (no catalog setting is binary).
    pub fn from_rdp(v: &rdpfile::Value) -> Option<Value> {
        match v {
            rdpfile::Value::Int(i) => Some(Value::Int(*i)),
            rdpfile::Value::Str(s) => Some(Value::Str(s.clone())),
            rdpfile::Value::Binary(_) => None,
        }
    }
}

/// An account: for the remote computer or the gateway. The password is wiped when
/// dropped; empty means "ask".
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Credentials {
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub domain: String,
    #[serde(default)]
    pub password: Zeroizing<String>,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials").field("user", &self.user).field("domain", &self.domain).field("password", &if self.password.is_empty() { "" } else { "…" }).finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    /// `None` only for the root.
    pub parent: Option<NodeId>,
    /// Position among its siblings.
    #[serde(default)]
    pub order: u32,
    pub kind: Kind,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub colour: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    /// `.rdp` keys (lower case) this node sets; the rest it inherits.
    #[serde(default)]
    pub settings: BTreeMap<String, Value>,
    /// `None`: inherited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Credentials>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway: Option<Credentials>,
}

impl Node {
    fn new(parent: Option<NodeId>, kind: Kind, name: &str) -> Node {
        Node { id: NodeId::new(), parent, order: 0, kind, name: name.into(), icon: String::new(), colour: String::new(), notes: String::new(), settings: BTreeMap::new(), server: None, gateway: None }
    }
}

/// The whole tree. The root is a group whose settings are the directory's defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Directory {
    pub version: u32,
    pub root: NodeId,
    nodes: Vec<Node>,
}

impl Default for Directory {
    fn default() -> Self {
        Directory::new()
    }
}

impl Directory {
    pub fn new() -> Directory {
        let root = Node::new(None, Kind::Group, "");
        Directory { version: VERSION, root: root.id, nodes: vec![root] }
    }

    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.nodes.iter()
    }

    pub fn get(&self, id: NodeId) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn get_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    /// The children of `id`, in order.
    pub fn children(&self, id: NodeId) -> Vec<&Node> {
        let mut c: Vec<&Node> = self.nodes.iter().filter(|n| n.parent == Some(id)).collect();
        c.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)));
        c
    }

    /// `id` and its ancestors, nearest first, ending with the root.
    pub fn chain(&self, id: NodeId) -> Vec<&Node> {
        let mut out = Vec::new();
        let mut at = self.get(id);
        while let Some(n) = at {
            out.push(n);
            if out.len() > self.nodes.len() {
                break; // a cycle; validate() refuses those
            }
            at = n.parent.and_then(|p| self.get(p));
        }
        out
    }

    /// The names from the root's child down to `id`, as `--connect` takes them.
    pub fn path(&self, id: NodeId) -> String {
        let mut names: Vec<&str> = self.chain(id).iter().filter(|n| n.parent.is_some()).map(|n| n.name.as_str()).collect();
        names.reverse();
        names.join("/")
    }

    /// The node at `path` ("Group/Subgroup/Name", names compared without case).
    pub fn find(&self, path: &str) -> Result<NodeId, Error> {
        let mut at = self.root;
        for name in path.split('/').map(str::trim).filter(|s| !s.is_empty()) {
            let found: Vec<&Node> = self.children(at).into_iter().filter(|n| n.name.eq_ignore_ascii_case(name)).collect();
            at = match found.as_slice() {
                [one] => one.id,
                [] => return Err(Error::NotFound(path.into())),
                _ => return Err(Error::Ambiguous(path.into())),
            };
        }
        Ok(at)
    }

    /// Add a group or connection at the end of `parent`'s children.
    pub fn add(&mut self, parent: NodeId, kind: Kind, name: &str) -> Result<NodeId, Error> {
        check_name(name)?;
        match self.get(parent) {
            Some(p) if p.kind == Kind::Group => {}
            Some(_) => return Err(Error::Invalid("only a group can hold other entries".into())),
            None => return Err(Error::Invalid("no such group".into())),
        }
        let mut n = Node::new(Some(parent), kind, name);
        n.order = self.children(parent).last().map_or(0, |l| l.order + 1);
        let id = n.id;
        self.nodes.push(n);
        Ok(id)
    }

    pub fn rename(&mut self, id: NodeId, name: &str) -> Result<(), Error> {
        check_name(name)?;
        if id == self.root {
            return Err(Error::Invalid("the root has no name".into()));
        }
        self.get_mut(id).ok_or_else(|| Error::Invalid("no such entry".into()))?.name = name.into();
        Ok(())
    }

    /// Move `id` into `parent`, at position `index` among its children (the end if past it).
    pub fn move_to(&mut self, id: NodeId, parent: NodeId, index: usize) -> Result<(), Error> {
        if id == self.root {
            return Err(Error::Invalid("the root can't move".into()));
        }
        if self.get(id).is_none() {
            return Err(Error::Invalid("no such entry".into()));
        }
        match self.get(parent) {
            Some(p) if p.kind == Kind::Group => {}
            _ => return Err(Error::Invalid("only a group can hold other entries".into())),
        }
        if self.chain(parent).iter().any(|n| n.id == id) {
            return Err(Error::Invalid("a group can't go inside itself".into()));
        }
        let mut siblings: Vec<NodeId> = self.children(parent).iter().map(|n| n.id).filter(|s| *s != id).collect();
        siblings.insert(index.min(siblings.len()), id);
        self.get_mut(id).expect("checked").parent = Some(parent);
        for (i, s) in siblings.into_iter().enumerate() {
            self.get_mut(s).expect("a sibling").order = i as u32;
        }
        Ok(())
    }

    /// Remove `id` and everything under it.
    pub fn remove(&mut self, id: NodeId) -> Result<(), Error> {
        if id == self.root {
            return Err(Error::Invalid("the root can't be removed".into()));
        }
        let gone: HashSet<NodeId> = self.nodes.iter().filter(|n| self.chain(n.id).iter().any(|a| a.id == id)).map(|n| n.id).collect();
        self.nodes.retain(|n| !gone.contains(&n.id));
        Ok(())
    }

    /// A copy of `id` and its subtree with fresh ids, placed after it.
    pub fn duplicate(&mut self, id: NodeId) -> Result<NodeId, Error> {
        let parent = self.get(id).and_then(|n| n.parent).ok_or_else(|| Error::Invalid("the root can't be copied".into()))?;
        let copy = self.copy_subtree(self.clone(), id, parent)?;
        let index = self.children(parent).iter().position(|n| n.id == id).map_or(usize::MAX, |i| i + 1);
        self.move_to(copy, parent, index)?;
        Ok(copy)
    }


    /// Copy `from`'s node `id` and everything under it into `parent` here, with fresh ids.
    pub fn copy_subtree(&mut self, from: Directory, id: NodeId, parent: NodeId) -> Result<NodeId, Error> {
        let mut map: HashMap<NodeId, NodeId> = HashMap::new();
        let mut queue = vec![(id, parent)];
        let mut top = None;
        while let Some((old, new_parent)) = queue.pop() {
            let src = from.get(old).ok_or_else(|| Error::Invalid("no such entry".into()))?;
            let mut n = src.clone();
            n.id = NodeId::new();
            n.parent = Some(new_parent);
            if n.name.is_empty() {
                n.name = "Imported".into();
            }
            map.insert(old, n.id);
            top.get_or_insert(n.id);
            for c in from.children(old) {
                queue.push((c.id, n.id));
            }
            self.nodes.push(n);
        }
        let top = top.expect("at least the node itself");
        let order = self.children(parent).iter().filter(|n| n.id != top).map(|n| n.order + 1).max().unwrap_or(0);
        self.get_mut(top).expect("just added").order = order;
        Ok(top)
    }

    /// Check what a file held: one root group, known parents, no cycles, no duplicate
    /// ids, only groups with children, no '/' in names.
    pub fn validate(&self) -> Result<(), Error> {
        let bad = |m: String| Err(Error::Damaged(m));
        let mut seen = HashSet::new();
        for n in &self.nodes {
            if !seen.insert(n.id) {
                return bad(format!("entry {} appears twice", n.id));
            }
        }
        match self.get(self.root) {
            Some(r) if r.parent.is_none() && r.kind == Kind::Group => {}
            _ => return bad("no root group".into()),
        }
        for n in &self.nodes {
            if n.id != self.root && n.parent.is_none() {
                return bad(format!("{:?} has no group", n.name));
            }
            if let Some(p) = n.parent {
                match self.get(p) {
                    Some(g) if g.kind == Kind::Group => {}
                    Some(_) => return bad(format!("{:?} is inside a connection", n.name)),
                    None => return bad(format!("{:?} is in a group that isn't there", n.name)),
                }
            }
            if n.id != self.root && check_name(&n.name).is_err() {
                return bad(format!("{:?} isn't a usable name", n.name));
            }
            if self.chain(n.id).last().map(|r| r.id) != Some(self.root) {
                return bad(format!("{:?} is in a loop of groups", n.name));
            }
        }
        Ok(())
    }

    /// Read the plaintext JSON, bringing older versions up to date.
    pub fn from_json(bytes: &[u8]) -> Result<Directory, Error> {
        // The version alone first, then the directory straight from the bytes: no
        // serde_json::Value in between, whose strings (the passwords) would be freed
        // unwiped.
        #[derive(serde::Deserialize)]
        struct Version {
            version: Option<u64>,
        }
        let unreadable = |e: serde_json::Error| Error::Damaged(format!("the contents aren't readable: {e}"));
        let v: Version = serde_json::from_slice(bytes).map_err(unreadable)?;
        match v.version.ok_or_else(|| Error::Damaged("the contents have no version".into()))? {
            1 => {}
            // Later formats are migrated here, one step at a time.
            n => return Err(Error::UnsupportedVersion(n.min(u16::MAX as u64) as u16)),
        }
        let mut d: Directory = serde_json::from_slice(bytes).map_err(unreadable)?;
        d.version = VERSION;
        d.validate()?;
        Ok(d)
    }

    /// The plaintext JSON, in a buffer that is wiped when dropped.
    /// Its size is counted first, so the buffer never regrows (each regrowth would leave
    /// a copy of the passwords behind).
    pub fn to_json(&self) -> Zeroizing<Vec<u8>> {
        struct Count(usize);
        impl std::io::Write for Count {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0 += b.len();
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut size = Count(0);
        serde_json::to_writer(&mut size, self).expect("a directory always serializes");
        let mut out = Zeroizing::new(Vec::with_capacity(size.0));
        serde_json::to_writer(&mut *out, self).expect("a directory always serializes");
        out
    }
}

fn check_name(name: &str) -> Result<(), Error> {
    if name.trim().is_empty() {
        return Err(Error::Invalid("a name can't be empty".into()));
    }
    if name.contains('/') {
        return Err(Error::Invalid("a name can't contain '/' (it separates groups)".into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> (Directory, NodeId, NodeId, NodeId) {
        let mut d = Directory::new();
        let prod = d.add(d.root, Kind::Group, "Production").unwrap();
        let eu = d.add(prod, Kind::Group, "EU").unwrap();
        let web = d.add(eu, Kind::Connection, "web01").unwrap();
        (d, prod, eu, web)
    }

    #[test]
    fn ids_look_like_uuids_and_read_back() {
        let id = NodeId::new();
        let s = id.to_string();
        assert_eq!(s.len(), 36);
        assert_eq!(&s[14..15], "4");
        assert_eq!(NodeId::parse(&s), Some(id));
        assert_eq!(NodeId::parse("nope"), None);
    }

    #[test]
    fn paths_find_entries() {
        let (d, prod, eu, web) = sample();
        assert_eq!(d.path(web), "Production/EU/web01");
        assert_eq!(d.find("production/eu/WEB01").unwrap(), web);
        assert_eq!(d.find("Production").unwrap(), prod);
        assert_eq!(d.find(" Production / EU ").unwrap(), eu);
        assert_eq!(d.find("").unwrap(), d.root);
        assert!(matches!(d.find("Production/US"), Err(Error::NotFound(_))));
    }

    #[test]
    fn two_entries_with_one_name_are_ambiguous() {
        let (mut d, prod, ..) = sample();
        d.add(prod, Kind::Connection, "db").unwrap();
        d.add(prod, Kind::Connection, "DB").unwrap();
        assert!(matches!(d.find("Production/db"), Err(Error::Ambiguous(_))));
    }

    #[test]
    fn names_and_parents_are_checked() {
        let (mut d, _, _, web) = sample();
        assert!(d.add(d.root, Kind::Group, "a/b").is_err());
        assert!(d.add(d.root, Kind::Group, "  ").is_err());
        assert!(d.add(web, Kind::Connection, "inside a connection").is_err());
        assert!(d.rename(d.root, "x").is_err());
    }

    #[test]
    fn moves_keep_order_and_refuse_cycles() {
        let (mut d, prod, eu, web) = sample();
        let a = d.add(prod, Kind::Connection, "a").unwrap();
        let b = d.add(prod, Kind::Connection, "b").unwrap();
        // prod: EU, a, b
        d.move_to(b, prod, 0).unwrap();
        let names: Vec<&str> = d.children(prod).iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["b", "EU", "a"]);
        assert!(d.move_to(prod, eu, 0).is_err(), "into its own subgroup");
        assert!(d.move_to(prod, prod, 0).is_err(), "into itself");
        assert!(d.move_to(a, web, 0).is_err(), "into a connection");
        assert!(d.move_to(d.root, prod, 0).is_err());
        d.move_to(web, d.root, 99).unwrap();
        assert_eq!(d.path(web), "web01");
        d.validate().unwrap();
    }

    #[test]
    fn removing_a_group_removes_what_it_holds() {
        let (mut d, prod, eu, web) = sample();
        d.remove(eu).unwrap();
        assert!(d.get(web).is_none() && d.get(eu).is_none());
        assert!(d.get(prod).is_some());
        assert!(d.remove(d.root).is_err());
        d.validate().unwrap();
    }

    #[test]
    fn duplicates_get_new_ids_and_sit_after_the_original() {
        let (mut d, prod, eu, web) = sample();
        d.get_mut(web).unwrap().settings.insert("full address".into(), Value::Str("web01".into()));
        let copy = d.duplicate(eu).unwrap();
        assert_ne!(copy, eu);
        let kids = d.children(prod);
        assert_eq!(kids.iter().map(|n| n.id).collect::<Vec<_>>(), [eu, copy]);
        let inner = d.children(copy);
        assert_eq!(inner.len(), 1);
        assert_ne!(inner[0].id, web);
        assert_eq!(inner[0].settings.get("full address"), Some(&Value::Str("web01".into())));
        d.validate().unwrap();
    }

    #[test]
    fn json_round_trip_keeps_everything() {
        let (mut d, _, _, web) = sample();
        let n = d.get_mut(web).unwrap();
        n.settings.insert("full address".into(), Value::Str("web01.example.com".into()));
        n.settings.insert("screen mode id".into(), Value::Int(2));
        n.server = Some(Credentials { user: "alice".into(), domain: "EXAMPLE".into(), password: Zeroizing::new("s3cret".into()) });
        n.notes = "the web server".into();
        let json = d.to_json();
        // Written in one buffer of the right size (no regrowth leaving copies).
        assert_eq!(json.capacity(), json.len());
        let back = Directory::from_json(&json).unwrap();
        assert_eq!(back, d);
    }

    #[test]
    fn credentials_never_show_their_password() {
        let c = Credentials { user: "alice".into(), domain: String::new(), password: Zeroizing::new("s3cret".into()) };
        assert!(!format!("{c:?}").contains("s3cret"));
    }

    #[test]
    fn damaged_contents_are_refused() {
        let (d, prod, eu, _) = sample();
        // A loop of groups.
        let mut bad = d.clone();
        bad.get_mut(prod).unwrap().parent = Some(eu);
        assert!(matches!(Directory::from_json(&bad.to_json()), Err(Error::Damaged(_))));
        // A parent that isn't there.
        let mut bad = d.clone();
        bad.get_mut(eu).unwrap().parent = Some(NodeId::new());
        assert!(matches!(Directory::from_json(&bad.to_json()), Err(Error::Damaged(_))));
        // Not JSON, no version, a newer version.
        assert!(matches!(Directory::from_json(b"{"), Err(Error::Damaged(_))));
        assert!(matches!(Directory::from_json(b"{}"), Err(Error::Damaged(_))));
        assert!(matches!(Directory::from_json(br#"{"version":7}"#), Err(Error::UnsupportedVersion(7))));
    }

    /// A version 1 file written with only the required fields (as an early or hand-made
    /// file may be) still reads, with the rest at their defaults.
    #[test]
    fn a_minimal_version_1_file_reads() {
        let root = NodeId::new();
        let c = NodeId::new();
        let json = format!(r#"{{"version":1,"root":"{root}","nodes":[{{"id":"{root}","parent":null,"kind":"group","name":""}},{{"id":"{c}","parent":"{root}","kind":"connection","name":"pc","settings":{{"full address":"pc.example.com","use multimon":1}}}}]}}"#);
        let d = Directory::from_json(json.as_bytes()).unwrap();
        let n = d.get(c).unwrap();
        assert_eq!(n.settings.get("use multimon"), Some(&Value::Int(1)));
        assert!(n.server.is_none() && n.notes.is_empty());
    }
}
