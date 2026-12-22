//! Saved credentials in the desktop keyring (the freedesktop Secret Service: GNOME
//! Keyring, KWallet, KeePassXC), as mstsc's "Remember me" saves them in the Windows
//! Credential Manager. One entry per host and kind (remote computer or gateway), holding
//! the account as an attribute and the password as the secret.
//!
//! libsecret is loaded when first needed rather than linked, so the client runs (and
//! never offers to save) where it, or a keyring service, is missing.

use std::ffi::{c_char, c_int, c_uint, c_void, CStr, CString};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

use zeroize::Zeroize;

/// What a set of credentials signs in to: mstsc keeps gateway and computer apart too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Server,
    Gateway,
    /// A VNC server: kept for its host and port together ([`Target::at`]), since each
    /// port of a machine is a desktop with a password of its own.
    Vnc,
}

impl Kind {
    fn attr(self) -> &'static CStr {
        match self {
            Kind::Server => c"server",
            Kind::Gateway => c"gateway",
            Kind::Vnc => c"vnc",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Kind::Server => "remote computer",
            Kind::Gateway => "gateway",
            Kind::Vnc => "VNC server",
        }
    }
}

/// Where saved credentials belong: a kind and a host name, lower case and without a port
/// (what mstsc's `TERMSRV/host` names).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Target {
    pub kind: Kind,
    pub host: String,
}

impl Target {
    /// `None` for an empty host. A port, if any, is dropped.
    pub fn new(kind: Kind, host: &str) -> Option<Self> {
        let host = rdpfile::Address::parse(host.trim(), 0).map_or_else(|| host.trim().to_string(), |a| a.host);
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        (!host.is_empty()).then_some(Self { kind, host })
    }

    /// What is saved for a service on a port of its own: the host, lower case, and the
    /// port (`host:5901`, an IPv6 address in brackets). `None` for an empty host, or
    /// one that is no name (a space, a control character).
    pub fn at(kind: Kind, host: &str, port: u16) -> Option<Self> {
        let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
        if host.is_empty() || host.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return None;
        }
        let host = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
        Some(Self { kind, host })
    }

    /// "the remote computer host.example", for messages (the host cleaned for a terminal).
    pub fn describe(&self) -> String {
        format!("the {} {}", self.kind.label(), crate::prompt::clean(&self.host, false))
    }
}

/// Saved credentials: the account as typed (`DOMAIN\user`, `user` or `user@realm`) and
/// its password, wiped when dropped.
pub struct Saved {
    pub user: String,
    pub password: String,
}

impl Drop for Saved {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

/// What a lookup found.
pub enum Found {
    Yes(Saved),
    /// The keyring works and holds nothing for this target (or not for this account).
    No,
    /// No keyring: libsecret is missing, no Secret Service runs, or it refused.
    Unavailable(String),
}

/// Look up the saved credentials for `target`. With `user`, only that account's
/// (compared as typed, ignoring case); else whichever account was saved for the host.
pub fn lookup(target: &Target, user: Option<&str>) -> Found {
    let lib = match lib() {
        Ok(l) => l,
        Err(e) => return Found::Unavailable(e.clone()),
    };
    let Ok(host) = CString::new(target.host.as_str()) else { return Found::No };
    // The accounts saved for this host (the keyring is unlocked first, which may ask).
    let accounts = match lib.accounts(target.kind, &host) {
        Ok(a) => a,
        Err(e) => return Found::Unavailable(e),
    };
    let account = match user {
        Some(u) => accounts.into_iter().find(|a| a.eq_ignore_ascii_case(u)),
        None => accounts.into_iter().next(),
    };
    let Some(account) = account else { return Found::No };
    let Ok(c_account) = CString::new(account.as_str()) else { return Found::No };
    match lib.password(target.kind, &host, &c_account) {
        Ok(Some(password)) => Found::Yes(Saved { user: account, password }),
        Ok(None) => Found::No,
        Err(e) => Found::Unavailable(e),
    }
}

/// Save `user` and `password` for `target`, replacing what was saved for it before.
pub fn save(target: &Target, user: &str, password: &str) -> Result<(), String> {
    let lib = lib().map_err(Clone::clone)?;
    let host = CString::new(target.host.as_str()).map_err(|_| "the host name holds a NUL".to_string())?;
    let account = CString::new(user).map_err(|_| "the user name holds a NUL".to_string())?;
    if password.as_bytes().contains(&0) {
        return Err("the password holds a NUL".into());
    }
    // Sized for the NUL up front: a push that regrew it would leave a copy behind.
    let mut secret = Vec::with_capacity(password.len() + 1);
    secret.extend_from_slice(password.as_bytes());
    secret.push(0);
    // A password alone has no account to name.
    let label = if user.is_empty() { format!("Remote Desktop: {}", target.host) } else { format!("Remote Desktop: {user} on {}", target.host) };
    let label = CString::new(label).unwrap_or_default();
    // Unlock first, so the clear sees what was saved before (see SEARCH_SCHEMA).
    lib.unlock(target.kind, &host)?;
    lib.clear(target.kind, &host)?;
    let res = lib.store(target.kind, &host, &account, &label, &secret);
    secret.zeroize();
    res
}

/// Remove what was saved for `target`. True if there was something.
pub fn forget(target: &Target) -> Result<bool, String> {
    let lib = lib().map_err(Clone::clone)?;
    let host = CString::new(target.host.as_str()).map_err(|_| "the host name holds a NUL".to_string())?;
    lib.unlock(target.kind, &host)?;
    lib.clear(target.kind, &host)
}

// ---- libsecret, loaded at run time ----------------------------------------------------

#[repr(C)]
struct SchemaAttribute {
    name: *const c_char,
    kind: c_int, // SECRET_SCHEMA_ATTRIBUTE_STRING = 0
}

#[repr(C)]
struct Schema {
    name: *const c_char,
    flags: c_int,
    attributes: [SchemaAttribute; 32],
    reserved: c_int,
    reserved1: [*mut c_void; 7],
}

/// The schema is read-only static data; its pointers are to string literals.
struct SyncSchema(Schema);
unsafe impl Sync for SyncSchema {}

const SCHEMA_NAME: &CStr = c"io.github.rustytsc.Credentials";
/// SECRET_SCHEMA_DONT_MATCH_NAME: search without the `xdg:schema` attribute.
const DONT_MATCH_NAME: c_int = 1 << 1;

const fn schema(flags: c_int) -> Schema {
    const NONE: SchemaAttribute = SchemaAttribute { name: null(), kind: 0 };
    let mut attributes = [NONE; 32];
    attributes[0] = SchemaAttribute { name: c"kind".as_ptr(), kind: 0 };
    attributes[1] = SchemaAttribute { name: c"host".as_ptr(), kind: 0 };
    attributes[2] = SchemaAttribute { name: c"user".as_ptr(), kind: 0 };
    Schema {
        name: SCHEMA_NAME.as_ptr(),
        flags,
        attributes,
        reserved: 0,
        reserved1: [null_mut(); 7],
    }
}

static SCHEMA: SyncSchema = SyncSchema(schema(0));
/// For the search that unlocks: GNOME Keyring can't match `xdg:schema` in a locked
/// keyring (it isn't among the attributes it can match there), so a search that names
/// the schema finds nothing, never asks to unlock, and the saved credentials go unused
/// after every keyring restart. This one searches by kind and host only, to unlock;
/// the search that reads the accounts then runs with the schema.
static SEARCH_SCHEMA: SyncSchema = SyncSchema(schema(DONT_MATCH_NAME));

#[repr(C)]
struct GError {
    domain: u32,
    code: c_int,
    message: *const c_char,
}

#[repr(C)]
struct GList {
    data: *mut c_void,
    next: *mut GList,
    prev: *mut GList,
}

const SEARCH_ALL: c_uint = 1 << 1;
const SEARCH_UNLOCK: c_uint = 1 << 2;

type Err = *mut *mut GError;
type SearchFn = unsafe extern "C" fn(*const Schema, c_uint, *mut c_void, Err, ...) -> *mut GList;
type LookupFn = unsafe extern "C" fn(*const Schema, *mut c_void, Err, ...) -> *mut c_char;
type StoreFn = unsafe extern "C" fn(*const Schema, *const c_char, *const c_char, *const c_char, *mut c_void, Err, ...) -> c_int;
type ClearFn = unsafe extern "C" fn(*const Schema, *mut c_void, Err, ...) -> c_int;

struct Lib {
    _lib: libloading::Library,
    search: SearchFn,
    lookup: LookupFn,
    store: StoreFn,
    clear: ClearFn,
    password_free: unsafe extern "C" fn(*mut c_char),
    get_attributes: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    hash_lookup: unsafe extern "C" fn(*mut c_void, *const c_void) -> *mut c_void,
    hash_unref: unsafe extern "C" fn(*mut c_void),
    object_unref: unsafe extern "C" fn(*mut c_void),
    list_free: unsafe extern "C" fn(*mut GList),
    error_free: unsafe extern "C" fn(*mut GError),
}

/// libsecret, loaded once; the error says why it couldn't be.
fn lib() -> Result<&'static Lib, &'static String> {
    static LIB: OnceLock<Result<Lib, String>> = OnceLock::new();
    LIB.get_or_init(load).as_ref()
}

fn load() -> Result<Lib, String> {
    // Safety: loading a system library runs its constructors, as linking it would. The
    // types match libsecret 0.19+'s and GLib's headers. GLib's functions resolve
    // through libsecret's handle, which searches its dependencies.
    unsafe {
        let lib = libloading::Library::new("libsecret-1.so.0").map_err(|e| format!("libsecret isn't installed ({e})"))?;
        macro_rules! sym {
            ($name:literal) => {
                *lib.get($name).map_err(|e| format!("libsecret is too old ({e})"))?
            };
        }
        Ok(Lib {
            search: sym!(b"secret_password_search_sync\0"),
            lookup: sym!(b"secret_password_lookup_sync\0"),
            store: sym!(b"secret_password_store_sync\0"),
            clear: sym!(b"secret_password_clear_sync\0"),
            password_free: sym!(b"secret_password_free\0"),
            get_attributes: sym!(b"secret_retrievable_get_attributes\0"),
            hash_lookup: sym!(b"g_hash_table_lookup\0"),
            hash_unref: sym!(b"g_hash_table_unref\0"),
            object_unref: sym!(b"g_object_unref\0"),
            list_free: sym!(b"g_list_free\0"),
            error_free: sym!(b"g_error_free\0"),
            _lib: lib,
        })
    }
}

impl Lib {
    /// Turn a set GError into its message, freeing it.
    fn take_error(&self, err: *mut GError) -> String {
        if err.is_null() {
            return "the keyring failed".into();
        }
        // Safety: a GError libsecret set, freed once here.
        unsafe {
            let msg = if (*err).message.is_null() { "the keyring failed".into() } else { CStr::from_ptr((*err).message).to_string_lossy().into_owned() };
            (self.error_free)(err);
            if msg.contains("org.freedesktop.secrets") {
                return format!("no keyring service runs (GNOME Keyring, KWallet or KeePassXC provide one): {msg}");
            }
            msg
        }
    }

    /// The accounts saved for this host and kind, the keyring unlocked first.
    fn accounts(&self, kind: Kind, host: &CStr) -> Result<Vec<String>, String> {
        self.unlock(kind, host)?;
        self.list(&SCHEMA, 0, kind, host, true)
    }

    /// Unlock what is saved for this host and kind (which may ask for the keyring's
    /// password). A locked entry shows only hashed attributes and a placeholder schema,
    /// so this finds it by kind and host, ignoring the schema (see SEARCH_SCHEMA).
    fn unlock(&self, kind: Kind, host: &CStr) -> Result<(), String> {
        self.list(&SEARCH_SCHEMA, SEARCH_ALL | SEARCH_UNLOCK, kind, host, false).map(drop)
    }

    /// Search by kind and host; with `users`, the `user` of every entry found.
    fn list(&self, schema: &SyncSchema, flags: c_uint, kind: Kind, host: &CStr, users: bool) -> Result<Vec<String>, String> {
        let mut err: *mut GError = null_mut();
        // Safety: NULL-terminated name/value pairs of C strings, as the schema declares.
        let list = unsafe {
            (self.search)(&schema.0, flags | SEARCH_ALL, null_mut(), &mut err, c"kind".as_ptr(), kind.attr().as_ptr(), c"host".as_ptr(), host.as_ptr(), null::<c_char>())
        };
        if !err.is_null() {
            return Err(self.take_error(err));
        }
        let mut out = Vec::new();
        let mut node = list;
        // Safety: a GList of SecretRetrievable objects we own (transfer full): each
        // object is unreffed, then the list freed. The attribute table is ours too.
        unsafe {
            while !node.is_null() {
                let item = (*node).data;
                if !item.is_null() {
                    let attrs = if users { (self.get_attributes)(item) } else { null_mut() };
                    if !attrs.is_null() {
                        let v = (self.hash_lookup)(attrs, c"user".as_ptr().cast());
                        if !v.is_null() {
                            out.push(CStr::from_ptr(v.cast()).to_string_lossy().into_owned());
                        }
                        (self.hash_unref)(attrs);
                    }
                    (self.object_unref)(item);
                }
                node = (*node).next;
            }
            if !list.is_null() {
                (self.list_free)(list);
            }
        }
        Ok(out)
    }

    /// The password saved for this account, copied out; libsecret's copy is wiped.
    fn password(&self, kind: Kind, host: &CStr, user: &CStr) -> Result<Option<String>, String> {
        let mut err: *mut GError = null_mut();
        // Safety: as in `accounts`; the result is freed with secret_password_free.
        unsafe {
            let p = (self.lookup)(&SCHEMA.0, null_mut(), &mut err, c"kind".as_ptr(), kind.attr().as_ptr(), c"host".as_ptr(), host.as_ptr(), c"user".as_ptr(), user.as_ptr(), null::<c_char>());
            if !err.is_null() {
                if !p.is_null() {
                    (self.password_free)(p);
                }
                return Err(self.take_error(err));
            }
            if p.is_null() {
                return Ok(None);
            }
            let s = CStr::from_ptr(p).to_str().ok().map(str::to_string);
            (self.password_free)(p);
            Ok(s)
        }
    }

    /// Save into the default collection (`secret` ends with its NUL).
    fn store(&self, kind: Kind, host: &CStr, user: &CStr, label: &CStr, secret: &[u8]) -> Result<(), String> {
        let mut err: *mut GError = null_mut();
        // Safety: as in `accounts`; `secret` is NUL-terminated.
        let ok = unsafe {
            (self.store)(&SCHEMA.0, null(), label.as_ptr(), secret.as_ptr().cast(), null_mut(), &mut err, c"kind".as_ptr(), kind.attr().as_ptr(), c"host".as_ptr(), host.as_ptr(), c"user".as_ptr(), user.as_ptr(), null::<c_char>())
        };
        if !err.is_null() || ok == 0 {
            return Err(self.take_error(err));
        }
        Ok(())
    }

    /// Remove every entry for this host and kind. True if one was removed.
    fn clear(&self, kind: Kind, host: &CStr) -> Result<bool, String> {
        let mut err: *mut GError = null_mut();
        // Safety: as in `accounts`.
        let removed = unsafe { (self.clear)(&SCHEMA.0, null_mut(), &mut err, c"kind".as_ptr(), kind.attr().as_ptr(), c"host".as_ptr(), host.as_ptr(), null::<c_char>()) };
        if !err.is_null() {
            return Err(self.take_error(err));
        }
        Ok(removed != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::{Kind, Target};

    #[test]
    fn targets_are_host_names_without_port_or_case() {
        let t = Target::new(Kind::Server, "Host.Example.:3390").unwrap();
        assert_eq!(t.host, "host.example");
        assert_eq!(Target::new(Kind::Gateway, "GW.corp").unwrap().host, "gw.corp");
        assert_eq!(Target::new(Kind::Server, "[fe80::1]:3389").unwrap().host, "fe80::1");
        assert!(Target::new(Kind::Server, "  ").is_none());
    }

    #[test]
    fn a_service_on_its_own_port_is_kept_with_the_port() {
        let t = Target::at(Kind::Vnc, " Host.Example. ", 5901).unwrap();
        assert_eq!((t.host.as_str(), t.describe().as_str()), ("host.example:5901", "the VNC server host.example:5901"));
        assert_eq!(Target::at(Kind::Vnc, "FE80::1", 5900).unwrap().host, "[fe80::1]:5900");
        // Two ports of one machine are two desktops, and none of them is RDP's entry.
        assert_ne!(Target::at(Kind::Vnc, "h", 5900), Target::at(Kind::Vnc, "h", 5901));
        assert_ne!(Target::at(Kind::Vnc, "h", 3389).unwrap().kind, Target::new(Kind::Server, "h").unwrap().kind);
        assert!(Target::at(Kind::Vnc, "", 5900).is_none() && Target::at(Kind::Vnc, "a b", 5900).is_none() && Target::at(Kind::Vnc, "a\u{1b}b", 5900).is_none());
    }
}
