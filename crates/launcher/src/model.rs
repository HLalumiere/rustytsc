//! The connection dialog's settings, as a table the GTK side builds its tabs from, and
//! how each one reads and writes the `.rdp` file. Edits go straight into the
//! [`RdpFile`], so every setting the dialog doesn't show (and unknown keys, comments and
//! the file's layout) is kept when it is saved again. Defaults for absent keys are
//! mstsc's (the same as `rdpfile`'s typed view).

use rdpfile::{RdpFile, Value as V};

/// A setting's value as the dialog shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Bool(bool),
    /// Index into [`Kind::options`].
    Index(usize),
    Text(String),
}

/// A desktop size choice: full screen, or a window of this size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    FullScreen,
    Window(u32, u32),
}

/// mstsc's size slider stops, plus a few common ones.
const SIZES: [(u32, u32); 10] =
    [(640, 480), (800, 600), (1024, 768), (1280, 720), (1280, 1024), (1366, 768), (1600, 900), (1920, 1080), (2560, 1440), (3840, 2160)];

/// mstsc's connection speed presets (`connection type`), in its order.
const SPEEDS: [(i64, &str); 7] = [
    (7, "Detect connection quality automatically"),
    (1, "Modem (56 kbps)"),
    (2, "Low-speed broadband (256 kbps - 2 Mbps)"),
    (3, "Satellite (2 Mbps - 16 Mbps with high latency)"),
    (4, "High-speed broadband (2 Mbps - 10 Mbps)"),
    (5, "WAN (10 Mbps or higher with high latency)"),
    (6, "LAN (10 Mbps or higher)"),
];

/// The experience switches a speed preset sets, as mstsc does: (key, shown when
/// `connection type` is at least this, invert). `disable ...` keys are inverted: the
/// dialog shows "Desktop background", the file says `disable wallpaper`.
const SPEED_FLAGS: [(&str, i64, bool); 7] = [
    ("disable wallpaper", 5, true),
    ("allow font smoothing", 4, false),
    ("allow desktop composition", 3, false),
    ("disable full window drag", 5, true),
    ("disable menu anims", 5, true),
    ("disable themes", 2, true),
    ("bitmapcachepersistenable", 1, false),
];

/// How a setting maps to the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An `i` key that is 0 or 1. `invert` for keys that say the opposite of the label.
    Flag { key: &'static str, default: bool, invert: bool },
    /// An `s` list of devices (drives, cameras, USB): on is `*`, off is empty. Another
    /// list (chosen devices) counts as on and is kept until switched off.
    Devices { key: &'static str },
    /// An `i` key with named values.
    Choice { key: &'static str, default: i64, options: &'static [(i64, &'static str)] },
    /// An `s` key.
    Text { key: &'static str },
    /// `screen mode id` with `desktopwidth` and `desktopheight`.
    Size,
    /// `connection type`, which also sets the experience switches and auto-detection.
    Speed,
}

impl Kind {
    /// The choices of a [`Kind::Choice`], [`Kind::Size`] or [`Kind::Speed`] for this file
    /// (sizes include the file's own when it isn't a preset).
    pub fn options(&self, f: &RdpFile) -> Vec<String> {
        match self {
            Kind::Choice { options, .. } => options.iter().map(|(_, l)| l.to_string()).collect(),
            Kind::Speed => SPEEDS.iter().map(|(_, l)| l.to_string()).collect(),
            Kind::Size => sizes(f).iter().map(size_label).collect(),
            _ => Vec::new(),
        }
    }

    /// The value in `f`.
    pub fn get(&self, f: &RdpFile) -> Value {
        match *self {
            Kind::Flag { key, default, invert } => Value::Bool(f.get_int(key).map_or(default, |v| v != 0) != invert),
            Kind::Devices { key } => Value::Bool(f.get_str(key).is_some_and(|v| v.split(';').any(|x| !x.trim().is_empty()))),
            Kind::Choice { key, default, options } => {
                let v = f.get_int(key).filter(|v| options.iter().any(|(o, _)| o == v)).unwrap_or(default);
                Value::Index(options.iter().position(|(o, _)| *o == v).unwrap_or(0))
            }
            Kind::Text { key } => Value::Text(f.get_str(key).unwrap_or_default().to_string()),
            Kind::Size => {
                let s = size(f);
                Value::Index(sizes(f).iter().position(|o| *o == s).unwrap_or(0))
            }
            Kind::Speed => {
                let v = f.get_int("connection type").filter(|v| (1..=7).contains(v)).unwrap_or(7);
                Value::Index(SPEEDS.iter().position(|(o, _)| *o == v).unwrap_or(0))
            }
        }
    }

    /// Write `v` into `f`. A value of the wrong shape changes nothing.
    pub fn set(&self, f: &mut RdpFile, v: &Value) {
        match (*self, v) {
            (Kind::Flag { key, invert, .. }, Value::Bool(b)) => f.set_int(key, i64::from(*b != invert)),
            (Kind::Devices { key }, Value::Bool(b)) => {
                // Keep a chosen list while it stays on.
                if *b != (self.get(f) == Value::Bool(true)) {
                    f.set_str(key, if *b { "*" } else { "" });
                }
            }
            (Kind::Choice { key, options, .. }, Value::Index(i)) => {
                if let Some((o, _)) = options.get(*i) {
                    f.set_int(key, *o);
                }
            }
            (Kind::Text { key }, Value::Text(t)) => {
                let t = t.trim();
                if t.is_empty() && f.get(key).is_none() {
                    return;
                }
                f.set(key, V::Str(t.to_string()));
            }
            (Kind::Size, Value::Index(i)) => {
                if let Some(s) = sizes(f).get(*i).copied() {
                    set_size(f, s);
                }
            }
            (Kind::Speed, Value::Index(i)) => {
                if let Some((t, _)) = SPEEDS.get(*i) {
                    set_speed(f, *t);
                }
            }
            _ => {}
        }
    }
}

/// The file's desktop size choice.
pub fn size(f: &RdpFile) -> Size {
    let c = f.config();
    match (c.display.screen_mode, c.display.width, c.display.height) {
        (rdpfile::ScreenMode::Windowed, Some(w), Some(h)) => Size::Window(w, h),
        (rdpfile::ScreenMode::Windowed, _, _) => Size::Window(1024, 768),
        _ => Size::FullScreen,
    }
}

/// The size choices for `f`: the presets, the file's own size if it isn't one, then full
/// screen (mstsc's slider goes from small to "Full Screen").
pub fn sizes(f: &RdpFile) -> Vec<Size> {
    let mut v: Vec<Size> = SIZES.iter().map(|&(w, h)| Size::Window(w, h)).collect();
    if let s @ Size::Window(w, h) = size(f) {
        if !v.contains(&s) {
            let at = v.iter().position(|o| matches!(o, Size::Window(ow, oh) if (ow * oh) > (w * h))).unwrap_or(v.len());
            v.insert(at, s);
        }
    }
    v.push(Size::FullScreen);
    v
}

fn size_label(s: &Size) -> String {
    match s {
        Size::FullScreen => "Full screen".into(),
        Size::Window(w, h) => format!("{w} × {h}"),
    }
}

/// Set the desktop size choice.
pub fn set_size(f: &mut RdpFile, s: Size) {
    match s {
        Size::FullScreen => f.set_int("screen mode id", 2),
        Size::Window(w, h) => {
            f.set_int("screen mode id", 1);
            f.set_int("desktopwidth", i64::from(w));
            f.set_int("desktopheight", i64::from(h));
        }
    }
}

/// Apply a connection speed preset, as mstsc's Experience tab does.
pub fn set_speed(f: &mut RdpFile, t: i64) {
    f.set_int("connection type", t);
    let auto = i64::from(t == 7);
    f.set_int("networkautodetect", auto);
    f.set_int("bandwidthautodetect", auto);
    for (key, from, invert) in SPEED_FLAGS {
        let on = t >= from;
        f.set_int(key, i64::from(on != invert));
    }
}

/// One setting in the dialog.
#[derive(Debug, Clone, Copy)]
pub struct Field {
    /// Stable name (for tests and logs).
    pub id: &'static str,
    pub label: &'static str,
    pub subtitle: &'static str,
    pub kind: Kind,
}

/// A titled group of settings.
#[derive(Debug, Clone, Copy)]
pub struct Group {
    pub title: &'static str,
    pub fields: &'static [Field],
}

/// A tab: mstsc's General, Display, Local Resources, Experience and Advanced.
#[derive(Debug, Clone, Copy)]
pub struct Tab {
    pub id: &'static str,
    pub title: &'static str,
    pub icon: &'static str,
    pub groups: &'static [Group],
}

const fn flag(id: &'static str, label: &'static str, key: &'static str, default: bool) -> Field {
    Field { id, label, subtitle: "", kind: Kind::Flag { key, default, invert: false } }
}

const fn shown(id: &'static str, label: &'static str, key: &'static str) -> Field {
    Field { id, label, subtitle: "", kind: Kind::Flag { key, default: false, invert: true } }
}

const fn text(id: &'static str, label: &'static str, key: &'static str) -> Field {
    Field { id, label, subtitle: "", kind: Kind::Text { key } }
}

const fn devices(id: &'static str, label: &'static str, key: &'static str) -> Field {
    Field { id, label, subtitle: "", kind: Kind::Devices { key } }
}

/// The computer field (the compact view shows it too).
pub const COMPUTER: Field = text("computer", "Computer", "full address");
/// The user name field (the compact view shows it too).
pub const USER: Field = text("user", "User name", "username");

/// Every tab, in mstsc's order.
pub const TABS: &[Tab] = &[
    Tab {
        id: "general",
        title: "General",
        icon: "computer-symbolic",
        groups: &[Group {
            title: "Logon settings",
            fields: &[
                COMPUTER,
                USER,
                flag("prompt", "Always ask for credentials", "prompt for credentials", false),
            ],
        }],
    },
    Tab {
        id: "display",
        title: "Display",
        icon: "video-display-symbolic",
        groups: &[
            Group {
                title: "Display configuration",
                fields: &[
                    Field { id: "size", label: "Size", subtitle: "Of the remote desktop", kind: Kind::Size },
                    flag("multimon", "Use all my monitors for the remote session", "use multimon", false),
                    flag("dynamic", "Resize the remote desktop with the window", "dynamic resolution", true),
                    flag("smartsizing", "Scale the remote desktop to the window", "smart sizing", false),
                ],
            },
            Group {
                title: "Colours",
                fields: &[Field {
                    id: "bpp",
                    label: "Colour depth",
                    subtitle: "",
                    kind: Kind::Choice {
                        key: "session bpp",
                        default: 32,
                        options: &[(15, "High Color (15 bit)"), (16, "High Color (16 bit)"), (24, "True Color (24 bit)"), (32, "Highest Quality (32 bit)")],
                    },
                }],
            },
            Group {
                title: "Connection bar",
                fields: &[
                    flag("bar", "Display the connection bar when I use the full screen", "displayconnectionbar", true),
                    flag("pinbar", "Pin the connection bar", "pinconnectionbar", true),
                ],
            },
        ],
    },
    Tab {
        id: "resources",
        title: "Local Resources",
        icon: "audio-speakers-symbolic",
        groups: &[
            Group {
                title: "Remote audio",
                fields: &[
                    Field {
                        id: "audio",
                        label: "Remote audio playback",
                        subtitle: "",
                        kind: Kind::Choice { key: "audiomode", default: 0, options: &[(0, "Play on this computer"), (1, "Play on remote computer"), (2, "Do not play")] },
                    },
                    Field {
                        id: "record",
                        label: "Remote audio recording",
                        subtitle: "",
                        kind: Kind::Choice { key: "audiocapturemode", default: 0, options: &[(0, "Do not record"), (1, "Record from this computer")] },
                    },
                ],
            },
            Group {
                title: "Keyboard",
                fields: &[Field {
                    id: "keyboardhook",
                    label: "Apply Windows key combinations",
                    subtitle: "",
                    kind: Kind::Choice {
                        key: "keyboardhook",
                        default: 2,
                        options: &[(0, "On this computer"), (1, "On the remote computer"), (2, "Only when using the full screen")],
                    },
                }],
            },
            Group {
                title: "Local devices and resources",
                fields: &[
                    flag("printers", "Printers", "redirectprinters", true),
                    flag("clipboard", "Clipboard", "redirectclipboard", true),
                    flag("smartcards", "Smart cards", "redirectsmartcards", true),
                    flag("webauthn", "Security keys (WebAuthn)", "redirectwebauthn", true),
                    devices("drives", "Drives", "drivestoredirect"),
                    devices("cameras", "Cameras", "camerastoredirect"),
                    devices("usb", "USB devices", "usbdevicestoredirect"),
                    flag("ports", "Serial ports", "redirectcomports", false),
                    flag("location", "Location", "redirectlocation", false),
                ],
            },
        ],
    },
    Tab {
        id: "experience",
        title: "Experience",
        icon: "preferences-desktop-appearance-symbolic",
        groups: &[
            Group {
                title: "Performance",
                fields: &[
                    Field { id: "speed", label: "Connection speed", subtitle: "Sets the switches below", kind: Kind::Speed },
                    shown("wallpaper", "Desktop background", "disable wallpaper"),
                    flag("fontsmoothing", "Font smoothing", "allow font smoothing", true),
                    flag("composition", "Desktop composition", "allow desktop composition", true),
                    shown("windowdrag", "Show window contents while dragging", "disable full window drag"),
                    shown("menuanims", "Menu and window animation", "disable menu anims"),
                    shown("themes", "Visual styles", "disable themes"),
                    flag("bitmapcache", "Persistent bitmap caching", "bitmapcachepersistenable", true),
                ],
            },
            Group { title: "Connection", fields: &[flag("reconnect", "Reconnect if the connection is dropped", "autoreconnection enabled", true)] },
        ],
    },
    Tab {
        id: "advanced",
        title: "Advanced",
        icon: "preferences-system-symbolic",
        groups: &[
            Group {
                title: "Server authentication",
                fields: &[Field {
                    id: "authlevel",
                    label: "If server authentication fails",
                    subtitle: "",
                    kind: Kind::Choice {
                        key: "authentication level",
                        default: 2,
                        options: &[(0, "Connect and don't warn me"), (2, "Warn me"), (1, "Do not connect")],
                    },
                }],
            },
            Group {
                title: "RD Gateway",
                fields: &[
                    Field {
                        id: "gwusage",
                        label: "Use an RD Gateway server",
                        subtitle: "",
                        kind: Kind::Choice {
                            key: "gatewayusagemethod",
                            default: 0,
                            options: &[(0, "Don't use"), (1, "Always"), (2, "If a direct connection fails"), (4, "Bypass for local addresses")],
                        },
                    },
                    text("gateway", "Server name", "gatewayhostname"),
                    Field {
                        id: "gwcreds",
                        label: "Logon method",
                        subtitle: "",
                        kind: Kind::Choice { key: "gatewaycredentialssource", default: 4, options: &[(4, "Allow me to select later"), (0, "Ask for password (NTLM)"), (1, "Smart card")] },
                    },
                    flag("gwsamecreds", "Use my RD Gateway credentials for the remote computer", "promptcredentialonce", true),
                ],
            },
        ],
    },
];

/// Every field, for tests.
#[cfg(test)]
pub fn fields() -> impl Iterator<Item = &'static Field> {
    TABS.iter().flat_map(|t| t.groups.iter()).flat_map(|g| g.fields.iter())
}

/// The computer a file connects to (its `full address`, trimmed), if any.
pub fn computer(f: &RdpFile) -> Option<String> {
    f.get_str("full address").map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// Drop a signature: an edited file no longer matches it (mstsc does the same when it
/// saves an edited signed file).
pub fn unsign(f: &mut RdpFile) {
    f.remove("signature");
    f.remove("signscope");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(id: &str) -> Kind {
        fields().find(|f| f.id == id).unwrap_or_else(|| panic!("no field {id}")).kind
    }

    #[test]
    fn ids_are_unique() {
        let mut ids: Vec<_> = fields().map(|f| f.id).collect();
        let n = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), n);
    }

    #[test]
    fn every_field_round_trips_and_keeps_unknown_keys() {
        let src = "full address:s:host\nsome future key:s:whatever\nnot a setting line\n";
        for f in fields() {
            let mut file = RdpFile::parse_str(src);
            let v = match f.kind.get(&file) {
                Value::Bool(b) => Value::Bool(!b),
                Value::Index(i) => Value::Index((i + 1) % f.kind.options(&file).len()),
                Value::Text(_) => Value::Text("CORP\\x".into()),
            };
            f.kind.set(&mut file, &v);
            assert_eq!(f.kind.get(&file), v, "{}", f.id);
            let text = file.to_text();
            assert!(text.contains("some future key:s:whatever") && text.contains("not a setting line"), "{}", f.id);
            assert_eq!(f.kind.get(&RdpFile::parse_str(&text)), v, "{} after a save", f.id);
        }
    }

    #[test]
    fn defaults_are_mstsc_s() {
        let f = RdpFile::new();
        assert_eq!(field("clipboard").get(&f), Value::Bool(true));
        assert_eq!(field("drives").get(&f), Value::Bool(false));
        assert_eq!(field("wallpaper").get(&f), Value::Bool(true));
        assert_eq!(field("bpp").get(&f), Value::Index(3));
        assert_eq!(field("authlevel").get(&f), Value::Index(1)); // warn me
        assert_eq!(field("size").get(&f), Value::Index(sizes(&f).len() - 1)); // full screen
        assert_eq!(field("speed").get(&f), Value::Index(0)); // auto-detect
    }

    #[test]
    fn inverted_flags_write_the_disable_keys() {
        let mut f = RdpFile::new();
        field("wallpaper").set(&mut f, &Value::Bool(false));
        assert_eq!(f.get_int("disable wallpaper"), Some(1));
    }

    #[test]
    fn a_chosen_device_list_is_kept_while_on() {
        let mut f = RdpFile::parse_str("drivestoredirect:s:C:\\;DynamicDrives\n");
        let k = field("drives");
        assert_eq!(k.get(&f), Value::Bool(true));
        k.set(&mut f, &Value::Bool(true));
        assert_eq!(f.get_str("drivestoredirect"), Some("C:\\;DynamicDrives"));
        k.set(&mut f, &Value::Bool(false));
        assert_eq!(f.get_str("drivestoredirect"), Some(""));
        k.set(&mut f, &Value::Bool(true));
        assert_eq!(f.get_str("drivestoredirect"), Some("*"));
    }

    #[test]
    fn sizes_hold_the_file_s_own() {
        let f = RdpFile::parse_str("screen mode id:i:1\ndesktopwidth:i:1700\ndesktopheight:i:950\n");
        let s = sizes(&f);
        let i = s.iter().position(|o| *o == Size::Window(1700, 950)).unwrap();
        assert_eq!(s[i - 1], Size::Window(1600, 900));
        assert_eq!(field("size").get(&f), Value::Index(i));
        assert_eq!(*s.last().unwrap(), Size::FullScreen);
        let mut f = f;
        set_size(&mut f, Size::FullScreen);
        assert_eq!(size(&f), Size::FullScreen);
        assert_eq!(f.get_int("desktopwidth"), Some(1700)); // left for next time
    }

    #[test]
    fn speed_presets_set_the_switches() {
        let mut f = RdpFile::new();
        set_speed(&mut f, 1);
        for id in ["wallpaper", "fontsmoothing", "composition", "windowdrag", "menuanims", "themes"] {
            assert_eq!(field(id).get(&f), Value::Bool(false), "{id} on a modem");
        }
        assert_eq!(field("bitmapcache").get(&f), Value::Bool(true));
        assert_eq!(f.get_int("networkautodetect"), Some(0));
        set_speed(&mut f, 6);
        for id in ["wallpaper", "fontsmoothing", "composition", "windowdrag", "menuanims", "themes", "bitmapcache"] {
            assert_eq!(field(id).get(&f), Value::Bool(true), "{id} on a LAN");
        }
        set_speed(&mut f, 7);
        assert_eq!(f.get_int("networkautodetect"), Some(1));
        assert_eq!(field("speed").get(&f), Value::Index(0));
    }

    #[test]
    fn blank_text_adds_nothing() {
        let mut f = RdpFile::new();
        field("gateway").set(&mut f, &Value::Text("  ".into()));
        assert!(f.get("gatewayhostname").is_none());
        field("computer").set(&mut f, &Value::Text(" pc.example ".into()));
        assert_eq!(computer(&f).as_deref(), Some("pc.example"));
    }

    #[test]
    fn unsign_drops_the_signature() {
        let mut f = RdpFile::parse_str("full address:s:h\nsignscope:s:Full Address\nsignature:s:AAAA\n");
        unsign(&mut f);
        assert!(f.get("signature").is_none() && f.get("signscope").is_none());
        assert_eq!(computer(&f).as_deref(), Some("h"));
    }
}
