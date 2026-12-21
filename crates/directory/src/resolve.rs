//! Inheritance: what a connection really gets. A setting comes from the nearest node
//! that sets it (the connection, then its groups, then the root, the directory's
//! defaults), else from the catalog's default. Credentials resolve the same way, the
//! computer's and the gateway's apart.

use std::collections::BTreeMap;

use rdpfile::RdpFile;

use crate::tree::{Credentials, Directory, NodeId, Value};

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

/// One setting's effective value for `id`, and where it comes from. `None` when no node
/// sets it and the catalog has no default for it (an unknown key).
pub fn setting(dir: &Directory, id: NodeId, key: &str) -> Option<(Value, Origin)> {
    let key = key.trim().to_ascii_lowercase();
    for n in dir.chain(id) {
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
/// (catalog defaults left out).
pub fn settings(dir: &Directory, id: NodeId) -> BTreeMap<String, (Value, Origin)> {
    let mut out = BTreeMap::new();
    for n in dir.chain(id) {
        for (k, v) in &n.settings {
            out.entry(k.clone()).or_insert_with(|| (v.clone(), if n.id == id { Origin::Here } else { Origin::From(n.id) }));
        }
    }
    out
}

/// The account `id` signs in with, and where it comes from.
pub fn credentials(dir: &Directory, id: NodeId, which: Account) -> Option<(&Credentials, Origin)> {
    dir.chain(id).into_iter().find_map(|n| {
        let c = match which {
            Account::Server => n.server.as_ref(),
            Account::Gateway => n.gateway.as_ref(),
        }?;
        Some((c, if n.id == id { Origin::Here } else { Origin::From(n.id) }))
    })
}

/// The `.rdp` file a session gets for `id`: every setting the chain sets (the catalog's
/// defaults are the session's own), and the computer's user name and domain. No
/// password: that goes over the prompt socket. No signature either: one a directory
/// imported before it left them out covers a file the entry no longer is.
pub fn to_rdp(dir: &Directory, id: NodeId) -> RdpFile {
    let mut f = RdpFile::new();
    let signed = |k: &str| k.eq_ignore_ascii_case("signature") || k.eq_ignore_ascii_case("signscope");
    for (k, (v, _)) in settings(dir, id).into_iter().filter(|(k, (v, _))| writable(k, v) && !signed(k.trim())) {
        f.set(&k, v.to_rdp());
    }
    if let Some((c, _)) = credentials(dir, id, Account::Server) {
        if !c.user.is_empty() && one_line(&c.user) {
            f.set_str("username", &c.user);
        }
        if !c.domain.is_empty() && one_line(&c.domain) {
            f.set_str("domain", &c.domain);
        }
    }
    f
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
