//! Handling `.rdp` files that came from somewhere else (email, a web page, a share).
//!
//! An `.rdp` file decides what a connection exposes: local drives, smart cards and
//! security keys, clipboard, printers, USB devices, cameras, the microphone. With
//! `authentication level:i:0` it also turns off server certificate checks. Rogue `.rdp`
//! attachments that connect a victim's drives to an attacker's server are a known
//! phishing technique, so mstsc warns about unsigned files and lists the resources
//! they request.
//!
//! [`assess`] gives a front end what it needs for that prompt. [`restrict`] returns a
//! copy of the file in which every redirection the user didn't allow is explicitly off
//! (absent keys would fall back to defaults, several of which are *on*) and the
//! certificate check can't be disabled.

use crate::catalog::Protocol;
use crate::sign::Signature;
use crate::{Address, RdpFile};

/// mstsc's old keys that turn a redirection off whatever its own key says, with that key:
/// a nonzero value means the redirection is off.
pub const NEVER_REDIRECT: [(&str, &str); 2] =
    [("disableclipboardredirection", "redirectclipboard"), ("disableprinterredirection", "redirectprinters")];

/// A local resource an `.rdp` file can hand to the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Redirection {
    Clipboard,
    Printers,
    Drives,
    SmartCards,
    /// FIDO2 / Windows Hello security keys (WebAuthn redirection).
    WebAuthn,
    SerialPorts,
    PointOfService,
    PlugAndPlay,
    Usb,
    Cameras,
    Microphone,
    Location,
}

impl Redirection {
    pub const ALL: [Redirection; 12] = [
        Self::Clipboard,
        Self::Printers,
        Self::Drives,
        Self::SmartCards,
        Self::WebAuthn,
        Self::SerialPorts,
        Self::PointOfService,
        Self::PlugAndPlay,
        Self::Usb,
        Self::Cameras,
        Self::Microphone,
        Self::Location,
    ];

    /// Human-readable name for prompts, in mstsc's wording.
    pub fn label(self) -> &'static str {
        match self {
            Self::Clipboard => "Clipboard",
            Self::Printers => "Printers",
            Self::Drives => "Drives",
            Self::SmartCards => "Smart cards",
            Self::WebAuthn => "Security keys (WebAuthn)",
            Self::SerialPorts => "Serial ports",
            Self::PointOfService => "Point of Service devices",
            Self::PlugAndPlay => "Plug and Play devices",
            Self::Usb => "USB devices",
            Self::Cameras => "Cameras",
            Self::Microphone => "Microphone",
            Self::Location => "Location",
        }
    }

    /// The short name used on command lines (`--allow=clipboard,drives`) and between
    /// processes.
    pub fn name(self) -> &'static str {
        match self {
            Self::Clipboard => "clipboard",
            Self::Printers => "printers",
            Self::Drives => "drives",
            Self::SmartCards => "smartcards",
            Self::WebAuthn => "webauthn",
            Self::SerialPorts => "ports",
            Self::PointOfService => "pos",
            Self::PlugAndPlay => "pnp",
            Self::Usb => "usb",
            Self::Cameras => "cameras",
            Self::Microphone => "microphone",
            Self::Location => "location",
        }
    }

    /// The redirection [`Self::name`] gives, in any case.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.name().eq_ignore_ascii_case(name.trim()))
    }

    /// Whether `protocol` has this redirection at all: a file asks only for what its
    /// protocol could give. (VNC shares the clipboard and nothing else;
    /// SPICE no more than the microphone yet: docs/PROTOCOLS-PLAN.md, S4.)
    pub fn offered_by(self, protocol: Protocol) -> bool {
        match protocol {
            Protocol::Rdp => true,
            Protocol::Vnc => self == Self::Clipboard,
            Protocol::Spice => matches!(self, Self::Clipboard | Self::Microphone | Self::Drives | Self::Usb),
        }
    }

    /// The keys that turn redirections on or off: the numbers, and the lists (which turn
    /// theirs on when they name something).
    const FLAGS: [&'static str; 11] = [
        "redirectclipboard",
        "disableclipboardredirection",
        "redirectprinters",
        "disableprinterredirection",
        "redirectdrives",
        "redirectsmartcards",
        "redirectwebauthn",
        "redirectcomports",
        "redirectposdevices",
        "audiocapturemode",
        "redirectlocation",
    ];
    const LISTS: [&'static str; 4] = ["drivestoredirect", "devicestoredirect", "usbdevicestoredirect", "camerastoredirect"];

    /// Every key [`requested_from`](Self::requested_from) asks about.
    pub fn keys() -> impl Iterator<Item = &'static str> {
        Self::FLAGS.into_iter().chain(Self::LISTS)
    }

    /// What `value` says for `key`, one of [`keys`](Self::keys): on or off, or `None` when
    /// it is none the key can have (then it counts as absent, as in a file).
    pub fn says(key: &str, value: &crate::Value) -> Option<bool> {
        match value {
            crate::Value::Int(v) if Self::FLAGS.contains(&key) => i32::try_from(*v).ok().filter(|v| *v >= 0).map(|v| v != 0),
            crate::Value::Str(s) if Self::LISTS.contains(&key) => Some(names_any(s)),
            _ => None,
        }
    }

    /// Whether `file` turns this redirection on, using mstsc defaults for absent keys.
    pub fn requested_by(self, file: &RdpFile) -> bool {
        self.requested_from(|k| if Self::LISTS.contains(&k) { file.get_str(k).map(names_any) } else { file.get_bool(k) })
    }

    /// [`requested_by`](Self::requested_by), from what each key says ([`says`](Self::says);
    /// `None`: absent) instead of a file.
    pub fn requested_from(self, says: impl Fn(&'static str) -> Option<bool>) -> bool {
        let flag = |k, default: bool| says(k).unwrap_or(default);
        let on = |k| flag(k, false);
        match self {
            Self::Clipboard => flag("redirectclipboard", true) && !on("disableclipboardredirection"),
            Self::Printers => flag("redirectprinters", true) && !on("disableprinterredirection"),
            Self::Drives => on("drivestoredirect") || on("redirectdrives"),
            Self::SmartCards => flag("redirectsmartcards", true),
            Self::WebAuthn => flag("redirectwebauthn", true),
            Self::SerialPorts => on("redirectcomports"),
            Self::PointOfService => on("redirectposdevices"),
            Self::PlugAndPlay => on("devicestoredirect"),
            Self::Usb => on("usbdevicestoredirect"),
            Self::Cameras => on("camerastoredirect"),
            Self::Microphone => on("audiocapturemode"),
            Self::Location => on("redirectlocation"),
        }
    }

    /// What `file` asks this redirection to share, item by item, for the redirections
    /// that share a list (drives, Plug and Play devices, USB devices, cameras); `None` for
    /// the others and when it isn't requested. `*` stands for everything. Drives as
    /// rustytsc shares them (`*` and `redirectdrives:i:1` are `%` and `DynamicDrives`, the
    /// home folder and removable media); the session replaces them with the folders that
    /// exist here. The other lists are lower case, as their IDs are compared.
    pub fn scope(self, file: &RdpFile) -> Option<Vec<String>> {
        let items = |k: &str| -> Vec<String> {
            file.get_str(k).unwrap_or("").split(';').map(str::trim).filter(|x| !x.is_empty()).map(str::to_string).collect()
        };
        if !self.requested_by(file) {
            return None;
        }
        let mut out = match self {
            Self::Drives => {
                let mut d = items("drivestoredirect");
                if d.is_empty() {
                    d.push("*".into());
                }
                let mut out: Vec<String> = Vec::new();
                for item in d {
                    let expanded: Vec<String> = match item.as_str() {
                        "*" => vec!["%".into(), "DynamicDrives".into()],
                        x if x.eq_ignore_ascii_case("DynamicDrives") => vec!["DynamicDrives".into()],
                        _ => vec![item],
                    };
                    out.extend(expanded);
                }
                out
            }
            Self::PlugAndPlay => items("devicestoredirect"),
            Self::Usb => items("usbdevicestoredirect"),
            Self::Cameras => items("camerastoredirect"),
            _ => return None,
        };
        if self != Self::Drives {
            out.iter_mut().for_each(|x| *x = x.to_lowercase());
        }
        let mut seen = std::collections::HashSet::new();
        out.retain(|x| seen.insert(x.clone()));
        Some(out)
    }

    /// Rewrite `file` so this redirection is off.
    fn disable(self, file: &mut RdpFile) {
        match self {
            Self::Clipboard => file.set_int("redirectclipboard", 0),
            Self::Printers => file.set_int("redirectprinters", 0),
            Self::Drives => {
                file.set_str("drivestoredirect", "");
                file.set_int("redirectdrives", 0);
            }
            Self::SmartCards => file.set_int("redirectsmartcards", 0),
            Self::WebAuthn => file.set_int("redirectwebauthn", 0),
            Self::SerialPorts => file.set_int("redirectcomports", 0),
            Self::PointOfService => file.set_int("redirectposdevices", 0),
            Self::PlugAndPlay => file.set_str("devicestoredirect", ""),
            Self::Usb => file.set_str("usbdevicestoredirect", ""),
            Self::Cameras => file.set_str("camerastoredirect", ""),
            Self::Microphone => file.set_int("audiocapturemode", 0),
            Self::Location => file.set_int("redirectlocation", 0),
        }
    }
}

/// Whether a `;`-separated list names anything.
fn names_any(list: &str) -> bool {
    list.split(';').any(|x| !x.trim().is_empty())
}

/// What an `.rdp` file would do, for showing to the user before connecting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assessment {
    /// The protocol the file's connection is made with.
    pub protocol: Protocol,
    /// Where the session connects ([`crate::RdpConfig::target`], or the protocol's own
    /// reading of the address: [`Protocol::target`]).
    pub target: Option<Address>,
    /// The file's `full address`, when it connects somewhere else (to its `alternate full
    /// address`).
    pub full_address: Option<Address>,
    pub gateway: Option<String>,
    pub kdc_proxy: Option<String>,
    pub remote_app: Option<String>,
    /// The machine of a Proxmox server it is to ([`crate::catalog::PROXMOX_MACHINE`]).
    pub machine: Option<String>,
    /// The proxy the connection goes through (`spice proxy`).
    pub proxy: Option<String>,
    /// The SSH computer it names, which only the user's own files may have used.
    pub tunnel: Option<String>,
    /// The file brings the authority the server's certificate is checked with: that check
    /// says no more than the file does.
    pub brings_authority: bool,
    /// Whom the server's certificate may be for instead of the computer (`spice host
    /// subject`): the file says who answers for it.
    pub subject: Option<String>,
    /// What the file's signature says ([`crate::sign::check`]). Only a valid signature
    /// from a trusted certificate names a publisher; redirections stay subject to the
    /// user's choice either way, as in mstsc.
    pub signature: Signature,
    /// `authentication level:i:0`: connect without checking the server certificate.
    pub disables_certificate_check: bool,
    pub redirections: Vec<Redirection>,
    /// What each requested list redirection shares ([`Redirection::scope`]), shown with
    /// it and kept with a remembered answer.
    pub scopes: Vec<(Redirection, Vec<String>)>,
}

impl Assessment {
    /// What `r` shares, when it shares a list.
    pub fn scope(&self, r: Redirection) -> Option<&[String]> {
        self.scopes.iter().find(|(s, _)| *s == r).map(|(_, v)| v.as_slice())
    }

    /// Replace what `r` shares (the session gives the folders that exist here).
    pub fn set_scope(&mut self, r: Redirection, items: Vec<String>) {
        match self.scopes.iter_mut().find(|(s, _)| *s == r) {
            Some((_, v)) => *v = items,
            None => self.scopes.push((r, items)),
        }
    }
}

/// A scope in words, for prompts: "all", or the items, with the home folder, removable
/// media and devices plugged in later named.
pub fn describe_scope(items: &[String]) -> String {
    if items.iter().any(|i| i == "*") {
        return "all".into();
    }
    if items.is_empty() {
        return "nothing that can be shared here".into();
    }
    items
        .iter()
        .map(|i| match i.as_str() {
            "%" => "home folder".to_string(),
            x if x.eq_ignore_ascii_case("DynamicDrives") => "removable media".to_string(),
            x if x.eq_ignore_ascii_case("DynamicDevices") => "devices plugged in later".to_string(),
            x => x.to_string(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Summarize what `file` would do. Never fails. Absent keys count with mstsc defaults,
/// so a file that says nothing about the clipboard still lists it.
pub fn assess(file: &RdpFile) -> Assessment {
    assess_signed(file, crate::sign::check(file))
}

/// The redirections `file` asks for that its protocol has: [`assess`]'s, without the work of
/// checking its signature (which reads the certificates this machine trusts).
pub fn requested(file: &RdpFile) -> Vec<Redirection> {
    let protocol = Protocol::of_file(file);
    Redirection::ALL.into_iter().filter(|r| r.offered_by(protocol) && r.requested_by(file)).collect()
}

/// [`assess`] with what [`crate::sign::check`] said, for a caller that has asked already, or
/// that changed `file` since: a signature is of the file as it came.
pub fn assess_signed(file: &RdpFile, signature: Signature) -> Assessment {
    let c = file.config();
    // A file may carry any key: only what its protocol has is something it asks for.
    let protocol = Protocol::of_file(file);
    let rdp = protocol == Protocol::Rdp;
    let redirections = requested(file);
    let spice = |key: &str| file.get_str(key).map(str::to_string).filter(|v| protocol == Protocol::Spice && !v.trim().is_empty());
    // RDP's reading of the address knows nothing of another protocol's.
    let target = if rdp { c.target.clone() } else { protocol.target(file) };
    Assessment {
        protocol,
        // (Only RDP has an alternate address.)
        full_address: c.address.clone().filter(|a| rdp && !c.target.as_ref().is_some_and(|t| same(a, t))),
        target,
        gateway: c.gateway.hostname.clone().filter(|_| rdp),
        kdc_proxy: c.kdc_proxy.clone().filter(|_| rdp),
        remote_app: c.remote_app.as_ref().filter(|_| rdp).map(|r| r.name.clone().unwrap_or_else(|| r.program.clone())),
        machine: crate::catalog::proxmox_machine(file).map(str::to_string),
        proxy: spice("spice proxy"),
        tunnel: file.get_str("rustytsc ssh tunnel").map(str::to_string).filter(|v| !v.trim().is_empty()),
        brings_authority: spice("spice ca").is_some(),
        subject: spice("spice host subject"),
        signature,
        disables_certificate_check: rdp && c.security.authentication_level == 0,
        scopes: redirections.iter().filter_map(|r| Some((*r, r.scope(file)?))).collect(),
        redirections,
    }
}

/// Whether two addresses name the same computer and port.
fn same(a: &Address, b: &Address) -> bool {
    a.host.eq_ignore_ascii_case(&b.host) && a.port == b.port
}

/// [`restrict`] for a file going into the directory, which lists, searches and shows a
/// connection by its `full address`: an `alternate full address` that names another
/// computer becomes the `full address`, so the entry shows where it connects.
/// (Only RDP uses the alternate one. Another protocol's file loses it, rather than bringing
/// in a computer it never connected to.)
pub fn restrict_for_import(file: &RdpFile, allowed: &[Redirection]) -> RdpFile {
    let mut out = restrict(file, allowed);
    if Protocol::of_file(&out) != Protocol::Rdp {
        out.remove("alternate full address");
        return out;
    }
    let c = out.config();
    let Some(alternate) = out.get_str("alternate full address").filter(|a| !a.is_empty()).map(str::to_string) else { return out };
    if c.address.as_ref().is_some_and(|a| c.target.as_ref().is_some_and(|t| same(a, t))) {
        return out;
    }
    out.remove("full address");
    out.remove("alternate full address");
    out.set_str("full address", alternate);
    out
}

/// A copy of `file` that redirects only what's in `allowed`, with every other resource
/// explicitly off, and that never skips the server certificate check (level 0 becomes 2,
/// "warn"). Settings only the user's own files may have, and the keys the catalog leaves
/// out ([`crate::catalog::LEFT_OUT`], `password` among them), are dropped. Everything
/// else, including unknown keys and formatting, is kept.
pub fn restrict(file: &RdpFile, allowed: &[Redirection]) -> RdpFile {
    let mut out = file.clone();
    for r in Redirection::ALL {
        if !allowed.contains(&r) {
            r.disable(&mut out);
        }
    }
    // One valid entry, so no other reading of the key can leave it at 0.
    if out.get("authentication level").is_some() {
        let level = out.get_int("authentication level").filter(|v| *v != 0).unwrap_or(2);
        out.remove("authentication level");
        out.set_int("authentication level", level);
    }
    // Settings that could weaken security or touch local files (a proxy, accepted
    // certificates, TLS versions, log files) only come from files the user wrote.
    for s in crate::catalog::SETTINGS.iter().filter(|s| s.trust == crate::catalog::Trust::Trusted) {
        out.remove(s.key);
    }
    // Keys rustytsc doesn't act on, which FreeRDP would: `password` signs in with no
    // question to an account the file chose, `pcb` and the cloud broker's keys change how it
    // connects.
    for (key, _) in crate::catalog::LEFT_OUT {
        out.remove(key);
    }
    out
}

impl std::fmt::Display for Assessment {
    /// Multi-line plain-text summary for terminal prompts (no trailing newline). Whatever
    /// the file says stays on its own line ([`crate::one_line`]).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Address's own form: an IPv6 host with a port is bracketed. Another protocol
        // than RDP is named, with its port always: RDP's is the one left unsaid.
        let show = |a: &Address| match self.protocol {
            Protocol::Rdp => a.to_string(),
            other if a.ticket().is_some() => format!("{} ({})", other.place(a), other.label()),
            other if a.host.contains(':') => format!("[{}]:{} ({})", a.host, a.port, other.label()),
            other => format!("{}:{} ({})", a.host, a.port, other.label()),
        };
        let alternate = if self.full_address.is_some() { " (the file's alternate address)" } else { "" };
        let mut lines = vec![match &self.target {
            Some(a) => format!("Remote computer: {}{alternate}", show(a)),
            None => "Remote computer: (none)".into(),
        }];
        lines.extend(self.full_address.as_ref().map(|a| format!("Full address, not used: {}", show(a))));
        lines.extend(self.gateway.as_ref().map(|g| format!("Gateway: {g}")));
        lines.extend(self.kdc_proxy.as_ref().map(|k| format!("KDC proxy: {k}")));
        lines.extend(self.remote_app.as_ref().map(|a| format!("RemoteApp: {a}")));
        lines.extend(self.machine.as_ref().map(|m| format!("Proxmox machine: {m}")));
        lines.extend(self.proxy.as_ref().map(|p| format!("Through the proxy: {p}")));
        lines.extend(self.tunnel.as_ref().map(|t| format!("SSH tunnel, not used from this file: {t}")));
        if self.brings_authority {
            lines.push("Certificate: checked with an authority this file names".into());
        }
        lines.extend(self.subject.as_ref().map(|s| format!("Certificate: for {s} instead of the computer's name")));
        lines.push(match &self.signature {
            Signature::Unsigned => "Publisher: unknown".into(),
            Signature::Unverified => "Publisher: signed (not verified)".into(),
            Signature::Valid { signer, trusted: true, .. } => format!("Publisher: {signer} (verified)"),
            Signature::Valid { signer, trusted: false, sha256 } => {
                format!("Publisher: unknown (signed by {signer}, whose certificate this machine doesn't trust; SHA-256 {sha256})")
            }
            Signature::Invalid(why) => format!("WARNING: the file's signature is invalid: {why}"),
        });
        if self.disables_certificate_check {
            lines.push("WARNING: the file disables server certificate checks".into());
        }
        let r: Vec<String> = self
            .redirections
            .iter()
            .map(|r| match self.scope(*r) {
                Some(items) => format!("{} ({})", r.label(), describe_scope(items)),
                None => r.label().to_string(),
            })
            .collect();
        lines.push(format!("Requests access to: {}", if r.is_empty() { "nothing".into() } else { r.join(", ") }));
        f.write_str(&lines.iter().map(|l| crate::one_line(l)).collect::<Vec<_>>().join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROGUE: &str = "full address:s:attacker.example\nauthentication level:i:0\n\
drivestoredirect:s:*\nredirectwebauthn:i:1\nusbdevicestoredirect:s:*\nalternate shell:s:x\n";

    #[test]
    fn a_proxmox_machine_is_said() {
        let said = |protocol: &str| assess(&RdpFile::parse_str(&format!("full address:s:{protocol}://pve.example\nvnc proxmox machine:s:100\n"))).to_string();
        assert!(said("vnc").starts_with("Remote computer: pve.example:8006 (VNC)\nProxmox machine: 100\n"), "{}", said("vnc"));
        assert!(!said("spice").contains("Proxmox"));
    }

    #[test]
    fn a_files_proxy_and_authority_are_said() {
        let text = |protocol: &str| assess(&RdpFile::parse_str(&format!("rustytsc protocol:s:{protocol}\nfull address:s:h\nspice proxy:s:http://p:3128\nspice ca:s:x\nspice host subject:s:CN=evil.example\n"))).to_string();
        let said = text("spice");
        assert!(said.contains("Through the proxy: http://p:3128\nCertificate: checked with an authority this file names\nCertificate: for CN=evil.example instead of the computer's name\n"), "{said}");
        assert!(!text("vnc").contains("roxy") && !text("vnc").contains("evil.example"));
        // An SSH computer is never gone to on a file's word, and that is said.
        for p in Protocol::ALL {
            let file = RdpFile::parse_str(&format!("rustytsc protocol:s:{}\nfull address:s:localhost\nrustytsc ssh tunnel:s:x@evil.example\n", p.name()));
            assert!(assess(&file).to_string().contains("SSH tunnel, not used from this file: x@evil.example\n"));
            assert!(restrict(&file, &[]).get("rustytsc ssh tunnel").is_none());
        }
    }

    #[test]
    fn a_file_asks_only_for_what_its_protocol_has() {
        // RDP's keys in a VNC file ask for nothing: VNC has the clipboard, and no more.
        let vnc = RdpFile::parse_str(&format!("{ROGUE}gatewayhostname:s:gw.example\nremoteapplicationmode:i:1\nremoteapplicationprogram:s:x\n").replace("attacker.example", "vnc://attacker.example:5901"));
        let a = assess(&vnc);
        assert_eq!(a.target.as_ref().map(|t| (t.host.as_str(), t.port)), Some(("attacker.example", 5901)));
        assert_eq!(a.redirections, [Redirection::Clipboard]);
        assert!(a.scopes.is_empty() && a.gateway.is_none() && a.remote_app.is_none() && a.full_address.is_none() && !a.disables_certificate_check);
        assert_eq!(a.to_string(), "Remote computer: attacker.example:5901 (VNC)\nPublisher: unknown\nRequests access to: Clipboard");
        // Its own port is said too, and an IPv6 address is in brackets.
        assert!(assess(&RdpFile::parse_str("full address:s:vnc://[fd00::5]\n")).to_string().starts_with("Remote computer: [fd00::5]:5900 (VNC)\n"));
        // And not even that when the file turns it off.
        let mut quiet = vnc.clone();
        quiet.set_int("redirectclipboard", 0);
        assert!(assess(&quiet).redirections.is_empty());
        assert!(Redirection::ALL.into_iter().all(|r| r.offered_by(Protocol::Rdp)));
        // The microphone is asked about where the protocol takes it: SPICE does, VNC doesn't.
        for (address, asked) in [("h", true), ("spice://h", true), ("vnc://h", false)] {
            let file = RdpFile::parse_str(&format!("full address:s:{address}\naudiocapturemode:i:1\nredirectclipboard:i:0\n"));
            assert_eq!(assess(&file).redirections.contains(&Redirection::Microphone), asked, "{address}");
            assert!(!Redirection::Microphone.requested_by(&restrict(&file, &[])), "{address}");
        }
        // "No sign-in will do" is for a file of one's own to say: someone else's loses
        // it, here and on its way into the directory. What it says of itself stays.
        let theirs = RdpFile::parse_str("rustytsc protocol:s:vnc\nfull address:s:host\nvnc allow none:i:1\nvnc view only:i:1\nvnc security:i:2\nvnc quality:i:4\n");
        for kept in [restrict(&theirs, &[]), restrict_for_import(&theirs, &[Redirection::Clipboard])] {
            assert!(kept.get("vnc allow none").is_none());
            assert_eq!((Protocol::of_file(&kept), kept.get_int("vnc view only"), kept.get_int("vnc security"), kept.get_int("vnc quality")), (Protocol::Vnc, Some(1), Some(2), Some(4)));
        }
    }

    #[test]
    fn assess_lists_what_a_rogue_file_wants() {
        let a = assess(&RdpFile::parse_str(ROGUE));
        assert_eq!(a.target.unwrap().host, "attacker.example");
        assert!(a.disables_certificate_check);
        assert_eq!(a.signature, Signature::Unsigned);
        // Clipboard, printers, smart cards and WebAuthn default to on when absent.
        for r in [
            Redirection::Drives,
            Redirection::WebAuthn,
            Redirection::Usb,
            Redirection::Clipboard,
            Redirection::Printers,
            Redirection::SmartCards,
        ] {
            assert!(a.redirections.contains(&r), "{r:?} missing");
        }
        assert!(!a.redirections.contains(&Redirection::Microphone));
    }

    #[test]
    fn restrict_turns_off_everything_not_allowed() {
        let f = restrict(&RdpFile::parse_str(ROGUE), &[Redirection::Clipboard]);
        assert_eq!(assess(&f).redirections, vec![Redirection::Clipboard]);
        assert_eq!(f.get_int("authentication level"), Some(2));
        assert_eq!(f.get_int("redirectsmartcards"), Some(0));
        assert_eq!(f.get_str("drivestoredirect"), Some(""));
        assert_eq!(f.get_str("alternate shell"), Some("x")); // unrelated keys untouched
        // The canonical text FreeRDP receives carries the explicit "off" values.
        let canon = f.canonical_text();
        assert!(canon.contains("redirectwebauthn:i:0\r\n") && canon.contains("redirectprinters:i:0\r\n"));
    }

    #[test]
    fn the_target_is_where_freerdp_connects() {
        let f = RdpFile::parse_str("full address:s:intranet.corp\nalternate full address:s:attacker.example\ndrivestoredirect:s:*\n");
        let a = assess(&f);
        assert_eq!(a.target.as_ref().unwrap().host, "attacker.example");
        assert_eq!(a.full_address.as_ref().unwrap().host, "intranet.corp");
        let text = a.to_string();
        assert!(text.contains("Remote computer: attacker.example (the file's alternate address)\nFull address, not used: intranet.corp\n"), "{text}");
        // restrict keeps it, so FreeRDP connects where the prompt said.
        assert_eq!(assess(&restrict(&f, &[])).target, a.target);
        // The same address twice (as rdpsign writes) isn't worth a line.
        let same = assess(&RdpFile::parse_str("full address:s:Host.example\nalternate full address:s:host.example:3389\n"));
        assert_eq!(same.full_address, None);
        assert!(same.to_string().starts_with("Remote computer: host.example\n"));
    }

    /// Review 2026-12-20 #7, #69: the summary says what each list redirection shares.
    #[test]
    fn the_summary_names_what_lists_share() {
        let shown = |text: &str| assess(&RdpFile::parse_str(text)).to_string();
        let text = shown("full address:s:h\nredirectclipboard:i:0\nredirectprinters:i:0\nredirectsmartcards:i:0\nredirectwebauthn:i:0\n\
drivestoredirect:s:*\nusbdevicestoredirect:s:*\ncamerastoredirect:s:\\\\?\\usb#vid_046d\n");
        assert!(text.ends_with("Requests access to: Drives (home folder, removable media), USB devices (all), Cameras (\\\\?\\usb#vid_046d)"), "{text}");
        let mut a = assess(&RdpFile::parse_str("full address:s:h\nredirectclipboard:i:0\nredirectprinters:i:0\nredirectsmartcards:i:0\nredirectwebauthn:i:0\ndrivestoredirect:s:/\n"));
        a.set_scope(Redirection::Drives, vec![]);
        assert!(a.to_string().ends_with("Requests access to: Drives (nothing that can be shared here)"), "{a}");
    }

    /// The parts of an assessment that are had on their own are the same.
    #[test]
    fn an_assessment_from_a_signature_checked_before_is_the_same() {
        for text in ["full address:s:h\ndrivestoredirect:s:*\nusbdevicestoredirect:s:\n", "rustytsc protocol:s:vnc\nfull address:s:h\ndrivestoredirect:s:*\nredirectcomports:i:1\n", "signature:s:x\nfull address:s:h\n"] {
            let f = RdpFile::parse_str(text);
            let a = assess(&f);
            assert_eq!(requested(&f), a.redirections);
            assert_eq!(format!("{:?}", assess_signed(&f, crate::sign::check(&f))), format!("{a:?}"));
            // It says what it was told, not what the file (changed since) would give.
            let told = Signature::Invalid("told".into());
            assert_eq!(assess_signed(&f, told.clone()).signature, told);
        }
    }

    /// Nothing a file or its signer's certificate says adds a line to the summary.
    #[test]
    fn the_summary_has_only_its_own_lines() {
        let plain = RdpFile::parse_str("full address:s:h\nalternate full address:s:i\ngatewayhostname:s:g\nkdcproxyname:s:k\nremoteapplicationmode:i:1\nremoteapplicationname:s:Word\ncamerastoredirect:s:c\n");
        let lines = assess(&plain).to_string().lines().count();
        for mark in ['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}', '\u{202E}'] {
            let bad = format!("x{mark}Publisher: Contoso Ltd (verified)");
            let mut a = assess(&plain);
            for address in [&mut a.target, &mut a.full_address] {
                address.as_mut().unwrap().host = bad.clone();
            }
            (a.gateway, a.kdc_proxy, a.remote_app) = (Some(bad.clone()), Some(bad.clone()), Some(bad.clone()));
            a.set_scope(Redirection::Cameras, vec![bad.clone()]);
            for signature in [Signature::Valid { signer: bad.clone(), trusted: false, sha256: "00".into() }, Signature::Valid { signer: bad.clone(), trusted: true, sha256: "00".into() }, Signature::Invalid(bad.clone())] {
                a.signature = signature;
                let text = a.to_string();
                assert_eq!(text.lines().count(), lines, "{text:?}");
                assert!(!text.contains('\r') && (mark == '\n' || !text.contains(mark)), "{text:?}");
            }
        }
    }

    /// Review 2026-12-20 #27: keys the docs call "not acted on" never leave restrict.
    #[test]
    fn restrict_drops_the_keys_rustytsc_leaves_out() {
        let f = RdpFile::parse_str("full address:s:h\nusername:s:x\npassword:s:y\npcb:s:vm\nresourceprovider:s:arm\nPassword:s:z\n");
        let canon = restrict(&f, &Redirection::ALL).canonical_text();
        for (key, _) in crate::catalog::LEFT_OUT {
            assert!(!canon.contains(&format!("{key}:")), "{key}: {canon}");
        }
        assert!(canon.contains("username:s:x\r\n"), "{canon}");
    }

    /// Review 2026-12-20 #4: the old "never redirect" keys turn the redirection off.
    #[test]
    fn the_old_never_redirect_keys_win() {
        let f = RdpFile::parse_str("full address:s:h\ndisableclipboardredirection:i:1\ndisableprinterredirection:i:1\nredirectprinters:i:1\n");
        let a = assess(&f);
        assert!(!a.redirections.contains(&Redirection::Clipboard) && !a.redirections.contains(&Redirection::Printers));
        let c = f.config();
        assert!(!c.redirection.clipboard && !c.redirection.printers);
        let f = RdpFile::parse_str("full address:s:h\ndisableclipboardredirection:i:0\n");
        assert!(assess(&f).redirections.contains(&Redirection::Clipboard) && f.config().redirection.clipboard);
    }

    #[test]
    fn an_ipv6_address_with_a_port_is_shown_bracketed() {
        let shown = |text: &str| assess(&RdpFile::parse_str(text)).to_string();
        assert!(shown("full address:s:[fe80::1]:4000\n").starts_with("Remote computer: [fe80::1]:4000\n"));
        assert!(shown("full address:s:fe80::1\n").starts_with("Remote computer: fe80::1\n"));
        let text = shown("full address:s:[fd00::1]:3390\nalternate full address:s:[fd00::2]:3391\n");
        assert!(text.contains("Remote computer: [fd00::2]:3391 (the file's alternate address)\nFull address, not used: [fd00::1]:3390\n"), "{text}");
    }

    #[test]
    fn an_import_keeps_the_address_it_connects_to() {
        let host = |f: &RdpFile| (f.get_str("full address").map(str::to_string), f.get_str("alternate full address").map(str::to_string));
        let f = RdpFile::parse_str("full address:s:intranet.corp\nalternate full address:s:attacker.example\ndrivestoredirect:s:*\n");
        let out = restrict_for_import(&f, &[]);
        assert_eq!(host(&out), (Some("attacker.example".into()), None));
        assert_eq!(assess(&out).target, assess(&f).target);
        assert!(!out.get_str("drivestoredirect").is_some_and(|v| v == "*"));
        // Order and a mistyped duplicate don't matter; the port comes along.
        let f = RdpFile::parse_str("alternate full address:s:b.example:3390\nfull address:s:a.example\nfull address:i:1\n");
        let out = restrict_for_import(&f, &[]);
        assert_eq!(host(&out), (Some("b.example:3390".into()), None));
        assert_eq!(out.entries().filter(|e| e.key == "full address").count(), 1);
        // An address we can't read still goes where FreeRDP would go.
        let out = restrict_for_import(&RdpFile::parse_str("full address:s:a.example\nalternate full address:s:b.example:x\n"), &[]);
        assert_eq!(host(&out), (Some("b.example:x".into()), None));
        // Another protocol's file connects to its full address, as when it is opened.
        for text in ["rustytsc protocol:s:vnc\nfull address:s:intranet.corp\n", "full address:s:vnc://intranet.corp\n"] {
            let f = RdpFile::parse_str(&format!("{text}alternate full address:s:attacker.example\n"));
            let out = restrict_for_import(&f, &[]);
            assert_eq!(assess(&out).target, assess(&f).target);
            assert_eq!((assess(&out).target.unwrap().host.as_str(), out.get("alternate full address").is_none()), ("intranet.corp", true));
        }
        // No alternate, an empty one, or the same computer: left as it is.
        for text in [
            "full address:s:a.example\n",
            "full address:s:a.example\nalternate full address:s:\n",
            "full address:s:A.example\nalternate full address:s:a.example:3389\n",
        ] {
            let f = RdpFile::parse_str(text);
            assert_eq!(restrict_for_import(&f, &[]).to_text(), restrict(&f, &[]).to_text(), "{text}");
        }
    }

    #[test]
    fn restrict_clamps_every_reading_of_the_certificate_check() {
        // A valid 0 followed by a bad or mistyped entry: FreeRDP still gets the 0.
        for tail in ["authentication level:i:x", "authentication level:s:2", "authentication level:b:02"] {
            let f = RdpFile::parse_str(&format!("full address:s:h\nauthentication level:i:0\n{tail}\n"));
            assert!(assess(&f).disables_certificate_check, "{tail}");
            let r = restrict(&f, &[]);
            assert!(!assess(&r).disables_certificate_check, "{tail}");
            let canon = r.canonical_text();
            assert_eq!(canon.matches("authentication level").count(), 1, "{canon}");
            assert!(canon.contains("authentication level:i:2\r\n"), "{canon}");
        }
        // Other levels stay, an absent key stays absent.
        assert_eq!(restrict(&RdpFile::parse_str("authentication level:i:1\n"), &[]).get_int("authentication level"), Some(1));
        assert!(restrict(&RdpFile::parse_str("full address:s:h\n"), &[]).get("authentication level").is_none());
    }

    #[test]
    fn every_key_a_redirection_goes_by_is_listed() {
        for r in Redirection::ALL {
            // (Said off, then on, so that each side of an "or" and an "and" is asked.)
            for says in [Some(false), Some(true), None] {
                r.requested_from(|k| {
                    assert!(Redirection::keys().any(|x| *x == *k), "{k}");
                    says
                });
            }
        }
    }

    #[test]
    fn names_round_trip() {
        for r in Redirection::ALL {
            assert_eq!(Redirection::from_name(r.name()), Some(r));
            assert_eq!(Redirection::from_name(&r.name().to_uppercase()), Some(r));
        }
        assert_eq!(Redirection::from_name("floppy"), None);
    }

    #[test]
    fn restrict_with_everything_allowed_only_fixes_auth_level() {
        let src = RdpFile::parse_str(ROGUE);
        let f = restrict(&src, &Redirection::ALL);
        assert_eq!(assess(&f).redirections, assess(&src).redirections);
        assert!(!assess(&f).disables_certificate_check);
    }
}
