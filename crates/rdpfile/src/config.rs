//! Typed view of an `.rdp` file. Defaults match what mstsc uses when a key is absent.

use crate::RdpFile;

pub const DEFAULT_PORT: u16 = 3389;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScreenMode {
    Windowed,
    #[default]
    Fullscreen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyboardHook {
    Local,
    Remote,
    #[default]
    FullscreenOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AudioMode {
    #[default]
    PlayLocally,
    PlayOnServer,
    DoNotPlay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GatewayUsage {
    #[default]
    Never,
    Always,
    IfDirectFails,
    Default,
    NeverAndBypassLocal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    pub host: String,
    pub port: u16,
}

impl Address {
    /// Parse `host`, `host:port`, `[v6]`, `[v6]:port`. A bare IPv6 address (several colons, no brackets) is kept whole.
    /// `None` for blank input, no host before the port or in the brackets, a non-numeric, zero or out-of-range port (FreeRDP refuses those), or junk after `]`.
    pub fn parse(s: &str, default_port: u16) -> Option<Self> {
        let s = s.trim();
        if s.is_empty() {
            return None;
        }
        if let Some(rest) = s.strip_prefix('[') {
            let (host, after) = rest.split_once(']')?;
            let port = match after.strip_prefix(':') {
                Some(p) => p.parse().ok().filter(|p| *p != 0)?,
                None if after.is_empty() => default_port,
                None => return None,
            };
            return Self::named(host, port);
        }
        match s.matches(':').count() {
            0 => Self::named(s, default_port),
            1 => {
                let (h, p) = s.split_once(':')?;
                Self::named(h, p.parse().ok().filter(|p| *p != 0)?)
            }
            _ => Self::named(s, default_port),
        }
    }

    /// RDP's reading of `s`, which `rdp://` may be before. (mstsc knows no such thing, so
    /// nothing is written so.)
    pub fn of_rdp(s: &str) -> Option<Self> {
        match crate::catalog::Protocol::of_address(s) {
            (Some(crate::catalog::Protocol::Rdp), rest) => Self::parse(crate::catalog::only_a_computer(rest)?, DEFAULT_PORT),
            // (A name has no slash in it. What is kept for a computer behind an SSH tunnel is
            // under a name with one, which a file mustn't claim for its own.)
            _ => Self::parse(s, DEFAULT_PORT).filter(|a| a.socket() || !a.host.contains('/')),
        }
    }

    /// The virtual machine a ticket of Proxmox's stands for, in words ("machine 100 on
    /// pve"), when that is what `host` is: its `.vv` files name no computer but give this
    /// to the proxy they name, which knows by it where to connect
    /// (`pvespiceproxy:TIME:MACHINE:NODE[:PORT]::SIGNATURE`, PVE's `assemble_spice_ticket`).
    /// It is good for 40 seconds, so nothing is kept under such a name.
    pub fn ticket(&self) -> Option<String> {
        let (named, _) = self.host.strip_prefix("pvespiceproxy:")?.split_once("::")?;
        let mut parts = named.split(':');
        let (_, machine, node) = (parts.next()?, parts.next()?, parts.next()?);
        let plain = |s: &str, ok: fn(&u8) -> bool| !s.is_empty() && s.len() <= 63 && s.as_bytes().iter().all(ok);
        (plain(machine, u8::is_ascii_digit) && plain(node, |b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'.')).then(|| format!("machine {machine} on {node}"))
    }

    /// Whether it is a socket on this computer (its path is the `host`), and not a computer
    /// on a network.
    pub fn socket(&self) -> bool {
        self.host.starts_with('/')
    }

    /// `host` at `port`, unless it names no computer.
    fn named(host: &str, port: u16) -> Option<Self> {
        (!host.trim().is_empty()).then(|| Self { host: host.to_string(), port })
    }
}

impl std::fmt::Display for Address {
    /// `host`, or `host:port` (`[v6]:port`) when the port isn't 3389: what [`Address::parse`] reads back.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (self.port, self.host.contains(':')) {
            (DEFAULT_PORT, _) => f.write_str(&self.host),
            (port, true) => write!(f, "[{}]:{port}", self.host),
            (port, false) => write!(f, "{}:{port}", self.host),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayConfig {
    pub screen_mode: ScreenMode,
    pub use_multimon: bool,
    /// Monitor IDs from `selectedmonitors`, in file order. Empty means all monitors.
    pub selected_monitors: Vec<u32>,
    pub span: bool,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub bpp: u32,
    pub smart_sizing: bool,
    pub dynamic_resolution: bool,
    pub desktop_scale_factor: Option<u32>,
    pub device_scale_factor: Option<u32>,
    pub connection_bar: bool,
    pub pin_connection_bar: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayConfig {
    pub hostname: Option<String>,
    pub usage: GatewayUsage,
    pub credentials_source: i64,
    pub use_explicit_settings: bool,
    pub access_token: Option<String>,
}

/// What to start when reconnecting leads to a new RemoteApp session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RemoteAppRestore {
    #[default]
    Repeat,
    Programs,
    Never,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RemoteAppConfig {
    pub restore: RemoteAppRestore,
    pub program: String,
    pub name: Option<String>,
    pub cmdline: Option<String>,
    pub file: Option<String>,
    pub icon: Option<String>,
    pub expand_cmdline: bool,
    pub expand_working_dir: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedirectionConfig {
    pub clipboard: bool,
    pub printers: bool,
    pub com_ports: bool,
    pub smartcards: bool,
    pub webauthn: bool,
    pub location: bool,
    pub audio: AudioMode,
    pub audio_capture: bool,
    /// Raw `drivestoredirect` items (`*`, `DynamicDrives`, or names/paths).
    pub drives: Vec<String>,
    pub usb_devices: Vec<String>,
    pub cameras: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExperienceConfig {
    pub connection_type: i64,
    pub network_autodetect: bool,
    pub bandwidth_autodetect: bool,
    pub compression: bool,
    pub persistent_bitmap_cache: bool,
    pub disable_wallpaper: bool,
    pub font_smoothing: bool,
    pub desktop_composition: bool,
    pub disable_full_window_drag: bool,
    pub disable_menu_anims: bool,
    pub disable_themes: bool,
    pub disable_cursor_setting: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityConfig {
    pub authentication_level: i64,
    pub credssp: bool,
    pub negotiate_security_layer: bool,
    pub prompt_for_credentials: bool,
    pub admin_session: bool,
    pub restricted_admin: bool,
    pub remote_credential_guard: bool,
    pub public_mode: bool,
    pub aad_auth: bool,
    /// Present when the file has `signature` and `signscope` (verification happens elsewhere).
    pub signed_scope: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RdpConfig {
    pub address: Option<Address>,
    pub alternate_address: Option<Address>,
    /// Where the session connects: `alternate full address` when it is set (it wins in
    /// mstsc and FreeRDP), else `full address`. `None` when the address that wins can't
    /// be parsed. A `server port` entry gives the port of all three, over one written in
    /// the address, as FreeRDP applies it.
    pub target: Option<Address>,
    pub username: Option<String>,
    pub domain: Option<String>,
    pub load_balance_info: Option<String>,
    pub kdc_proxy: Option<String>,
    pub alternate_shell: Option<String>,
    pub shell_working_directory: Option<String>,
    pub keyboard_hook: KeyboardHook,
    pub local_text: bool,
    pub auto_reconnect: bool,
    pub auto_reconnect_max_retries: u32,
    pub display: DisplayConfig,
    pub gateway: GatewayConfig,
    pub remote_app: Option<RemoteAppConfig>,
    pub redirection: RedirectionConfig,
    pub experience: ExperienceConfig,
    pub security: SecurityConfig,
}

impl Default for RdpConfig {
    /// What mstsc uses for an empty file.
    fn default() -> Self {
        Self::from_file(&RdpFile::new())
    }
}

/// Trimmed string, or `None` when absent or blank.
fn non_empty(s: Option<&str>) -> Option<String> {
    s.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// Split a `;`-separated list (as in `drivestoredirect`), dropping blank items.
fn list(s: Option<&str>) -> Vec<String> {
    s.map(|s| {
        s.split(';')
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .map(str::to_string)
            .collect()
    })
    .unwrap_or_default()
}

impl RdpConfig {
    /// Build the typed view of `f`. Never fails: absent, mistyped or out-of-range values
    /// fall back to mstsc defaults (for example `session bpp` outside 8/15/16/24/32 → 32).
    pub fn from_file(f: &RdpFile) -> Self {
        let b = |k: &str, d: bool| f.get_bool(k).unwrap_or(d);
        let i = |k: &str, d: i64| f.get_int(k).unwrap_or(d);
        let pos = |k: &str| f.get_int(k).filter(|v| *v > 0).map(|v| v as u32);

        let selected_monitors = f
            .get_str("selectedmonitors")
            .map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect())
            .unwrap_or_default();

        let remote_app = (i("remoteapplicationmode", 0) != 0).then(|| RemoteAppConfig {
            restore: match i("rustytsc remoteapp restore", 0) {
                1 => RemoteAppRestore::Programs,
                2 => RemoteAppRestore::Never,
                _ => RemoteAppRestore::Repeat,
            },
            program: f.get_str("remoteapplicationprogram").unwrap_or_default().to_string(),
            name: non_empty(f.get_str("remoteapplicationname")),
            cmdline: non_empty(f.get_str("remoteapplicationcmdline")),
            file: non_empty(f.get_str("remoteapplicationfile")),
            icon: non_empty(f.get_str("remoteapplicationicon")),
            expand_cmdline: b("remoteapplicationexpandcmdline", true),
            expand_working_dir: b("remoteapplicationexpandworkingdir", true),
        });

        let signed_scope = match (f.get_str("signature"), f.get_str("signscope")) {
            (Some(sig), Some(scope)) if !sig.trim().is_empty() => {
                Some(scope.split(',').map(|s| s.trim().to_string()).collect())
            }
            _ => None,
        };

        // FreeRDP takes the address's port, then any `server port` over it (a negative one
        // fails the whole file). One that isn't a port leaves no address we can name.
        let server_port = f.get_int("server port").map(|p| u16::try_from(p).ok().filter(|p| *p != 0));
        let parse = |a: &str| {
            let a = Address::of_rdp(a)?;
            match server_port {
                Some(port) => Some(Address { port: port?, ..a }),
                None => Some(a),
            }
        };
        let address = f.get_str("full address").and_then(parse);
        let alternate = f.get_str("alternate full address").filter(|a| !a.is_empty());
        let alternate_address = alternate.and_then(parse);
        let target = if alternate.is_some() { alternate_address.clone() } else { address.clone() };

        Self {
            address,
            alternate_address,
            target,
            username: non_empty(f.get_str("username")),
            domain: non_empty(f.get_str("domain")),
            load_balance_info: non_empty(f.get_str("loadbalanceinfo")),
            kdc_proxy: non_empty(f.get_str("kdcproxyname")),
            alternate_shell: non_empty(f.get_str("alternate shell")),
            shell_working_directory: non_empty(f.get_str("shell working directory")),
            local_text: b("rustytsc local text", false) && b("rustytsc unicode input", true),
            keyboard_hook: match i("keyboardhook", 2) {
                0 => KeyboardHook::Local,
                1 => KeyboardHook::Remote,
                _ => KeyboardHook::FullscreenOnly,
            },
            auto_reconnect: b("autoreconnection enabled", true),
            auto_reconnect_max_retries: pos("autoreconnect max retries").unwrap_or(20),
            display: DisplayConfig {
                screen_mode: if i("screen mode id", 2) == 1 {
                    ScreenMode::Windowed
                } else {
                    ScreenMode::Fullscreen
                },
                use_multimon: b("use multimon", false),
                selected_monitors,
                span: b("span monitors", false),
                width: pos("desktopwidth"),
                height: pos("desktopheight"),
                bpp: match i("session bpp", 32) {
                    v @ (8 | 15 | 16 | 24 | 32) => v as u32,
                    _ => 32,
                },
                smart_sizing: b("smart sizing", false),
                dynamic_resolution: b("dynamic resolution", true),
                desktop_scale_factor: pos("desktopscalefactor"),
                device_scale_factor: pos("devicescalefactor"),
                connection_bar: b("displayconnectionbar", true),
                pin_connection_bar: b("pinconnectionbar", true),
            },
            gateway: GatewayConfig {
                hostname: non_empty(f.get_str("gatewayhostname")),
                usage: match i("gatewayusagemethod", 0) {
                    1 => GatewayUsage::Always,
                    2 => GatewayUsage::IfDirectFails,
                    3 => GatewayUsage::Default,
                    4 => GatewayUsage::NeverAndBypassLocal,
                    _ => GatewayUsage::Never,
                },
                credentials_source: i("gatewaycredentialssource", 4),
                use_explicit_settings: i("gatewayprofileusagemethod", 0) == 1,
                access_token: non_empty(f.get_str("gatewayaccesstoken")),
            },
            remote_app,
            redirection: RedirectionConfig {
                // mstsc's old "never redirect" keys win (see trust::NEVER_REDIRECT).
                clipboard: b("redirectclipboard", true) && !b("disableclipboardredirection", false),
                printers: b("redirectprinters", true) && !b("disableprinterredirection", false),
                com_ports: b("redirectcomports", false),
                smartcards: b("redirectsmartcards", true),
                webauthn: b("redirectwebauthn", true),
                location: b("redirectlocation", false),
                audio: match i("audiomode", 0) {
                    1 => AudioMode::PlayOnServer,
                    2 => AudioMode::DoNotPlay,
                    _ => AudioMode::PlayLocally,
                },
                audio_capture: b("audiocapturemode", false),
                drives: {
                    let mut d = list(f.get_str("drivestoredirect"));
                    if d.is_empty() && b("redirectdrives", false) {
                        d.push("*".into());
                    }
                    d
                },
                usb_devices: list(f.get_str("usbdevicestoredirect")),
                cameras: list(f.get_str("camerastoredirect")),
            },
            experience: ExperienceConfig {
                connection_type: i("connection type", 7),
                network_autodetect: b("networkautodetect", true),
                bandwidth_autodetect: b("bandwidthautodetect", true),
                compression: b("compression", true),
                persistent_bitmap_cache: b("bitmapcachepersistenable", true),
                disable_wallpaper: b("disable wallpaper", false),
                font_smoothing: b("allow font smoothing", true),
                desktop_composition: b("allow desktop composition", true),
                disable_full_window_drag: b("disable full window drag", false),
                disable_menu_anims: b("disable menu anims", false),
                disable_themes: b("disable themes", false),
                disable_cursor_setting: b("disable cursor setting", false),
            },
            security: SecurityConfig {
                authentication_level: i("authentication level", 2),
                credssp: b("enablecredsspsupport", true),
                negotiate_security_layer: b("negotiate security layer", true),
                prompt_for_credentials: b("prompt for credentials", false),
                admin_session: b("administrative session", false),
                restricted_admin: b("restricted administrative mode", false),
                remote_credential_guard: b("redirectedauthentication", false),
                public_mode: b("public mode", false),
                aad_auth: b("enablerdsaadauth", false),
                signed_scope,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remoteapp_restore_is_per_connection() {
        let restore = |line: &str| RdpFile::parse_str(&format!("remoteapplicationmode:i:1\n{line}\n")).config().remote_app.unwrap().restore;
        assert_eq!(restore(""), RemoteAppRestore::Repeat);
        assert_eq!(restore("rustytsc remoteapp restore:i:0"), RemoteAppRestore::Repeat);
        assert_eq!(restore("rustytsc remoteapp restore:i:1"), RemoteAppRestore::Programs);
        assert_eq!(restore("rustytsc remoteapp restore:i:2"), RemoteAppRestore::Never);
    }

    #[test]
    fn address_forms() {
        let p = |s| Address::parse(s, 3389);
        assert_eq!(p("srv"), Some(Address { host: "srv".into(), port: 3389 }));
        assert_eq!(p("srv:3390"), Some(Address { host: "srv".into(), port: 3390 }));
        assert_eq!(p("[fe80::1]:4000"), Some(Address { host: "fe80::1".into(), port: 4000 }));
        assert_eq!(p("[fe80::1]"), Some(Address { host: "fe80::1".into(), port: 3389 }));
        assert_eq!(p("fe80::1"), Some(Address { host: "fe80::1".into(), port: 3389 }));
        assert_eq!(p("srv:notaport"), None);
        assert_eq!(p("srv:0"), None);
        assert_eq!(p("[fe80::1]:0"), None);
        assert_eq!(p("  "), None);
        for no_host in [":3389", " :1", "[]", "[]:1", "[ ]"] {
            assert_eq!(p(no_host), None, "{no_host}");
        }
        for s in ["srv", "srv:3390", "[fe80::1]:4000", "fe80::1"] {
            assert_eq!(p(s).unwrap().to_string(), s);
        }
        assert_eq!(p("[fe80::1]").unwrap().to_string(), "fe80::1");
    }

    #[test]
    fn defaults_match_mstsc() {
        let c = RdpConfig::default();
        assert_eq!(c.display.screen_mode, ScreenMode::Fullscreen);
        assert!(!c.display.use_multimon);
        assert_eq!(c.display.bpp, 32);
        assert!(c.redirection.clipboard);
        assert_eq!(c.keyboard_hook, KeyboardHook::FullscreenOnly);
        assert!(!c.local_text);
        assert!(c.remote_app.is_none());
        assert!(c.security.signed_scope.is_none());
    }

    #[test]
    fn alternate_address_wins() {
        let t = |s: &str| RdpFile::parse_str(s).config().target;
        let a = |h: &str, port| Some(Address { host: h.into(), port });
        assert_eq!(t("full address:s:a.example\n"), a("a.example", 3389));
        assert_eq!(t("full address:s:a.example\nalternate full address:s:b.example:3390\n"), a("b.example", 3390));
        assert_eq!(t("alternate full address:s:b.example\nfull address:s:a.example\n"), a("b.example", 3389));
        assert_eq!(t("full address:s:a.example\nalternate full address:s: \n"), a("a.example", 3389));
        // An alternate address we can't read doesn't fall back to the other one.
        assert_eq!(t("full address:s:a.example\nalternate full address:s:b.example:x\n"), None);
    }

    #[test]
    fn server_port_wins_over_the_address_port() {
        let c = |s: &str| RdpFile::parse_str(s).config();
        let a = |h: &str, port| Some(Address { host: h.into(), port });
        assert_eq!(c("full address:s:a.example:3390\nserver port:i:4000\n").target, a("a.example", 4000));
        assert_eq!(c("server port:i:4000\nfull address:s:a.example:3390\n").target, a("a.example", 4000));
        assert_eq!(c("full address:s:a.example:3390\n").target, a("a.example", 3390));
        let f = c("full address:s:a.example:3390\nalternate full address:s:b.example:3391\nserver port:i:4000\n");
        assert_eq!(f.target, a("b.example", 4000));
        assert_eq!(f.address, a("a.example", 4000));
        // An entry FreeRDP doesn't read (not a number, or not an integer) changes nothing.
        assert_eq!(c("full address:s:a.example:3390\nserver port:i:x\n").target, a("a.example", 3390));
        assert_eq!(c("full address:s:a.example:3390\nserver port:s:4000\n").target, a("a.example", 3390));
        assert_eq!(c("full address:s:a.example:3390\nserver port:i:4000\nserver port:i:x\n").target, a("a.example", 4000));
        // One FreeRDP reads but that isn't a port: no address we could name.
        assert_eq!(c("full address:s:a.example:3390\nserver port:i:0\n").target, None);
        assert_eq!(c("full address:s:a.example\nserver port:i:70000\n").target, None);
    }

    #[test]
    fn typical_file() {
        let f = RdpFile::parse_str(
            "full address:s:pc.corp.local\nserver port:i:3390\nuse multimon:i:1\n\
selectedmonitors:s:2,0\nscreen mode id:i:2\nsession bpp:i:24\ndrivestoredirect:s:*;DynamicDrives\n\
gatewayhostname:s:gw.corp.com\ngatewayusagemethod:i:1\nremoteapplicationmode:i:1\n\
remoteapplicationprogram:s:||excel\nsignscope:s:Full Address,Server Port\nsignature:s:AAAA\n",
        );
        let c = f.config();
        assert_eq!(c.address, Some(Address { host: "pc.corp.local".into(), port: 3390 }));
        assert_eq!(c.display.selected_monitors, vec![2, 0]);
        assert_eq!(c.display.bpp, 24);
        assert_eq!(c.redirection.drives, vec!["*", "DynamicDrives"]);
        assert_eq!(c.gateway.usage, GatewayUsage::Always);
        assert_eq!(c.remote_app.unwrap().program, "||excel");
        assert_eq!(
            c.security.signed_scope,
            Some(vec!["Full Address".to_string(), "Server Port".to_string()])
        );
    }
}
