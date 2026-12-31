//! `rustytsc ssh tunnel`: the way to a server through a computer that has SSH, made by the
//! system's `ssh`. So the user's keys, agent, `~/.ssh/config` and known computers count as
//! they do in a terminal. What it asks, it asks through this program, started once more as
//! its `SSH_ASKPASS` ([`answer`]), and so in our dialogs. The ports it leads to are sockets
//! in a folder that only this user can enter: a port on 127.0.0.1 would be everyone's here.
//! An RDP server may send the session on to another computer: a way there is added to the
//! `ssh` that runs. A SPICE server's go by [`crate::beside`], which makes them faster over a distance.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rdpfile::{Address, RdpFile};
use remote::NoTunnel;
use zeroize::Zeroizing;

use crate::{beside, kerberos, prompt};

/// The setting: the computer with SSH, as one would write it after `ssh`.
pub const KEY: &str = "rustytsc ssh tunnel";

/// The setting: a script is run there, which makes a SPICE session faster.
pub const HELPER: &str = "rustytsc ssh helper";

/// Tells this program that `ssh` started it to ask something: the socket to ask on.
const ASK: &str = "RUSTYTSC_SSH_ASK";

/// How the name of a tunnel's folder begins.
const FOLDER: &str = "rustytsc-ssh-";

/// The longest question taken, and the most lines of `ssh`'s kept.
const MAX_QUESTION: u64 = 16 << 10;
const LINES: usize = 40;

/// The computer to go through: `user@host:port`, where the host may be a name of
/// `~/.ssh/config`'s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Jump {
    user: Option<String>,
    host: String,
    port: Option<u16>,
}

/// A name that `ssh` can only take for one: no option, and nothing it (or a command of the
/// user's configuration, which may have the name put in) would expand.
fn plain(name: &str, more: &str) -> bool {
    !name.is_empty() && !name.starts_with('-') && name.chars().all(|c| c.is_alphanumeric() || more.contains(c))
}

impl Jump {
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        let s = s.strip_prefix("ssh://").unwrap_or(s).trim_end_matches('/');
        let (user, at) = match s.rsplit_once('@') {
            Some((user, at)) => (Some(user.to_string()), at),
            None => (None, s),
        };
        // (Port 0 for none given: that is then the configuration's, or 22.)
        let Address { host, port } = Address::parse(at, 0)?;
        let good = plain(&host, ".-_:") && user.as_ref().is_none_or(|u| plain(u, ".-_@+"));
        good.then_some(Self { user, host, port: (port != 0).then_some(port) })
    }

    /// `file`'s, if it names one that can be used.
    pub fn of(file: &RdpFile) -> Result<Option<Self>, String> {
        match file.get_str(KEY).map(str::trim).filter(|v| !v.is_empty()) {
            None => Ok(None),
            Some(v) => Self::parse(v).map(Some).ok_or_else(|| format!("its SSH tunnel can't be used ({}): only user@name:port can", prompt::clean(v, false))),
        }
    }

    /// The name that what is kept for `host` is under: the same name may be another
    /// computer when it is looked up there (`localhost` always is).
    pub fn kept(&self, host: &str) -> String {
        format!("{host}/ssh:{self}")
    }

    /// A folder's name for what is kept of the computers behind it.
    pub fn folder(&self) -> String {
        format!("ssh-{self}").to_lowercase()
    }
}

impl std::fmt::Display for Jump {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(user) = &self.user {
            write!(f, "{user}@")?;
        }
        match self.port {
            Some(port) if self.host.contains(':') => write!(f, "[{}]:{port}", self.host),
            Some(port) => write!(f, "{}:{port}", self.host),
            None => f.write_str(&self.host),
        }
    }
}

/// Whether `ssh` can be told to go to `host`: a computer's name or address, or a socket.
fn can_be_led_to(host: &str) -> Result<(), String> {
    let good = match host.strip_prefix('/') {
        Some(path) => plain(path, "./-_"),
        None => plain(host, ".-_:"),
    };
    if good { Ok(()) } else { Err(format!("{} can't be reached through an SSH tunnel: it isn't a computer's name", prompt::clean(host, false))) }
}

/// A way for `ssh`'s `-L`: from the socket `ours` to `host`'s `port`.
fn way(ours: &Path, host: &str, port: u16) -> OsString {
    let mut way = ours.as_os_str().to_owned();
    way.push(match host {
        path if path.starts_with('/') => format!(":{path}"),
        host if host.contains(':') => format!(":[{host}]:{port}"),
        host => format!(":{host}:{port}"),
    });
    way
}

/// Whether `host` is the computer that `ssh` signs in to, or a socket on it: nothing goes
/// over a network after the tunnel's end.
pub fn ends_there(host: &str) -> bool {
    host.starts_with('/') || host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|a| a.is_loopback())
}

/// A tunnel to `host`'s `ports`, made when it is first needed and again when it broke.
#[derive(Debug)]
pub struct Ssh {
    jump: Jump,
    host: String,
    ports: Vec<u16>,
    /// To a SPICE server; and whether the script is to be run there, and could be so far.
    spice: Option<Arc<AtomicBool>>,
    /// Ways to other computers may be asked for ([`remote::Tunnel::socket_to`]).
    further: bool,
    /// The script ended by itself, and a channel with it: nobody was told yet.
    fell: Arc<AtomicBool>,
    running: Mutex<Option<Running>>,
}

impl Ssh {
    pub fn new(jump: Jump, host: &str, ports: Vec<u16>) -> Result<Self, String> {
        can_be_led_to(host)?;
        Ok(Self { jump, host: host.to_string(), ports, spice: None, further: false, fell: Arc::default(), running: Mutex::default() })
    }

    /// The same, to a server that may send the session on to other computers.
    pub fn and_further(self) -> Self {
        Self { further: true, ..self }
    }

    /// The same, to a SPICE server, with the script beside it or not.
    pub fn for_spice(self, helped: bool) -> Self {
        // (It connects to ports alone.)
        if helped && self.host.starts_with('/') {
            eprintln!("ssh: the helper can't reach a socket: the tunnel goes without");
        }
        Self { spice: Some(Arc::new(AtomicBool::new(helped && !self.host.starts_with('/')))), ..self }
    }

    fn helped(&self) -> bool {
        self.spice.as_ref().is_some_and(|s| s.load(Ordering::Relaxed))
    }

    /// What `ssh` is told, for sockets in `folder`.
    fn arguments(&self, folder: &Path) -> Vec<OsString> {
        let mut all: Vec<OsString> = ["-N", "-T", "-a", "-x", "-S"].map(Into::into).into();
        if self.helped() || self.further {
            // The script is run through this one, and further ways are added to it, with no
            // new sign-in.
            all.extend([control(folder), "-M".into(), "-o".into(), "ControlPersist=no".into()]);
        } else {
            all.push("none".into());
        }
        if self.helped() {
            // (The many small pieces of a page of text pack well together.)
            all.extend(["-o".into(), "Compression=yes".into()]);
        }
        // (Its own words are read, so they are to come; a link that died is noticed. And the
        // user's settings for this computer may drop every forwarding, or send ssh off on its
        // own.)
        for option in ["LogLevel=INFO", "RemoteCommand=none", "ClearAllForwardings=no", "ForkAfterAuthentication=no", "ConnectTimeout=15", "ServerAliveInterval=5", "ServerAliveCountMax=3"] {
            all.extend(["-o".into(), option.into()]);
        }
        for port in &self.ports {
            all.extend(["-L".into(), way(&folder.join(port.to_string()), &self.host, *port)]);
        }
        if let Some(port) = self.jump.port {
            all.extend(["-p".into(), port.to_string().into()]);
        }
        if let Some(user) = &self.jump.user {
            all.extend(["-l".into(), user.into()]);
        }
        all.extend(["--".into(), self.jump.host.clone().into()]);
        all
    }

    fn start(&self) -> Result<Running, NoTunnel> {
        let failed = |e: std::io::Error| NoTunnel::Refused(format!("the SSH tunnel can't be made: {e}"));
        let folder = Folder::new().map_err(failed)?;
        let asking = folder.0.join("ask");
        let questions = UnixListener::bind(&asking).map_err(failed)?;
        let mut ssh = Command::new("ssh");
        bundle::restore(&mut ssh);
        kerberos::leave(&mut ssh);
        ssh.args(self.arguments(&folder.0)).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        ssh.env("SSH_ASKPASS", std::env::current_exe().map_err(failed)?).env("SSH_ASKPASS_REQUIRE", "force").env(ASK, &asking);
        let said = Arc::new(Mutex::new(Said::default()));
        let (tx, started) = std::sync::mpsc::channel();
        let (theirs, jump) = (said.clone(), self.jump.to_string());
        // SAFETY: prctl alone, which may be called there.
        unsafe {
            ssh.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            })
        };
        // (It ends with the thread that started it, so that thread stays with it.)
        std::thread::Builder::new()
            .name("ssh".into())
            .spawn(move || match ssh.spawn() {
                Ok(child) => {
                    let _ = tx.send(Ok(()));
                    attend(child, &questions, &jump, &theirs);
                }
                Err(e) => drop(tx.send(Err(e))),
            })
            .map_err(failed)?;
        match started.recv() {
            Ok(Ok(())) => {
                eprintln!("ssh: a tunnel through {}", prompt::clean(&self.jump.to_string(), false));
                Ok(Running { folder, said, served: Vec::new(), further: Vec::new() })
            }
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => Err(NoTunnel::Refused("the SSH tunnel needs the ssh program, which isn't installed (openssh-client)".into())),
            Ok(Err(e)) => Err(failed(e)),
            Err(_) => Err(failed(std::io::Error::other("its thread ended"))),
        }
    }

    /// The way to `port` by `ssh`'s socket `to`, which is there: a socket of ours.
    fn beside(&self, folder: &Path, port: u16, to: PathBuf) -> std::io::Result<(PathBuf, beside::Served)> {
        let ours = folder.join(format!("{port}.way"));
        let listener = UnixListener::bind(&ours)?;
        let helper = self.spice.clone().filter(|_| self.helped()).map(|works| {
            let (control, jump, host) = (control(folder), self.jump.clone(), self.host.clone());
            let run = move || {
                let mut ssh = Command::new("ssh");
                bundle::restore(&mut ssh);
                kerberos::leave(&mut ssh);
                ssh.args(["-T", "-a", "-x", "-S"]).arg(&control);
                // (By the one that runs, or not at all.)
                for option in ["ControlMaster=no", "BatchMode=yes", "ProxyCommand=false", "RemoteCommand=none", "ClearAllForwardings=yes", "ForkAfterAuthentication=no", "StdinNull=no", "SessionType=default"] {
                    ssh.args(["-o", option]);
                }
                ssh.args(["--", &jump.host, &format!("bash -s {host} {port}")]);
                ssh
            };
            beside::Helper { run: Box::new(run), on: prompt::clean(&self.jump.to_string(), false), works, fell: self.fell.clone() }
        });
        beside::serve(listener, beside::Way::new(to, helper)).map(|served| (ours, served))
    }

    fn running(&self) -> MutexGuard<'_, Option<Running>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Have the `ssh` of `folder` lead from the socket `ours` to another computer too.
    fn lead_on(&self, folder: &Path, ours: &Path, host: &str, port: u16) -> Result<(), String> {
        let mut ssh = Command::new("ssh");
        bundle::restore(&mut ssh);
        kerberos::leave(&mut ssh);
        // (Not by the user's configuration: that may drop all forwardings, or ask for others.)
        ssh.args(["-F", "none", "-S"]).arg(control(folder)).args(["-O", "forward", "-L"]).arg(way(ours, host, port)).args(["--", &self.jump.host]);
        let done = ssh.stdin(Stdio::null()).stdout(Stdio::null()).output().map_err(|e| e.to_string())?;
        if done.status.success() {
            return Ok(());
        }
        let said = String::from_utf8_lossy(&done.stderr);
        Err(said.lines().rev().find(|l| !l.trim().is_empty()).map_or_else(|| "ssh doesn't say why".to_string(), |l| prompt::clean(l.trim(), false)))
    }

    /// A stream to a computer beside the server was given up, with no word of whether it had
    /// come through: when `ssh` says that it didn't, that isn't of the session's own.
    pub fn gave_up(&self) {
        if let Some(now) = self.running().as_ref() {
            said(&now.said).given_up += 1;
        }
    }

    /// The DNS servers that the SSH computer uses, by its /etc/resolv.conf: the one thing it is
    /// asked to run something for (`cat`). None where it can't or won't, or hasn't by `until`.
    pub fn resolvers(&self, until: std::time::Instant) -> Vec<String> {
        let Some(folder) = self.running().as_ref().map(|now| now.folder.0.clone()) else { return Vec::new() };
        let mut ssh = Command::new("ssh");
        bundle::restore(&mut ssh);
        kerberos::leave(&mut ssh);
        // (By the one that runs, or not at all; and what it may run instead gets no input.)
        ssh.args(["-F", "none", "-T", "-a", "-x", "-S"]).arg(control(&folder)).args(["-o", "ControlMaster=no", "-o", "BatchMode=yes", "-o", "ProxyCommand=false"]);
        ssh.args(["--", &self.jump.host, "cat /etc/resolv.conf"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        let Ok(mut child) = ssh.spawn() else { return Vec::new() };
        let mut out = child.stdout.take().expect("piped");
        // SAFETY: flags of a descriptor that is open.
        unsafe { libc::fcntl(out.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
        let mut text = Vec::new();
        // (What is there, never waited for: something else may hold the other end. And no more
        // than such a file has: what it runs instead may never stop.)
        let mut take = |text: &mut Vec<u8>| {
            let mut buf = [0; 4096];
            while text.len() < 16 << 10 {
                let Ok(n @ 1..) = out.read(&mut buf) else { break };
                text.extend_from_slice(&buf[..n]);
            }
        };
        while matches!(child.try_wait(), Ok(None)) && std::time::Instant::now() < until && !crate::signals::cancelled() {
            take(&mut text);
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = child.kill();
        let _ = child.wait();
        take(&mut text);
        named_resolvers(&String::from_utf8_lossy(&text))
    }

    /// The tunnel with its socket for `port` there, made if there is none or it broke.
    fn up(&self, port: u16) -> Result<MutexGuard<'_, Option<Running>>, NoTunnel> {
        // (Held while it is made: the screens of one computer wait for the one tunnel.)
        let mut running = self.running();
        // (What was so of the connection before.)
        self.fell.store(false, Ordering::Release);
        if running.as_ref().is_none_or(|r| said(&r.said).ended) {
            *running = None;
            *running = Some(self.start()?);
        }
        let now = running.as_ref().expect("just made");
        let socket = now.folder.0.join(port.to_string());
        // (It makes them once it is signed in.)
        while !socket.exists() {
            let ended = running.as_ref().and_then(|now| {
                let s = said(&now.said);
                let unmade = s.unmade.as_ref().map(|why| NoTunnel::Failed(format!("no SSH tunnel through {}: {why}", self.jump)));
                if s.ended { Some(s.why(&self.jump)) } else { unmade }
            });
            let why = if crate::signals::cancelled() { Some(NoTunnel::Cancelled) } else { ended };
            if let Some(why) = why {
                *running = None;
                return Err(why);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(running)
    }
}

impl remote::Tunnel for Ssh {
    fn socket(&self, port: u16) -> Result<PathBuf, NoTunnel> {
        let mut running = self.up(port)?;
        let now = running.as_mut().expect("it is up");
        let socket = now.folder.0.join(port.to_string());
        if self.spice.is_none() {
            return Ok(socket);
        }
        if let Some((_, ours, _)) = now.served.iter().find(|(p, ..)| *p == port) {
            return Ok(ours.clone());
        }
        let (ours, served) = self.beside(&now.folder.0, port, socket).map_err(|e| NoTunnel::Failed(format!("the SSH tunnel can't be used: {e}")))?;
        now.served.push((port, ours.clone(), served));
        Ok(ours)
    }

    fn socket_to(&self, host: &str, port: u16) -> Result<PathBuf, NoTunnel> {
        if host.eq_ignore_ascii_case(&self.host) && self.ports.contains(&port) {
            return self.socket(port);
        }
        // (A server may have named it: a computer, and no socket on the SSH computer.)
        if host.starts_with('/') {
            return Err(NoTunnel::Failed("the session was sent on to a socket, which is no computer".into()));
        }
        can_be_led_to(host).map_err(NoTunnel::Failed)?;
        let mut running = self.up(self.ports[0])?;
        let now = running.as_mut().expect("it is up");
        if let Some((.., ours)) = now.further.iter().find(|(h, p, _)| h.eq_ignore_ascii_case(host) && *p == port) {
            return Ok(ours.clone());
        }
        let ours = now.folder.0.join(format!("{port}-{}", now.further.len() + 1));
        self.lead_on(&now.folder.0, &ours, host, port)
            .map_err(|why| NoTunnel::Failed(format!("the SSH tunnel through {} can't lead on to {}: {why}", self.jump, prompt::clean(host, false))))?;
        eprintln!("ssh: the tunnel leads to {} too", prompt::clean(host, false));
        now.further.push((host.to_string(), port, ours.clone()));
        Ok(ours)
    }

    fn trouble(&self, closed: bool) -> Option<String> {
        let running = self.running();
        let now = running.as_ref()?;
        let why = soon(closed, || said(&now.said).unopened.take())?;
        Some(format!("{} can't connect to it: {why}", self.jump))
    }

    fn broke(&self) -> bool {
        let running = self.running();
        let Some(now) = running.as_ref() else { return true };
        // (Its streams close a moment before it is seen to have ended.)
        soon(true, || (self.fell.swap(false, Ordering::AcqRel) || said(&now.said).ended).then_some(())).is_some()
    }
}

/// The servers that a resolv.conf names, three at most as DNS has it. Addresses alone.
fn named_resolvers(text: &str) -> Vec<String> {
    let addresses = text.lines().filter_map(|l| l.trim().strip_prefix("nameserver")?.split_whitespace().next()?.parse::<std::net::IpAddr>().ok());
    addresses.take(3).map(|a| a.to_string()).collect()
}

/// The socket by which further commands go through the `ssh` that runs. (It puts words of its
/// own in where it finds a "%".)
fn control(folder: &Path) -> OsString {
    folder.join("control").to_string_lossy().replace('%', "%%").into()
}

/// What `found` finds, now or (`wait`) in the next moments.
fn soon<T>(wait: bool, mut found: impl FnMut() -> Option<T>) -> Option<T> {
    let until = std::time::Instant::now() + Duration::from_millis(if wait { 300 } else { 0 });
    loop {
        let it = found();
        if it.is_some() || std::time::Instant::now() >= until {
            return it;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// An `ssh` that was started. Dropped, it is ended.
#[derive(Debug)]
struct Running {
    folder: Folder,
    said: Arc<Mutex<Said>>,
    /// The ports that go by a socket of ours: until this is dropped.
    served: Vec<(u16, PathBuf, beside::Served)>,
    /// The ways to other computers, added since, with their sockets.
    further: Vec<(String, u16, PathBuf)>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let s = said(&self.said);
        if let Some(pid) = s.pid.filter(|_| !s.ended) {
            // SAFETY: our child, which nobody has waited for yet (`ended` says so).
            unsafe { libc::kill(pid, libc::SIGTERM) };
        }
    }
}

/// What came of an `ssh`.
#[derive(Debug, Default)]
struct Said {
    pid: Option<i32>,
    ended: bool,
    /// The user gave up at a question.
    cancelled: bool,
    lines: VecDeque<String>,
    /// Why it couldn't take a stream to the server.
    unopened: Option<String>,
    /// Streams given up before it had said whether they came through ([`Ssh::gave_up`]).
    given_up: usize,
    /// Why it couldn't make our sockets: it stays all the same.
    unmade: Option<String>,
}

fn said(s: &Mutex<Said>) -> MutexGuard<'_, Said> {
    s.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Said {
    fn line(&mut self, line: &str) {
        let line = prompt::clean(line.trim(), false);
        if line.is_empty() {
            return;
        }
        eprintln!("ssh: {line}");
        // "channel 2: open failed: connect failed: Connection refused"
        if let Some((_, why)) = line.split_once(": open failed: ") {
            // (It names a channel and no computer. One that was given up fails late.)
            if self.given_up > 0 {
                self.given_up -= 1;
                return;
            }
            self.unopened = Some(why.strip_prefix("connect failed: ").unwrap_or(why).to_string());
        }
        // "unix_listener: cannot bind to path /run/user/1000/...: No space left on device"
        if self.unmade.is_none() && (line.starts_with("unix_listener: ") && line.contains(FOLDER) || line.contains("Could not request local forwarding")) {
            self.unmade = Some(line.clone());
        }
        self.lines.push_back(line);
        if self.lines.len() > LINES {
            self.lines.pop_front();
        }
    }

    /// Why it ended before there was a tunnel.
    fn why(&self, jump: &Jump) -> NoTunnel {
        let has = |text: &str| self.lines.iter().any(|l| l.contains(text));
        if self.cancelled {
            return NoTunnel::Cancelled;
        }
        if has("HOST IDENTIFICATION HAS CHANGED") {
            // (It knows the computer by the name its configuration gives, and may say it.)
            let how = self.lines.iter().find(|l| l.starts_with("ssh-keygen ")).map_or_else(|| "remove the old one from ~/.ssh/known_hosts".to_string(), |l| format!("remove the old one with: {l}"));
            return NoTunnel::Refused(format!("the SSH computer {jump} shows another key than before, so someone may be pretending to be it. If its key was changed on purpose, {how}"));
        }
        let last = self.lines.back().map_or("ssh ended without a word", |l| l.strip_prefix("ssh: ").unwrap_or(l));
        let text = format!("no SSH tunnel through {jump}: {last}");
        if has("Permission denied") || has("Host key verification failed") || has("Too many authentication failures") || has("Bad configuration option") {
            NoTunnel::Refused(text)
        } else {
            NoTunnel::Failed(text)
        }
    }
}

/// Stay with `child` to its end: pass its questions on, and keep what it says.
fn attend(mut child: Child, questions: &UnixListener, jump: &str, to: &Mutex<Said>) {
    let pid = child.id() as i32;
    said(to).pid = Some(pid);
    let mut stderr = child.stderr.take().expect("piped");
    // SAFETY: a new descriptor of our own, or -1; and flags of one that is open.
    let ended = unsafe {
        libc::fcntl(stderr.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK);
        let fd = libc::syscall(libc::SYS_pidfd_open, pid, 0) as i32;
        (fd >= 0).then(|| OwnedFd::from_raw_fd(fd))
    };
    let (mut rest, mut before) = (Vec::new(), None);
    let mut open = true;
    loop {
        let fd = |fd: i32| libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        // (A descriptor of -1 is left out. Without the one that says it has ended, look.)
        let mut fds = [fd(questions.as_raw_fd()), fd(if open { stderr.as_raw_fd() } else { -1 }), fd(ended.as_ref().map_or(-1, |e| e.as_raw_fd()))];
        // SAFETY: valid pollfds for the length of the call.
        unsafe { libc::poll(fds.as_mut_ptr(), 3, if ended.is_some() { -1 } else { 500 }) };
        if fds[1].revents != 0 {
            open = lines(&mut stderr, &mut rest, to);
        }
        {
            // (Under the lock, so that nobody ends a process that has its number now.)
            let mut s = said(to);
            if !matches!(child.try_wait(), Ok(None)) {
                drop(s);
                lines(&mut stderr, &mut rest, to);
                s = said(to);
                s.line(&String::from_utf8_lossy(&rest));
                s.ended = true;
                return;
            }
        }
        if fds[0].revents != 0 {
            if let Ok((stream, _)) = questions.accept() {
                if !ask(stream, jump, &mut before) {
                    said(to).cancelled = true;
                    // SAFETY: our child, not waited for yet: this thread does that.
                    unsafe { libc::kill(pid, libc::SIGTERM) };
                }
            }
        }
    }
}

/// Read what there is of `from`, whole lines to `to`: whether more may come.
fn lines(from: &mut impl Read, rest: &mut Vec<u8>, to: &Mutex<Said>) -> bool {
    let mut buf = [0; 4096];
    let more = loop {
        match from.read(&mut buf) {
            Ok(0) => break false,
            Ok(n) => rest.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => break e.kind() == std::io::ErrorKind::WouldBlock,
        }
    };
    while let Some(end) = rest.iter().position(|b| *b == b'\n') {
        let line: Vec<u8> = rest.drain(..=end).collect();
        said(to).line(&String::from_utf8_lossy(&line));
    }
    rest.truncate(4096);
    more
}

/// Put `ssh`'s question on `stream` to the user, and give their answer: false if they gave
/// up. `before` is its last question: the same again, and the answer was turned down.
fn ask(mut stream: UnixStream, jump: &str, before: &mut Option<String>) -> bool {
    let mut text = String::new();
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    if (&stream).take(MAX_QUESTION).read_to_string(&mut text).is_err() {
        return true;
    }
    let (hint, text) = text.split_once('\n').unwrap_or(("", &text));
    let text = prompt::clean(text.trim(), true);
    let reply = |stream: &mut UnixStream, answer: &str| {
        // In one buffer of its size, wiped after.
        let mut out = Zeroizing::new(Vec::with_capacity(answer.len() + 1));
        out.push(b'+');
        out.extend_from_slice(answer.as_bytes());
        let _ = stream.write_all(&out);
    };
    // (Only to be shown, such as that a security key waits to be touched.)
    if hint == "none" {
        prompt::tell(&format!("ssh: {text}"));
        reply(&mut stream, "");
        return true;
    }
    let choice = hint == "confirm" || text.contains("(yes/no");
    let again = !choice && before.as_ref() == Some(&text);
    let answer = prompt::ssh(jump, &text, choice, again);
    *before = Some(text);
    match answer {
        Some(answer) => reply(&mut stream, &answer),
        None => return false,
    }
    true
}

/// This program as `ssh`'s `SSH_ASKPASS`, when it is that: put its question to the session
/// that started `ssh`, and give the answer. Its exit status then.
pub fn answer() -> Option<std::process::ExitCode> {
    let socket = std::env::var_os(ASK)?;
    let question = std::env::args_os().nth(1).unwrap_or_default();
    let hint = std::env::var("SSH_ASKPASS_PROMPT").unwrap_or_default();
    let asked = || -> std::io::Result<Zeroizing<Vec<u8>>> {
        let mut stream = UnixStream::connect(socket)?;
        stream.write_all(format!("{}\n{}", hint.replace('\n', " "), question.to_string_lossy()).as_bytes())?;
        stream.shutdown(std::net::Shutdown::Write)?;
        let mut answer = Zeroizing::new(Vec::with_capacity(MAX_QUESTION as usize));
        stream.take(MAX_QUESTION).read_to_end(&mut answer)?;
        Ok(answer)
    };
    let given = asked().ok().filter(|a| a.first() == Some(&b'+')).is_some_and(|a| {
        let mut out = std::io::stdout().lock();
        out.write_all(&a[1..]).and_then(|()| out.write_all(b"\n")).and_then(|()| out.flush()).is_ok()
    });
    Some(if given { std::process::ExitCode::SUCCESS } else { std::process::ExitCode::FAILURE })
}

/// A folder for the tunnel's sockets, which goes with it.
#[derive(Debug)]
pub(crate) struct Folder(pub(crate) PathBuf);

impl Folder {
    fn new() -> std::io::Result<Self> {
        Self::called(FOLDER)
    }

    /// One whose name begins with `prefix`. Files and sockets may be in it, no folders.
    pub(crate) fn called(prefix: &str) -> std::io::Result<Self> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute()).ok_or_else(|| std::io::Error::other("there is no XDG_RUNTIME_DIR"))?;
        for n in 0..100 {
            let folder = runtime.join(format!("{prefix}{}-{n}", std::process::id()));
            match std::fs::DirBuilder::new().mode(0o700).create(&folder) {
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                made => return made.map(|()| Self(folder)),
            }
        }
        Err(std::io::ErrorKind::AlreadyExists.into())
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        // (Sockets alone: ours, and those `ssh` made and may not have removed.)
        for entry in std::fs::read_dir(&self.0).into_iter().flatten().flatten() {
            let _ = std::fs::remove_file(entry.path());
        }
        let _ = std::fs::remove_dir(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_jump_is_a_name_and_nothing_else() {
        let shown = |s: &str| Jump::parse(s).map(|j| j.to_string());
        for (given, is) in [("lab", "lab"), (" ada@lab.example:2222 ", "ada@lab.example:2222"), ("ssh://ada@lab/", "ada@lab"), ("[fd00::5]:22", "[fd00::5]:22"), ("ada@corp.example@lab", "ada@corp.example@lab")] {
            assert_eq!(shown(given).as_deref(), Some(is), "{given}");
        }
        // Nothing `ssh` or a shell would take for more than a name.
        for bad in ["", "-oProxyCommand=x", "-l@lab", "ada@-lab", "@lab", "a b@lab", "lab;x", "$(x)@lab", "a`x`@lab", "lab%h", "ada@", "lab/x", "a'b@lab", "lab\n-v"] {
            assert_eq!(shown(bad), None, "{bad}");
        }
        assert!(Jump::of(&RdpFile::parse_str("rustytsc ssh tunnel:s:-v\n")).unwrap_err().contains("(-v)"));
        assert_eq!(Jump::of(&RdpFile::parse_str("rustytsc ssh tunnel:s:\n")), Ok(None));
    }

    #[test]
    fn ssh_is_told_the_ports_and_no_more() {
        let told = |jump: &str, host: &str, ports: &[u16]| {
            let ssh = Ssh::new(Jump::parse(jump).unwrap(), host, ports.to_vec()).unwrap();
            let all: Vec<String> = ssh.arguments(Path::new("/r")).into_iter().map(|a| a.into_string().unwrap()).collect();
            all[all.iter().position(|a| a == "-L").unwrap()..].join(" ")
        };
        assert_eq!(told("ada@lab:2222", "localhost", &[5900, 5901]), "-L /r/5900:localhost:5900 -L /r/5901:localhost:5901 -p 2222 -l ada -- lab");
        assert_eq!(told("lab", "fd00::5", &[5900]), "-L /r/5900:[fd00::5]:5900 -- lab");
        assert_eq!(told("lab", "/run/vm.sock", &[5900]), "-L /r/5900:/run/vm.sock -- lab");
        // The user's own settings may undo neither the sockets nor our hold on it.
        let ssh = Ssh::new(Jump::parse("lab").unwrap(), "localhost", vec![5900]).unwrap();
        let all = ssh.arguments(Path::new("/r"));
        assert!(["ClearAllForwardings=no", "ForkAfterAuthentication=no"].iter().all(|o| all.windows(2).any(|w| w[0] == "-o" && w[1] == **o)));
        for bad in ["-x", "a:%h", "/run/a b", "/run/$x", "/run/a:b", "h;x", ""] {
            assert!(Ssh::new(Jump::parse("lab").unwrap(), bad, vec![1]).is_err(), "{bad}");
        }
        assert!(["localhost", "LocalHost", "127.0.0.1", "127.0.0.9", "::1", "/run/x"].into_iter().all(ends_there));
        assert!(!["lab", "10.0.0.1", "localhost.example", "::2"].into_iter().any(ends_there));
    }

    #[test]
    fn only_with_the_helper_is_there_a_way_for_commands() {
        let told = |helped: Option<bool>| {
            let ssh = Ssh::new(Jump::parse("lab").unwrap(), "localhost", vec![5900]).unwrap();
            let ssh = match helped {
                Some(helped) => ssh.for_spice(helped),
                None => ssh,
            };
            ssh.arguments(Path::new("/r%u")).into_iter().map(|a| a.into_string().unwrap()).collect::<Vec<_>>().join(" ")
        };
        assert!(told(None).starts_with("-N -T -a -x -S none -o "));
        assert_eq!(told(None), told(Some(false)));
        assert!(told(Some(true)).starts_with("-N -T -a -x -S /r%%u/control -M -o ControlPersist=no -o Compression=yes -o "));
        assert!(!Ssh::new(Jump::parse("lab").unwrap(), "/run/vm.sock", vec![5900]).unwrap().for_spice(true).helped());
        // One that may lead on takes them too, and packs nothing: RDP's stream is packed.
        let further = Ssh::new(Jump::parse("lab").unwrap(), "pc", vec![3389]).unwrap().and_further();
        let all = further.arguments(Path::new("/r")).into_iter().map(|a| a.into_string().unwrap()).collect::<Vec<_>>().join(" ");
        assert!(all.starts_with("-N -T -a -x -S /r/control -M -o ControlPersist=no -o LogLevel=INFO ") && !all.contains("Compression"), "{all}");
        assert_eq!(way(Path::new("/r/3389-1"), "fd00::7", 3389), "/r/3389-1:[fd00::7]:3389");
    }

    #[test]
    fn what_is_kept_behind_a_jump_has_a_folder_of_its_own() {
        let folder = |s: &str| Jump::parse(s).unwrap().folder();
        assert_eq!((folder("Ada@Lab:2222"), folder("lab")), ("ssh-ada@lab:2222".into(), "ssh-lab".into()));
        // (Whatever the name: never one that leads out of its place.)
        assert!([folder(".."), folder("ada@..")].iter().all(|f| f.starts_with("ssh-") && !f.contains('/')));
    }

    #[test]
    fn the_far_ends_dns_servers_are_addresses() {
        let text = "# made by hand\nsearch corp.example\nnameserver 127.0.0.53\n nameserver\tfd00::5 # x\nnameserver evil;x\nnameserver\nnameserver 10.0.0.1\nnameserver 10.0.0.2\n";
        assert_eq!(named_resolvers(text), ["127.0.0.53", "fd00::5", "10.0.0.1"]);
        assert!(named_resolvers("This account is currently not available.\n").is_empty());
    }

    #[test]
    fn its_last_words_say_why() {
        let why = |lines: &[&str]| {
            let mut s = Said::default();
            lines.iter().for_each(|l| s.line(l));
            s.why(&Jump::parse("ada@lab").unwrap())
        };
        assert_eq!(why(&["ssh: Could not resolve hostname lab: Name or service not known\r"]), NoTunnel::Failed("no SSH tunnel through ada@lab: Could not resolve hostname lab: Name or service not known".into()));
        assert!(matches!(why(&["ada@lab: Permission denied (publickey)."]), NoTunnel::Refused(w) if w.ends_with("(publickey).")));
        let changed = "@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @";
        assert!(matches!(why(&[changed, "  ssh-keygen -f 'k' -R '[lab]:22'", "Host key verification failed."]), NoTunnel::Refused(w) if w.ends_with("with: ssh-keygen -f 'k' -R '[lab]:22'")));
        assert!(matches!(why(&[changed]), NoTunnel::Refused(w) if w.ends_with("known_hosts")));
        assert!(matches!(why(&[]), NoTunnel::Failed(_)));
        let mut s = Said::default();
        s.line("channel 2: open failed: connect failed: Connection refused");
        assert_eq!(s.unopened.take().as_deref(), Some("Connection refused"));
        // One that was given up may fail minutes later, and that is no word on the next.
        s.given_up = 1;
        s.line("channel 3: open failed: connect failed: Connection timed out");
        assert_eq!((s.unopened.as_deref(), s.given_up), (None, 0));
        s.line("channel 4: open failed: connect failed: No route to host");
        assert_eq!(s.unopened.as_deref(), Some("No route to host"));
        assert!(s.unmade.is_none());
        s.line("bind [127.0.0.1]:8080: Address already in use");
        s.line("unix_listener: cannot bind to path /home/me/x: No such file or directory");
        assert!(s.unmade.is_none(), "one of the user's own");
        s.line("unix_listener: cannot bind to path /run/user/1000/rustytsc-ssh-1-0/5900.x: No space left on device");
        s.line("Could not request local forwarding.");
        assert!(s.unmade.as_ref().is_some_and(|w| w.ends_with("No space left on device")));
        s.cancelled = true;
        assert_eq!(s.why(&Jump::parse("lab").unwrap()), NoTunnel::Cancelled);
    }
}
