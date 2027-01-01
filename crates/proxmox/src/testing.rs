//! A stand-in for Proxmox VE, for the tests and the smoke scripts: the part of its API that
//! a console needs, as Proxmox VE 9.3.1 answers it, in front of any VNC server. It is
//! strict: what Proxmox wouldn't take, it doesn't take either.
use std::collections::HashMap;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use openssl::ssl::{SslAcceptor, SslStream};

/// An account: its name with the realm, its password, and its second factor's code.
#[derive(Debug, Clone)]
pub struct Account {
    pub user: String,
    pub password: String,
    pub code: Option<String>,
}

/// A virtual machine or container.
#[derive(Debug, Clone)]
pub struct Machine {
    pub id: u32,
    pub name: String,
    /// `qemu` or `lxc`.
    pub kind: &'static str,
    pub running: bool,
}

/// What becomes of the first console ([`Standin::breaks`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ends {
    /// The connection breaks.
    Broken,
    /// And every ticket given so far is void with it.
    Forgotten,
    /// The machine is shut down.
    Off,
}

/// The stand-in.
pub struct Standin {
    pub acceptor: SslAcceptor,
    pub accounts: Vec<Account>,
    /// An API token (`ada@pve!name`) and its secret.
    pub token: Option<(String, String)>,
    pub machines: Vec<Machine>,
    /// The VNC server behind every console, and the password it wants.
    pub vnc: SocketAddr,
    pub password: String,
    /// How long a quiet stream stays open.
    pub quiet: Duration,
    /// End the first console's connection after so long: by a break, or as `ends` says.
    pub breaks: Option<Duration>,
    pub ends: Ends,
    /// A WebSocket's last word when a console ends, which Proxmox's own server never says.
    pub says_so: bool,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// What was asked for, in order: for the tests to look at.
    asked: Vec<String>,
    /// Tickets that are good, and whose.
    tickets: HashMap<String, String>,
    /// Consoles' tickets, each good for one WebSocket on its port.
    consoles: HashMap<String, u16>,
    given: u32,
    broken: bool,
    /// Every machine has been shut down.
    off: bool,
}

/// A request, as it came.
struct Asked {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    form: HashMap<String, String>,
}

fn fields(s: &str) -> HashMap<String, String> {
    s.split('&').filter_map(|f| f.split_once('=')).map(|(k, v)| (plain(k), plain(v))).collect()
}

fn plain(s: &str) -> String {
    let mut out = Vec::new();
    let mut b = s.bytes();
    while let Some(c) = b.next() {
        out.push(match c {
            b'%' => u8::from_str_radix(&[b.next(), b.next()].map(|d| char::from(d.unwrap_or(b'x'))).iter().collect::<String>(), 16).expect("an address's %XX"),
            c => c,
        });
    }
    String::from_utf8(out).expect("UTF-8")
}

impl Standin {
    pub fn new(acceptor: SslAcceptor, vnc: SocketAddr, password: &str) -> Self {
        Self { acceptor, accounts: Vec::new(), token: None, machines: Vec::new(), vnc, password: password.into(), quiet: Duration::from_secs(5), breaks: None, ends: Ends::Broken, says_so: false, state: Mutex::default() }
    }

    /// What was asked for so far: method and path, without the query.
    pub fn asked(&self) -> Vec<String> {
        self.state.lock().unwrap().asked.clone()
    }

    /// No ticket given so far is good any more.
    pub fn forget_tickets(&self) {
        self.state.lock().unwrap().tickets.clear();
    }

    /// Serve whoever connects, each on a thread, for as long as the process runs.
    pub fn serve(self: Arc<Self>, listener: TcpListener) {
        for client in listener.incoming().flatten() {
            let this = self.clone();
            std::thread::spawn(move || {
                let _ = client.set_read_timeout(Some(this.quiet));
                let Ok(mut tls) = this.acceptor.accept(client) else { return };
                while let Ok(Some(asked)) = read(&mut tls) {
                    match this.answer(&asked) {
                        Ok(body) => drop(send(&mut tls, "200 OK", &body, true)),
                        // (Proxmox closes after an error.)
                        Err((status, why)) if !why.is_empty() => return drop(send(&mut tls, &format!("{status} {why}"), &format!("{{\"data\":null,\"message\":\"{why}\\n\"}}"), false)),
                        Err(_) => return this.console(tls, &asked),
                    }
                }
            });
        }
    }

    /// The `data` of an answer, or a status and why. No words: a WebSocket, which is taken.
    fn answer(&self, a: &Asked) -> Result<String, (u16, String)> {
        let no = |status: u16, why: &str| Err((status, why.to_string()));
        let mut state = self.state.lock().unwrap();
        state.asked.push(format!("{} {}", a.method, a.path));
        let data = |d: serde_json::Value| Ok(serde_json::json!({ "data": d }).to_string());
        if a.path == "/api2/json/access/ticket" {
            let (Some(user), Some(password)) = (a.form.get("username"), a.form.get("password")) else { return no(400, "Parameter verification failed.") };
            let Some(account) = self.accounts.iter().find(|x| x.user == *user) else { return no(401, "authentication failure") };
            state.given += 1;
            let n = state.given;
            let challenge = format!("PVE:!tfa!{{\"totp\"%3Atrue,\"recovery\"%3A\"low\"}}:{user}::AB+/{n}=");
            let good = match (&account.code, a.form.get("tfa-challenge")) {
                (None, None) => *password == account.password,
                (Some(_), None) if *password == account.password => return data(serde_json::json!({ "NeedTFA": 1, "ticket": challenge, "username": user, "CSRFPreventionToken": "x" })),
                (Some(code), Some(c)) => c.starts_with(&format!("PVE:!tfa!{{\"totp\"%3Atrue,\"recovery\"%3A\"low\"}}:{user}::")) && *password == format!("totp:{code}"),
                _ => false,
            };
            if !good {
                return no(401, "authentication failure");
            }
            let ticket = format!("PVE:{user}:6B37{n:04}::c2ln+/{n}==");
            state.tickets.insert(ticket.clone(), user.clone());
            return data(serde_json::json!({ "ticket": ticket, "CSRFPreventionToken": format!("6B37:{n}"), "username": user }));
        }
        let by_token = self.token.as_ref().is_some_and(|(t, s)| a.headers.get("authorization") == Some(&format!("PVEAPIToken={t}={s}")));
        let ticket = a.headers.get("cookie").and_then(|c| c.strip_prefix("PVEAuthCookie=")).map(plain);
        if !by_token && !ticket.as_ref().is_some_and(|t| state.tickets.contains_key(t)) {
            return no(401, if ticket.is_some() { "permission denied - invalid PVE ticket" } else { "No ticket" });
        }
        if a.method == "POST" && !by_token && !a.headers.get("csrfpreventiontoken").is_some_and(|c| c.starts_with("6B37:")) {
            return no(401, "Permission denied - invalid csrf token");
        }
        match a.path.as_str() {
            "/api2/json/version" => return data(serde_json::json!({ "version": "9.3.1" })),
            "/api2/json/cluster/resources" if a.query.get("type").is_some_and(|t| t == "vm") => {
                let all: Vec<_> = self.machines.iter().map(|m| serde_json::json!({ "vmid": m.id, "name": m.name, "node": "pve-1", "type": m.kind, "template": 0, "status": "running" })).collect();
                return data(all.into());
            }
            _ => {}
        }
        let parts: Vec<&str> = a.path.trim_start_matches("/api2/json/nodes/pve-1/").splitn(3, '/').collect();
        let [kind, id, what] = parts[..] else { return no(501, "Method not implemented") };
        let Some(m) = self.machines.iter().find(|m| m.kind == kind && m.id.to_string() == id) else { return no(403, &format!("Permission check failed (/vms/{id}, VM.Console)")) };
        match (a.method.as_str(), what) {
            ("GET", "status/current") => data(serde_json::json!({ "status": if m.running && !state.off { "running" } else { "stopped" } })),
            ("POST", "vncproxy") if a.form.get("websocket").is_some_and(|w| w == "1") => {
                state.given += 1;
                let (n, port) = (state.given, 5900 + (state.given % 100) as u16);
                let ticket = format!("{}:PVEVNC:{n}::c2ln+/==", self.password);
                state.consoles.insert(ticket.clone(), port);
                data(serde_json::json!({ "port": port.to_string(), "ticket": ticket, "password": self.password, "user": "x", "cert": "", "upid": "" }))
            }
            ("GET", "vncwebsocket") => {
                let port = a.query.get("vncticket").and_then(|t| state.consoles.remove(t));
                let upgrades = a.headers.get("upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket")) && a.headers.get("sec-websocket-version").is_some_and(|v| v == "13");
                if port.is_none() || port.map(|p| p.to_string()).as_ref() != a.query.get("port") || !upgrades {
                    return no(401, "permission denied - invalid PVEVNC ticket");
                }
                Err((101, String::new()))
            }
            _ => no(501, "Method not implemented"),
        }
    }

    /// The WebSocket `asked` for, in front of the VNC server.
    fn console(&self, mut tls: SslStream<TcpStream>, asked: &Asked) {
        let accept = crate::websocket::accept(asked.headers.get("sec-websocket-key").map_or("", String::as_str));
        let Ok(mut vnc) = TcpStream::connect(self.vnc) else { return };
        let breaks = self.breaks.filter(|_| !std::mem::replace(&mut self.state.lock().unwrap().broken, true)).map(|b| Instant::now() + b);
        // (The server's first words come with the answer, as Proxmox's do.)
        let mut first = [0u8; 12];
        let _ = vnc.set_read_timeout(Some(Duration::from_secs(5)));
        let Ok(n) = vnc.read(&mut first) else { return };
        let mut out = format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: upgrade\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Protocol: binary\r\n\r\n").into_bytes();
        frame(0x82, &first[..n], &mut out);
        let _ = tls.get_ref().set_read_timeout(Some(Duration::from_millis(2)));
        let _ = vnc.set_nonblocking(true);
        let (mut came, mut buf, mut turn) = (Vec::new(), vec![0u8; 64 * 1024], 0u32);
        loop {
            if tls.write_all(&out).is_err() {
                return;
            }
            out.clear();
            if breaks.is_some_and(|b| Instant::now() >= b) {
                match self.ends {
                    Ends::Broken => {}
                    Ends::Forgotten => self.forget_tickets(),
                    Ends::Off => {
                        self.state.lock().unwrap().off = true;
                        return;
                    }
                }
                return reset(&tls);
            }
            match tls.read(&mut buf) {
                Ok(0) => return,
                Ok(n) => {
                    came.extend_from_slice(&buf[..n]);
                    while let Some((opcode, payload)) = unmask(&mut came) {
                        match opcode {
                            2 => {
                                let _ = vnc.set_nonblocking(false);
                                let sent = vnc.write_all(&payload);
                                let _ = vnc.set_nonblocking(true);
                                if sent.is_err() {
                                    return;
                                }
                            }
                            10 => assert_eq!(payload, b"there?", "a ping's answer holds what it held"),
                            8 => return frame(0x88, &payload, &mut out),
                            other => panic!("a frame of kind {other}"),
                        }
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(_) => return,
            }
            match vnc.read(&mut buf) {
                Ok(0) => {
                    if self.says_so {
                        frame(0x88, &1000u16.to_be_bytes(), &mut out);
                        let _ = tls.write_all(&out);
                        let _ = tls.shutdown();
                    }
                    return;
                }
                Ok(n) => {
                    turn += 1;
                    // Now and then in two parts, with a ping between them.
                    if turn.is_multiple_of(5) {
                        frame(0x02, &buf[..n / 2], &mut out);
                        frame(0x89, b"there?", &mut out);
                        frame(0x80, &buf[n / 2..n], &mut out);
                    } else {
                        frame(0x82, &buf[..n], &mut out);
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(_) => return,
            }
        }
    }
}

/// End the connection as a broken one ends: without a word.
fn reset(tls: &SslStream<TcpStream>) {
    let now = libc::linger { l_onoff: 1, l_linger: 0 };
    // SAFETY: an open socket and a valid value, read during the call.
    unsafe { libc::setsockopt(tls.get_ref().as_raw_fd(), libc::SOL_SOCKET, libc::SO_LINGER, (&raw const now).cast(), std::mem::size_of_val(&now) as libc::socklen_t) };
}

/// A server's frame.
fn frame(first: u8, payload: &[u8], out: &mut Vec<u8>) {
    out.push(first);
    match payload.len() {
        n @ 0..=125 => out.push(n as u8),
        n @ 126..=0xFFFF => {
            out.push(126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    out.extend_from_slice(payload);
}

/// The first whole frame of a client's in `came`, taken out of it.
fn unmask(came: &mut Vec<u8>) -> Option<(u8, Vec<u8>)> {
    let second = *came.get(1)?;
    assert!(came[0] & 0xF0 == 0x80 && second & 0x80 != 0, "a client's frame is whole here, and masked");
    let (size, at) = match second & 0x7F {
        126 => (u16::from_be_bytes(came.get(2..4)?.try_into().ok()?) as usize, 4),
        127 => (u64::from_be_bytes(came.get(2..10)?.try_into().ok()?) as usize, 10),
        n => (usize::from(n), 2),
    };
    let mask: [u8; 4] = came.get(at..at + 4)?.try_into().ok()?;
    let payload = came.get(at + 4..at + 4 + size)?.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m).collect();
    let opcode = came[0] & 15;
    came.drain(..at + 4 + size);
    Some((opcode, payload))
}

/// The next request; none at the stream's end.
fn read(tls: &mut SslStream<TcpStream>) -> io::Result<Option<Asked>> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut b = [0];
        if tls.read(&mut b)? == 0 {
            return Ok(None);
        }
        head.push(b[0]);
    }
    let head = String::from_utf8(head).map_err(io::Error::other)?;
    let mut lines = head.trim_end().split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (method, at) = (first.next().unwrap_or_default().to_string(), first.next().unwrap_or_default());
    let (path, query) = at.split_once('?').unwrap_or((at, ""));
    let headers: HashMap<String, String> = lines.filter_map(|l| l.split_once(": ")).map(|(k, v)| (k.to_lowercase(), v.to_string())).collect();
    let mut body = vec![0; headers.get("content-length").and_then(|n| n.parse().ok()).unwrap_or(0)];
    tls.read_exact(&mut body)?;
    Ok(Some(Asked { method, path: plain(path), query: fields(query), headers, form: fields(&String::from_utf8_lossy(&body)) }))
}

fn send(tls: &mut SslStream<TcpStream>, status: &str, body: &str, open: bool) -> io::Result<()> {
    let connection = if open { "Keep-Alive" } else { "close" };
    tls.write_all(format!("HTTP/1.1 {status}\r\nConnection: {connection}\r\nServer: pve-api-daemon/3.0\r\nContent-Length: {}\r\nContent-Type: application/json;charset=UTF-8\r\n\r\n{body}", body.len()).as_bytes())
}
