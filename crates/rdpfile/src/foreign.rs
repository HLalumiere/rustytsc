//! Other programs' connection files, read as ours:
//! - TigerVNC's (`.tigervnc`, `.vnc`): `Name=Value` lines under a header line;
//! - the `.vnc` files of RealVNC, TightVNC and UltraVNC: `key=value` lines, with or
//!   without `[sections]`;
//! - Remmina's profiles (`.remmina`), for RDP and VNC: one `[remmina]` section;
//! - virt-viewer's (`.vv`), which Proxmox and others hand out for a virtual machine: one
//!   `[virt-viewer]` section, as virt-viewer's manual describes it.
//!
//! Only what a connection of ours has is brought over: the computer, the user name, and
//! the settings with the same meaning here. **No password comes over**: these files hold
//! one scrambled with a key every copy of the program has, or a marker for a keyring;
//! rustytsc asks when it connects and keeps the answer where its own are kept.
//! (A `.vv` file's is in the clear and often good for one connection only:
//! [`read_to_connect`] gives it, for a file that is connected and not kept.)
//! What a file asks for that weakens the connection (Remmina's "ignore certificate")
//! doesn't come over either. [`Read::left_out`] says what was left.
//!
//! A file from another program is someone else's, like any `.rdp` file rustytsc didn't
//! save: what it shares is asked about before it is used.

use std::path::Path;

use crate::catalog::{Protocol, EXTENSION, PROTOCOL_KEY};
use crate::{Address, RdpFile};
use zeroize::Zeroizing;

/// A connection read from a file.
#[derive(Debug, Clone)]
pub struct Read {
    /// Its settings, as a file of ours.
    pub file: RdpFile,
    /// The connection's name, when the file gives one (else the file's own name serves).
    pub name: Option<String>,
    /// The groups it was in, outermost first (Remmina's `group=Work/Lab`).
    pub groups: Vec<String>,
    /// What the file had that wasn't brought over, for people.
    pub left_out: Vec<&'static str>,
    /// The password written in the file, from [`read_to_connect`] alone.
    pub password: Option<Password>,
    /// The file is for one connection, now, and says to delete it once it is read.
    pub once: bool,
}

impl Read {
    fn new(file: RdpFile) -> Self {
        Read { file, name: None, groups: Vec::new(), left_out: Vec::new(), password: None, once: false }
    }
}

/// A password from a file: wiped when dropped, and not shown by `{:?}`.
#[derive(Clone, PartialEq, Eq)]
pub struct Password(pub Zeroizing<String>);

impl std::fmt::Debug for Password {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("(a password)")
    }
}

/// Another program's file format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A VNC viewer's: TigerVNC, RealVNC, TightVNC, UltraVNC.
    Vnc,
    /// A Remmina profile.
    Remmina,
    /// virt-viewer's.
    VirtViewer,
}

/// The extensions of the files a connection can be read from: ours, then theirs.
pub const EXTENSIONS: &[&str] = &["rdp", EXTENSION, "vnc", "tigervnc", "remmina", "vv"];

/// Whether `path` is named as a file a connection can be read from ([`EXTENSIONS`]).
pub fn named_as_connection(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

/// The format `path`'s name says it is, when it is another program's.
pub fn kind(path: &Path) -> Option<Kind> {
    let e = path.extension()?.to_str()?.to_ascii_lowercase();
    match e.as_str() {
        "vnc" | "tigervnc" => Some(Kind::Vnc),
        "remmina" => Some(Kind::Remmina),
        "vv" => Some(Kind::VirtViewer),
        _ => None,
    }
}

/// The connection in `bytes`, the contents of the file `path`: another program's by its
/// name ([`kind`]), else ours (`.rdp`, `.rustytsc`, anything else). For a connection that
/// is kept: a file good for one only is refused.
pub fn read(path: &Path, bytes: &[u8]) -> Result<Read, String> {
    let mut read = read_to_connect(path, bytes)?;
    if read.once {
        return Err("it is for one connection, right away: open the file itself to connect".into());
    }
    if read.password.take().is_some() {
        read.left_out.push(PASSWORD);
    }
    Ok(read)
}

/// The same for a connection made now, with what only that is given: the password written
/// in the file, and a file good for one connection.
pub fn read_to_connect(path: &Path, bytes: &[u8]) -> Result<Read, String> {
    match kind(path) {
        Some(k) => convert(k, bytes),
        None => RdpFile::parse_bytes(bytes).map(Read::new).map_err(|e| e.to_string()),
    }
}

/// The connection in `bytes`, a file of `kind`. An error says, for people, why the file
/// gives no connection ("it names no computer").
fn convert(kind: Kind, bytes: &[u8]) -> Result<Read, String> {
    let text = String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes));
    let ini = Ini::parse(&text);
    match kind {
        Kind::Vnc => from_vnc(&ini),
        Kind::Remmina => from_remmina(&ini),
        Kind::VirtViewer => from_virt_viewer(&ini),
    }
}

/// `key=value` lines, under `[sections]` or none: every program here writes those.
/// Sections and keys are kept in lower case (they are read without regard to it). A value
/// has the spaces at its end still, which a password may ([`Ini::unescaped`]).
struct Ini {
    entries: Vec<(String, String, String)>,
}

impl Ini {
    fn parse(text: &str) -> Ini {
        let mut section = String::new();
        let mut entries = Vec::new();
        for line in text.lines().map(str::trim_start) {
            if line.trim_end().is_empty() || line.starts_with(['#', ';']) {
                continue;
            }
            if let Some(name) = line.trim_end().strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = name.trim().to_ascii_lowercase();
            } else if let Some((k, v)) = line.split_once('=') {
                entries.push((section.clone(), k.trim().to_ascii_lowercase(), v.trim_start().to_string()));
            }
            // Anything else (TigerVNC's header line) says nothing.
        }
        Ini { entries }
    }

    /// The first value of `key` that isn't empty, in any section.
    fn get(&self, key: &str) -> Option<&str> {
        self.entries.iter().find(|(_, k, v)| k == key && !v.trim_end().is_empty()).map(|(_, _, v)| v.trim_end())
    }

    /// The same in `section` alone.
    fn get_in(&self, section: &str, key: &str) -> Option<&str> {
        self.entries.iter().find(|(s, k, v)| s == section && k == key && !v.trim_end().is_empty()).map(|(_, _, v)| v.trim_end())
    }

    /// The last value of `key` in `section`, if it isn't empty, as GLib reads a string of its
    /// key files (virt-viewer's are those): `\s`, `\n`, `\t`, `\r` and `\\` stand for a
    /// space, a line break, a tab, a return and a backslash, and every space at the end
    /// counts. Another escape, which GLib refuses, stays as it is.
    fn unescaped(&self, section: &str, key: &str) -> Option<Zeroizing<String>> {
        let value = self.entries.iter().rev().find(|(s, k, _)| s == section && k == key).map(|(_, _, v)| v)?;
        let mut out = Zeroizing::new(String::with_capacity(value.len()));
        let mut rest = value.chars();
        while let Some(c) = rest.next() {
            let known = if c == '\\' { rest.clone().next().and_then(|e| [('s', ' '), ('n', '\n'), ('t', '\t'), ('r', '\r'), ('\\', '\\')].into_iter().find(|(k, _)| *k == e)) } else { None };
            out.push(known.map_or(c, |(_, is)| is));
            if known.is_some() {
                rest.next();
            }
        }
        (!out.is_empty()).then_some(out)
    }

    /// `key` as yes or no: 1 and 0, and the words some of these programs write.
    fn flag(&self, key: &str) -> Option<bool> {
        flag(self.get(key)?)
    }

    fn int(&self, key: &str) -> Option<i64> {
        self.get(key)?.parse().ok()
    }
}

fn flag(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// A VNC viewer's server string, as TigerVNC, RealVNC and Remmina read it: `host`,
/// `host:N` where N below 100 is a display (port 5900 + N) and anything else a port,
/// `host::port`, and `[v6]` before any of these. An address of ours has no displays
/// ([`Protocol::target`]), so the port is worked out here. `fe80::1` could be either an
/// IPv6 address or port 1 of a computer called fe80: a name made of hexadecimal digits
/// alone is taken as the start of an address. Also whether the string names a port itself.
fn vnc_address(s: &str) -> Option<(Address, bool)> {
    let s = s.trim();
    let base = Protocol::Vnc.default_port();
    let number = |n: &str, display: bool| -> Option<u16> {
        let n: u32 = n.parse().ok()?;
        let port = if display && n < 100 { n + u32::from(base) } else { n };
        u16::try_from(port).ok().filter(|p| *p != 0)
    };
    let (host, port) = if let Some(rest) = s.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        match (after.strip_prefix("::"), after.strip_prefix(':')) {
            (Some(p), _) => (host, Some(number(p, false)?)),
            (None, Some(n)) => (host, Some(number(n, true)?)),
            (None, None) if after.is_empty() => (host, None),
            _ => return None,
        }
    } else if let Some((host, p)) = s.rsplit_once("::").filter(|(h, p)| !h.contains(':') && !h.bytes().all(|b| b.is_ascii_hexdigit()) && !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) {
        (host, Some(number(p, false)?))
    } else if s.matches(':').count() == 1 {
        let (host, n) = s.split_once(':')?;
        (host, Some(number(n, true)?))
    } else {
        // No colon, or a bare IPv6 address.
        (s, None)
    };
    let host = host.trim();
    (!host.is_empty() && !host.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '?' | '#' | '@'))).then(|| (Address { host: host.to_string(), port: port.unwrap_or(base) }, port.is_some()))
}

/// One line, as a value of ours is: a name with a line break in it would be two.
fn one_line(s: &str) -> Option<&str> {
    let s = s.trim();
    (!s.is_empty() && !s.chars().any(char::is_control)).then_some(s)
}

/// Remmina's four qualities, and what they ask of a VNC server, as ours.
fn remmina_vnc_quality(q: i64) -> Option<i64> {
    match q {
        9 => Some(10), // "Best": no JPEG
        2 => Some(8),
        1 => Some(5),
        0 => Some(2),
        _ => None,
    }
}

fn from_vnc(ini: &Ini) -> Result<Read, String> {
    // TigerVNC: ServerName=host:display. The others: Host=, and TightVNC and UltraVNC
    // with a port of its own beside it.
    let server = ini.get("servername").or_else(|| ini.get("host")).ok_or("it names no computer")?;
    let (mut address, has_port) = vnc_address(server).ok_or_else(|| format!("its address can't be read ({})", server.escape_default()))?;
    if let (Some(port), false) = (ini.get_in("connection", "port").and_then(|p| p.parse::<u16>().ok()).filter(|p| *p != 0), has_port) {
        address.port = port;
    }
    let mut f = RdpFile::new();
    f.set_str(PROTOCOL_KEY, Protocol::Vnc.name());
    f.set_str("full address", Protocol::Vnc.place(&address));
    if let Some(user) = ini.get("username").and_then(one_line) {
        f.set_str("username", user);
    }
    for (theirs, ours) in [("viewonly", "vnc view only"), ("shared", "vnc shared")] {
        if let Some(on) = ini.flag(theirs) {
            f.set_int(ours, i64::from(on));
        }
    }
    if let Some(on) = ini.flag("fullscreen") {
        f.set_int("screen mode id", if on { 2 } else { 1 });
    }
    // JPEG: TigerVNC's NoJPEG and QualityLevel; TightVNC's quality, -1 for none. Where
    // TigerVNC chooses the quality itself (AutoSelect), ours is left to follow the link.
    let quality = match (ini.flag("nojpeg"), ini.int("qualitylevel"), ini.int("quality")) {
        (Some(true), _, _) | (_, None, Some(-1)) => Some(10),
        (_, Some(_), _) if ini.flag("autoselect") == Some(true) => None,
        (_, Some(q), _) | (_, None, Some(q)) => Some(q).filter(|q| (0..=9).contains(q)),
        _ => None,
    };
    if let Some(q) = quality {
        f.set_int("vnc quality", q);
    }
    // TigerVNC uses its level only with CustomCompressLevel; TightVNC writes -1 for none.
    if let Some(level) = ini.int("compresslevel").filter(|l| (0..=9).contains(l) && ini.flag("customcompresslevel") != Some(false)) {
        f.set_int("vnc compression", level);
    }
    // TigerVNC's encoding by name, unless it chooses by itself; TightVNC's by number.
    let named = ini.get("preferredencoding").filter(|_| ini.flag("autoselect") != Some(true)).map(str::to_ascii_lowercase);
    // (TigerVNC writes H.264 with its dot.)
    let named = named.map(|e| if e == "h.264" { "h264".into() } else { e });
    let numbered = ini.int("preferred_encoding").and_then(|n| match n {
        0 => Some("raw"),
        5 => Some("hextile"),
        7 => Some("tight"),
        16 => Some("zrle"),
        _ => None,
    });
    if let Some(e) = named.as_deref().filter(|e| matches!(*e, "tight" | "zrle" | "hextile" | "raw" | "h264")).or(numbered) {
        f.set_str("vnc encoding", e);
    }
    if (ini.flag("acceptclipboard") == Some(false) && ini.flag("sendclipboard") == Some(false)) || ini.flag("disableclipboard") == Some(true) {
        f.set_int("redirectclipboard", 0);
    }
    // RealVNC: encryption always on.
    if ini.get("encryption").is_some_and(|e| ["alwayson", "alwaysmaximum"].iter().any(|x| e.eq_ignore_ascii_case(x))) {
        f.set_int("vnc security", 1);
    }
    let mut left_out = Vec::new();
    if ini.get("password").is_some() {
        left_out.push(PASSWORD);
    }
    if ini.get("proxyserver").or_else(|| ini.get_in("connection", "proxyhost")).is_some() {
        left_out.push("its proxy");
    }
    Ok(Read { name: ini.get("friendlyname").and_then(one_line).map(str::to_string), left_out, ..Read::new(f) })
}

const PASSWORD: &str = "its saved password (you are asked when you connect)";

fn from_remmina(ini: &Ini) -> Result<Read, String> {
    let get = |k: &str| ini.get_in("remmina", k);
    let flag = |k: &str| get(k).and_then(|v| if v.starts_with('t') { Some(true) } else { v.parse::<i64>().ok().map(|n| n != 0) });
    if !ini.entries.iter().any(|(s, ..)| s == "remmina") {
        return Err("it isn't a Remmina profile (it has no [remmina] section)".into());
    }
    let protocol = match get("protocol").unwrap_or_default().to_ascii_uppercase().as_str() {
        "RDP" => Protocol::Rdp,
        "VNC" => Protocol::Vnc,
        "SPICE" => Protocol::Spice,
        "" => return Err("it names no protocol".into()),
        other => return Err(format!("it is a Remmina profile for {}, which rustytsc doesn't have", other.escape_default())),
    };
    let server = get("server").ok_or("it names no computer")?;
    let unreadable = || format!("its address can't be read ({})", server.escape_default());
    let mut f = RdpFile::new();
    protocol.set_in(&mut f);
    let mut left_out = Vec::new();
    match protocol {
        Protocol::Rdp => {
            let a = Address::parse(server, protocol.default_port()).filter(|a| !a.host.is_empty() && !a.host.chars().any(|c| c.is_whitespace() || c.is_control())).ok_or_else(unreadable)?;
            f.set_str("full address", protocol.place(&a));
        }
        Protocol::Spice => {
            let address = match server.strip_prefix("unix://") {
                Some(path) => Some(Address { host: path.to_string(), port: protocol.default_port() }).filter(Address::socket),
                None => Address::parse(server, protocol.default_port()),
            };
            f.set_str("full address", protocol.address(&address.ok_or_else(unreadable)?));
            // (Read back, it is held to what an address may be.)
            protocol.target(&f).ok_or_else(unreadable)?;
        }
        Protocol::Vnc => {
            if server.starts_with("unix://") {
                return Err("it connects to a socket on this computer, which rustytsc doesn't do".into());
            }
            f.set_str("full address", protocol.place(&vnc_address(server).ok_or_else(unreadable)?.0));
        }
    }
    if let Some(user) = get("username").and_then(one_line) {
        f.set_str("username", user);
    }
    if flag("disableclipboard") == Some(true) {
        f.set_int("redirectclipboard", 0);
    }
    match protocol {
        Protocol::Rdp => {
            if let Some(domain) = get("domain").and_then(one_line) {
                f.set_str("domain", domain);
            }
            // A size of its own: resolution_mode 0 (or none, in older profiles), or the
            // older resolution=WxH.
            let old = get("resolution").and_then(|r| r.split_once('x')).and_then(|(w, h)| Some((w.parse::<i64>().ok()?, h.parse::<i64>().ok()?)));
            let new = get("resolution_width").and_then(|w| w.parse::<i64>().ok()).zip(get("resolution_height").and_then(|h| h.parse::<i64>().ok()));
            let custom = get("resolution_mode").is_none_or(|m| m == "0");
            if let Some((w, h)) = new.or(old).filter(|(w, h)| custom && (200..=8192).contains(w) && (200..=8192).contains(h)) {
                f.set_int("screen mode id", 1);
                f.set_int("desktopwidth", w);
                f.set_int("desktopheight", h);
            }
            if let Some(gateway) = get("gateway_server").and_then(one_line) {
                f.set_str("gatewayhostname", gateway);
                f.set_int("gatewayusagemethod", 1);
            }
            match get("sound") {
                Some("off") => f.set_int("audiomode", 2),
                Some("local") => f.set_int("audiomode", 0),
                Some("remote") => f.set_int("audiomode", 1),
                _ => {}
            }
            // (Remmina itself takes 0 as off; anything else names the device to record from.)
            if get("microphone").is_some_and(|m| m != "0") {
                f.set_int("audiocapturemode", 1);
            }
            for (theirs, ours) in [("shareprinter", "redirectprinters"), ("sharesmartcard", "redirectsmartcards"), ("multimon", "use multimon"), ("console", "administrative session")] {
                if let Some(on) = flag(theirs) {
                    f.set_int(ours, i64::from(on));
                }
            }
            for (theirs, ours) in [("exec", "alternate shell"), ("execpath", "shell working directory"), ("loadbalanceinfo", "loadbalanceinfo")] {
                if let Some(v) = get(theirs).and_then(one_line) {
                    f.set_str(ours, v);
                }
            }
            if flag("cert_ignore") == Some(true) {
                left_out.push("ignoring the certificate (rustytsc asks about one it can't check)");
            }
            if get("sharefolder").or_else(|| get("drive")).is_some() {
                left_out.push("its shared folder (choose the folders on the Local Resources page)");
            }
            if get("gateway_username").or_else(|| get("gateway_domain")).is_some() {
                left_out.push("its gateway's user name");
            }
            if get("gateway_password").is_some() {
                left_out.push("its gateway's saved password");
            }
        }
        Protocol::Spice => {
            if flag("usetls") == Some(true) {
                f.set_int("spice security", 1);
            }
            // (Off unless it says otherwise.)
            f.set_int("audiomode", if flag("enableaudio") == Some(true) { 0 } else { 2 });
            // (The library's own numbers; 0 is the server's own way.)
            for (theirs, ours, names) in [
                ("imagecompression", "spice compression", &["off", "auto_glz", "auto_lz", "quic", "glz", "lz", "lz4"][..]),
                ("videocodec", "spice video codec", &["mjpeg", "vp8", "h264", "vp9", "h265"][..]),
            ] {
                if let Some(name) = get(theirs).and_then(|n| n.parse::<usize>().ok()).and_then(|n| names.get(n.checked_sub(1)?)) {
                    f.set_str(ours, *name);
                }
            }
            if get("cacert").is_some() {
                left_out.push("its certificate authority's file (rustytsc asks about a certificate it can't check)");
            }
            if get("sharefolder").is_some() {
                left_out.push("its shared folder (choose the folders on the Local Resources page)");
            }
            if flag("sharesmartcard") == Some(true) {
                left_out.push("its smart card");
            }
            if flag("viewonly") == Some(true) {
                left_out.push("looking on only");
            }
            if get("proxy").is_some() {
                left_out.push("its proxy");
            }
        }
        Protocol::Vnc => {
            if let Some(on) = flag("viewonly") {
                f.set_int("vnc view only", i64::from(on));
            }
            if let Some(q) = get("quality").and_then(|q| q.parse().ok()).and_then(remmina_vnc_quality) {
                f.set_int("vnc quality", q);
            }
            if get("proxy").is_some() {
                left_out.push("its repeater");
            }
        }
    }
    if get("password").is_some() {
        left_out.push(PASSWORD);
    }
    if flag("ssh_tunnel_enabled") == Some(true) {
        match protocol.target(&f).filter(|server| !server.socket()) {
            Some(server) => {
                // Without a computer of its own it is the server.
                let jump = get("ssh_tunnel_server").map_or_else(|| if server.host.contains(':') { format!("[{}]", server.host) } else { server.host.clone() }, str::to_string);
                f.set_str("rustytsc ssh tunnel", get("ssh_tunnel_username").map_or_else(|| jump.clone(), |user| format!("{user}@{jump}")));
                // ("Tunnel via loopback address": the server as the SSH computer has it.)
                if flag("ssh_tunnel_loopback") == Some(true) {
                    f.set_str("full address", protocol.address(&Address { host: "localhost".into(), port: server.port }));
                }
            }
            None => left_out.push("its SSH tunnel (the connection may not reach the computer without it)"),
        }
    }
    let groups = get("group").map(|g| g.split('/').filter_map(one_line).map(str::to_string).collect()).unwrap_or_default();
    Ok(Read { name: get("name").and_then(one_line).map(str::to_string), groups, left_out, ..Read::new(f) })
}

/// A `.vv` file, for SPICE or VNC. What it says of virt-viewer's own keys, menus and
/// versions has no meaning here.
fn from_virt_viewer(ini: &Ini) -> Result<Read, String> {
    let whole = |k: &str| ini.unescaped("virt-viewer", k);
    let get = |k: &str| whole(k).and_then(|v| one_line(&v).map(str::to_string));
    let port = |k: &str| get(k).and_then(|p| p.parse::<u16>().ok()).filter(|p| *p != 0);
    if !ini.entries.iter().any(|(s, ..)| s == "virt-viewer") {
        return Err("it isn't a virt-viewer file (it has no [virt-viewer] section)".into());
    }
    let protocol = match get("type").unwrap_or_default().to_ascii_lowercase().as_str() {
        "spice" => Protocol::Spice,
        "vnc" => Protocol::Vnc,
        "" => return Err("it names no protocol".into()),
        other => return Err(format!("it is for {}, which rustytsc doesn't have", other.escape_default())),
    };
    let host = get("host").ok_or("it names no computer")?;
    // (A name with a colon that is no IPv6 address: Proxmox's ticket, see `Address::ticket`.)
    if host.chars().any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@' | '[' | ']' | '\\')) {
        return Err(format!("its address can't be read ({})", host.escape_default()));
    }
    let mut f = RdpFile::new();
    f.set_str(PROTOCOL_KEY, protocol.name());
    let mut left_out = Vec::new();
    // With both ports, the one with TLS: every channel goes there.
    let encrypted = port("tls-port").filter(|_| protocol == Protocol::Spice);
    let port = encrypted.or_else(|| port("port")).ok_or("it names no port")?;
    f.set_str("full address", protocol.address(&Address { host, port }));
    if protocol == Protocol::Spice {
        if encrypted.is_some() {
            f.set_int("spice security", 1);
        }
        for (theirs, ours) in [("proxy", "spice proxy"), ("host-subject", "spice host subject")] {
            if let Some(v) = get(theirs) {
                f.set_str(ours, v);
            }
        }
        // (Many lines, and one of ours: their breaks are written as the file has them.)
        if let Some(ca) = whole("ca").as_deref().and_then(|v| one_line(&v.replace('\r', "").replace('\n', "\\n")).map(str::to_string)) {
            f.set_str("spice ca", ca);
        }
    } else {
        if let Some(user) = get("username") {
            f.set_str("username", user);
        }
        if get("proxy").is_some() {
            left_out.push("its proxy");
        }
    }
    // (A window, where the file doesn't say.)
    f.set_int("screen mode id", if get("fullscreen").as_deref().and_then(flag) == Some(true) { 2 } else { 1 });
    let title = get("title");
    if let Some(title) = &title {
        f.set_str("rustytsc title", title.as_str());
    }
    // (Whole: a space may be a part of it.)
    let password = whole("password").filter(|p| !p.chars().any(char::is_control)).map(Password);
    Ok(Read { name: title, left_out, password, once: get("delete-this-file").as_deref().and_then(flag) == Some(true), ..Read::new(f) })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As TigerVNC's viewer 1.13.1 (Ubuntu 24.04's) wrote it, 2026-12-22: started with
    /// -ViewOnly=1 -Shared=1 -QualityLevel=4 -CustomCompressLevel=1 -CompressLevel=6
    /// -AutoSelect=0 -PreferredEncoding=ZRLE, "localhost:72" typed in its dialog (the
    /// home folder's name changed).
    const TIGERVNC: &str = "TigerVNC Configuration file Version 1.0\n\nServerName=localhost:72\nX509CA=/home/me/.vnc/x509_ca.pem\nX509CRL=/home/me/.vnc/x509_crl.pem\nSecurityTypes=X509Plain,TLSPlain,X509Vnc,TLSVnc,X509None,TLSNone,RA2,RA2_256,RA2ne,RA2ne_256,VncAuth,None\nReconnectOnError=1\nShared=1\nAutoSelect=0\nFullColor=1\nLowColorLevel=2\nPreferredEncoding=ZRLE\nCustomCompressLevel=1\nCompressLevel=6\nNoJPEG=0\nQualityLevel=4\nFullScreen=0\nFullScreenMode=Current\nFullScreenSelectedMonitors=1\nViewOnly=1\nEmulateMiddleButton=0\nDotWhenNoCursor=0\nAcceptClipboard=1\nSendClipboard=1\nSendPrimary=1\nSetPrimary=1\nMenuKey=F8\nFullscreenSystemKeys=1\n";

    fn vnc(text: &str) -> Read {
        convert(Kind::Vnc, text.as_bytes()).unwrap()
    }

    fn remmina(text: &str) -> Read {
        convert(Kind::Remmina, text.as_bytes()).unwrap()
    }

    #[test]
    fn a_file_tigervnc_wrote_comes_over() {
        let r = vnc(TIGERVNC);
        let f = &r.file;
        assert_eq!(Protocol::of_file(f), Protocol::Vnc);
        // Display 72 is port 5972.
        assert_eq!(Protocol::Vnc.target(f), Some(Address { host: "localhost".into(), port: 5972 }));
        assert_eq!(f.get_str("full address"), Some("localhost:5972"));
        assert_eq!((f.get_int("vnc view only"), f.get_int("vnc shared"), f.get_int("screen mode id")), (Some(1), Some(1), Some(1)));
        assert_eq!((f.get_int("vnc quality"), f.get_int("vnc compression"), f.get_str("vnc encoding")), (Some(4), Some(6), Some("zrle")));
        assert!(f.get("redirectclipboard").is_none() && f.get("username").is_none() && f.get("vnc security").is_none());
        assert!(r.name.is_none() && r.groups.is_empty() && r.left_out.is_empty());
        // Every line it brings is a setting of ours.
        for e in f.entries() {
            assert!(crate::catalog::find(&e.key).is_some(), "{}", e.key);
        }
    }

    #[test]
    fn tigervncs_own_choices_stay_its_own() {
        // Its defaults: it picks the encoding and the compression itself.
        let r = vnc("TigerVNC Configuration file Version 1.0\n\nServerName=host.example.com\nShared=0\nAutoSelect=1\nPreferredEncoding=Tight\nCustomCompressLevel=0\nCompressLevel=2\nNoJPEG=0\nQualityLevel=8\nFullScreen=1\nViewOnly=0\nAcceptClipboard=0\nSendClipboard=0\n");
        let f = &r.file;
        assert_eq!(f.get_str("full address"), Some("host.example.com"));
        assert_eq!((f.get_int("vnc shared"), f.get_int("vnc view only"), f.get_int("screen mode id")), (Some(0), Some(0), Some(2)));
        // (The quality too: ours then follows the link, as its own does.)
        assert!(f.get("vnc compression").is_none() && f.get("vnc encoding").is_none() && f.get("vnc quality").is_none());
        assert_eq!(vnc("ServerName=h\nAutoSelect=0\nQualityLevel=8\n").file.get_int("vnc quality"), Some(8));
        assert_eq!(vnc("ServerName=h\nAutoSelect=1\nNoJPEG=1\nQualityLevel=8\n").file.get_int("vnc quality"), Some(10));
        assert_eq!(f.get_int("redirectclipboard"), Some(0));
        // No JPEG at all is our "exact".
        assert_eq!(vnc("ServerName=h\nNoJPEG=1\nQualityLevel=8\n").file.get_int("vnc quality"), Some(10));
        // Only one direction of the clipboard off: ours has no half, so it stays on.
        assert!(vnc("ServerName=h\nAcceptClipboard=0\nSendClipboard=1\n").file.get("redirectclipboard").is_none());
    }

    #[test]
    fn a_viewers_server_string_is_a_display_or_a_port() {
        let a = |s: &str| vnc_address(s).map(|(a, _)| (a.host, a.port));
        assert_eq!(a("host"), Some(("host".into(), 5900)));
        assert_eq!(a("host:0"), Some(("host".into(), 5900)));
        assert_eq!(a(" host:1 "), Some(("host".into(), 5901)));
        assert_eq!(a("host:99"), Some(("host".into(), 5999)));
        assert_eq!(a("host:100"), Some(("host".into(), 100)));
        assert_eq!(a("host:5901"), Some(("host".into(), 5901)));
        assert_eq!(a("host::80"), Some(("host".into(), 80)));
        assert_eq!(a("host::5901"), Some(("host".into(), 5901)));
        assert_eq!(a("fe80::1"), Some(("fe80::1".into(), 5900)));
        assert_eq!(a("::1"), Some(("::1".into(), 5900)));
        assert_eq!(a("2001:db8::5901"), Some(("2001:db8::5901".into(), 5900)));
        assert_eq!(a("cafe.example::5901"), Some(("cafe.example".into(), 5901)));
        assert_eq!(a("[fe80::1]"), Some(("fe80::1".into(), 5900)));
        assert_eq!(a("[fe80::1]:2"), Some(("fe80::1".into(), 5902)));
        assert_eq!(a("[fe80::1]::5901"), Some(("fe80::1".into(), 5901)));
        for bad in ["", ":1", "host:x", "host:70000", "host::0", "[fe80::1", "[fe80::1]x", "a b", "user@host", "host/path"] {
            assert_eq!(a(bad), None, "{bad}");
        }
        // What is written is read back as the same place.
        for s in ["host:1", "host::80", "[fe80::1]:2", "fe80::1"] {
            let (address, _) = vnc_address(s).unwrap();
            let mut f = RdpFile::new();
            Protocol::Vnc.set_in(&mut f);
            f.set_str("full address", Protocol::Vnc.place(&address));
            assert_eq!(Protocol::Vnc.target(&f), Some(address), "{s}");
        }
    }

    #[test]
    fn the_other_viewers_files_come_over_too() {
        // RealVNC's keys, as its parameter names are (no file of its viewer's to hand:
        // written here from them). Sections or none, any case.
        let r = vnc("[Connection]\r\nHost=pc.example.com:2\r\nPassword=0123456789abcdef\r\n[Options]\r\nUserName=ada\r\nFriendlyName=Office PC\r\nEncryption=AlwaysOn\r\nFullScreen=1\r\nViewOnly=0\r\nShared=1\r\nQuality=Auto\r\nProxyServer=proxy:8080\r\n");
        let f = &r.file;
        assert_eq!((f.get_str("full address"), f.get_str("username"), f.get_int("vnc security")), (Some("pc.example.com:5902"), Some("ada"), Some(1)));
        assert_eq!((f.get_int("screen mode id"), f.get_int("vnc view only"), f.get_int("vnc shared")), (Some(2), Some(0), Some(1)));
        assert!(f.get("vnc quality").is_none(), "a word isn't a level");
        assert_eq!(r.name.as_deref(), Some("Office PC"));
        assert_eq!(r.left_out, [PASSWORD, "its proxy"]);
        assert!(!f.to_text().contains("0123456789abcdef"));
        let flat = vnc("Host=pc.example.com\nEncryption=PreferOn\n");
        assert_eq!((flat.file.get_str("full address"), flat.file.get("vnc security").is_some()), (Some("pc.example.com"), false));
        // TightVNC and UltraVNC: [connection] with a port of its own, [options] in numbers.
        let r = vnc("[connection]\r\nhost=10.0.0.7\r\nport=5903\r\npassword=aabbccddeeff0011\r\n[options]\r\nuse_encoding_0=1\r\npreferred_encoding=5\r\nviewonly=1\r\nfullscreen=0\r\n8bit=0\r\nshared=1\r\ndisableclipboard=1\r\ncompresslevel=-1\r\nquality=-1\r\n");
        let f = &r.file;
        assert_eq!(Protocol::Vnc.target(f), Some(Address { host: "10.0.0.7".into(), port: 5903 }));
        assert_eq!((f.get_int("vnc view only"), f.get_int("vnc shared"), f.get_int("screen mode id"), f.get_int("redirectclipboard")), (Some(1), Some(1), Some(1), Some(0)));
        assert_eq!((f.get_str("vnc encoding"), f.get_int("vnc quality"), f.get("vnc compression").is_some()), (Some("hextile"), Some(10), false));
        assert_eq!(r.left_out, [PASSWORD]);
        // The port beside the host counts for an IPv6 address too, unless the host names one.
        for (host, at) in [("fe80::1", "[fe80::1]:5903"), ("[fe80::1]", "[fe80::1]:5903"), ("[fe80::1]:2", "[fe80::1]:5902"), ("[fe80::1]::80", "[fe80::1]:80"), ("pc", "pc:5903"), ("pc:1", "pc:5901"), ("pc::80", "pc:80")] {
            assert_eq!(vnc(&format!("[connection]\nhost={host}\nport=5903\n")).file.get_str("full address"), Some(at), "{host}");
        }
        let levels = vnc("[connection]\nhost=h\n[options]\ncompresslevel=7\nquality=6\npreferred_encoding=16\n");
        assert_eq!((levels.file.get_int("vnc compression"), levels.file.get_int("vnc quality"), levels.file.get_str("vnc encoding")), (Some(7), Some(6), Some("zrle")));
    }

    #[test]
    fn a_vnc_file_without_a_computer_is_refused() {
        assert_eq!(convert(Kind::Vnc, b"TigerVNC Configuration file Version 1.0\n\nShared=1\n").unwrap_err(), "it names no computer");
        assert_eq!(convert(Kind::Vnc, b"ServerName=\nHost=\n").unwrap_err(), "it names no computer");
        assert!(convert(Kind::Vnc, b"ServerName=a b\n").unwrap_err().contains("can't be read"));
        assert!(convert(Kind::Vnc, b"\xff\xfe\x00not text").is_err());
    }

    /// Remmina's keys as its source has them (plugins/rdp/rdp_plugin.c,
    /// plugins/vnc/vnc_plugin.c, src/remmina_file.c, read 2026-12-22); the files are
    /// written here from those, not by Remmina.
    const REMMINA_RDP: &str = "[remmina]\npassword=.\ngateway_username=\nname=Shop server\ngroup=Work/Shop\nprotocol=RDP\nserver=shop.example.com:3390\nusername=alice\ndomain=EXAMPLE\nresolution_mode=0\nresolution_width=1600\nresolution_height=900\ncolordepth=99\nquality=2\nsound=local\nmicrophone=\nshareprinter=1\nsharesmartcard=0\ndisableclipboard=0\ncert_ignore=1\nconsole=0\nmultimon=1\ngateway_server=rdgw.example.com\ngateway_usage=0\nexec=notepad.exe\nexecpath=C:\\\\Users\nsharefolder=/home/alice/share\nssh_tunnel_enabled=0\ndisablepasswordstoring=0\nviewmode=1\n";
    const REMMINA_VNC: &str = "[remmina]\nname=Lab screen\ngroup=Lab\nprotocol=VNC\nserver=192.168.1.20:1\nproxy=\nusername=\npassword=k3K1zQ==\ncolordepth=32\nquality=9\nviewonly=1\ndisableclipboard=1\ndisableencryption=0\nshowcursor=0\nssh_tunnel_enabled=1\nssh_tunnel_server=jump.example.com\n";

    #[test]
    fn a_remmina_rdp_profile_comes_over() {
        let r = remmina(REMMINA_RDP);
        let f = &r.file;
        assert_eq!(Protocol::of_file(f), Protocol::Rdp);
        assert!(f.get(PROTOCOL_KEY).is_none(), "an RDP connection is a plain .rdp file");
        assert_eq!(f.config().target.map(|a| (a.host, a.port)), Some(("shop.example.com".into(), 3390)));
        assert_eq!((f.get_str("username"), f.get_str("domain")), (Some("alice"), Some("EXAMPLE")));
        assert_eq!((f.get_int("screen mode id"), f.get_int("desktopwidth"), f.get_int("desktopheight")), (Some(1), Some(1600), Some(900)));
        assert_eq!((f.get_int("audiomode"), f.get("audiocapturemode").is_some(), f.get_int("redirectprinters"), f.get_int("redirectsmartcards")), (Some(0), false, Some(1), Some(0)));
        assert_eq!((f.get_int("use multimon"), f.get_int("administrative session"), f.get("redirectclipboard").is_some()), (Some(1), Some(0), false));
        assert_eq!((f.get_str("gatewayhostname"), f.get_int("gatewayusagemethod")), (Some("rdgw.example.com"), Some(1)));
        assert_eq!((f.get_str("alternate shell"), f.get_str("shell working directory")), (Some("notepad.exe"), Some("C:\\\\Users")));
        // The certificate check stays, and no folder is shared unasked.
        assert!(f.get("authentication level").is_none() && f.get("drivestoredirect").is_none());
        assert_eq!((r.name.as_deref(), r.groups.as_slice()), (Some("Shop server"), ["Work".to_string(), "Shop".to_string()].as_slice()));
        assert_eq!(r.left_out.len(), 3, "{:?}", r.left_out);
        assert!(r.left_out[0].contains("certificate") && r.left_out[1].contains("shared folder") && r.left_out[2] == PASSWORD);
        for e in f.entries() {
            assert!(crate::catalog::find(&e.key).is_some(), "{}", e.key);
        }
        // The microphone: 0 is off, as nothing is; the other values turn it on.
        for (value, on) in [("", None), ("0", None), ("1", Some(1)), ("sys:pulse", Some(1))] {
            assert_eq!(remmina(&format!("[remmina]\nprotocol=RDP\nserver=h\nmicrophone={value}\n")).file.get_int("audiocapturemode"), on, "{value}");
        }
        // The gateway's account isn't brought over, and that is said.
        let r = remmina("[remmina]\nprotocol=RDP\nserver=h\ngateway_server=rdgw.example.com\ngateway_username=gwuser\ngateway_password=x\n");
        assert!(r.left_out.len() == 2 && r.left_out[0].contains("user name") && r.left_out[1].contains("password"), "{:?}", r.left_out);
        assert_eq!(remmina("[remmina]\nprotocol=RDP\nserver=h\ngateway_domain=CORP\n").left_out.len(), 1);
        // An older profile's size, and one that follows the window: no size of ours.
        assert_eq!(remmina("[remmina]\nprotocol=RDP\nserver=h\nresolution=1280x720\n").file.get_int("desktopwidth"), Some(1280));
        assert!(remmina("[remmina]\nprotocol=RDP\nserver=h\nresolution_mode=2\nresolution_width=1280\nresolution_height=720\n").file.get("desktopwidth").is_none());
    }

    #[test]
    fn a_remmina_vnc_profile_comes_over() {
        let r = remmina(REMMINA_VNC);
        let f = &r.file;
        assert_eq!(Protocol::of_file(f), Protocol::Vnc);
        // Remmina's short form: display 1.
        assert_eq!(Protocol::Vnc.target(f), Some(Address { host: "192.168.1.20".into(), port: 5901 }));
        assert_eq!((f.get_int("vnc view only"), f.get_int("vnc quality"), f.get_int("redirectclipboard")), (Some(1), Some(10), Some(0)));
        assert!(f.get("username").is_none() && !f.to_text().contains("k3K1zQ"));
        assert_eq!((r.name.as_deref(), r.groups.as_slice()), (Some("Lab screen"), ["Lab".to_string()].as_slice()));
        assert_eq!((r.left_out.as_slice(), f.get_str("rustytsc ssh tunnel")), ([PASSWORD].as_slice(), Some("jump.example.com")));
        // Through the server itself, as Remmina does without another computer's name.
        let own = remmina("[remmina]\nprotocol=VNC\nserver=lab:5901\nssh_tunnel_enabled=1\nssh_tunnel_loopback=1\nssh_tunnel_username=ada\n");
        assert_eq!((own.file.get_str("rustytsc ssh tunnel"), Protocol::Vnc.target(&own.file)), (Some("ada@lab"), Some(Address { host: "localhost".into(), port: 5901 })));
        // RDP's as well: "loopback" is the SSH computer there too.
        let pc = remmina("[remmina]\nprotocol=RDP\nserver=pc.lab:3390\nssh_tunnel_enabled=1\nssh_tunnel_server=gate.example:2222\nssh_tunnel_username=ada\n");
        assert_eq!((pc.file.get_str("rustytsc ssh tunnel"), Protocol::Rdp.target(&pc.file)), (Some("ada@gate.example:2222"), Some(Address { host: "pc.lab".into(), port: 3390 })));
        assert!(pc.left_out.is_empty(), "{:?}", pc.left_out);
        let own = remmina("[remmina]\nprotocol=RDP\nserver=lab\nssh_tunnel_enabled=1\nssh_tunnel_loopback=1\n");
        assert_eq!((own.file.get_str("rustytsc ssh tunnel"), own.file.get_str("full address")), (Some("lab"), Some("localhost")));
        for (theirs, ours) in [(2, 8), (1, 5), (0, 2)] {
            assert_eq!(remmina(&format!("[remmina]\nprotocol=vnc\nserver=h\nquality={theirs}\n")).file.get_int("vnc quality"), Some(ours));
        }
    }

    #[test]
    fn a_remmina_spice_profile_comes_over() {
        let r = remmina("[remmina]\nname=Box\nprotocol=SPICE\nserver=vm.example:5930\nusetls=1\nenableaudio=1\ndisableclipboard=1\ncacert=/home/me/ca.pem\nsharefolder=/home/me/x\npassword=k3K1zQ==\n");
        let f = &r.file;
        assert_eq!((Protocol::of_file(f), Protocol::Spice.target(f)), (Protocol::Spice, Some(Address { host: "vm.example".into(), port: 5930 })));
        assert_eq!((f.get_int("spice security"), f.get_int("audiomode"), f.get_int("redirectclipboard")), (Some(1), Some(0), Some(0)));
        assert!(f.get("drivestoredirect").is_none() && !f.to_text().contains("k3K1zQ"));
        assert_eq!(r.left_out.len(), 3);
        let r = remmina("[remmina]\nprotocol=SPICE\nserver=unix:///run/vm.sock\n");
        assert_eq!(r.file.get_str("full address"), Some("spice+unix:///run/vm.sock"));
        assert_eq!((r.file.get_int("audiomode"), r.file.get("spice security").is_none()), (Some(2), true));
        // As Remmina 1.4.43 wrote it, but for the names.
        let r = remmina("[remmina]\nname=vm\nprotocol=SPICE\nviewonly=1\nssh_tunnel_server=jump.example\nssh_tunnel_enabled=1\ncacert=/ca.pem\ndisableclipboard=1\nenableaudio=1\nsharefolder=/srv/x\nvideocodec=3\nserver=vm.example:5900\nusetls=1\nimagecompression=4\n");
        assert_eq!((r.file.get_str("spice compression"), r.file.get_str("spice video codec")), (Some("quic"), Some("h264")));
        assert_eq!((r.file.get_str("rustytsc ssh tunnel"), r.left_out.len()), (Some("jump.example"), 3), "{:?}", r.left_out);
        for (theirs, ours) in [("0", None), ("1", Some("off")), ("7", Some("lz4")), ("8", None), ("x", None)] {
            let r = remmina(&format!("[remmina]\nprotocol=SPICE\nserver=h\nimagecompression={theirs}\n"));
            assert_eq!(r.file.get_str("spice compression"), ours, "{theirs}");
        }
    }

    #[test]
    fn a_remmina_profile_rustytsc_cant_use_says_why() {
        let e = |text: &str| convert(Kind::Remmina, text.as_bytes()).unwrap_err();
        assert!(e("[remmina]\nname=x\nprotocol=SSH\nserver=h\n").contains("for SSH"));
        assert!(e("[remmina]\nprotocol=SPICE\nserver=h?x=1\n").contains("can't be read"));
        assert!(e("[remmina]\nprotocol=SPICE\nserver=unix://run/x\n").contains("can't be read"));
        assert_eq!(e("[remmina]\nname=x\nserver=h\n"), "it names no protocol");
        assert_eq!(e("[remmina]\nname=x\nprotocol=RDP\nserver=\n"), "it names no computer");
        assert!(e("[remmina]\nprotocol=VNC\nserver=unix:///run/x.sock\n").contains("socket"));
        assert!(e("[remmina]\nprotocol=RDP\nserver=a b\n").contains("can't be read"));
        assert!(e("name=x\nprotocol=RDP\nserver=h\n").contains("[remmina]"));
        assert!(e("full address:s:pc\n").contains("[remmina]"));
    }

    /// As Proxmox VE 9.3.1's SPICE button gave it, 2026-12-29 (its password, signature
    /// and certificate made up here).
    const PROXMOX: &str = "[virt-viewer]\nca=-----BEGIN CERTIFICATE-----\\nMIIF\\n-----END CERTIFICATE-----\\n\ndelete-this-file=1\n\
host=pvespiceproxy:6b347ed0:100:pve:61000::00112233445566778899aabbccddeeff00112233\nhost-subject=OU=PVE Cluster Node,O=Proxmox Virtual Environment,CN=pve.example\n\
password=0123456789\nproxy=http://pve.example:3128\nrelease-cursor=Ctrl+Alt+R\nsecure-attention=Ctrl+Alt+Ins\ntitle=VM 100 - try\ntls-port=61000\ntoggle-fullscreen=Shift+F11\ntype=spice\n";

    #[test]
    fn a_file_from_proxmox_is_for_one_connection() {
        let vv = Path::new("x.vv");
        let r = read_to_connect(vv, PROXMOX.as_bytes()).unwrap();
        let f = &r.file;
        assert!(r.once && r.password.as_ref().unwrap().0.as_str() == "0123456789" && r.left_out.is_empty());
        // (No password in the file's settings, nor where `{:?}` puts them.)
        assert!(!f.to_text().contains("0123456789") && !format!("{r:?}").contains("0123456789"));
        let a = Protocol::Spice.target(f).unwrap();
        assert_eq!((a.host.as_str(), a.port), ("pvespiceproxy:6b347ed0:100:pve:61000::00112233445566778899aabbccddeeff00112233", 61000));
        assert_eq!((a.ticket().as_deref(), Protocol::Spice.place(&a).as_str()), (Some("machine 100 on pve"), "machine 100 on pve"));
        assert_eq!(f.get_int("screen mode id"), Some(1));
        assert_eq!((f.get_str("spice proxy"), f.get_int("spice security"), f.get_str("rustytsc title")), (Some("http://pve.example:3128"), Some(1), Some("VM 100 - try")));
        assert_eq!(f.get_str("spice host subject"), Some("OU=PVE Cluster Node,O=Proxmox Virtual Environment,CN=pve.example"));
        assert!(f.get_str("spice ca").unwrap().starts_with("-----BEGIN CERTIFICATE-----\\nMIIF\\n"));
        // The session reads it back from a file, restricted: all of it is still there.
        let sent = crate::trust::restrict(&RdpFile::parse_bytes(&f.to_bytes()).unwrap(), &[]);
        for key in ["full address", "spice proxy", "spice ca", "spice host subject"] {
            assert_eq!(sent.get_str(key), f.get_str(key), "{key}");
        }
        // Nothing keeps it.
        assert!(read(vv, PROXMOX.as_bytes()).unwrap_err().contains("for one connection"));
    }

    /// As GLib.KeyFile reads the same lines (tried with 2.88's, 2026-12-30).
    #[test]
    fn a_virt_viewer_files_escapes_are_undone() {
        let r = |text: &str| read_to_connect(Path::new("x.vv"), format!("[virt-viewer]\ntype=spice\nhost=h\nport=1\n{text}\n").as_bytes()).unwrap();
        for (written, is) in [(r"a\\b", Some(r"a\b")), (r"\sx\sy ", Some(" x y ")), (r"a\\sb", Some(r"a\sb")), (r"a\qb", Some(r"a\qb")), (r"a\", Some(r"a\")), ("  x", Some("x")), ("a=b;c#", Some("a=b;c#")), (r"a\nb", None), ("", None)] {
            assert_eq!(r(&format!("password={written}")).password.as_ref().map(|p| p.0.as_str()), is, "{written}");
        }
        // (The last line of a key counts.)
        assert_eq!(r("password=one\npassword=two").password.unwrap().0.as_str(), "two");
        // A comma that is part of a name, as the certificate's reader wants it.
        assert_eq!(r(r"host-subject=O=Lab\\, Inc.,CN=node.example").file.get_str("spice host subject"), Some(r"O=Lab\, Inc.,CN=node.example"));
        assert_eq!(r(r"ca=A\r\nB\n").file.get_str("spice ca"), Some(r"A\nB\n"));
        assert_eq!(r(r"title=C:\\x ").name.as_deref(), Some(r"C:\x"));
    }

    #[test]
    fn a_virt_viewer_file_to_keep_comes_over_without_its_password() {
        let r = |text: &str| read(Path::new("x.vv"), format!("[virt-viewer]\n{text}").as_bytes());
        let kept = r("type=spice\nhost=fd00::5\nport=5930\npassword=x\nfullscreen=1\n").unwrap();
        assert_eq!((kept.file.get_str("full address"), kept.file.get_int("screen mode id"), kept.left_out.as_slice()), (Some("spice://[fd00::5]:5930"), Some(2), &[PASSWORD][..]));
        assert!(kept.password.is_none() && kept.file.get("spice security").is_none());
        // The port with TLS, when there are two.
        assert_eq!(r("type=spice\nhost=h\nport=5930\ntls-port=5931\n").unwrap().file.get_str("full address"), Some("spice://h:5931"));
        let vnc = r("type=VNC\nhost=h\nport=5901\ntls-port=1\nproxy=http://p\n").unwrap();
        assert_eq!((vnc.file.get_str("full address"), vnc.left_out.as_slice()), (Some("vnc://h:5901"), &["its proxy"][..]));
        for (text, why) in [("host=h\nport=1\n", "no protocol"), ("type=ovirt\n", "for ovirt"), ("type=spice\nport=1\n", "no computer"), ("type=spice\nhost=h\n", "no port"), ("type=spice\nhost=h\nport=0\n", "no port"), ("type=spice\nhost=a@b\nport=1\n", "can't be read"), ("type=spice\nhost=a]b\nport=1\n", "can't be read")] {
            assert!(r(text).unwrap_err().contains(why), "{text}");
        }
        assert!(read(Path::new("x.vv"), b"host=h\n").unwrap_err().contains("no [virt-viewer] section"));
    }

    #[test]
    fn a_file_is_read_as_its_name_says() {
        assert_eq!(kind(Path::new("/x/a.vnc")), Some(Kind::Vnc));
        assert_eq!(kind(Path::new("/x/default.tigervnc")), Some(Kind::Vnc));
        assert_eq!(kind(Path::new("/x/a.REMMINA")), Some(Kind::Remmina));
        assert_eq!(kind(Path::new("/x/a.rdp")), None);
        assert_eq!(kind(Path::new("/x/vnc")), None);
        for (name, is) in [("a.rdp", true), ("a.RDP", true), ("a.rustytsc", true), ("a.vnc", true), ("a.tigervnc", true), ("a.remmina", true), ("a.VV", true), ("a.rtd", false), ("a.txt", false), ("rdp", false)] {
            assert_eq!(named_as_connection(Path::new(name)), is, "{name}");
        }
        // Ours as it is, theirs converted; a name of ours never is.
        let ours = read(Path::new("a.rustytsc"), b"rustytsc protocol:s:vnc\nfull address:s:h\nsome future key:i:1\n").unwrap();
        assert_eq!((Protocol::of_file(&ours.file), ours.file.get_int("some future key")), (Protocol::Vnc, Some(1)));
        assert_eq!(read(Path::new("a.vnc"), b"Host=h:3\n").unwrap().file.get_str("full address"), Some("h:5903"));
        assert_eq!(read(Path::new("a.rdp"), b"[remmina]\nprotocol=VNC\nserver=h\n").unwrap().file.get("full address").map(|_| ()), None);
        // Lines that would be two of ours don't come over.
        let odd = convert(Kind::Vnc, b"Host=h\nUserName=a\x01b\nFriendlyName=\x07\n").unwrap();
        assert!(odd.file.get("username").is_none() && odd.name.is_none());
    }
}
