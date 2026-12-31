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

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream};
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::Command;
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
/// The library waits 10 s for an answer.
const PATIENCE: Duration = Duration::from_secs(9);
/// One server's part of that: it may be there and never answer.
const EACH: Duration = Duration::from_secs(3);
/// How long no server found means that there is none: the library asks several times.
const NONE_FOR: Duration = Duration::from_secs(30);
/// The largest message taken, either way.
const LARGEST: usize = 1 << 20;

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
    // (The second: SSSD's plugin tells the library of servers it found from here.)
    let set = [("KRB5_CONFIG", all), ("SSSD_KRB5_LOCATOR_DISABLE", "1".into())];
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
        "[libdefaults]\n dns_lookup_kdc = false\n dns_lookup_realm = false\n dns_uri_lookup = false\n dns_canonicalize_hostname = false\n rdns = false\n qualify_shortname = \"\"\n udp_preference_limit = 1\n",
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
    account: bool,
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
    Port(TcpListener),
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
        let this = Arc::new(Self { tunnel, folder, server, default: default.clone(), realms: Mutex::default() });
        this.know([(default, true)]);
        this.account(file.get_str("username"), file.get_str("domain"), None);
        Ok(Some(this))
    }

    /// The account that signs in, and to which computer: from here on their realms have a
    /// server, before the library is asked for a ticket.
    pub fn account(self: &Arc<Self>, user: Option<&str>, domain: Option<&str>, host: Option<&str>) {
        let own = user.and_then(|u| u.rsplit_once('@')).map(|(_, d)| d);
        // (The account's domain may send the library on to the computer's.)
        let theirs = host.filter(|h| h.parse::<IpAddr>().is_err()).and_then(|h| h.split_once('.')).map(|(_, d)| d);
        self.know([(own.and_then(realm), true), (domain.and_then(realm), true), (theirs.and_then(realm), false)]);
    }

    fn know<const N: usize>(self: &Arc<Self>, names: [(Option<String>, bool); N]) {
        let mut realms = locked(&self.realms);
        let before = realms.len();
        for (name, account) in names {
            let Some(name) = name.filter(|n| !realms.iter().any(|(r, _)| r.name == *n)) else { continue };
            let realm = Arc::new(Realm { name, account, found: Mutex::default() });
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
            let end = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
            end.set_nonblocking(true)?;
            let at = end.local_addr()?.to_string();
            (End::Port(end), at)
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
        let named = self.server.clone().filter(|_| realm.account);
        let itself = Some((realm.name.to_ascii_lowercase(), PORT));
        let by_dns = std::iter::once_with(|| self.by_dns(realm, until)).flatten();
        for (host, port) in named.into_iter().chain(itself).chain(by_dns) {
            if let Some(answer) = self.exchange(&host, port, request, until) {
                eprintln!("kerberos: {}'s server is {}:{port}, through the SSH tunnel", realm.name, prompt::clean(&host, false));
                *found = Found { at: Some((host, port)), none: None };
                return Some(answer);
            }
        }
        eprintln!("kerberos: no server of {}'s was found through the SSH tunnel", realm.name);
        found.none = Some(Instant::now());
        None
    }

    fn by_dns(&self, realm: &Realm, until: Instant) -> Vec<(String, u16)> {
        let name = format!("_kerberos._tcp.{}", realm.name.to_ascii_lowercase());
        for server in self.tunnel.resolvers() {
            let asked = srv::question(&name).and_then(|(id, question)| {
                let mut stream = self.reach(&server, srv::PORT, until)?;
                stream.write_all(&(question.len() as u16).to_be_bytes()).and_then(|()| stream.write_all(&question)).ok()?;
                let mut len = [0; 2];
                stream.read_exact(&mut len).ok()?;
                let mut answer = vec![0; u16::from_be_bytes(len).into()];
                stream.read_exact(&mut answer).ok()?;
                srv::answer(id, &answer)
            });
            match asked {
                Some(servers) => return servers,
                None => self.reached_nothing(),
            }
        }
        Vec::new()
    }

    /// A stream to `host` at the tunnel's end.
    fn reach(&self, host: &str, port: u16, until: Instant) -> Option<UnixStream> {
        let left = until.checked_duration_since(Instant::now()).filter(|d| *d > Duration::from_millis(100))?.min(EACH);
        let stream = UnixStream::connect(self.tunnel.socket_to(host, port).ok()?).ok()?;
        stream.set_read_timeout(Some(left)).and_then(|()| stream.set_write_timeout(Some(left))).ok()?;
        Some(stream)
    }

    fn exchange(&self, host: &str, port: u16, request: &[u8], until: Instant) -> Option<Vec<u8>> {
        let answer = self.reach(host, port, until).and_then(|mut stream| {
            send(&mut stream, request).ok()?;
            receive(&mut stream).ok()
        });
        if answer.is_none() {
            self.reached_nothing();
        }
        answer
    }

    /// Take what `ssh` said of a computer it couldn't reach: it is no word on the session's own.
    fn reached_nothing(&self) {
        self.tunnel.trouble(true);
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
        End::Port(l) => l.as_raw_fd(),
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
            End::Port(l) => drop(l.accept().and_then(|(s, _)| {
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
