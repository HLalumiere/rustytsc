//! The directory's contents: a tree of groups and connections, each with its own
//! settings (`.rdp` keys) and credentials; what a node doesn't set it inherits.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::Error;

/// The newest plaintext format version (the JSON's `version`) read and written. 2 may
/// hold passwords written as hex (see `password`), which a reader of 1 can't read: it
/// says the file is from a newer rustytsc instead of calling it damaged. 3 may hold
/// connections of another protocol than RDP (and groups whose new connections are),
/// which a reader of 2 would connect as RDP. A directory without either is written as
/// 1, which every release reads; one with such a password and RDP alone as 2.
pub const VERSION: u32 = 3;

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
    #[serde(default, with = "password")]
    pub password: Zeroizing<String>,
}

/// How a password is written in the file. One that JSON must escape (holding `"`, `\` or
/// a control character) is written as `{"hex":"…"}`: serde_json reads an escaped string
/// through a scratch buffer of its own, which is freed unwiped, so the password would be
/// left in freed memory after every open. Hex needs no escape, and is read straight from
/// the (wiped) plaintext. Any other password stays a plain string, as files have always
/// had it, and a plain string (older files) is still read.
mod password {
    use std::fmt;

    use serde::de::{self, MapAccess, Visitor};
    use serde::ser::SerializeMap;
    use serde::{Deserializer, Serialize, Serializer};
    use zeroize::Zeroizing;

    pub(super) fn needs_escape(s: &str) -> bool {
        s.bytes().any(|b| b == b'"' || b == b'\\' || b < 0x20)
    }

    /// Bytes as hex, written straight to the serializer (no string in between).
    struct Hex<'a>(&'a [u8]);

    impl fmt::Display for Hex<'_> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
        }
    }

    impl Serialize for Hex<'_> {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            s.collect_str(self)
        }
    }

    pub fn serialize<S: Serializer>(p: &Zeroizing<String>, s: S) -> Result<S::Ok, S::Error> {
        if !needs_escape(p) {
            return s.serialize_str(p);
        }
        let mut m = s.serialize_map(Some(1))?;
        m.serialize_entry("hex", &Hex(p.as_bytes()))?;
        m.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Zeroizing<String>, D::Error> {
        d.deserialize_any(Password)
    }

    struct Password;

    impl<'de> Visitor<'de> for Password {
        type Value = Zeroizing<String>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a password: a string, or {\"hex\": its UTF-8 bytes in hex}")
        }

        fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Zeroizing::new(v.to_owned()))
        }

        fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
            Ok(Zeroizing::new(v))
        }

        fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Self::Value, A::Error> {
            let mut out = None;
            while let Some(k) = m.next_key::<String>()? {
                match k.as_str() {
                    "hex" if out.is_none() => out = Some(m.next_value::<FromHex>()?.0),
                    _ => return Err(de::Error::custom("a password holds only \"hex\", once")),
                }
            }
            out.ok_or_else(|| de::Error::custom("a password without its \"hex\""))
        }
    }

    /// A password read from its hex form, into a buffer of exactly its size.
    struct FromHex(Zeroizing<String>);

    impl<'de> serde::Deserialize<'de> for FromHex {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct V;
            impl Visitor<'_> for V {
                type Value = FromHex;
                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("hex digits")
                }
                fn visit_str<E: de::Error>(self, v: &str) -> Result<FromHex, E> {
                    // The errors never quote the value: it is the password.
                    let bad = || E::custom("a password's hex isn't valid");
                    if !v.len().is_multiple_of(2) {
                        return Err(bad());
                    }
                    let mut bytes = Zeroizing::new(Vec::with_capacity(v.len() / 2));
                    for pair in v.as_bytes().chunks(2) {
                        let digit = |c: u8| (c as char).to_digit(16);
                        let (Some(hi), Some(lo)) = (digit(pair[0]), digit(pair[1])) else { return Err(bad()) };
                        bytes.push((hi * 16 + lo) as u8);
                    }
                    if std::str::from_utf8(&bytes).is_err() {
                        return Err(E::custom("a password's hex isn't UTF-8"));
                    }
                    let s = String::from_utf8(std::mem::take(&mut *bytes)).expect("checked");
                    Ok(FromHex(Zeroizing::new(s)))
                }
            }
            d.deserialize_str(V)
        }
    }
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
    /// `.rdp` keys (trimmed, lower case: see [`canonical_key`]) this node sets; the rest
    /// it inherits.
    #[serde(default, deserialize_with = "canonical_settings")]
    pub settings: BTreeMap<String, Value>,
    /// `None`: inherited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Credentials>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway: Option<Credentials>,
}

/// A setting's key as the directory keeps it: trimmed (Unicode white space, so a
/// no-break space too, as `.rdp` files are read) and in ASCII lower case, the way
/// `rdpfile` compares keys. Every rule that reads or drops a key (`restrict`,
/// inheritance, the session's file) looks for that spelling only.
pub fn canonical_key(key: &str) -> String {
    key.trim().to_ascii_lowercase()
}

/// A node's settings as a file holds them, with every key made canonical. A file someone
/// else wrote could otherwise hide a key from those rules behind a space before it, or
/// let a key in another case override the same key above it. Two spellings of one key:
/// the canonical one wins, else the first in the map's (sorted) order.
fn canonical_settings<'de, D: serde::Deserializer<'de>>(d: D) -> Result<BTreeMap<String, Value>, D::Error> {
    let read = BTreeMap::<String, Value>::deserialize(d)?;
    if read.keys().all(|k| *k == canonical_key(k)) {
        return Ok(read);
    }
    let mut out = BTreeMap::new();
    for (k, v) in read {
        let c = canonical_key(&k);
        if c == k {
            out.insert(c, v);
        } else {
            out.entry(c).or_insert(v);
        }
    }
    Ok(out)
}

impl Node {
    fn new(parent: Option<NodeId>, kind: Kind, name: &str) -> Node {
        Node { id: NodeId::new(), parent, order: 0, kind, name: name.into(), icon: String::new(), colour: String::new(), notes: String::new(), settings: BTreeMap::new(), server: None, gateway: None }
    }
}

/// The whole tree. The root is a group whose settings are the directory's defaults.
#[derive(Clone, Deserialize)]
pub struct Directory {
    pub version: u32,
    pub root: NodeId,
    nodes: Vec<Node>,
    /// Where each id's node is in `nodes` (the first one with that id), so `get` needn't
    /// scan the whole tree. Only a guide: `get` checks the node it points at and scans
    /// when it is wrong or missing, so a stale entry (an id changed through `get_mut`,
    /// say) costs time, never a wrong answer while each id is there once, as `validate`
    /// requires. Not part of the file, and not compared.
    #[serde(skip)]
    at: HashMap<NodeId, usize>,
    /// Someone else's, as [`crate::import::restrict`] made it: merged, its groups don't say
    /// where the user's connections go. Not part of the file, and not compared.
    #[serde(skip)]
    pub(crate) foreign: bool,
}

impl PartialEq for Directory {
    fn eq(&self, other: &Self) -> bool {
        self.version == other.version && self.root == other.root && self.nodes == other.nodes
    }
}

impl Eq for Directory {}

/// Written with the oldest format version that holds it (see [`VERSION`]), whatever
/// `version` says: a file only an older release can read stays readable to it.
impl Serialize for Directory {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Written<'a> {
            version: u32,
            root: NodeId,
            nodes: &'a [Node],
        }
        let hex = self.nodes.iter().flat_map(|n| [&n.server, &n.gateway]).flatten().any(|c| password::needs_escape(&c.password));
        let protocols = self.nodes.iter().any(crate::resolve::other_protocol);
        let version = match (protocols, hex) {
            (true, _) => 3,
            (false, true) => 2,
            (false, false) => 1,
        };
        Written { version, root: self.root, nodes: &self.nodes }.serialize(s)
    }
}

impl fmt::Debug for Directory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Directory").field("version", &self.version).field("root", &self.root).field("nodes", &self.nodes).finish()
    }
}

impl Default for Directory {
    fn default() -> Self {
        Directory::new()
    }
}

/// Each node's children, in order, gathered in one pass: [`Directory::children`] scans
/// the whole tree on every call, which a walk over a subtree would do once per node.
pub(crate) type ChildLists<'a> = HashMap<NodeId, Vec<&'a Node>>;

/// Siblings' order: by position, then by name (a stable sort keeps the rest as stored).
pub(crate) fn sibling_order(a: &&Node, b: &&Node) -> std::cmp::Ordering {
    a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name))
}

impl Directory {
    pub fn new() -> Directory {
        let root = Node::new(None, Kind::Group, "");
        let mut d = Directory { version: VERSION, root: root.id, nodes: Vec::new(), at: HashMap::new(), foreign: false };
        d.push(root);
        d
    }

    /// Add `n` at the end of `nodes`, and to the index.
    pub(crate) fn push(&mut self, n: Node) {
        self.at.entry(n.id).or_insert(self.nodes.len());
        self.nodes.push(n);
    }

    /// The index again from `nodes` (after nodes were removed, or the file was read).
    fn reindex(&mut self) {
        self.at.clear();
        self.at.reserve(self.nodes.len());
        for (i, n) in self.nodes.iter().enumerate() {
            self.at.entry(n.id).or_insert(i);
        }
    }

    /// Where `id`'s node is in `nodes`: the index's answer if it holds, else a scan.
    fn position(&self, id: NodeId) -> Option<usize> {
        match self.at.get(&id) {
            Some(&i) if self.nodes.get(i).is_some_and(|n| n.id == id) => Some(i),
            _ => self.nodes.iter().position(|n| n.id == id),
        }
    }

    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.nodes.iter()
    }

    pub fn get(&self, id: NodeId) -> Option<&Node> {
        self.position(id).map(|i| &self.nodes[i])
    }

    pub fn get_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.position(id).map(|i| &mut self.nodes[i])
    }

    /// The children of `id`, in order.
    pub fn children(&self, id: NodeId) -> Vec<&Node> {
        let mut c: Vec<&Node> = self.nodes.iter().filter(|n| n.parent == Some(id)).collect();
        c.sort_by(sibling_order);
        c
    }

    /// Every node's children, in the order [`children`](Self::children) gives them.
    pub(crate) fn child_lists(&self) -> ChildLists<'_> {
        let mut kids: ChildLists<'_> = HashMap::new();
        for n in &self.nodes {
            if let Some(p) = n.parent {
                kids.entry(p).or_default().push(n);
            }
        }
        for c in kids.values_mut() {
            c.sort_by(sibling_order);
        }
        kids
    }

    /// The ids whose [`chain`](Self::chain) holds `id`: `id` itself (if it is there) and
    /// everything under it. One pass over the tree however deep it is, where asking
    /// `chain` for each node would take time growing with the square of the depth.
    pub fn under(&self, id: NodeId) -> HashSet<NodeId> {
        // Per id: `Some(answer)` once known, `None` while on the path being walked.
        let mut state: HashMap<NodeId, Option<bool>> = HashMap::with_capacity(self.nodes.len());
        let mut path = Vec::new();
        for n in &self.nodes {
            let mut at = n.id;
            let found = loop {
                let Some(node) = self.get(at) else { break false };
                if at == id {
                    break true;
                }
                match state.get(&at) {
                    Some(Some(known)) => break *known,
                    // Back on this walk's own path: a loop of groups, without `id` in it
                    // (the walk would have stopped there), as `chain` walks it too.
                    Some(None) => break false,
                    None => {}
                }
                state.insert(at, None);
                path.push(at);
                match node.parent {
                    Some(p) => at = p,
                    None => break false,
                }
            };
            for p in path.drain(..) {
                state.insert(p, Some(found));
            }
        }
        let mut out: HashSet<NodeId> = state.into_iter().filter_map(|(k, v)| (v == Some(true)).then_some(k)).collect();
        if self.get(id).is_some() {
            out.insert(id);
        }
        out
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

    /// The node at `path` ("Group/Subgroup/Name", names compared without case). Spaces
    /// around a name count only where they tell two entries apart: what
    /// [`path`](Self::path) gives finds the entry even when its name ends with one.
    pub fn find(&self, path: &str) -> Result<NodeId, Error> {
        let mut at = self.root;
        for part in path.split('/').filter(|s| !s.trim().is_empty()) {
            let (name, kids) = (part.trim(), self.children(at));
            let named = |is: &dyn Fn(&str) -> bool| kids.iter().copied().filter(|n| is(&n.name)).collect::<Vec<&Node>>();
            let mut found = named(&|n| n.eq_ignore_ascii_case(part));
            if found.is_empty() {
                found = named(&|n| n.eq_ignore_ascii_case(name));
            }
            if found.is_empty() {
                found = named(&|n| n.trim().eq_ignore_ascii_case(name));
            }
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
        self.add_at(parent, kind, name, None)
    }

    /// [`add`](Self::add) with the position known (for many entries in one group; `None`:
    /// the end).
    pub(crate) fn add_at(&mut self, parent: NodeId, kind: Kind, name: &str, order: Option<u32>) -> Result<NodeId, Error> {
        check_name(name)?;
        match self.get(parent) {
            Some(p) if p.kind == Kind::Group => {}
            Some(_) => return Err(Error::Invalid("only a group can hold other entries".into())),
            None => return Err(Error::Invalid("no such group".into())),
        }
        let mut n = Node::new(Some(parent), kind, name);
        n.order = order.unwrap_or_else(|| self.next_order(parent, None));
        let id = n.id;
        self.push(n);
        Ok(id)
    }

    /// [`add`](Self::add) for an entry the user makes new, with nothing in it yet: a
    /// connection starts as the protocol its group gives its new ones
    /// ([`crate::resolve::protocol`]), named as its own.
    pub fn add_new(&mut self, parent: NodeId, kind: Kind, name: &str) -> Result<NodeId, Error> {
        let protocol = crate::resolve::protocol(self, parent);
        let id = self.add(parent, kind, name)?;
        if kind == Kind::Connection && protocol != rdpfile::catalog::Protocol::default() {
            self.get_mut(id).expect("just added").settings.insert(rdpfile::catalog::PROTOCOL_KEY.into(), Value::Str(protocol.name().into()));
        }
        Ok(id)
    }

    /// The position after the last of `parent`'s children (`except` left out). When the
    /// last one's is u32::MAX (only a crafted file's), the children are renumbered 0..n
    /// first, keeping their order, so the next one still goes last.
    pub(crate) fn next_order(&mut self, parent: NodeId, except: Option<NodeId>) -> u32 {
        let max = self.nodes.iter().filter(|n| n.parent == Some(parent) && Some(n.id) != except).map(|n| n.order).max();
        match max {
            None => 0,
            Some(m) if m < u32::MAX => m + 1,
            Some(_) => {
                let ids: Vec<NodeId> = self.children(parent).iter().map(|n| n.id).filter(|id| Some(*id) != except).collect();
                for (i, id) in ids.iter().enumerate() {
                    self.get_mut(*id).expect("a sibling").order = i as u32;
                }
                ids.len() as u32
            }
        }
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
        self.remove_all(&self.under(id));
        Ok(())
    }

    /// Remove the entries `gone`, which has whatever they hold in it too.
    pub(crate) fn remove_all(&mut self, gone: &HashSet<NodeId>) {
        if !gone.is_empty() {
            self.nodes.retain(|n| !gone.contains(&n.id));
            self.reindex();
        }
    }

    /// Each connection of `by` (old to new) goes, and the one that replaces it takes its id:
    /// what is open on the old one (an editor, a session) goes on with the new.
    pub(crate) fn replace_all(&mut self, by: &HashMap<NodeId, NodeId>) {
        if by.is_empty() {
            return;
        }
        let ids: HashMap<NodeId, NodeId> = by.iter().map(|(old, new)| (*new, *old)).collect();
        self.nodes.retain(|n| !by.contains_key(&n.id));
        for n in &mut self.nodes {
            if let Some(old) = ids.get(&n.id) {
                n.id = *old;
            }
        }
        self.reindex();
    }

    /// A copy of `id` and its subtree with fresh ids, placed after it.
    pub fn duplicate(&mut self, id: NodeId) -> Result<NodeId, Error> {
        let parent = self.get(id).and_then(|n| n.parent).ok_or_else(|| Error::Invalid("the root can't be copied".into()))?;
        // Only the subtree is copied, not the whole directory.
        let copies = copies(self, &self.child_lists(), id, parent)?;
        let copy = self.place_copies(copies, parent, None);
        let index = self.children(parent).iter().position(|n| n.id == id).map_or(usize::MAX, |i| i + 1);
        self.move_to(copy, parent, index)?;
        Ok(copy)
    }

    /// Copy `from`'s node `id` and everything under it into `parent` here, with fresh ids.
    pub fn copy_subtree(&mut self, from: &Directory, id: NodeId, parent: NodeId) -> Result<NodeId, Error> {
        self.copy_from(from, &from.child_lists(), id, parent, None)
    }

    /// As [`copy_subtree`](Self::copy_subtree), with `from`'s children already gathered
    /// and the copy's position known (for many copies from one directory; `None`: the end).
    pub(crate) fn copy_from(&mut self, from: &Directory, kids: &ChildLists<'_>, id: NodeId, parent: NodeId, order: Option<u32>) -> Result<NodeId, Error> {
        let copies = copies(from, kids, id, parent)?;
        Ok(self.place_copies(copies, parent, order))
    }

    /// A directory of its own holding `id` and everything under it, with the ids they have
    /// here, in a root that sets nothing.
    pub(crate) fn only(&self, id: NodeId) -> Directory {
        let mut out = Directory::new();
        let under = self.under(id);
        for n in self.nodes.iter().filter(|n| under.contains(&n.id)) {
            let mut n = n.clone();
            if n.id == id {
                n.parent = Some(out.root);
                n.order = 0;
            }
            out.push(n);
        }
        out
    }

    /// Add the nodes [`copies`] made, the first (the copied node) at `order` in `parent`, or
    /// after its children.
    fn place_copies(&mut self, copies: Vec<Node>, parent: NodeId, order: Option<u32>) -> NodeId {
        let top = copies.first().expect("at least the node itself").id;
        for n in copies {
            self.push(n);
        }
        let order = order.unwrap_or_else(|| self.next_order(parent, Some(top)));
        self.get_mut(top).expect("just added").order = order;
        top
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
        // Which nodes reach the root, worked out once: asking `chain` for every node
        // would take time growing with the cube of a crafted file's depth.
        let reach_root = self.under(self.root);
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
            // The root has no parent, so a chain that holds it ends there.
            if !reach_root.contains(&n.id) {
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
            // 2 only adds the hex form of a password, which is read from either; 3 only
            // what a connection's settings may say (its protocol).
            1..=3 => {}
            // Later formats are migrated here, one step at a time.
            n => return Err(Error::UnsupportedVersion(n.min(u16::MAX as u64) as u16)),
        }
        let mut d: Directory = serde_json::from_slice(bytes).map_err(unreadable)?;
        d.version = VERSION;
        d.reindex();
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

/// Copies of `from`'s node `id` and everything under it, with fresh ids, the first one
/// (the copy of `id`) in `parent`, the rest under it. Nothing is added anywhere yet.
fn copies(from: &Directory, kids: &ChildLists<'_>, id: NodeId, parent: NodeId) -> Result<Vec<Node>, Error> {
    let mut out = Vec::new();
    let mut queue = vec![(id, parent)];
    while let Some((old, new_parent)) = queue.pop() {
        let src = from.get(old).ok_or_else(|| Error::Invalid("no such entry".into()))?;
        let mut n = src.clone();
        n.id = NodeId::new();
        n.parent = Some(new_parent);
        if n.name.is_empty() {
            n.name = "Imported".into();
        }
        for c in kids.get(&old).into_iter().flatten() {
            queue.push((c.id, n.id));
        }
        out.push(n);
    }
    Ok(out)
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

    /// From a file named `pc .rdp`, say.
    #[test]
    fn a_name_with_spaces_around_it_is_found() {
        let mut d = Directory::new();
        let g = d.add(d.root, Kind::Group, " Lab").unwrap();
        let pc = d.add(g, Kind::Connection, "pc ").unwrap();
        for path in [d.path(pc).as_str(), "Lab/pc", "lab / PC"] {
            assert_eq!(d.find(path).unwrap(), pc, "{path:?}");
        }
        // Beside the same name without the space, each is found by its own.
        let bare = d.add(g, Kind::Connection, "pc").unwrap();
        assert_eq!((d.find("Lab/pc ").unwrap(), d.find("Lab/pc").unwrap(), d.find("Lab/ pc").unwrap()), (pc, bare, bare));
        d.remove(bare).unwrap();
        d.add(g, Kind::Connection, " pc").unwrap();
        assert!(matches!(d.find("Lab/pc"), Err(Error::Ambiguous(_))));
        assert_eq!(d.find("Lab/pc ").unwrap(), pc);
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

    /// A password JSON must escape is written as hex (no escape, so serde_json never
    /// copies it to its unwiped scratch buffer when read); others stay plain strings, and
    /// plain strings (older files) still read (review 2026-12-20 #37).
    #[test]
    fn passwords_that_need_escaping_are_written_as_hex() {
        let (mut d, _, eu, web) = sample();
        let tricky = "Pa\"ss\\wörd\n\t";
        d.get_mut(web).unwrap().server = Some(Credentials { user: "alice".into(), domain: String::new(), password: Zeroizing::new(tricky.into()) });
        d.get_mut(eu).unwrap().gateway = Some(Credentials { user: "gw".into(), domain: String::new(), password: Zeroizing::new("plain-ü".into()) });
        let json = d.to_json();
        assert_eq!(json.capacity(), json.len());
        let text = std::str::from_utf8(&json).unwrap();
        assert!(text.contains(r#""password":{"hex":"50612273735c77c3b672640a09"}"#), "{text}");
        assert!(!text.contains("Pa\\\"ss") && !text.contains(r#""hex":"Pa"#));
        assert!(text.contains(r#""password":"plain-ü""#), "{text}");
        let back = Directory::from_json(&json).unwrap();
        assert_eq!(back, d);
        assert_eq!(back.get(web).unwrap().server.as_ref().unwrap().password.capacity(), tricky.len());
        // The plain form an older file has.
        let old = text.replace(r#"{"hex":"50612273735c77c3b672640a09"}"#, r#""Pa\"ss\\wörd\n\t""#);
        assert_eq!(Directory::from_json(old.as_bytes()).unwrap(), d);
        // Damaged hex is refused, without the password in the message.
        for bad in [r#"{"hex":"506"}"#, r#"{"hex":"zz"}"#, r#"{"hex":"ff"}"#, r#"{}"#, r#"{"hex":"50","x":1}"#] {
            let text = text.replace(r#"{"hex":"50612273735c77c3b672640a09"}"#, bad);
            match Directory::from_json(text.as_bytes()) {
                Err(Error::Damaged(m)) => assert!(!m.contains("506") && !m.contains("zz"), "{m}"),
                other => panic!("{bad}: {other:?}"),
            }
        }
    }

    /// A directory with a hex password is written as format 2, which an older release
    /// (it reads 1 only, and checks the version first) calls newer, not damaged; one
    /// without stays 1, readable by every release (review 2026-12-20 #37, fix review).
    #[test]
    fn hex_passwords_are_a_newer_format() {
        let (mut d, _, eu, web) = sample();
        d.get_mut(eu).unwrap().gateway = Some(Credentials { user: "gw".into(), domain: String::new(), password: Zeroizing::new("plain".into()) });
        assert!(d.to_json().starts_with(br#"{"version":1,"#));
        d.get_mut(web).unwrap().server = Some(Credentials { user: "alice".into(), domain: String::new(), password: Zeroizing::new("a\\b".into()) });
        let json = d.to_json();
        assert!(json.starts_with(br#"{"version":2,"#));
        assert_eq!(Directory::from_json(&json).unwrap(), d);
        // The password changed back: version 1 again.
        d.get_mut(web).unwrap().server = None;
        let json = d.to_json();
        assert!(json.starts_with(br#"{"version":1,"#));
        assert_eq!(Directory::from_json(&json).unwrap(), d);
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

    #[test]
    fn the_format_number_goes_up_only_for_another_protocol() {
        use rdpfile::catalog::{Protocol, PROTOCOL_KEY};
        let version = |d: &Directory| serde_json::from_slice::<serde_json::Value>(&d.to_json()).unwrap()["version"].as_u64().unwrap();
        let (first, other) = (Protocol::default(), Protocol::ALL[1]);
        let mut d = Directory::new();
        let g = d.add(d.root, Kind::Group, "g").unwrap();
        let c = d.add(g, Kind::Connection, "c").unwrap();
        d.get_mut(c).unwrap().settings.insert("full address".into(), Value::Str("host".into()));
        assert_eq!(version(&d), 1);
        // The first protocol named outright is still every release's.
        d.get_mut(c).unwrap().settings.insert(PROTOCOL_KEY.into(), Value::Str(first.name().into()));
        assert_eq!(version(&d), 1);
        // Another protocol's connection: an older rustytsc would connect it as RDP.
        d.get_mut(c).unwrap().settings.insert(PROTOCOL_KEY.into(), Value::Str(other.name().into()));
        assert_eq!(version(&d), 3);
        let read = Directory::from_json(&d.to_json()).unwrap();
        assert_eq!((read.nodes().count(), crate::resolve::protocol(&read, c)), (3, other));
        // Named by its address alone, by a group for its new ones, or one this rustytsc
        // doesn't have: the same.
        d.get_mut(c).unwrap().settings.remove(PROTOCOL_KEY);
        assert_eq!(version(&d), 1);
        d.get_mut(c).unwrap().settings.insert("full address".into(), Value::Str(format!("{}://host", other.name())));
        assert_eq!(version(&d), 3);
        d.get_mut(c).unwrap().settings.insert("full address".into(), Value::Str("host".into()));
        d.get_mut(g).unwrap().settings.insert(PROTOCOL_KEY.into(), Value::Str(other.name().into()));
        assert_eq!(version(&d), 3);
        d.get_mut(g).unwrap().settings.insert(PROTOCOL_KEY.into(), Value::Str("spice".into()));
        assert_eq!(version(&d), 3);
        // Back to RDP alone: every release reads it again.
        d.get_mut(g).unwrap().settings.remove(PROTOCOL_KEY);
        assert_eq!(version(&d), 1);
        // A release from before the protocols says "newer", as it does for a number it
        // doesn't know; this one says so for the next.
        assert!(matches!(Directory::from_json(br#"{"version":4}"#), Err(Error::UnsupportedVersion(4))));
    }

    /// A small random source for the tests below (xorshift): no dependency, the same
    /// trees on every run.
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
    }

    /// `chain` as it was before the index: each parent found by a scan of the nodes.
    fn chain_by_scan(d: &Directory, id: NodeId) -> Vec<NodeId> {
        let find = |id: NodeId| d.nodes.iter().find(|n| n.id == id);
        let mut out = Vec::new();
        let mut at = find(id);
        while let Some(n) = at {
            out.push(n.id);
            if out.len() > d.nodes.len() {
                break;
            }
            at = n.parent.and_then(find);
        }
        out
    }

    /// `validate` as it was before: every node's chain walked from scratch.
    fn validate_by_chains(d: &Directory) -> Result<(), String> {
        let mut seen = HashSet::new();
        for n in &d.nodes {
            if !seen.insert(n.id) {
                return Err(format!("entry {} appears twice", n.id));
            }
        }
        let find = |id: NodeId| d.nodes.iter().find(|n| n.id == id);
        match find(d.root) {
            Some(r) if r.parent.is_none() && r.kind == Kind::Group => {}
            _ => return Err("no root group".into()),
        }
        for n in &d.nodes {
            if n.id != d.root && n.parent.is_none() {
                return Err(format!("{:?} has no group", n.name));
            }
            if let Some(p) = n.parent {
                match find(p) {
                    Some(g) if g.kind == Kind::Group => {}
                    Some(_) => return Err(format!("{:?} is inside a connection", n.name)),
                    None => return Err(format!("{:?} is in a group that isn't there", n.name)),
                }
            }
            if n.id != d.root && check_name(&n.name).is_err() {
                return Err(format!("{:?} isn't a usable name", n.name));
            }
            if chain_by_scan(d, n.id).last() != Some(&d.root) {
                return Err(format!("{:?} is in a loop of groups", n.name));
            }
        }
        Ok(())
    }

    /// A tree of `n` nodes as a file may hold one: mostly sound, but with loops, missing
    /// parents, entries inside connections, bad names and repeated ids mixed in.
    fn crafted(rng: &mut Rng, n: usize) -> Directory {
        let ids: Vec<NodeId> = (0..n).map(|_| NodeId::new()).collect();
        let mut nodes = Vec::new();
        let mut groups = Vec::new();
        for i in 0..n {
            let id = if i > 0 && rng.below(150) == 0 { ids[rng.below(i)] } else { ids[i] };
            let parent = match (i, rng.below(100)) {
                (0, 0..=3) => Some(ids[rng.below(n)]),
                (0, _) => None,
                (_, 0) => None,
                (_, 1) => Some(NodeId::new()),
                // Anywhere, loops included.
                (_, 2..=6) => Some(ids[rng.below(n)]),
                // A group above it, mostly: a sound tree.
                (_, 7..=16) => Some(ids[rng.below(i)]),
                _ => Some(ids[groups[rng.below(groups.len())]]),
            };
            let kind = match (i, rng.below(100)) {
                (0, 0..=3) => Kind::Connection,
                (0, _) => Kind::Group,
                (_, 0..=24) => Kind::Connection,
                _ => Kind::Group,
            };
            if kind == Kind::Group || groups.is_empty() {
                groups.push(i);
            }
            let name = match rng.below(150) {
                0 => String::new(),
                1 => "a/b".into(),
                _ => format!("n{i}"),
            };
            let mut node = Node::new(parent, kind, &name);
            node.id = id;
            nodes.push(node);
        }
        let mut d = Directory { version: VERSION, root: ids[0], nodes, at: HashMap::new(), foreign: false };
        d.reindex();
        d
    }

    /// `get` finds what a scan finds, and the index holds every node where it is.
    fn assert_indexed(d: &Directory) {
        for (i, n) in d.nodes.iter().enumerate() {
            assert_eq!(d.at.get(&n.id), Some(&i), "the index lost {}", n.id);
            assert!(std::ptr::eq(d.get(n.id).unwrap(), n));
        }
        assert_eq!(d.at.len(), d.nodes.len());
        assert!(d.get(NodeId::new()).is_none());
    }

    /// The checks, `under` and `remove` with the index give what the chain walks gave,
    /// on hundreds of trees, damaged ones included.
    #[test]
    fn the_one_pass_checks_agree_with_walking_every_chain() {
        let mut rng = Rng(0x5eed_1234_abcd_0001);
        let mut sound = 0;
        for round in 0..600 {
            let d = crafted(&mut rng, 1 + round % 40);
            let ours = d.validate().map_err(|e| match e {
                Error::Damaged(m) => m,
                other => panic!("{other:?}"),
            });
            assert_eq!(ours, validate_by_chains(&d), "round {round}: {d:?}");
            sound += usize::from(ours.is_ok());
            let chains: Vec<(NodeId, Vec<NodeId>)> = d.nodes.iter().map(|n| (n.id, chain_by_scan(&d, n.id))).collect();
            let mut targets: Vec<NodeId> = d.nodes.iter().map(|n| n.id).collect();
            targets.push(NodeId::new());
            for t in targets {
                let by_chains: HashSet<NodeId> = chains.iter().filter(|(_, c)| c.contains(&t)).map(|(x, _)| *x).collect();
                assert_eq!(d.under(t), by_chains, "round {round}");
                if t != d.root {
                    let mut removed = d.clone();
                    removed.remove(t).unwrap();
                    let left: Vec<NodeId> = d.nodes.iter().map(|n| n.id).filter(|x| !by_chains.contains(x)).collect();
                    assert_eq!(removed.nodes.iter().map(|n| n.id).collect::<Vec<_>>(), left);
                    assert!(removed.nodes.iter().all(|n| removed.get(n.id).is_some_and(|g| g.id == n.id)));
                }
            }
        }
        assert!(sound > 50, "only {sound} sound trees: the generator should make more");
    }

    /// A crafted file holding a chain of 20,000 groups: once about N³/2 steps to check
    /// (it never finished), now read, walked, copied and removed at once, with the same
    /// answers.
    #[test]
    fn a_very_deep_chain_of_groups_is_read_in_one_pass() {
        const N: usize = 20_000;
        let ids: Vec<NodeId> = (0..=N).map(|_| NodeId::new()).collect();
        let file = |looped: bool| {
            let mut json = format!(r#"{{"version":1,"root":"{}","nodes":[{{"id":"{}","parent":null,"kind":"group","name":""}}"#, ids[0], ids[0]);
            for i in 1..=N {
                // Looped: the middle group's parent is the deepest one.
                let parent = if looped && i == N / 2 { ids[N] } else { ids[i - 1] };
                json += &format!(r#",{{"id":"{}","parent":"{parent}","kind":"group","name":"g{i}"}}"#, ids[i]);
            }
            json + "]}"
        };
        let d = Directory::from_json(file(false).as_bytes()).unwrap();
        assert_indexed(&d);
        assert_eq!(d.chain(ids[N]).len(), N + 1);
        assert!(d.path(ids[N]).ends_with("/g19999/g20000"));
        assert_eq!(d.under(ids[1]).len(), N);
        assert_eq!(d.under(ids[N - 9]).len(), 10);
        match Directory::from_json(file(true).as_bytes()) {
            Err(Error::Damaged(m)) => assert_eq!(m, format!("{:?} is in a loop of groups", format!("g{}", N / 2))),
            other => panic!("{other:?}"),
        }
        // A deep copy and a removal.
        let mut e = d.clone();
        let copy = e.duplicate(ids[N - 99]).unwrap();
        assert_eq!(e.under(copy).len(), 100);
        assert_eq!(e.path(copy), e.path(ids[N - 99]));
        e.validate().unwrap();
        assert_indexed(&e);
        e.remove(ids[1]).unwrap();
        assert_eq!(e.nodes().count(), 1);
        assert_indexed(&e);
    }

    /// `copy_subtree` as it was: a whole copy of the source passed in, and a scan of it
    /// for each node's children.
    fn copy_by_clone(to: &mut Directory, from: Directory, id: NodeId, parent: NodeId) -> NodeId {
        let mut queue = vec![(id, parent)];
        let mut top = None;
        while let Some((old, new_parent)) = queue.pop() {
            let mut n = from.get(old).unwrap().clone();
            n.id = NodeId::new();
            n.parent = Some(new_parent);
            if n.name.is_empty() {
                n.name = "Imported".into();
            }
            top.get_or_insert(n.id);
            for c in from.children(old) {
                queue.push((c.id, n.id));
            }
            to.push(n);
        }
        let top = top.unwrap();
        let order = to.children(parent).iter().filter(|n| n.id != top).map(|n| n.order + 1).max().unwrap_or(0);
        to.get_mut(top).unwrap().order = order;
        top
    }

    /// A directory with its ids replaced by positions: two copies made with different
    /// fresh ids compare equal when they hold the same nodes in the same places.
    type Shape = Vec<(Option<usize>, Kind, String, u32, BTreeMap<String, Value>)>;

    fn shape(d: &Directory) -> Shape {
        let pos = |id: Option<NodeId>| id.and_then(|id| d.nodes.iter().position(|n| n.id == id));
        d.nodes.iter().map(|n| (pos(n.parent), n.kind, n.name.clone(), n.order, n.settings.clone())).collect()
    }

    /// A sound random tree, with siblings sharing positions and names (the order then
    /// falls back on how the nodes are stored, which a copy must keep).
    fn sound(rng: &mut Rng, n: usize) -> Directory {
        let mut d = Directory::new();
        let mut groups = vec![d.root];
        for i in 0..n {
            let parent = groups[rng.below(groups.len())];
            let kind = if rng.below(3) == 0 { Kind::Group } else { Kind::Connection };
            let id = d.add(parent, kind, &format!("e{}", rng.below(4))).unwrap();
            let node = d.get_mut(id).unwrap();
            node.order = rng.below(3) as u32;
            node.settings.insert("full address".into(), Value::Str(format!("pc{i}")));
            if kind == Kind::Group {
                groups.push(id);
            }
        }
        d.validate().unwrap();
        d
    }

    #[test]
    fn copies_and_duplicates_come_out_as_before() {
        let mut rng = Rng(0x0dd_ba11_c0ff_ee42);
        for round in 0..200 {
            let src = sound(&mut rng, 1 + round % 30);
            let mut dst = sound(&mut rng, round % 7);
            let ids: Vec<NodeId> = src.nodes().map(|n| n.id).filter(|id| *id != src.root).collect();
            let Some(&id) = ids.get(rng.below(ids.len().max(1))) else { continue };
            // Into another directory.
            let mut before = dst.clone();
            let parent = dst.root;
            copy_by_clone(&mut before, src.clone(), id, parent);
            dst.copy_subtree(&src, id, parent).unwrap();
            assert_eq!(shape(&dst), shape(&before), "round {round}");
            assert_indexed(&dst);
            // Within one.
            let mut before = src.clone();
            let parent = src.get(id).unwrap().parent.unwrap();
            let copy = copy_by_clone(&mut before, src.clone(), id, parent);
            let index = before.children(parent).iter().position(|n| n.id == id).map_or(usize::MAX, |i| i + 1);
            before.move_to(copy, parent, index).unwrap();
            let mut after = src.clone();
            after.duplicate(id).unwrap();
            assert_eq!(shape(&after), shape(&before), "round {round}");
            after.validate().unwrap();
            assert_indexed(&after);
        }
        // A copy of an entry that isn't there changes nothing.
        let mut d = Directory::new();
        let root = d.root;
        assert!(d.copy_subtree(&Directory::new(), NodeId::new(), root).is_err());
        assert_eq!(d.nodes().count(), 1);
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

    /// A crafted position of u32::MAX neither overflows nor puts the next entry first:
    /// it goes last, after the others renumbered in their order (review 2026-12-20 #38).
    #[test]
    fn the_largest_position_still_adds_at_the_end() {
        let (mut d, prod, eu, _) = sample();
        let z = d.add(prod, Kind::Connection, "a-last").unwrap();
        d.get_mut(z).unwrap().order = u32::MAX;
        let d = Directory::from_json(&d.to_json()).unwrap();
        let mut e = d.clone();
        e.add(prod, Kind::Connection, "0-new").unwrap();
        let names = |d: &Directory, g| d.children(g).iter().map(|n| n.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&e, prod), ["EU", "a-last", "0-new"]);
        // A copy placed after them, too.
        let mut e = d.clone();
        let copy = e.copy_subtree(&d, eu, prod).unwrap();
        assert_eq!(e.children(prod).last().unwrap().id, copy);
        assert_eq!(names(&e, prod)[..2], ["EU", "a-last"]);
    }

    /// Setting keys come out of a file trimmed and in lower case; of two spellings of
    /// one key, the canonical one wins. An entry's own key in another case no longer
    /// loses to the same key above it (review 2026-12-20 #39).
    #[test]
    fn setting_keys_are_canonical_once_read() {
        let root = NodeId::new();
        let c = NodeId::new();
        let json = format!(
            r#"{{"version":1,"root":"{root}","nodes":[{{"id":"{root}","parent":null,"kind":"group","name":"","settings":{{"full address":"b"}}}},{{"id":"{c}","parent":"{root}","kind":"connection","name":"pc","settings":{{"Full Address":"a"," Use Multimon\u00a0":1,"audiomode":2,"AudioMode":1}}}}]}}"#
        );
        let d = Directory::from_json(json.as_bytes()).unwrap();
        let n = d.get(c).unwrap();
        assert_eq!(n.settings.keys().map(String::as_str).collect::<Vec<_>>(), ["audiomode", "full address", "use multimon"]);
        assert_eq!(n.settings.get("audiomode"), Some(&Value::Int(2)));
        assert_eq!(crate::resolve::to_rdp(&d, c).get_str("full address"), Some("a"));
        assert_eq!(crate::resolve::setting(&d, c, "full address").map(|s| s.0), Some(Value::Str("a".into())));
    }
}
