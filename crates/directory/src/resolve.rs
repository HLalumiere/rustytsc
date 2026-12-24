//! Inheritance: what a connection really gets. A setting comes from the nearest node
//! that sets it (the connection, then its groups, then the root, the directory's
//! defaults), else from the catalog's default. Credentials resolve the same way, the
//! computer's and the gateway's apart.
//!
//! The protocol is the exception: a connection's is its own, never a group's, so moving
//! it changes nothing about what it is. A group's is what its new connections start as
//! ([`Directory::add_new`]). And a setting that only another protocol has (a group may
//! hold connections of several) isn't given to a connection.

use std::collections::BTreeMap;

use rdpfile::catalog::{self, Protocol, PROTOCOL_KEY};
use rdpfile::RdpFile;

use crate::tree::{Credentials, Directory, Kind, Node, NodeId, Value};

/// Where a value comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The node itself sets it.
    Here,
    /// A group above it (the root included) sets it.
    From(NodeId),
    /// No node sets it: the catalog's default.
    Default,
}

/// Which account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Account {
    Server,
    Gateway,
}

/// The protocol `n`'s own settings name, as a file with them would
/// ([`Protocol::of_file`]): its key, else (`address`: a connection's) what its address
/// begins with. `None` when they name none.
pub(crate) fn named(n: &Node, address: bool) -> Option<Protocol> {
    let text = |k: &str| match n.settings.get(k) {
        Some(Value::Str(s)) => Some(s.trim()).filter(|s| !s.is_empty()),
        _ => None,
    };
    match text(PROTOCOL_KEY) {
        Some(name) => Some(Protocol::from_name(name).unwrap_or_default()),
        None => text("full address").filter(|_| address).and_then(|a| Protocol::of_address(a).0),
    }
}

/// The protocol of `id`. A connection's is its own: what it names itself, else the
/// first one (RDP), whatever its groups say. A group's is what its new connections start
/// as: the nearest group's that names one.
pub fn protocol(dir: &Directory, id: NodeId) -> Protocol {
    let chain = dir.chain(id);
    match chain.first() {
        Some(n) if n.kind == Kind::Connection => named(n, true).unwrap_or_default(),
        _ => chain.iter().find_map(|n| named(n, false)).unwrap_or_default(),
    }
}

/// Whether `n` holds what a rustytsc from before the protocols would get wrong (it
/// would connect it, or what is in it, as RDP): a protocol named that isn't the first.
/// The directory's format number says so ([`crate::tree::VERSION`]).
pub(crate) fn other_protocol(n: &Node) -> bool {
    let unknown = matches!(n.settings.get(PROTOCOL_KEY), Some(Value::Str(s)) if !s.trim().is_empty() && Protocol::from_name(s).is_none());
    unknown || named(n, n.kind == Kind::Connection).is_some_and(|p| p != Protocol::default())
}

/// The protocol of `id` when it is a connection: what decides which of its groups'
/// settings reach it.
fn connection(dir: &Directory, id: NodeId) -> Option<Protocol> {
    dir.get(id).filter(|n| n.kind == Kind::Connection).map(|n| named(n, true).unwrap_or_default())
}

/// Whether a group gives `key` to a connection of `protocol` in it: never the protocol
/// itself, nor (unless `every`) a setting the catalog says `protocol` doesn't have.
pub(crate) fn given(key: &str, protocol: Protocol, every: bool) -> bool {
    key != PROTOCOL_KEY && (every || catalog::find(key).is_none_or(|s| s.applies_to(protocol)))
}

/// One setting's effective value for `id`, and where it comes from. `None` when no node
/// sets it and the catalog has no default for it (an unknown key).
pub fn setting(dir: &Directory, id: NodeId, key: &str) -> Option<(Value, Origin)> {
    let key = crate::tree::canonical_key(key);
    let connection = connection(dir, id);
    for n in dir.chain(id) {
        if n.id != id && connection.is_some_and(|p| !given(&key, p, false)) {
            break;
        }
        if let Some(v) = n.settings.get(&key) {
            return Some((v.clone(), if n.id == id { Origin::Here } else { Origin::From(n.id) }));
        }
    }
    let d = rdpfile::catalog::find(&key)?;
    Some((
        match d.default {
            rdpfile::catalog::Default::Int(i) => Value::Int(i),
            rdpfile::catalog::Default::Str(s) => Value::Str(s.into()),
        },
        Origin::Default,
    ))
}

/// Every setting some node in `id`'s chain sets, with its effective value and origin
/// (catalog defaults left out). A connection gets from its groups only what its
/// protocol has.
pub fn settings(dir: &Directory, id: NodeId) -> BTreeMap<String, (Value, Origin)> {
    gathered(dir, id, false)
}

/// [`settings`]; `every`: with the settings of other protocols a connection's groups
/// set too (never their protocol).
fn gathered(dir: &Directory, id: NodeId, every: bool) -> BTreeMap<String, (Value, Origin)> {
    let connection = connection(dir, id);
    let mut out = BTreeMap::new();
    for n in dir.chain(id) {
        for (k, v) in &n.settings {
            if n.id != id && connection.is_some_and(|p| !given(k, p, every)) {
                continue;
            }
            out.entry(k.clone()).or_insert_with(|| (v.clone(), if n.id == id { Origin::Here } else { Origin::From(n.id) }));
        }
    }
    out
}

/// The account `id` signs in with, and where it comes from: its own, else that of the
/// nearest group that has one. A connection takes a group's only when the group is of
/// the connection's protocol ([`protocol`]): an account is for the kind of computer its
/// group holds, and its password never goes to a server of another kind, which may
/// guard it less well (a Windows account's, to a VNC server on a connection that isn't
/// encrypted).
pub fn credentials(dir: &Directory, id: NodeId, which: Account) -> Option<(&Credentials, Origin)> {
    account(dir, id, which, true)
}

/// [`credentials`] without `id`'s own account: what it would sign in with if it had
/// none, for its editor to name.
pub fn credentials_above(dir: &Directory, id: NodeId, which: Account) -> Option<(&Credentials, Origin)> {
    account(dir, id, which, false)
}

fn account(dir: &Directory, id: NodeId, which: Account, own: bool) -> Option<(&Credentials, Origin)> {
    let of = connection(dir, id);
    let chain = dir.chain(id);
    chain.iter().enumerate().find_map(|(i, n)| {
        let c = match which {
            Account::Server => n.server.as_ref(),
            Account::Gateway => n.gateway.as_ref(),
        }?;
        if n.id == id {
            return own.then_some((c, Origin::Here));
        }
        let group = chain[i..].iter().find_map(|g| named(g, false)).unwrap_or_default();
        of.is_none_or(|p| p == group).then_some((c, Origin::From(n.id)))
    })
}

/// The `.rdp` file a session gets for `id`: every setting the chain sets (the catalog's
/// defaults are the session's own), and the computer's user name and domain. No
/// password: that goes over the prompt socket. No signature either: one a directory
/// imported before it left them out covers a file the entry no longer is.
pub fn to_rdp(dir: &Directory, id: NodeId) -> RdpFile {
    file(dir, id, false)
}

/// [`to_rdp`] for `id`'s editor: with the settings of other protocols its groups set
/// too, so the rows show what it would get as one of those, and choosing another
/// protocol there loses nothing.
pub fn editable(dir: &Directory, id: NodeId) -> RdpFile {
    file(dir, id, true)
}

/// What `id` gets from the groups above it, as [`editable`] has it: what its editor
/// compares its settings with, to keep those it sets itself. Nothing for the root; no
/// protocol for a connection, whose own it always is, and only an account it would sign in
/// with ([`credentials_above`]).
pub fn inherited(dir: &Directory, id: NodeId) -> RdpFile {
    let Some((n, parent)) = dir.get(id).and_then(|n| Some((n, n.parent?))) else { return RdpFile::new() };
    let mut f = settings_file(dir, parent, true);
    if n.kind == Kind::Connection {
        f.remove(PROTOCOL_KEY);
    }
    set_account(&mut f, credentials_above(dir, id, Account::Server));
    f
}

fn file(dir: &Directory, id: NodeId, every: bool) -> RdpFile {
    let mut f = settings_file(dir, id, every);
    set_account(&mut f, credentials(dir, id, Account::Server));
    f
}

/// The settings `id`'s chain sets, as an `.rdp` file, without an account.
fn settings_file(dir: &Directory, id: NodeId, every: bool) -> RdpFile {
    let mut f = RdpFile::new();
    let signed = |k: &str| k.eq_ignore_ascii_case("signature") || k.eq_ignore_ascii_case("signscope");
    for (k, (v, _)) in gathered(dir, id, every).into_iter().filter(|(k, (v, _))| writable(k, v) && !signed(k.trim())) {
        f.set(&k, v.to_rdp());
    }
    f
}

/// Write an account's user name and domain (never its password) into `f`.
fn set_account(f: &mut RdpFile, account: Option<(&Credentials, Origin)>) {
    let Some((c, _)) = account else { return };
    if !c.user.is_empty() && one_line(&c.user) {
        f.set_str("username", &c.user);
    }
    if !c.domain.is_empty() && one_line(&c.domain) {
        f.set_str("domain", &c.domain);
    }
}

/// Whether a setting goes into an `.rdp` file as one entry: a key read as one (none
/// of ':', '/' first or control characters) and a value on one line. A directory from
/// someone else could hold others, which would add lines of their own.
pub fn writable(key: &str, v: &Value) -> bool {
    !key.trim().is_empty() && !key.contains(':') && !key.trim_start().starts_with('/') && one_line(key) && !matches!(v, Value::Str(s) if !one_line(s))
}

fn one_line(s: &str) -> bool {
    !s.chars().any(|c| c.is_control() && c != '\t')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::Kind;
    use zeroize::Zeroizing;

    fn creds(user: &str, pw: &str) -> Credentials {
        Credentials { user: user.into(), domain: String::new(), password: Zeroizing::new(pw.into()) }
    }

    /// root (defaults) > Production > EU > web01
    fn tree() -> (Directory, NodeId, NodeId, NodeId) {
        let mut d = Directory::new();
        let prod = d.add(d.root, Kind::Group, "Production").unwrap();
        let eu = d.add(prod, Kind::Group, "EU").unwrap();
        let web = d.add(eu, Kind::Connection, "web01").unwrap();
        let root = d.root;
        d.get_mut(root).unwrap().settings.insert("redirectclipboard".into(), Value::Int(0));
        d.get_mut(prod).unwrap().settings.insert("gatewayhostname".into(), Value::Str("rdgw.example.com".into()));
        d.get_mut(eu).unwrap().settings.insert("gatewayhostname".into(), Value::Str("rdgw-eu.example.com".into()));
        d.get_mut(web).unwrap().settings.insert("full address".into(), Value::Str("web01.example.com".into()));
        (d, prod, eu, web)
    }

    #[test]
    fn the_nearest_setting_wins() {
        let (d, prod, eu, web) = tree();
        assert_eq!(setting(&d, web, "full address"), Some((Value::Str("web01.example.com".into()), Origin::Here)));
        assert_eq!(setting(&d, web, "gatewayhostname"), Some((Value::Str("rdgw-eu.example.com".into()), Origin::From(eu))));
        assert_eq!(setting(&d, prod, "gatewayhostname"), Some((Value::Str("rdgw.example.com".into()), Origin::Here)));
        assert_eq!(setting(&d, web, "RedirectClipboard"), Some((Value::Int(0), Origin::From(d.root))));
    }

    #[test]
    fn a_connections_protocol_is_its_own() {
        let (mut d, prod, eu, web) = tree();
        let (first, other) = (Protocol::default(), Protocol::ALL[1]);
        let name = |p: Protocol| Value::Str(p.name().into());
        // The group's is what its new connections start as, a group below it too.
        d.get_mut(prod).unwrap().settings.insert(PROTOCOL_KEY.into(), name(other));
        assert_eq!((protocol(&d, prod), protocol(&d, eu), protocol(&d, d.root)), (other, other, first));
        assert_eq!(setting(&d, eu, PROTOCOL_KEY), Some((name(other), Origin::From(prod))));
        // Not what the connection already there is.
        assert_eq!(protocol(&d, web), first);
        assert_eq!(setting(&d, web, PROTOCOL_KEY), Some((name(first), Origin::Default)));
        assert!(!settings(&d, web).contains_key(PROTOCOL_KEY) && to_rdp(&d, web).get(PROTOCOL_KEY).is_none() && editable(&d, web).get(PROTOCOL_KEY).is_none());
        assert_eq!(Protocol::of_file(&to_rdp(&d, web)), first);
        // A new one starts as the group's, and keeps it wherever it goes.
        let new = d.add_new(eu, Kind::Connection, "new").unwrap();
        assert_eq!((protocol(&d, new), setting(&d, new, PROTOCOL_KEY)), (other, Some((name(other), Origin::Here))));
        d.move_to(new, d.root, 0).unwrap();
        assert_eq!((protocol(&d, new), Protocol::of_file(&to_rdp(&d, new))), (other, other));
        d.move_to(web, prod, 0).unwrap();
        assert_eq!(protocol(&d, web), first);
        // A new group names none (it takes its group's), and a new connection where no
        // group names one is the first.
        let g = d.add_new(prod, Kind::Group, "g").unwrap();
        assert!(d.get(g).unwrap().settings.is_empty());
        let plain = d.add_new(d.root, Kind::Connection, "plain").unwrap();
        assert!(d.get(plain).unwrap().settings.is_empty());
        // An address that begins with a protocol's name says it too, for a connection.
        d.get_mut(plain).unwrap().settings.insert("full address".into(), Value::Str(format!("{}://host", other.name())));
        assert_eq!(protocol(&d, plain), other);
        // What the editor compares a connection with has no protocol; a group's has.
        assert!(inherited(&d, web).get(PROTOCOL_KEY).is_none());
        assert_eq!(inherited(&d, eu).get_str(PROTOCOL_KEY), Some(other.name()));
        assert_eq!(inherited(&d, d.root).to_text(), "");
    }

    #[test]
    fn a_protocols_settings_reach_only_its_connections() {
        let (mut d, prod, eu, web) = tree();
        let other = Protocol::ALL[1];
        // One only the other protocol has, one both have, one only the first has (the
        // gateway, in `tree`), and one the catalog doesn't know.
        let only_other = catalog::SETTINGS.iter().find(|s| s.applies_to(other) && !s.applies_to(Protocol::default())).unwrap().key;
        for (k, v) in [(only_other, Value::Int(1)), ("rustytsc title", Value::Str("Shop".into())), ("some future key", Value::Int(7))] {
            d.get_mut(prod).unwrap().settings.insert(k.into(), v);
        }
        let vnc = d.add(eu, Kind::Connection, "screen").unwrap();
        let n = d.get_mut(vnc).unwrap();
        n.settings.insert(PROTOCOL_KEY.into(), Value::Str(other.name().into()));
        n.settings.insert("full address".into(), Value::Str("screen.example.com".into()));
        let (first, second) = (to_rdp(&d, web), to_rdp(&d, vnc));
        assert_eq!((first.get_str("gatewayhostname"), first.get(only_other).is_some(), first.get_str("rustytsc title"), first.get_int("some future key")), (Some("rdgw-eu.example.com"), false, Some("Shop"), Some(7)));
        assert_eq!((second.get("gatewayhostname").is_some(), second.get_int(only_other), second.get_str("rustytsc title"), second.get_int("some future key")), (false, Some(1), Some("Shop"), Some(7)));
        assert_eq!(setting(&d, vnc, "gatewayhostname"), Some((Value::Str(String::new()), Origin::Default)));
        assert_eq!(setting(&d, vnc, only_other), Some((Value::Int(1), Origin::From(prod))));
        assert!(!settings(&d, web).contains_key(only_other) && !settings(&d, vnc).contains_key("gatewayhostname"));
        // The editor's file has them all, so choosing the other protocol there shows
        // what the groups give for it; a group has them all anyway.
        assert_eq!((editable(&d, web).get_int(only_other), editable(&d, vnc).get_str("gatewayhostname")), (Some(1), Some("rdgw-eu.example.com")));
        assert_eq!((inherited(&d, vnc).get_str("gatewayhostname"), inherited(&d, vnc).get_int(only_other)), (Some("rdgw-eu.example.com"), Some(1)));
        assert_eq!(to_rdp(&d, eu).get_int(only_other), Some(1));
        // What the connection sets itself stays, whatever its protocol.
        d.get_mut(vnc).unwrap().settings.insert("gatewayhostname".into(), Value::Str("own".into()));
        assert_eq!(to_rdp(&d, vnc).get_str("gatewayhostname"), Some("own"));
    }

    #[test]
    fn unset_settings_fall_back_to_the_catalog() {
        let (d, _, _, web) = tree();
        assert_eq!(setting(&d, web, "screen mode id"), Some((Value::Int(2), Origin::Default)));
        assert_eq!(setting(&d, web, "not a key"), None);
    }

    #[test]
    fn moving_changes_what_is_inherited() {
        let (mut d, prod, _, web) = tree();
        d.move_to(web, prod, 0).unwrap();
        assert_eq!(setting(&d, web, "gatewayhostname").unwrap().1, Origin::From(prod));
        d.move_to(web, d.root, 0).unwrap();
        assert_eq!(setting(&d, web, "gatewayhostname"), Some((Value::Str(String::new()), Origin::Default)));
    }

    #[test]
    fn a_groups_account_is_for_its_own_protocols_connections() {
        let other = Protocol::ALL[1];
        let (mut d, prod, eu, web) = tree();
        let root = d.root;
        // root (the first protocol's, account A) > Production (the other's, account P) > EU > web01.
        d.get_mut(root).unwrap().server = Some(creds("A", "a"));
        d.get_mut(prod).unwrap().server = Some(creds("P", "p"));
        d.get_mut(prod).unwrap().gateway = Some(creds("G", "g"));
        d.get_mut(prod).unwrap().settings.insert(PROTOCOL_KEY.into(), Value::Str(other.name().into()));
        let wall = d.add(eu, Kind::Connection, "wall").unwrap();
        d.get_mut(wall).unwrap().settings.insert(PROTOCOL_KEY.into(), Value::Str(other.name().into()));
        let who = |d: &Directory, id, which| credentials(d, id, which).map(|(c, o)| (c.user.clone(), o));
        // web01 is of the first protocol: Production's accounts pass it by, the root's reaches it.
        assert_eq!(who(&d, web, Account::Server), Some(("A".into(), Origin::From(root))));
        assert_eq!(who(&d, web, Account::Gateway), None);
        assert_eq!(to_rdp(&d, web).get_str("username"), Some("A"));
        // wall is of Production's: it takes Production's, through EU, which names none.
        assert_eq!(who(&d, wall, Account::Server), Some(("P".into(), Origin::From(prod))));
        assert_eq!(who(&d, wall, Account::Gateway), Some(("G".into(), Origin::From(prod))));
        // Without Production's, the root's is not for it: it has none, and is asked.
        d.get_mut(prod).unwrap().server = None;
        assert_eq!(who(&d, wall, Account::Server), None);
        assert_eq!(to_rdp(&d, wall).get_str("username"), None);
        // Its own is its own whatever its groups are; above it there is still none.
        d.get_mut(wall).unwrap().server = Some(creds("W", "w"));
        assert_eq!(who(&d, wall, Account::Server), Some(("W".into(), Origin::Here)));
        assert_eq!(credentials_above(&d, wall, Account::Server), None);
        assert_eq!(credentials_above(&d, web, Account::Server).map(|(c, o)| (c.user.clone(), o)), Some(("A".into(), Origin::From(root))));
        // What its editor starts from says the same: a user name typed there that happens to
        // be the other protocol's account's is the entry's own.
        assert_eq!((inherited(&d, wall).get_str("username"), inherited(&d, web).get_str("username"), inherited(&d, eu).get_str("username")), (None, Some("A"), Some("A")));
        // A group is shown the nearest account above it, whatever its protocol.
        assert_eq!(who(&d, eu, Account::Gateway), Some(("G".into(), Origin::From(prod))));
        assert_eq!(who(&d, eu, Account::Server), Some(("A".into(), Origin::From(root))));
    }

    #[test]
    fn credentials_resolve_per_account() {
        let (mut d, prod, eu, web) = tree();
        d.get_mut(prod).unwrap().server = Some(creds("PROD\\admin", "a"));
        d.get_mut(eu).unwrap().gateway = Some(creds("gwuser", "g"));
        let (c, o) = credentials(&d, web, Account::Server).unwrap();
        assert_eq!((c.user.as_str(), o), ("PROD\\admin", Origin::From(prod)));
        let (c, o) = credentials(&d, web, Account::Gateway).unwrap();
        assert_eq!((c.user.as_str(), o), ("gwuser", Origin::From(eu)));
        d.get_mut(web).unwrap().server = Some(creds("alice", ""));
        assert_eq!(credentials(&d, web, Account::Server).unwrap().1, Origin::Here);
        assert!(credentials(&d, prod, Account::Gateway).is_none());
    }

    #[test]
    fn the_session_file_has_settings_and_user_but_no_password() {
        let (mut d, prod, _, web) = tree();
        d.get_mut(prod).unwrap().server = Some(Credentials { user: "alice".into(), domain: "EXAMPLE".into(), password: Zeroizing::new("s3cret".into()) });
        let f = to_rdp(&d, web);
        assert_eq!(f.get_str("full address"), Some("web01.example.com"));
        assert_eq!(f.get_str("gatewayhostname"), Some("rdgw-eu.example.com"));
        assert_eq!(f.get_int("redirectclipboard"), Some(0));
        assert_eq!(f.get_str("username"), Some("alice"));
        assert_eq!(f.get_str("domain"), Some("EXAMPLE"));
        assert!(!f.to_text().contains("s3cret"));
        assert!(f.get("screen mode id").is_none(), "defaults are the session's own");
    }

    #[test]
    fn settings_that_would_add_lines_stay_out() {
        let (mut d, _, _, web) = tree();
        let n = d.get_mut(web).unwrap();
        n.settings.insert("alternate shell".into(), Value::Str("x\r\nauthentication level:i:0".into()));
        n.settings.insert("drivestoredirect:s:*\r\nx".into(), Value::Int(1));
        n.settings.insert("/v:evil".into(), Value::Int(1));
        n.settings.insert("a:b".into(), Value::Int(1));
        n.server = Some(creds("bob\nauthentication level:i:0", ""));
        let text = to_rdp(&d, web).to_text();
        assert!(!text.contains("authentication level") && !text.contains("drivestoredirect") && !text.contains("evil") && !text.contains("a:b"), "{text}");
        assert!(text.contains("full address:s:web01.example.com"));
        assert!(writable("alternate shell", &Value::Str("C:\\Program Files\tx.exe".into())));
    }

    /// Every node of random trees resolves to what a slow walk finds.
    #[test]
    fn random_trees_resolve_like_a_plain_walk() {
        let mut seed = 0x9e3779b97f4a7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let keys = ["full address", "gatewayhostname", "use multimon", "audiomode"];
        for _ in 0..50 {
            let mut d = Directory::new();
            let mut groups = vec![d.root];
            let mut all = vec![d.root];
            for i in 0..30 {
                let parent = groups[(next() % groups.len() as u64) as usize];
                let group = next() % 3 == 0;
                let id = d.add(parent, if group { Kind::Group } else { Kind::Connection }, &format!("n{i}")).unwrap();
                if group {
                    groups.push(id);
                }
                all.push(id);
                if next() % 2 == 0 {
                    let k = keys[(next() % keys.len() as u64) as usize];
                    d.get_mut(id).unwrap().settings.insert(k.into(), Value::Int(i));
                }
            }
            for &id in &all {
                for k in keys {
                    let mut expect = None;
                    let mut at = Some(id);
                    while let Some(n) = at.and_then(|a| d.get(a)) {
                        if let Some(v) = n.settings.get(k) {
                            expect = Some(v.clone());
                            break;
                        }
                        at = n.parent;
                    }
                    let got = setting(&d, id, k).unwrap();
                    match expect {
                        Some(v) => assert_eq!(got.0, v),
                        None => assert_eq!(got.1, Origin::Default),
                    }
                }
            }
        }
    }
}
