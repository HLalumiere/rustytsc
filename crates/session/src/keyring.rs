//! Saved credentials in the desktop keyring (the freedesktop Secret Service: GNOME
//! Keyring, KWallet, KeePassXC), as mstsc's "Remember me" saves them in the Windows
//! Credential Manager. One entry per host and kind (remote computer or gateway), holding
//! the account as an attribute and the password as the secret.
//!
//! libsecret is loaded when first needed rather than linked, so the client runs (and
//! never offers to save) where it, or a keyring service, is missing.

use std::ffi::{c_char, c_int, c_uint, c_void, CStr, CString};
use std::ptr::{null, null_mut};
use std::sync::{mpsc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use rdpfile::catalog::Protocol;
use zeroize::Zeroize;

use crate::tunnel::Jump;

/// What a set of credentials signs in to: mstsc keeps gateway and computer apart too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Server,
    Gateway,
    /// A VNC server: kept for its host and port together ([`Target::at`]), since each
    /// port of a machine is a desktop with a password of its own.
    Vnc,
    /// A SPICE server: kept as a VNC server's is.
    Spice,
}

impl Kind {
    /// A server of `protocol`'s.
    pub fn of(protocol: Protocol) -> Self {
        match protocol {
            Protocol::Rdp => Kind::Server,
            Protocol::Vnc => Kind::Vnc,
            Protocol::Spice => Kind::Spice,
        }
    }

    fn attr(self) -> &'static CStr {
        match self {
            Kind::Server => c"server",
            Kind::Gateway => c"gateway",
            Kind::Vnc => c"vnc",
            Kind::Spice => c"spice",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Kind::Server => "remote computer",
            Kind::Gateway => "gateway",
            Kind::Vnc => "VNC server",
            Kind::Spice => "SPICE server",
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
        // (Nor for a name that only [`Target::through`] makes: nobody else may claim it.)
        (!host.is_empty() && !host.contains("/ssh:")).then_some(Self { kind, host })
    }

    /// The same for a computer reached through an SSH tunnel: kept apart, since its name is
    /// looked up there and may be another's here.
    pub fn through(kind: Kind, host: &str, jump: Option<&Jump>) -> Option<Self> {
        let t = Self::new(kind, host)?;
        let host = jump.map_or_else(|| t.host.clone(), |j| j.kept(&t.host).to_lowercase());
        Some(Self { host, ..t })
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
        format!("the {} {}", self.kind.label(), crate::prompt::clean(&self.shown(), false))
    }

    /// The host, or the machine that a ticket of Proxmox's stands for: nobody is shown one.
    fn shown(&self) -> String {
        let host = self.host.strip_prefix('[').unwrap_or(&self.host).to_string();
        rdpfile::Address { host, port: 0 }.ticket().unwrap_or_else(|| self.host.clone())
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
    #[cfg(test)]
    if let Some((_, user, password)) = SAVED.lock().unwrap().iter().find(|(t, ..)| t == target) {
        return Found::Yes(Saved { user: user.clone(), password: password.clone() });
    }
    let lib = match lib() {
        Ok(l) => l,
        Err(e) => return Found::Unavailable(e.clone()),
    };
    let Ok(host) = CString::new(target.host.as_str()) else { return Found::No };
    // The accounts saved for this host (the keyring is unlocked first, which may ask).
    let accounts = match lib.accounts(target.kind.attr(), &host) {
        Ok(a) => a,
        Err(e) => return Found::Unavailable(e),
    };
    let account = match user {
        Some(u) => accounts.into_iter().find(|a| a.eq_ignore_ascii_case(u)),
        None => accounts.into_iter().next(),
    };
    let Some(account) = account else { return Found::No };
    let Ok(c_account) = CString::new(account.as_str()) else { return Found::No };
    match lib.password(target.kind.attr(), &host, &c_account) {
        Ok(Some(password)) => Found::Yes(Saved { user: account, password }),
        Ok(None) => Found::No,
        Err(e) => Found::Unavailable(e),
    }
}

/// Save `user` and `password` for `target`, replacing what was saved for it before.
pub fn save(target: &Target, user: &str, password: &str) -> Result<(), String> {
    // (The tests' stand-in takes a password where it has one.)
    #[cfg(test)]
    if let Some(saved) = SAVED.lock().unwrap().iter_mut().find(|(t, ..)| t == target) {
        (saved.1, saved.2) = (user.into(), password.into());
        return Ok(());
    }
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
    let kind = target.kind.attr();
    let store = || -> Result<(), String> {
        // The accounts saved before (unlocked first, so the search sees them: see
        // SEARCH_SCHEMA).
        let before = lib.accounts(kind, &host)?;
        // The new one first: were it to fail, what was saved before is still there. It
        // takes the place of the same account's.
        lib.store(kind, &host, &account, &label, &secret)?;
        for other in others(before, user) {
            let removed = CString::new(other.as_str()).map_err(|e| e.to_string()).and_then(|other| lib.clear(kind, &host, Some(&other)));
            if let Err(e) = removed {
                eprintln!("keyring: another account's credentials for {} couldn't be removed: {}", target.describe(), crate::prompt::clean(&e, false));
            }
        }
        // An entry of the same account in another keyring than the default one isn't
        // replaced, and may be the one found: then all of them go, and it is saved anew.
        let found = lib.password(kind, &host, &account)?.map(zeroize::Zeroizing::new);
        if found.as_ref().is_some_and(|found| found.as_str() != password) {
            lib.clear(kind, &host, None)?;
            lib.store(kind, &host, &account, &label, &secret)?;
        }
        Ok(())
    };
    let res = store();
    secret.zeroize();
    res
}

/// The accounts to remove once `user`'s credentials are saved: every other one, each
/// once. (Compared as the keyring does, to the letter: another spelling of the same
/// account is an entry of its own.)
fn others(mut accounts: Vec<String>, user: &str) -> Vec<String> {
    accounts.retain(|a| a != user);
    accounts.sort();
    accounts.dedup();
    accounts
}

/// The saves under way: what each saves, and a channel that closes when it is done.
static SAVING: Mutex<Vec<(String, mpsc::Receiver<()>)>> = Mutex::new(Vec::new());

/// Do `save`, which saves `what`, on a thread of its own: the keyring may ask to be
/// unlocked. The process waits for it at its end ([`finish`]).
pub fn saving(what: String, save: impl FnOnce() + Send + 'static) {
    let (done, under_way) = mpsc::channel::<()>();
    SAVING.lock().unwrap_or_else(PoisonError::into_inner).push((what, under_way));
    std::thread::spawn(move || {
        let _done = done;
        save();
    });
}

/// Wait up to `limit` for the saves under way; what wasn't saved by then is said, and
/// returned.
pub fn finish(limit: Duration) -> Vec<String> {
    let until = Instant::now() + limit;
    let mut left = Vec::new();
    for (what, under_way) in std::mem::take(&mut *SAVING.lock().unwrap_or_else(PoisonError::into_inner)) {
        if under_way.recv_timeout(until.saturating_duration_since(Instant::now())) == Err(mpsc::RecvTimeoutError::Timeout) {
            eprintln!("keyring: {what} may not be saved: the session has ended, and the keyring hasn't answered (is it waiting to be unlocked?)");
            left.push(what);
        }
    }
    left
}

/// Remove what was saved for `target`. True if there was something.
pub fn forget(target: &Target) -> Result<bool, String> {
    let lib = lib().map_err(Clone::clone)?;
    let host = CString::new(target.host.as_str()).map_err(|_| "the host name holds a NUL".to_string())?;
    lib.unlock(target.kind.attr(), &host)?;
    lib.clear(target.kind.attr(), &host, None)
}

// ---- A password held for one running session -------------------------------------------

/// A password a running session holds for its own length, to sign in again by itself
/// when its connection broke: not in the session's memory, and not a saved password.
/// It is in the keyring's "session" collection, which the keyring service keeps in
/// memory and never writes to disk, under a name of this session's own, so no other
/// session finds it and no search for a saved password does. The Secret Service is asked
/// itself (libsecret's secret_service_*): in a Flatpak, secret_password_* keeps what it is
/// given in a file of the sandbox's instead, whatever the collection ([`Lib::unfile`]). Removed when dropped:
/// when the session has ended. What a session that was killed left there is removed when
/// the next one holds a password ([`sweep`]), or when the user logs out.
pub struct Held {
    name: CString,
}

/// The `kind` of a held password, beside those of [`Kind`].
#[cfg_attr(test, allow(dead_code))]
const HELD: &CStr = c"session";
/// libsecret's SECRET_COLLECTION_SESSION.
#[cfg_attr(test, allow(dead_code))]
const IN_MEMORY: &CStr = c"session";

/// Hold `user` and `password` for this running session to `place`. An error where the
/// keyring has no such collection, or there is no keyring.
pub fn hold(place: &Target, user: &str, password: &str) -> Result<Held, String> {
    if user.as_bytes().contains(&0) || password.as_bytes().contains(&0) {
        return Err("the name or the password holds a NUL".into());
    }
    sweep();
    // A name no other running session has, and whose it is.
    let random = crate::kept::random_name().map_err(|e| format!("no name of its own for it ({e})"))?;
    let owner = Owner::me().map_or(String::new(), |o| format!("@{o}"));
    let name = CString::new(format!("{}:{}#{random}{owner}", place.kind.attr().to_string_lossy(), place.host)).map_err(|_| "the host name holds a NUL".to_string())?;
    held::put(&name, place, user, password)?;
    Ok(Held { name })
}

/// The process a held password belongs to. A process id is used again, and two sandboxes
/// count theirs alike: with when it started, and in which numbering, it is one process.
#[derive(Debug, PartialEq, Eq)]
struct Owner {
    /// The process id namespace, by its number.
    space: u64,
    pid: u32,
    /// When it started, in clock ticks since the machine did.
    started: u64,
}

impl std::fmt::Display for Owner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}-{}-{}", self.space, self.pid, self.started)
    }
}

impl Owner {
    fn me() -> Option<Self> {
        let pid = std::process::id();
        let space = std::os::unix::fs::MetadataExt::ino(&std::fs::metadata("/proc/self/ns/pid").ok()?);
        Some(Self { space, pid, started: started(pid).ok()?? })
    }

    /// Whose a held password's name says it is; `None` from a build that didn't say.
    fn of(name: &str) -> Option<Self> {
        let mut parts = name.rsplit_once('@')?.1.split('-');
        let owner = Self { space: parts.next()?.parse().ok()?, pid: parts.next()?.parse().ok()?, started: parts.next()?.parse().ok()? };
        parts.next().is_none().then_some(owner)
    }

    /// Whether the process is known to have ended. Not for one of another sandbox, whose
    /// processes can't be seen from here.
    fn gone(&self, space: u64) -> bool {
        self.space == space && matches!(started(self.pid), Ok(now) if now != Some(self.started))
    }
}

/// When process `pid` started; `Ok(None)` when there is none.
fn started(pid: u32) -> std::io::Result<Option<u64>> {
    let stat = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && std::path::Path::new("/proc/self/stat").exists() => return Ok(None),
        Err(e) => return Err(e),
    };
    // The 22nd field; the second, the program's name in brackets, may hold anything.
    let field = stat.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().nth(19)?.parse().ok());
    field.map(Some).ok_or_else(|| std::io::ErrorKind::InvalidData.into())
}

/// Remove what sessions that no longer run (killed, or ended before they could) left held.
fn sweep() {
    let Some(me) = Owner::me() else { return };
    for name in held::names() {
        if Owner::of(&name.to_string_lossy()).is_some_and(|o| o.gone(me.space)) {
            eprintln!("keyring: removing a password held for a session that no longer runs");
            held::remove(&name);
        }
    }
}

impl Held {
    /// What is held, read from the keyring now. `None` if it is gone from there.
    pub fn read(&self) -> Option<Saved> {
        held::get(&self.name)
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        held::remove(&self.name);
    }
}

#[cfg(not(test))]
mod held {
    use super::{lib, CStr, CString, Saved, Target, Zeroize};

    pub fn put(name: &CStr, place: &Target, user: &str, password: &str) -> Result<(), String> {
        let lib = lib().map_err(Clone::clone)?;
        let account = CString::new(user).map_err(|_| "the user name holds a NUL".to_string())?;
        // Sized for the NUL up front: a push that regrew it would leave a copy behind.
        let mut secret = Vec::with_capacity(password.len() + 1);
        secret.extend_from_slice(password.as_bytes());
        secret.push(0);
        let label = CString::new(format!("Remote Desktop: a running session to {} (until it ends)", place.shown())).unwrap_or_default();
        let res = lib.hold(name, &account, &label, &secret);
        secret.zeroize();
        res
    }

    pub fn get(name: &CStr) -> Option<Saved> {
        let lib = lib().ok()?;
        let user = lib.held(Some(name), c"user").ok()?.into_iter().next()?;
        let password = lib.held_password(name).ok()??;
        Some(Saved { user, password })
    }

    /// The names of all that is held, by any session.
    pub fn names() -> Vec<CString> {
        let names = lib().ok().and_then(|lib| lib.held(None, c"host").ok());
        names.into_iter().flatten().filter_map(|n| CString::new(n).ok()).collect()
    }

    pub fn remove(name: &CStr) {
        if let Ok(lib) = lib() {
            let _ = lib.let_go(name);
        }
    }
}

/// The tests' stand-in for the keyring's memory: what is held, by name.
#[cfg(test)]
mod held {
    use super::{CStr, CString, Saved, Target};
    use std::sync::Mutex;

    static HELD: Mutex<Vec<(CString, String, String)>> = Mutex::new(Vec::new());
    fn held() -> std::sync::MutexGuard<'static, Vec<(CString, String, String)>> {
        HELD.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn put(name: &CStr, _: &Target, user: &str, password: &str) -> Result<(), String> {
        held().push((name.into(), user.into(), password.into()));
        Ok(())
    }

    pub fn get(name: &CStr) -> Option<Saved> {
        held().iter().find(|(n, ..)| n.as_c_str() == name).map(|(_, user, password)| Saved { user: user.clone(), password: password.clone() })
    }

    pub fn remove(name: &CStr) {
        held().retain(|(n, ..)| n.as_c_str() != name);
    }

    pub fn names() -> Vec<CString> {
        held().iter().map(|(n, ..)| n.clone()).collect()
    }

    /// The passwords held for `host` (as [`Target`] has it), by any session.
    pub fn count(host: &str) -> usize {
        held().iter().filter(|(n, ..)| n.to_string_lossy().contains(&format!(":{host}#"))).count()
    }
}

/// The tests' stand-in for what is saved in the keyring.
#[cfg(test)]
static SAVED: std::sync::Mutex<Vec<(Target, String, String)>> = std::sync::Mutex::new(Vec::new());

/// Have [`lookup`] find this, in the tests.
#[cfg(test)]
pub fn save_in_tests(target: &Target, user: &str, password: &str) {
    let mut saved = SAVED.lock().unwrap();
    saved.retain(|(t, ..)| t != target);
    saved.push((target.clone(), user.into(), password.into()));
}

/// The passwords held for `host` now, in the tests' stand-in for the keyring.
#[cfg(test)]
pub fn held_for(host: &str) -> usize {
    held::count(host)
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
type AttributesFn = unsafe extern "C" fn(*const Schema, ...) -> *mut c_void;
// The Secret Service's own calls: the service (null: the default one), the schema and a
// table of attributes; a null cancellable before the error.
type ServiceSearchFn = unsafe extern "C" fn(*mut c_void, *const Schema, *mut c_void, c_uint, *mut c_void, Err) -> *mut GList;
type ServiceLookupFn = unsafe extern "C" fn(*mut c_void, *const Schema, *mut c_void, *mut c_void, Err) -> *mut c_void;
type ServiceStoreFn = unsafe extern "C" fn(*mut c_void, *const Schema, *mut c_void, *const c_char, *const c_char, *mut c_void, *mut c_void, Err) -> c_int;
type ServiceClearFn = unsafe extern "C" fn(*mut c_void, *const Schema, *mut c_void, *mut c_void, Err) -> c_int;

struct Lib {
    _lib: libloading::Library,
    search: SearchFn,
    lookup: LookupFn,
    store: StoreFn,
    clear: ClearFn,
    attributes: AttributesFn,
    service_search: ServiceSearchFn,
    service_lookup: ServiceLookupFn,
    service_store: ServiceStoreFn,
    service_clear: ServiceClearFn,
    value_new: unsafe extern "C" fn(*const c_char, isize, *const c_char) -> *mut c_void,
    value_text: unsafe extern "C" fn(*mut c_void) -> *const c_char,
    value_unref: unsafe extern "C" fn(*mut c_void),
    password_free: unsafe extern "C" fn(*mut c_char),
    get_attributes: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    hash_lookup: unsafe extern "C" fn(*mut c_void, *const c_void) -> *mut c_void,
    hash_unref: unsafe extern "C" fn(*mut c_void),
    object_unref: unsafe extern "C" fn(*mut c_void),
    list_free: unsafe extern "C" fn(*mut GList),
    error_free: unsafe extern "C" fn(*mut GError),
}

/// The tests use no keyring: a developer's own isn't read, asked to unlock or written.
#[cfg(test)]
fn lib() -> Result<&'static Lib, &'static String> {
    static NONE: OnceLock<String> = OnceLock::new();
    Err(NONE.get_or_init(|| "the tests use no keyring".into()))
}

/// libsecret, loaded once; the error says why it couldn't be.
#[cfg(not(test))]
fn lib() -> Result<&'static Lib, &'static String> {
    static LIB: OnceLock<Result<Lib, String>> = OnceLock::new();
    LIB.get_or_init(|| {
        let lib = load()?;
        if sandboxed() {
            lib.unfile();
        }
        Ok(lib)
    })
    .as_ref()
}

/// Whether libsecret may keep what it is given in a file of its own here: as it decides
/// it, but for the Secret portal it asks for as well.
#[cfg_attr(test, allow(dead_code))]
fn sandboxed() -> bool {
    std::path::Path::new("/.flatpak-info").exists() || std::env::var_os("SNAP_NAME").is_some()
}

/// What `filed` has and `held` doesn't.
fn only_filed(filed: Vec<String>, held: &[String]) -> Vec<String> {
    filed.into_iter().filter(|name| !held.contains(name)).collect()
}

#[cfg_attr(test, allow(dead_code))]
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
            attributes: sym!(b"secret_attributes_build\0"),
            service_search: sym!(b"secret_service_search_sync\0"),
            service_lookup: sym!(b"secret_service_lookup_sync\0"),
            service_store: sym!(b"secret_service_store_sync\0"),
            service_clear: sym!(b"secret_service_clear_sync\0"),
            value_new: sym!(b"secret_value_new\0"),
            value_text: sym!(b"secret_value_get_text\0"),
            value_unref: sym!(b"secret_value_unref\0"),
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
    fn accounts(&self, kind: &CStr, host: &CStr) -> Result<Vec<String>, String> {
        self.unlock(kind, host)?;
        self.list(&SCHEMA, 0, kind, Some(host), Some(c"user"))
    }

    /// Unlock what is saved for this host and kind (which may ask for the keyring's
    /// password). A locked entry shows only hashed attributes and a placeholder schema,
    /// so this finds it by kind and host, ignoring the schema (see SEARCH_SCHEMA).
    fn unlock(&self, kind: &CStr, host: &CStr) -> Result<(), String> {
        self.list(&SEARCH_SCHEMA, SEARCH_ALL | SEARCH_UNLOCK, kind, Some(host), None).map(drop)
    }

    /// Search by kind, and host unless it is `None`; the attribute `wanted` of every
    /// entry found (nothing without one).
    fn list(&self, schema: &SyncSchema, flags: c_uint, kind: &CStr, host: Option<&CStr>, wanted: Option<&CStr>) -> Result<Vec<String>, String> {
        let mut err: *mut GError = null_mut();
        // Safety: NULL-terminated name/value pairs of C strings, as the schema declares
        // (without a host, its name is the NULL that ends them).
        let list = unsafe {
            let (name, value) = host.map_or((null(), null()), |h| (c"host".as_ptr(), h.as_ptr()));
            (self.search)(&schema.0, flags | SEARCH_ALL, null_mut(), &mut err, c"kind".as_ptr(), kind.as_ptr(), name, value, null::<c_char>())
        };
        if !err.is_null() {
            return Err(self.take_error(err));
        }
        Ok(self.read(list, wanted))
    }

    /// The attribute `wanted` of every entry in `list` (nothing without one), the list
    /// freed.
    fn read(&self, list: *mut GList, wanted: Option<&CStr>) -> Vec<String> {
        let mut out = Vec::new();
        let mut node = list;
        // Safety: a GList of SecretRetrievable objects we own (transfer full): each
        // object is unreffed, then the list freed. The attribute table is ours too.
        unsafe {
            while !node.is_null() {
                let item = (*node).data;
                if !item.is_null() {
                    let attrs = if wanted.is_some() { (self.get_attributes)(item) } else { null_mut() };
                    if let (false, Some(wanted)) = (attrs.is_null(), wanted) {
                        let v = (self.hash_lookup)(attrs, wanted.as_ptr().cast());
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
        out
    }

    /// The password saved for this account, copied out; libsecret's copy is wiped.
    fn password(&self, kind: &CStr, host: &CStr, user: &CStr) -> Result<Option<String>, String> {
        let mut err: *mut GError = null_mut();
        // Safety: as in `accounts`; the result is freed with secret_password_free.
        unsafe {
            let p = (self.lookup)(&SCHEMA.0, null_mut(), &mut err, c"kind".as_ptr(), kind.as_ptr(), c"host".as_ptr(), host.as_ptr(), c"user".as_ptr(), user.as_ptr(), null::<c_char>());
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
    fn store(&self, kind: &CStr, host: &CStr, user: &CStr, label: &CStr, secret: &[u8]) -> Result<(), String> {
        let mut err: *mut GError = null_mut();
        // Safety: as in `accounts`; `secret` is NUL-terminated.
        let ok = unsafe {
            (self.store)(&SCHEMA.0, null(), label.as_ptr(), secret.as_ptr().cast(), null_mut(), &mut err, c"kind".as_ptr(), kind.as_ptr(), c"host".as_ptr(), host.as_ptr(), c"user".as_ptr(), user.as_ptr(), null::<c_char>())
        };
        if !err.is_null() || ok == 0 {
            return Err(self.take_error(err));
        }
        Ok(())
    }

    /// Remove every entry for this host and kind, or only `user`'s. True if one was
    /// removed.
    fn clear(&self, kind: &CStr, host: &CStr, user: Option<&CStr>) -> Result<bool, String> {
        let mut err: *mut GError = null_mut();
        // Safety: as in `list`: without a user, its name is the NULL that ends the pairs.
        let removed = unsafe {
            let (name, value) = user.map_or((null(), null()), |u| (c"user".as_ptr(), u.as_ptr()));
            (self.clear)(&SCHEMA.0, null_mut(), &mut err, c"kind".as_ptr(), kind.as_ptr(), c"host".as_ptr(), host.as_ptr(), name, value, null::<c_char>())
        };
        if !err.is_null() {
            return Err(self.take_error(err));
        }
        Ok(removed != 0)
    }

    // ---- What is held for running sessions: always in the Secret Service itself.

    /// The attributes of what is held under `name`, or of all that is held. Freed by the
    /// caller.
    fn held_as(&self, name: Option<&CStr>, user: Option<&CStr>) -> *mut c_void {
        let pair = |name: &'static CStr, value: Option<&CStr>| value.map_or((null(), null()), |v| (name.as_ptr(), v.as_ptr()));
        let ((host, name), (account, user)) = (pair(c"host", name), pair(c"user", user));
        // Safety: as in `list`: the first name that is NULL ends the pairs.
        unsafe { (self.attributes)(&SCHEMA.0, c"kind".as_ptr(), HELD.as_ptr(), host, name, account, user, null::<c_char>()) }
    }

    /// Put `secret` (it ends with its NUL) in the keyring's memory under `name`.
    #[cfg_attr(test, allow(dead_code))]
    fn hold(&self, name: &CStr, user: &CStr, label: &CStr, secret: &[u8]) -> Result<(), String> {
        let mut err: *mut GError = null_mut();
        // Safety: the types are the headers'; `secret` is NUL-terminated (length -1: up to
        // it) and copied into the value, which is wiped as it goes.
        let ok = unsafe {
            let (place, value) = (self.held_as(Some(name), Some(user)), (self.value_new)(secret.as_ptr().cast(), -1, c"text/plain".as_ptr()));
            let ok = (self.service_store)(null_mut(), &SCHEMA.0, place, IN_MEMORY.as_ptr(), label.as_ptr(), value, null_mut(), &mut err);
            (self.value_unref)(value);
            (self.hash_unref)(place);
            ok
        };
        if !err.is_null() || ok == 0 {
            return Err(self.take_error(err));
        }
        Ok(())
    }

    /// The attribute `wanted` of what is held under `name`, or of all that is held.
    fn held(&self, name: Option<&CStr>, wanted: &CStr) -> Result<Vec<String>, String> {
        let mut err: *mut GError = null_mut();
        // Safety: as in `hold`; the list is ours.
        let list = unsafe {
            let place = self.held_as(name, None);
            let list = (self.service_search)(null_mut(), &SCHEMA.0, place, SEARCH_ALL, null_mut(), &mut err);
            (self.hash_unref)(place);
            list
        };
        if !err.is_null() {
            return Err(self.take_error(err));
        }
        Ok(self.read(list, Some(wanted)))
    }

    /// The password held under `name`, copied out; libsecret's copy is wiped.
    #[cfg_attr(test, allow(dead_code))]
    fn held_password(&self, name: &CStr) -> Result<Option<String>, String> {
        let mut err: *mut GError = null_mut();
        // Safety: as in `hold`; the value found is ours, and its text lives as long as it.
        unsafe {
            let place = self.held_as(Some(name), None);
            let value = (self.service_lookup)(null_mut(), &SCHEMA.0, place, null_mut(), &mut err);
            (self.hash_unref)(place);
            if !err.is_null() {
                return Err(self.take_error(err));
            }
            if value.is_null() {
                return Ok(None);
            }
            let text = (self.value_text)(value);
            let s = if text.is_null() { None } else { CStr::from_ptr(text).to_str().ok().map(str::to_string) };
            (self.value_unref)(value);
            Ok(s)
        }
    }

    /// Remove what is held under `name`.
    #[cfg_attr(test, allow(dead_code))]
    fn let_go(&self, name: &CStr) -> Result<(), String> {
        let mut err: *mut GError = null_mut();
        // Safety: as in `hold`.
        unsafe {
            let place = self.held_as(Some(name), None);
            (self.service_clear)(null_mut(), &SCHEMA.0, place, null_mut(), &mut err);
            (self.hash_unref)(place);
        }
        if !err.is_null() {
            return Err(self.take_error(err));
        }
        Ok(())
    }

    /// In a sandbox where the desktop has the Secret portal, libsecret keeps what
    /// secret_password_* is given in an encrypted file of the app's (default.keyring in
    /// its data folder's "keyrings"). To 1.8.2 that was so for the held passwords too: one
    /// whose session was killed is still there, and one whose session ended is in the copy
    /// libsecret makes of the file before each change (default.keyring~), which it never
    /// reads. Both go.
    #[cfg_attr(test, allow(dead_code))]
    fn unfile(&self) {
        // Where there is no such portal, secret_password_* finds what the Secret Service
        // holds, for running sessions too: the file's are those the service doesn't have.
        // (Asked second: what is let go meanwhile is then gone, not taken for the file's.)
        let filed = self.list(&SCHEMA, 0, HELD, None, Some(c"host")).unwrap_or_default();
        if !filed.is_empty() {
            for name in only_filed(filed, &self.held(None, c"host").unwrap_or_default()) {
                let removed = CString::new(name).map_err(|e| e.to_string()).and_then(|name| self.clear(HELD, &name, None));
                match removed {
                    Ok(_) => eprintln!("keyring: removed a password an earlier version held for a session in the sandbox's file"),
                    Err(e) => eprintln!("keyring: a password an earlier version held in the sandbox's file couldn't be removed: {}", crate::prompt::clean(&e, false)),
                }
            }
        }
        let Some(data) = std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()) else { return };
        let copy = std::path::Path::new(&data).join("keyrings/default.keyring~");
        match std::fs::remove_file(&copy) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => eprintln!("keyring: the old copy {} couldn't be removed: {e}", copy.display()),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Kind, Target};

    #[test]
    fn a_held_password_is_its_sessions_own_and_goes_with_it() {
        let place = Target::at(Kind::Vnc, "held.example", 5901).unwrap();
        let first = super::hold(&place, "", "one").unwrap();
        let second = super::hold(&place, "ada", "two").unwrap();
        // Two sessions to one server: each reads its own.
        assert_ne!(first.name, second.name);
        assert!(first.name.to_string_lossy().starts_with("vnc:held.example:5901#"));
        let (a, b) = (first.read().unwrap(), second.read().unwrap());
        assert_eq!((a.user.as_str(), a.password.as_str(), b.user.as_str(), b.password.as_str()), ("", "one", "ada", "two"));
        assert_eq!(super::held_for("held.example:5901"), 2);
        drop(first);
        assert_eq!(super::held_for("held.example:5901"), 1);
        assert_eq!(second.read().unwrap().password, "two");
        drop(second);
        assert_eq!(super::held_for("held.example:5901"), 0);
        assert!(super::hold(&place, "a\0b", "x").is_err() && super::hold(&place, "a", "x\0").is_err());
    }

    #[test]
    fn what_a_killed_session_held_is_removed_by_the_next() {
        use super::{held, started, Owner};
        let place = Target::at(Kind::Vnc, "swept.example", 5901).unwrap();
        let me = Owner::me().unwrap();
        assert_eq!((Owner::of(&format!("vnc:a@b:1#00@{me}")), started(me.pid).unwrap()), (Some(Owner { ..me }), Some(me.started)));
        let me = Owner::me().unwrap();
        // One of ours, still running; one whose number another process has now; one of a
        // process that is gone (no number is that high); one of another sandbox, and one
        // from a build that didn't say, neither of which can be told.
        let owners = [
            format!("@{me}"),
            format!("@{}", Owner { started: me.started + 1, ..Owner::me().unwrap() }),
            format!("@{}", Owner { pid: u32::MAX / 2, ..Owner::me().unwrap() }),
            format!("@{}", Owner { space: me.space + 1, pid: u32::MAX / 2, started: 1 }),
            String::new(),
        ];
        for (i, owner) in owners.iter().enumerate() {
            held::put(&std::ffi::CString::new(format!("vnc:swept.example:5901#{i}{owner}")).unwrap(), &place, "", "x").unwrap();
        }
        let own = super::hold(&place, "", "mine").unwrap();
        let left = |i: usize| held::names().iter().any(|n| n.to_string_lossy() == format!("vnc:swept.example:5901#{i}{}", owners[i]));
        assert_eq!([left(0), left(1), left(2), left(3), left(4)], [true, false, false, true, true]);
        assert_eq!(own.read().unwrap().password, "mine");
    }

    #[test]
    fn the_end_waits_for_what_is_being_saved_but_not_for_ever() {
        // (The saves of the tests of the sign-ins, which have the launcher to themselves,
        // are waited for there.)
        let _g = crate::launcher::tests::alone();
        use std::time::Duration;
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (said, saved) = std::sync::mpsc::channel();
        super::saving("the quick one".into(), move || said.send(()).unwrap());
        super::saving("the stuck one".into(), move || assert!(wait.recv().is_err()));
        // (The other tests' saves fail at once, there being no keyring.)
        assert_eq!(super::finish(Duration::from_secs(1)), ["the stuck one"]);
        assert!(saved.try_recv().is_ok());
        drop(go);
        assert!(super::finish(Duration::ZERO).is_empty());
    }

    #[test]
    fn only_what_the_service_does_not_hold_is_the_files() {
        let names = |v: &[&str]| v.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        // The portal's file: the service holds another session's.
        assert_eq!(super::only_filed(names(&["a#1", "b#2"]), &names(&["c#3"])), ["a#1", "b#2"]);
        // No portal: both searches find the running sessions', and none of them goes.
        assert!(super::only_filed(names(&["a#1"]), &names(&["a#1", "c#3"])).is_empty());
    }

    #[test]
    fn only_the_other_accounts_go_once_one_is_saved() {
        let accounts = |v: &[&str]| v.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        assert_eq!(super::others(accounts(&["bob", "CORP\\ada", "ada", "bob"]), "CORP\\ada"), ["ada", "bob"]);
        // Another spelling is another entry.
        assert_eq!(super::others(accounts(&["Ada", "ada"]), "ada"), ["Ada"]);
        assert!(super::others(accounts(&["ada"]), "ada").is_empty() && super::others(vec![], "").is_empty());
    }

    #[test]
    fn targets_are_host_names_without_port_or_case() {
        let t = Target::new(Kind::Server, "Host.Example.:3390").unwrap();
        assert_eq!(t.host, "host.example");
        assert_eq!(Target::new(Kind::Gateway, "GW.corp").unwrap().host, "gw.corp");
        assert_eq!(Target::new(Kind::Server, "[fe80::1]:3389").unwrap().host, "fe80::1");
        // Behind a tunnel, a name of its own that no computer can have.
        let jump = crate::tunnel::Jump::parse("Ada@Lab:2222").unwrap();
        let behind = Target::through(Kind::Server, "PC.example:3390", Some(&jump)).unwrap();
        assert_eq!(behind.host, "pc.example/ssh:ada@lab:2222");
        assert_eq!(Target::through(Kind::Server, "PC.example", None), Target::new(Kind::Server, "pc.example"));
        for claimed in [behind.host.clone(), format!("[{}]", behind.host), format!("[{}]:3389", behind.host)] {
            assert_eq!(Target::new(Kind::Server, &claimed), None, "{claimed}");
            assert_eq!(Target::through(Kind::Server, &claimed, Some(&jump)), None, "{claimed}");
        }
        assert!(Target::new(Kind::Server, "  ").is_none());
    }

    #[test]
    fn a_service_on_its_own_port_is_kept_with_the_port() {
        let t = Target::at(Kind::Vnc, " Host.Example. ", 5901).unwrap();
        assert_eq!((t.host.as_str(), t.describe().as_str()), ("host.example:5901", "the VNC server host.example:5901"));
        let t = Target::at(Kind::Spice, "pvespiceproxy:6b34:100:pve:61000::54f47d", 61000).unwrap();
        assert_eq!(t.describe(), "the SPICE server machine 100 on pve");
        assert_eq!(Target::at(Kind::Vnc, "FE80::1", 5900).unwrap().host, "[fe80::1]:5900");
        // Two ports of one machine are two desktops, and none of them is RDP's entry.
        assert_ne!(Target::at(Kind::Vnc, "h", 5900), Target::at(Kind::Vnc, "h", 5901));
        assert_ne!(Target::at(Kind::Vnc, "h", 3389).unwrap().kind, Target::new(Kind::Server, "h").unwrap().kind);
        assert!(Target::at(Kind::Vnc, "", 5900).is_none() && Target::at(Kind::Vnc, "a b", 5900).is_none() && Target::at(Kind::Vnc, "a\u{1b}b", 5900).is_none());
    }
}
