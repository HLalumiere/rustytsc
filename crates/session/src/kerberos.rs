//! Kerberos through the SSH tunnel.
//!
//! FreeRDP leaves Kerberos to the system's library (MIT's libkrb5), which finds a realm's
//! server (its KDC) by DNS and opens connections of its own: around the tunnel, with the
//! account's name in them. So a session with a tunnel gives the library a configuration
//! before the system's ([`enter`]): it asks DNS nothing, and the only servers it knows are
//! sockets of ours. Each takes one message, has a server at the tunnel's end answer it, and
//! gives the answer back ([`Kerberos`]). Nothing is looked for until the library asks.
//!
//! Where the server is, in this order: the one the user names ([`KDC`]); the realm's own name,
//! which in a Windows domain leads to its domain controllers; and at last what DNS says there
//! ([`crate::srv`]), for which the SSH computer is asked which DNS server it uses. Names are
//! looked up by the SSH computer, all of them. With no server Kerberos fails, and the sign-in
//! goes on without it where it may.
//!
//! Not led so: a KDC proxy, which FreeRDP names to the library itself. And what the system's
//! configuration says of single realms isn't seen, since its servers would be too.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream, UdpSocket};
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use rdpfile::{Address, RdpFile};
use remote::Tunnel;

use crate::prompt;
use crate::srv;
use crate::tunnel::{Folder, Jump, Ssh};

/// The setting: the Kerberos server behind the tunnel.
pub const KDC: &str = "rustytsc kerberos server";
/// The setting: the realm, where the account names none.
const REALM: &str = "rustytsc kerberos realm";

const PORT: u16 = 88;
/// How long a server is looked for: a library before 1.22 waits 10 s for an answer.
const PATIENCE: Duration = Duration::from_secs(9);
/// One server's part of that: it may be there and never answer.
const EACH: Duration = Duration::from_secs(3);
/// How long no server found means that there is none: the library asks several times.
const NONE_FOR: Duration = Duration::from_secs(30);
/// The largest message taken, either way.
const LARGEST: usize = 1 << 20;
/// The most realms with a socket: a server may send the session on to others.
const MOST: usize = 24;

/// What the environment was, for the programs we start.
static BEFORE: OnceLock<Vec<(&'static str, Option<OsString>)>> = OnceLock::new();
/// The folder made by [`enter`], until the session takes it.
static MADE: Mutex<Option<Folder>> = Mutex::new(None);

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Until this goes, the configuration is there; then it goes too, if no session has it.
pub struct Entered(());

impl Drop for Entered {
    fn drop(&mut self) {
        locked(&MADE).take();
    }
}

/// Name our configuration to the library, where `file` has a tunnel. It sets environment
/// variables, so it is to be called while this process has one thread.
pub fn enter(file: &RdpFile) -> Result<Option<Entered>, String> {
    if Jump::of(file)?.is_none() {
        return Ok(None);
    }
    let failed = |e: io::Error| format!("Kerberos can't be led through the SSH tunnel: {e}");
    let folder = Folder::called("rustytsc-krb5-").map_err(failed)?;
    write(&folder, None, &[]).map_err(failed)?;
    let theirs = std::env::var_os("KRB5_CONFIG").filter(|v| !v.is_empty()).unwrap_or_else(|| "/etc/krb5.conf".into());
    let mut all = folder.0.join("krb5.conf").into_os_string();
    all.push(":");
    all.push(theirs);
    // Plugins are asked before the configuration, and name servers found from here: SSSD's,
    // and Samba's. (The latter's word is for all of winbind, so only where it is.)
    let mut set = vec![("KRB5_CONFIG", all), ("SSSD_KRB5_LOCATOR_DISABLE", "1".into())];
    if ["/usr/lib64", "/usr/lib", "/usr/lib/x86_64-linux-gnu", "/usr/lib/aarch64-linux-gnu"].iter().any(|d| std::path::Path::new(d).join("krb5/plugins/libkrb5/winbind_krb5_locator.so").exists()) {
        set.push(("_NO_WINBINDD", "1".into()));
    }
    let _ = BEFORE.set(set.iter().map(|(name, _)| (*name, std::env::var_os(name))).collect());
    for (name, value) in set {
        std::env::set_var(name, value);
    }
    *locked(&MADE) = Some(folder);
    Ok(Some(Entered(())))
}

/// Give `command` the environment as it was: `ssh` may sign in by Kerberos itself, from here.
pub fn leave(command: &mut Command) {
    for (name, before) in BEFORE.get().into_iter().flatten() {
        match before {
            Some(v) => command.env(name, v),
            None => command.env_remove(name),
        };
    }
}

/// The configuration: `realms` with where each one's server is, and no other. The system's
/// comes after it, so what isn't here is as it says there, but for its realms.
fn write(folder: &Folder, default: Option<&str>, realms: &[(String, String)]) -> io::Result<()> {
    let mut text = String::from(
        "[libdefaults]\n dns_lookup_kdc = false\n dns_lookup_realm = false\n dns_uri_lookup = false\n dns_canonicalize_hostname = false\n rdns = false\n noaddresses = true\n qualify_shortname = \"\"\n udp_preference_limit = 1\n",
    );
    text += &default.map_or(String::new(), |realm| format!(" default_realm = {realm}\n"));
    text += "[realms]*\n";
    for (realm, at) in realms {
        text += &format!(" {realm} = {{\n  kdc = {at}\n }}\n");
    }
    let (new, to) = (folder.0.join("krb5.conf.new"), folder.0.join("krb5.conf"));
    std::fs::write(&new, text)?;
    std::fs::rename(new, to)
}

/// `name` as a realm: a domain's name in capitals, and nothing that the configuration or a
/// DNS question would take for more.
fn realm(name: &str) -> Option<String> {
    let name = name.trim().trim_end_matches('.');
    let label = |l: &str| !l.is_empty() && l.len() <= 63 && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    (name.contains('.') && name.len() <= 253 && name.split('.').all(label) && name.parse::<IpAddr>().is_err()).then(|| name.to_ascii_uppercase())
}

/// A realm, and what is known of its server.
#[derive(Debug)]
struct Realm {
    name: String,
    /// The account's, which the server that the user names is for.
    account: AtomicBool,
    found: Mutex<Found>,
}

#[derive(Debug, Default)]
struct Found {
    at: Option<(String, u16)>,
    /// None was, then.
    none: Option<Instant>,
}

/// Our end of a realm's server.
enum End {
    Socket(UnixListener),
    /// For a library before 1.22, which knows no sockets: a port, for this user's programs.
    /// The library would try the same port by UDP when we give no answer: that is held, so that
    /// nobody else has it, and refuses.
    Port(TcpListener, #[allow(dead_code)] UdpSocket),
}

/// A port of 127.0.0.1's, by TCP, with nobody at the same by UDP.
fn port() -> io::Result<(TcpListener, UdpSocket)> {
    let mut last = io::Error::other("no port is free");
    for _ in 0..20 {
        let end = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let at = end.local_addr()?;
        // (Connected to itself, it takes nothing from anyone else, who is told so at once.)
        match UdpSocket::bind(at).and_then(|udp| udp.connect(at).map(|()| udp)) {
            Ok(udp) => return Ok((end, udp)),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// The Kerberos servers behind a session's tunnel.
pub struct Kerberos {
    tunnel: Arc<Ssh>,
    folder: Folder,
    server: Option<(String, u16)>,
    default: Option<String>,
    realms: Mutex<Vec<(Arc<Realm>, String)>>,
}

impl Kerberos {
    /// For the session of `file`, whose folder [`enter`] made.
    pub fn new(tunnel: Arc<Ssh>, file: &RdpFile) -> Result<Option<Arc<Self>>, String> {
        let Some(folder) = locked(&MADE).take() else { return Ok(None) };
        let server = match file.get_str(KDC).map(str::trim).filter(|v| !v.is_empty()) {
            None => None,
            Some(v) => Some(Address::parse(v, PORT).filter(|a| !a.socket()).map(|a| (a.host, a.port)).ok_or_else(|| format!("the Kerberos server can't be read ({})", prompt::clean(v, false)))?),
        };
        let default = file.get_str(REALM).and_then(realm);
        // (Else the system's, for an account that names none.)
        let its = default.clone().or_else(systems_realm);
        let this = Arc::new(Self { tunnel, folder, server, default, realms: Mutex::default() });
        this.know(&[(its, true)]);
        Ok(Some(this))
    }

    /// The account that signs in, and to which computer: from here on their realms have a
    /// server, before the library is asked for a ticket.
    pub fn account(self: &Arc<Self>, user: Option<&str>, domain: Option<&str>, host: Option<&str>) {
        let own = user.and_then(|u| u.rsplit_once('@')).map(|(_, d)| d);
        // (The account's domain may send the library on to the computer's.)
        let theirs = host.filter(|h| h.parse::<IpAddr>().is_err()).and_then(|h| h.split_once('.')).map(|(_, d)| d);
        self.know(&[(own.and_then(realm), true), (domain.and_then(realm), true), (theirs.and_then(realm), false)]);
    }

    /// Have a socket for each of these realms and those above them, by which domains of one
    /// forest lead to each other. The account's (`true`) come first.
    fn know(self: &Arc<Self>, names: &[(Option<String>, bool)]) {
        let mut realms = locked(&self.realms);
        let before = realms.len();
        for (name, account) in names.iter().filter_map(|(n, account)| Some((n.as_ref()?, account))).flat_map(|(n, account)| above(n).enumerate().map(|(i, n)| (n, *account && i == 0))) {
            if let Some((known, _)) = realms.iter().find(|(r, _)| r.name == name) {
                if account && !known.account.swap(true, Ordering::AcqRel) {
                    // (The server that the user names wasn't asked for it yet.)
                    if let Ok(mut found) = known.found.try_lock() {
                        found.none = None;
                    }
                }
                continue;
            }
            if realms.len() == MOST {
                break;
            }
            let realm = Arc::new(Realm { name: name.to_string(), account: AtomicBool::new(account), found: Mutex::default() });
            match self.serve(&realm, realms.len()) {
                Ok(at) => realms.push((realm, at)),
                Err(e) => eprintln!("kerberos: no way to {}'s server: {e}", realm.name),
            }
        }
        if realms.len() > before {
            let all: Vec<_> = realms.iter().map(|(r, at)| (r.name.clone(), at.clone())).collect();
            if let Err(e) = write(&self.folder, self.default.as_deref(), &all) {
                eprintln!("kerberos: its servers can't be named to the library: {e}");
            }
        }
    }

    /// Take the library's messages for `realm`, as long as the session has this. Where, as the
    /// configuration says it.
    fn serve(self: &Arc<Self>, realm: &Arc<Realm>, n: usize) -> io::Result<String> {
        let (end, at) = if takes_sockets() {
            let path = self.folder.0.join(format!("kdc-{n}"));
            let end = UnixListener::bind(&path)?;
            end.set_nonblocking(true)?;
            (End::Socket(end), path.to_string_lossy().into_owned())
        } else {
            let (end, udp) = port()?;
            end.set_nonblocking(true)?;
            let at = end.local_addr()?.to_string();
            (End::Port(end, udp), at)
        };
        let (this, realm) = (Arc::downgrade(self), realm.clone());
        std::thread::Builder::new().name("kerberos".into()).spawn(move || attend(&end, &this, &realm))?;
        Ok(at)
    }

    /// `realm`'s answer to `request`, from the first of its servers that gives one.
    fn ask(&self, realm: &Realm, request: &[u8]) -> Option<Vec<u8>> {
        let until = Instant::now() + PATIENCE;
        // (Held to the end: the library asks one thing at a time, or again when this is slow.)
        let mut found = locked(&realm.found);
        if let Some((host, port)) = found.at.clone() {
            if let Some(answer) = self.exchange(&host, port, request, until) {
                return Some(answer);
            }
            found.at = None;
        }
        if found.none.is_some_and(|t| t.elapsed() < NONE_FOR) {
            return None;
        }
        let named = self.server.clone().filter(|_| realm.account.load(Ordering::Acquire));
        let itself = Some((realm.name.to_ascii_lowercase(), PORT));
        let by_dns = std::iter::once_with(|| self.by_dns(realm, until)).flatten();
        for (host, port) in named.into_iter().chain(itself).chain(by_dns) {
            if crate::signals::cancelled() {
                return None;
            }
            if let Some(answer) = self.exchange(&host, port, request, until) {
                eprintln!("kerberos: {}'s server is {}:{port}, through the SSH tunnel", realm.name, prompt::clean(&host, false));
                *found = Found { at: Some((host, port)), none: None };
                return Some(answer);
            }
        }
        if crate::signals::cancelled() {
            return None;
        }
        eprintln!("kerberos: no server of {}'s was found through the SSH tunnel", realm.name);
        found.none = Some(Instant::now());
        None
    }

    fn by_dns(&self, realm: &Realm, until: Instant) -> Vec<(String, u16)> {
        let name = format!("_kerberos._tcp.{}", realm.name.to_ascii_lowercase());
        for server in self.tunnel.resolvers(until.min(Instant::now() + EACH)) {
            let Some((id, question)) = srv::question(&name) else { break };
            let answer = self.with(&server, srv::PORT, until, |stream| {
                stream.write_all(&[&(question.len() as u16).to_be_bytes()[..], &question].concat())?;
                let mut len = [0; 2];
                stream.read_exact(&mut len)?;
                let mut answer = vec![0; u16::from_be_bytes(len).into()];
                stream.read_exact(&mut answer)?;
                Ok(answer)
            });
            if let Some(servers) = answer.and_then(|a| srv::answer(id, &a)) {
                return servers;
            }
        }
        Vec::new()
    }

    fn exchange(&self, host: &str, port: u16, request: &[u8], until: Instant) -> Option<Vec<u8>> {
        self.with(host, port, until, |stream| {
            send(stream, request)?;
            receive(stream)
        })
    }

    /// What `talk` gets from `host` at the tunnel's end, within one server's part of the time.
    fn with<T>(&self, host: &str, port: u16, until: Instant, talk: impl FnOnce(&mut Limited) -> io::Result<T>) -> Option<T> {
        let until = until.min(Instant::now() + EACH);
        if until.saturating_duration_since(Instant::now()) < Duration::from_millis(100) {
            return None;
        }
        let stream = UnixStream::connect(self.tunnel.socket_to(host, port).ok()?).ok()?;
        match talk(&mut Limited { stream, until }) {
            Ok(got) => Some(got),
            Err(e) => {
                // What `ssh` says of a computer it couldn't reach is no word on the session's
                // own. If nothing was heard at all, it may say so much later.
                if self.tunnel.trouble(true).is_none() && e.kind() == io::ErrorKind::TimedOut {
                    self.tunnel.gave_up();
                }
                None
            }
        }
    }
}

/// A stream with a time for all that goes over it, and not for each piece: one that comes a
/// byte at a time ends too, and so does all of it when the session is asked to.
struct Limited {
    stream: UnixStream,
    until: Instant,
}

impl Limited {
    fn step<T>(&mut self, mut now: impl FnMut(&mut UnixStream) -> io::Result<T>) -> io::Result<T> {
        loop {
            let left = self.until.saturating_duration_since(Instant::now()).min(Duration::from_millis(200));
            if left.is_zero() || crate::signals::cancelled() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            self.stream.set_read_timeout(Some(left)).and_then(|()| self.stream.set_write_timeout(Some(left)))?;
            match now(&mut self.stream) {
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted) => {}
                done => return done,
            }
        }
    }
}

impl Read for Limited {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.step(|s| s.read(buf))
    }
}

impl Write for Limited {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.step(|s| s.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// `realm` and the domains above it, but for the last of its name.
fn above(realm: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(realm), |r| r.split_once('.').map(|(_, up)| up)).filter(|r| r.contains('.'))
}

/// The realm of accounts that name none, by the system's configuration (which comes after
/// ours): as the library has it.
fn systems_realm() -> Option<String> {
    use std::ffi::{c_char, c_void, CStr};
    type Make = unsafe extern "C" fn(*mut *mut c_void) -> i32;
    type Get = unsafe extern "C" fn(*mut c_void, *mut *mut c_char) -> i32;
    type Give = unsafe extern "C" fn(*mut c_void, *mut c_char);
    type End = unsafe extern "C" fn(*mut c_void);
    // SAFETY: the library's functions as krb5.h has them, on a context of our own, each result
    // given back by the function for it.
    unsafe {
        let named = |n: &CStr| Some(libc::dlsym(libc::RTLD_DEFAULT, n.as_ptr())).filter(|p| !p.is_null());
        let make = std::mem::transmute::<*mut c_void, Make>(named(c"krb5_init_context")?);
        let get = std::mem::transmute::<*mut c_void, Get>(named(c"krb5_get_default_realm")?);
        let give = std::mem::transmute::<*mut c_void, Give>(named(c"krb5_free_default_realm")?);
        let end = std::mem::transmute::<*mut c_void, End>(named(c"krb5_free_context")?);
        let mut ctx = std::ptr::null_mut();
        if make(&mut ctx) != 0 {
            return None;
        }
        let mut name = std::ptr::null_mut();
        let its = (get(ctx, &mut name) == 0 && !name.is_null()).then(|| CStr::from_ptr(name).to_string_lossy().into_owned());
        if !name.is_null() {
            give(ctx, name);
        }
        end(ctx);
        its.as_deref().and_then(realm)
    }
}

/// Kerberos' messages over a stream: the length, and as many bytes.
fn receive(from: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut len = [0; 4];
    from.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len == 0 || len > LARGEST {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut message = vec![0; len];
    from.read_exact(&mut message)?;
    Ok(message)
}

fn send(to: &mut impl Write, message: &[u8]) -> io::Result<()> {
    let mut all = Vec::with_capacity(message.len() + 4);
    all.extend_from_slice(&(message.len() as u32).to_be_bytes());
    all.extend_from_slice(message);
    to.write_all(&all)
}

/// Answer what comes to `end`, until the session is over.
fn attend(end: &End, of: &Weak<Kerberos>, realm: &Realm) {
    use std::os::fd::AsRawFd;
    let fd = match end {
        End::Socket(l) => l.as_raw_fd(),
        End::Port(l, _) => l.as_raw_fd(),
    };
    loop {
        let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        // SAFETY: a valid pollfd for the length of the call.
        let ready = unsafe { libc::poll(&mut p, 1, 250) } > 0;
        let Some(kerberos) = of.upgrade() else { return };
        if !ready {
            continue;
        }
        match end {
            End::Socket(l) => drop(l.accept().and_then(|(s, _)| {
                s.set_nonblocking(false)?;
                s.set_read_timeout(Some(EACH))?;
                one(s, &kerberos, realm)
            })),
            End::Port(l, _) => drop(l.accept().and_then(|(s, _)| {
                if !ours(&s) {
                    return Ok(());
                }
                s.set_nonblocking(false)?;
                s.set_read_timeout(Some(EACH))?;
                one(s, &kerberos, realm)
            })),
        }
    }
}

fn one(mut stream: impl Read + Write, kerberos: &Kerberos, realm: &Realm) -> io::Result<()> {
    let request = receive(&mut stream)?;
    match kerberos.ask(realm, &request) {
        Some(answer) => send(&mut stream, &answer),
        // (Closed with nothing said: the library goes on at once.)
        None => Ok(()),
    }
}

/// Whether this user's program is at the other end of `stream`, a connection on this computer.
fn ours(stream: &TcpStream) -> bool {
    let (Ok(here), Ok(there)) = (stream.local_addr(), stream.peer_addr()) else { return false };
    // SAFETY: it only says who we are.
    let me = unsafe { libc::getuid() };
    std::fs::read_to_string("/proc/net/tcp").is_ok_and(|table| owner(&table, there.port(), here.port()) == Some(me))
}

/// Who has the connection from `from` to `to`, both of 127.0.0.1's ports, by the kernel's table.
fn owner(table: &str, from: u16, to: u16) -> Option<u32> {
    let (from, to) = (format!("0100007F:{from:04X}"), format!("0100007F:{to:04X}"));
    table.lines().map(|l| l.split_whitespace().collect::<Vec<_>>()).find(|f| f.get(1) == Some(&from.as_str()) && f.get(2) == Some(&to.as_str()))?.get(7)?.parse().ok()
}

/// Whether the library takes a socket for a server: from 1.22 on, which has this function.
fn takes_sockets() -> bool {
    // SAFETY: a look for a name among the libraries that are loaded.
    unsafe { !libc::dlsym(libc::RTLD_DEFAULT, c"k5_print_addr".as_ptr()).is_null() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_realm_is_a_domains_name() {
        assert_eq!(realm(" corp.Example. ").as_deref(), Some("CORP.EXAMPLE"));
        for bad in ["", "CORP", "10.0.0.1", "a..b", "a.b\n[x]", "a.b = {", "a.b c", "-x/.y", "a.b}", &format!("{}.x", "a".repeat(64))] {
            assert_eq!(realm(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn only_ones_own_programs_are_answered_on_a_port() {
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   0: 0100007F:9C40 0100007F:1F90 01 00000000:00000000 00:00000000 00000000  1001        0 1 1\n   1: 0100007F:1F90 0100007F:9C40 01 00000000:00000000 00:00000000 00000000  1000        0 2 1\n";
        assert_eq!((owner(table, 0x9C40, 0x1F90), owner(table, 0x1F90, 0x9C40), owner(table, 1, 2)), (Some(1001), Some(1000), None));
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let _c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        assert!(ours(&l.accept().unwrap().0));
    }

    #[test]
    fn nobody_else_has_the_port_by_udp() {
        let (tcp, _held) = port().unwrap();
        let at = tcp.local_addr().unwrap();
        assert!(UdpSocket::bind(at).is_err());
        let asks = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        asks.connect(at).unwrap();
        asks.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        asks.send(b"who").unwrap();
        assert_eq!(asks.recv(&mut [0; 9]).unwrap_err().kind(), io::ErrorKind::ConnectionRefused, "told at once");
    }

    #[test]
    fn a_stream_has_one_time_for_all() {
        let (mut far, near) = UnixStream::pair().unwrap();
        // A byte now and then, of a message that is said to be long.
        std::thread::spawn(move || while far.write_all(&[0]).is_ok() {
            std::thread::sleep(Duration::from_millis(50));
        });
        let start = Instant::now();
        let mut limited = Limited { stream: near, until: start + Duration::from_millis(400) };
        assert_eq!(limited.read_exact(&mut [0; 1000]).unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(2));
        let (_, gone) = UnixStream::pair().unwrap();
        assert_eq!(Limited { stream: gone, until: start + Duration::from_secs(9) }.read_exact(&mut [0]).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn a_domain_leads_to_those_above_it() {
        assert_eq!(above("EU.SALES.CORP.EXAMPLE").collect::<Vec<_>>(), ["EU.SALES.CORP.EXAMPLE", "SALES.CORP.EXAMPLE", "CORP.EXAMPLE"]);
    }

    #[test]
    fn a_message_comes_whole_or_not() {
        let mut wire = Vec::new();
        send(&mut wire, b"abc").unwrap();
        assert_eq!(wire, [0, 0, 0, 3, b'a', b'b', b'c']);
        assert_eq!(receive(&mut &wire[..]).unwrap(), b"abc");
        assert!(receive(&mut &wire[..5]).is_err() && receive(&mut &[0u8, 0, 0, 0][..]).is_err() && receive(&mut &[0xffu8; 8][..]).is_err());
    }

    #[test]
    fn the_library_is_told_of_our_ends_alone() {
        let folder = Folder::called("rustytsc-krb5-test-").unwrap();
        write(&folder, Some("CORP.EXAMPLE"), &[("CORP.EXAMPLE".into(), "/r/kdc-0".into()), ("EU.CORP.EXAMPLE".into(), "127.0.0.1:4000".into())]).unwrap();
        let text = std::fs::read_to_string(folder.0.join("krb5.conf")).unwrap();
        for part in [" dns_lookup_kdc = false\n", " dns_uri_lookup = false\n", " default_realm = CORP.EXAMPLE\n", "[realms]*\n CORP.EXAMPLE = {\n  kdc = /r/kdc-0\n }\n EU.CORP.EXAMPLE = {\n  kdc = 127.0.0.1:4000\n }\n"] {
            assert!(text.contains(part), "{part:?} in {text}");
        }
    }
}
