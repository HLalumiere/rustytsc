//! The connection dialog's settings: one [`Field`] per setting of
//! [`rdpfile::catalog`] the dialog shows, and how each one reads and writes the `.rdp`
//! file. Edits go straight into the [`RdpFile`], so every setting the dialog doesn't
//! show (and unknown keys, comments and the file's layout) is kept when it is saved
//! again. Defaults for absent keys are the catalog's (mstsc's).

use rdpfile::catalog::{self, Default as D, Page, Protocol, Setting, Widget};
use rdpfile::{RdpFile, Value as V};

/// A setting's value as the dialog shows it.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Bool(bool),
    /// Index into [`Kind::options`].
    Index(usize),
    Text(String),
    Number(i64),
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
    /// An `i` key that is 0 or 1; `default` is the key's, not the row's. `invert` for keys
    /// that say the opposite of the label.
    Flag { key: &'static str, default: bool, invert: bool },
    /// An `s` list of devices (drives, cameras, USB): on is `*`, off is empty. Another
    /// list (chosen devices) counts as on and is kept until switched off.
    Devices { key: &'static str },
    /// An `i` key with named values.
    Choice { key: &'static str, default: i64, options: &'static [(i64, &'static str)] },
    /// An `s` key with named values.
    Words { key: &'static str, default: &'static str, options: &'static [(&'static str, &'static str)] },
    /// An `i` key in a range.
    Number { key: &'static str, default: i64, min: i64, max: i64 },
    /// An `s` key.
    Text { key: &'static str },
    /// `screen mode id` with `desktopwidth` and `desktopheight`.
    Size,
    /// `connection type`, which also sets the experience switches and auto-detection.
    Speed,
    /// The connection's protocol ([`catalog::PROTOCOL_KEY`]), with the address kept in
    /// step: a choice among those built in.
    Protocol,
}

impl Kind {
    /// How the dialog edits `s`, or `None` when it isn't shown (a part of another row,
    /// or hidden).
    pub fn of(s: &'static Setting) -> Option<Kind> {
        let int = match s.default {
            D::Int(d) => d,
            D::Str(_) => 0,
        };
        let text = match s.default {
            D::Str(d) => d,
            D::Int(_) => "",
        };
        Some(match s.widget {
            Widget::Switch => Kind::Flag { key: s.key, default: int != 0, invert: false },
            Widget::ShownSwitch => Kind::Flag { key: s.key, default: int != 0, invert: true },
            Widget::Choice(options) => Kind::Choice { key: s.key, default: int, options },
            Widget::Words(options) => Kind::Words { key: s.key, default: text, options },
            Widget::Number { min, max, .. } => Kind::Number { key: s.key, default: int, min, max },
            Widget::Text | Widget::Path | Widget::Monitors => Kind::Text { key: s.key },
            Widget::Devices(_) => Kind::Devices { key: s.key },
            Widget::Size => Kind::Size,
            Widget::Speed => Kind::Speed,
            Widget::Protocol => Kind::Protocol,
            Widget::Part | Widget::Hidden => return None,
        })
    }

    /// The keys this row writes.
    pub fn keys(&self) -> Vec<&'static str> {
        match *self {
            Kind::Flag { key, .. } | Kind::Devices { key } | Kind::Choice { key, .. } | Kind::Words { key, .. } | Kind::Number { key, .. } | Kind::Text { key } => {
                vec![key]
            }
            Kind::Size => vec!["screen mode id", "desktopwidth", "desktopheight"],
            Kind::Protocol => vec![catalog::PROTOCOL_KEY],
            Kind::Speed => std::iter::once("connection type").chain(["networkautodetect", "bandwidthautodetect"]).chain(SPEED_FLAGS.iter().map(|f| f.0)).collect(),
        }
    }

    /// The choices of a [`Kind::Choice`], [`Kind::Words`], [`Kind::Size`] or
    /// [`Kind::Speed`] for this file (sizes include the file's own when it isn't a
    /// preset).
    pub fn options(&self, f: &RdpFile) -> Vec<String> {
        match self {
            Kind::Choice { options, .. } => options.iter().map(|(_, l)| l.to_string()).collect(),
            Kind::Words { options, .. } => options.iter().map(|(_, l)| l.to_string()).collect(),
            Kind::Speed => SPEEDS.iter().map(|(_, l)| l.to_string()).collect(),
            Kind::Size => sizes(f).iter().map(size_label).collect(),
            Kind::Protocol => Protocol::ALL.iter().map(|p| p.label().to_string()).collect(),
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
            Kind::Words { key, default, options } => {
                let v = f.get_str(key).map(str::trim).filter(|v| options.iter().any(|(o, _)| o.eq_ignore_ascii_case(v))).unwrap_or(default);
                Value::Index(options.iter().position(|(o, _)| o.eq_ignore_ascii_case(v)).unwrap_or(0))
            }
            Kind::Number { key, default, min, max } => Value::Number(f.get_int(key).filter(|v| *v == default || (min..=max).contains(v)).unwrap_or(default)),
            Kind::Text { key } => Value::Text(f.get_str(key).unwrap_or_default().to_string()),
            Kind::Size => {
                let s = size(f);
                Value::Index(sizes_with(s).iter().position(|o| *o == s).unwrap_or(0))
            }
            Kind::Speed => {
                let v = f.get_int("connection type").filter(|v| (1..=7).contains(v)).unwrap_or(7);
                Value::Index(SPEEDS.iter().position(|(o, _)| *o == v).unwrap_or(0))
            }
            Kind::Protocol => {
                let p = Protocol::of_file(f);
                Value::Index(Protocol::ALL.iter().position(|o| *o == p).unwrap_or(0))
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
            (Kind::Words { key, options, .. }, Value::Index(i)) => {
                if let Some((o, _)) = options.get(*i) {
                    f.set_str(key, *o);
                }
            }
            (Kind::Number { key, min, max, .. }, Value::Number(n)) => f.set_int(key, (*n).clamp(min, max)),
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
            (Kind::Protocol, Value::Index(i)) => {
                if let Some(p) = Protocol::ALL.get(*i) {
                    p.set_in(f);
                }
            }
            _ => {}
        }
    }

    /// Whether `f`'s value differs from the default (what an empty file gives).
    pub fn changed(&self, f: &RdpFile) -> bool {
        self.get(f) != self.get(&RdpFile::new())
    }

    /// Back to the default: the keys are removed.
    pub fn reset(&self, f: &mut RdpFile) {
        if *self == Kind::Protocol {
            // The protocol of a file that names none, the address in step with it.
            return Protocol::of_file(&RdpFile::new()).set_in(f);
        }
        for k in self.keys() {
            f.remove(k);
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
    sizes_with(size(f))
}

/// [`sizes`] for a file whose own size is `s`.
fn sizes_with(s: Size) -> Vec<Size> {
    let mut v: Vec<Size> = SIZES.iter().map(|&(w, h)| Size::Window(w, h)).collect();
    if let Size::Window(w, h) = s {
        if !v.contains(&s) {
            // In u64: the file's size can be anything (100000 x 100000).
            let area = |a: u32, b: u32| u64::from(a) * u64::from(b);
            let at = v.iter().position(|o| matches!(o, Size::Window(ow, oh) if area(*ow, *oh) > area(w, h))).unwrap_or(v.len());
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
    pub setting: &'static Setting,
    pub kind: Kind,
}

impl Field {
    /// The field for a catalog key, if the dialog shows it.
    pub fn of(key: &str) -> Option<Field> {
        let setting = catalog::find(key)?;
        Some(Field { setting, kind: Kind::of(setting)? })
    }

    /// What a search matches: the label, help, key, switches and section, lower case.
    fn haystack(&self) -> String {
        let s = self.setting;
        format!("{} {} {} {} {} {}", s.label, s.help, s.key, s.switch.unwrap_or(""), s.option.unwrap_or(""), s.section).to_lowercase()
    }

    /// Whether every word of `query` is in the field's text.
    pub fn matches(&self, query: &str) -> bool {
        let hay = self.haystack();
        query.split_whitespace().all(|w| hay.contains(&w.to_lowercase()))
    }

    /// What each choice does, for a tooltip (the row's subtitle says what the setting is),
    /// and why the setting does nothing here if so.
    pub fn tooltip(&self) -> String {
        let s = self.setting;
        let mut tip = rdpfile::tips::tip(s.key).unwrap_or(s.help).to_string();
        if let Some(risk) = rdpfile::tips::risk(s.key) {
            tip = format!("{tip}\n\nSecurity: {risk}");
        }
        match s.applies {
            catalog::Applies::Ignored(why) => format!("{tip}\nNo effect here: {why}"),
            _ => tip,
        }
    }
}

/// Whether the dialog shows a setting's row: it applies to the connection's protocol,
/// and it is a plain setting or the advanced ones are shown. One that doesn't apply is
/// hidden, not greyed: greying is for "only when another setting is on".
pub fn shown(s: &Setting, protocol: Protocol, advanced: bool) -> bool {
    s.applies_to(protocol) && (advanced || !s.advanced)
}

/// The computer field (the compact view shows it).
pub fn computer_field() -> Field {
    Field::of("full address").expect("in the catalog")
}

/// The protocol field (the compact view shows it, left of the computer; a group's
/// editor, which has no computer, has it as a row of its first page).
pub fn protocol_field() -> Field {
    Field::of(catalog::PROTOCOL_KEY).expect("in the catalog")
}

/// The user name field (the compact view shows it).
pub fn user_field() -> Field {
    Field::of("username").expect("in the catalog")
}

/// A titled group of fields on a page.
pub struct Group {
    pub title: &'static str,
    pub fields: Vec<Field>,
}

/// A page's groups, in catalog order, without the compact view's fields.
pub fn groups(page: Page) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    for s in catalog::page(page) {
        if s.key == "full address" || s.key == "username" {
            continue;
        }
        let Some(kind) = Kind::of(s) else { continue };
        let f = Field { setting: s, kind };
        match out.iter_mut().find(|g| g.title == s.section) {
            Some(g) => g.fields.push(f),
            None => out.push(Group { title: s.section, fields: vec![f] }),
        }
    }
    out
}

/// Every field the dialog shows, the compact view's included.
pub fn fields() -> Vec<Field> {
    [computer_field(), user_field()].into_iter().chain(Page::ALL.into_iter().flat_map(|p| groups(p).into_iter().flat_map(|g| g.fields))).collect()
}

/// The computer a file connects to, as the session does for the file's protocol (RDP's
/// `alternate full address` when set, else the `full address`, with the port a `server
/// port` gives), the port said when it isn't the protocol's usual one. An address that
/// can't be read is named as written. `None` without one.
pub fn computer(f: &RdpFile) -> Option<String> {
    let protocol = Protocol::of_file(f);
    if let Some(t) = protocol.target(f) {
        return Some(protocol.place(&t));
    }
    let raw = |k| f.get_str(k).map(str::trim).filter(|s| !s.is_empty());
    raw("alternate full address").or_else(|| raw("full address")).map(str::to_string)
}

/// [`computer`] for a directory entry, from the settings it has or inherits. Not the
/// catalog's defaults, as connecting it leaves them out: a default `server port` (3389)
/// would override the port in the address.
pub fn entry_computer(dir: &directory::Directory, id: directory::NodeId) -> Option<String> {
    let mut f = RdpFile::new();
    for k in [catalog::PROTOCOL_KEY, "full address", "alternate full address", "server port"] {
        match directory::resolve::setting(dir, id, k) {
            Some((_, directory::resolve::Origin::Default)) | None => {}
            Some((v, _)) => f.set(k, v.to_rdp()),
        }
    }
    computer(&f)
}

/// A directory entry's protocol: a connection's own, or what a group's new connections
/// start as.
pub fn entry_protocol(dir: &directory::Directory, id: directory::NodeId) -> Protocol {
    directory::resolve::protocol(dir, id)
}

/// The protocol of a connection's settings (a file's, an entry's as a file).
pub fn entry_protocol_of(f: &RdpFile) -> Protocol {
    Protocol::of_file(f)
}

/// [`entry_computer`] in a form that says the protocol too, as the Computer field and
/// the command line take it (`vnc://host`); RDP's as it is.
pub fn entry_address(dir: &directory::Directory, id: directory::NodeId) -> Option<String> {
    entry_computer(dir, id).map(|c| entry_protocol(dir, id).named(&c))
}

/// The Computer field typed: `text` becomes the `full address`, and an `alternate full
/// address`, which the session would connect to instead (the advanced settings hide it),
/// goes. An address that begins with a protocol's name (`vnc://`) picks that protocol;
/// one without leaves the protocol as it is. Returns whether more than the address
/// changed, for the rows that show it.
pub fn set_computer(f: &mut RdpFile, text: &str) -> bool {
    let before = Protocol::of_file(f);
    computer_field().kind.set(f, &Value::Text(text.to_string()));
    let had = f.get("alternate full address").is_some();
    f.remove("alternate full address");
    if let (Some(named), _) = Protocol::of_address(text) {
        named.set_in(f);
    }
    had || Protocol::of_file(f) != before
}

/// A computer picked from the recent ones: as typed, and the protocol too. An address
/// that names none is of the protocol a new connection has.
pub fn pick_computer(f: &mut RdpFile, text: &str) {
    catalog::leave_machine(f, &[]);
    set_computer(f, text);
    Protocol::of_address(text).0.unwrap_or_else(|| Protocol::of_file(&RdpFile::new())).set_in(f);
}

/// What the recent computers keep for `f`: the Computer field's text, in a form that
/// says the protocol, so picking it later picks that too.
pub fn recent_name(f: &RdpFile) -> Option<String> {
    // (A ticket is no computer: it is stale before anyone could pick it.)
    if Protocol::of_file(f).target(f).is_some_and(|a| a.ticket().is_some()) {
        return None;
    }
    // (A Proxmox server's address alone says nothing of its machine, and is no VNC server.)
    if catalog::proxmox_machine(f).is_some() {
        return None;
    }
    let typed = f.get_str("full address").map(str::trim).filter(|t| !t.is_empty())?;
    Some(Protocol::of_file(f).named(typed))
}

/// The name Save As offers for `f`: its computer, with the extension its protocol's
/// files have.
pub fn file_name(f: &RdpFile) -> String {
    let extension = Protocol::of_file(f).extension();
    computer(f).map_or_else(|| format!("Connection.{extension}"), |h| format!("{}.{extension}", h.replace([':', '/', '\\'], "_")))
}

/// Why `f` can't be saved as `path`, if it can't: `.rdp` files are mstsc's, which could
/// do nothing with another protocol's connection. (Short: a toast shows one line.)
pub fn save_refusal(f: &RdpFile, path: &std::path::Path) -> Option<String> {
    let protocol = Protocol::of_file(f);
    // Nor into a name that is another program's: it would be read back as theirs.
    if rdpfile::foreign::kind(path).is_some() {
        return Some(format!("That name is another program's kind of file: save as .{}", protocol.extension()));
    }
    (!protocol.fits(path)).then(|| format!("A {} connection is saved as .{}, not .rdp", protocol.label(), protocol.extension()))
}

/// `/v:` with no file beside it: the protocol is what the address names, else what its port
/// is usually for, else RDP, whatever the dialog's last connection (`f`) was. That is made
/// one of this protocol's, and the switch says which. A `--set=` that names one stands.
/// Returns whether `f` changed.
pub fn settle_protocol(f: &mut RdpFile, switches: &mut [String]) -> bool {
    if switches.iter().filter_map(|s| s.strip_prefix("--set=")).any(|line| RdpFile::parse_str(line).get(catalog::PROTOCOL_KEY).is_some()) {
        return false;
    }
    let is_server = |s: &&mut String| s.get(..3).is_some_and(|start| start.eq_ignore_ascii_case("/v:") || start.eq_ignore_ascii_case("-v:"));
    let Some(server) = switches.iter_mut().rev().find(is_server) else { return false };
    let protocol = Protocol::guessed(&server[3..]);
    *server = format!("{}{}", &server[..3], protocol.named(&server[3..]));
    let before = Protocol::of_file(f);
    protocol.set_in(f);
    before != protocol
}

/// The settings a session started with `f` and these `switches` uses: the switches written
/// into it where a setting says the same, as the session puts them over the file (each
/// `--set=` first, then the others; the last of a kind wins). What only that one run was
/// asked for (its log and debug topics) isn't a setting of the connection, and neither
/// are the answers to its questions (`--allow=`, `--trust-file`).
pub fn with_switches(f: &RdpFile, switches: &[String]) -> RdpFile {
    let mut out = f.clone();
    for line in switches.iter().filter_map(|a| a.strip_prefix("--set=")) {
        for e in RdpFile::parse_str(line).entries() {
            if let Ok(v) = e.value() {
                out.set(&e.key, v);
            }
        }
    }
    // mstsc's as "/name", in lower case, and ours as "--name", each with its value.
    let given: Vec<(String, Option<&str>)> = switches
        .iter()
        .filter_map(|a| {
            let (mark, rest, sep) = match a.strip_prefix("--") {
                Some(rest) => ("--", rest, '='),
                None => ("/", a.strip_prefix(['/', '-'])?, ':'),
            };
            let (name, value) = rest.split_once(sep).map_or((rest, None), |(n, v)| (n, Some(v)));
            Some((format!("{mark}{}", name.to_ascii_lowercase()), value))
        })
        .collect();
    let on = |name: &str| given.iter().any(|(n, _)| n == name);
    let value = |name: &str| given.iter().rev().find(|(n, _)| n == name).and_then(|(_, v)| *v).filter(|v| !v.is_empty());
    if let Some(v) = value("/v") {
        // The switch gives the port too.
        out.remove("server port");
        let set: Vec<String> = switches.iter().filter_map(|a| a.strip_prefix("--set=")).map(str::to_string).collect();
        catalog::leave_machine(&mut out, &set);
        set_computer(&mut out, v);
    }
    if let Some(g) = value("/g") {
        out.set_str("gatewayhostname", g);
        out.set_int("gatewayusagemethod", 1);
    }
    let pixels = |name: &str| value(name).and_then(|v| v.parse().ok());
    if let (Some(w), Some(h)) = (pixels("/w"), pixels("/h")) {
        set_size(&mut out, Size::Window(w, h));
    }
    if on("/f") || on("--fullscreen") {
        set_size(&mut out, Size::FullScreen);
    }
    // The others, each a setting of its own.
    let protocol = Protocol::of_file(&out);
    for s in catalog::SETTINGS.iter().filter(|s| s.page != Page::Diagnostics && s.protocols.contains(&protocol)) {
        if matches!(s.key, "full address" | "gatewayhostname" | "screen mode id" | "desktopwidth" | "desktopheight") {
            continue;
        }
        let Some(name) = s.option.map(str::to_string).or_else(|| s.switch.map(str::to_ascii_lowercase)).filter(|n| on(n)) else { continue };
        match (s.ty, value(&name)) {
            // (Each adds one to those the file accepts.)
            (rdpfile::ValueType::Str, Some(_)) if name == "--cert-fingerprint" => {
                let before = out.get_str(s.key).filter(|v| !v.trim().is_empty()).map(str::to_string);
                let all: Vec<String> = before.into_iter().chain(given.iter().filter(|(n, _)| *n == name).filter_map(|(_, v)| v.map(str::to_string))).collect();
                out.set_str(s.key, all.join(","));
            }
            (rdpfile::ValueType::Str, Some(v)) => out.set_str(s.key, v),
            (rdpfile::ValueType::Int, None) => out.set_int(s.key, 1),
            (rdpfile::ValueType::Int, Some(v)) => {
                if let Ok(v) = v.parse() {
                    out.set_int(s.key, v);
                }
            }
            _ => {}
        }
    }
    out
}

/// Drop a signature: an edited file no longer matches it (mstsc does the same when it
/// saves an edited signed file).
pub fn unsign(f: &mut RdpFile) {
    f.remove("signature");
    f.remove("signscope");
}

/// Change `file` through `f`; a signed file that changed loses its signature. The file is
/// written out to compare only when it was signed before: an unsigned one (the usual
/// case) that has a signature afterwards changed, so needs no comparing.
pub fn edit(file: &mut RdpFile, f: impl FnOnce(&mut RdpFile)) {
    let before = file.get("signature").is_some().then(|| file.to_text());
    f(file);
    if file.get("signature").is_some() && before.is_none_or(|b| file.to_text() != b) {
        unsign(file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn switched(file: &str, switches: &[&str]) -> RdpFile {
        with_switches(&RdpFile::parse_str(file), &switches.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn switches_become_the_settings_they_stand_for() {
        // No file: `/v:` alone.
        assert_eq!(switched("", &["/v:pc:3390"]).to_text(), RdpFile::parse_str("full address:s:pc:3390\n").to_text());
        // Over a file's (Default.rdp's): the computer, its port and its alternate address go.
        let f = switched("full address:s:old\nserver port:i:4000\nalternate full address:s:alt\naudiomode:i:2\n", &["-V:new", "/g:gw.example", "/ADMIN", "/prompt", "--user=CORP\\bob", "--renderer=shm", "--tcp-only"]);
        assert_eq!(computer(&f).as_deref(), Some("new"));
        assert_eq!((f.get_str("gatewayhostname"), f.get_int("gatewayusagemethod")), (Some("gw.example"), Some(1)));
        for (key, value) in [("administrative session", 1), ("prompt for credentials", 1), ("rustytsc tcp only", 1), ("audiomode", 2)] {
            assert_eq!(f.get_int(key), Some(value), "{key}");
        }
        assert_eq!((f.get_str("username"), f.get_str("rustytsc renderer")), (Some("CORP\\bob"), Some("shm")));
        // An address that names its protocol makes the connection that protocol's, and only
        // what that has is set.
        let f = switched("", &["/v:vnc://wall:5901", "/admin"]);
        assert_eq!((Protocol::of_file(&f).name(), computer(&f).as_deref()), ("vnc", Some("wall:5901")));
        assert!(f.get("administrative session").is_none());
    }

    #[test]
    fn a_computer_without_a_file_gets_its_protocol_from_its_port() {
        let [first, second, third] = Protocol::ALL else { panic!("another protocol: try it here") };
        let settled = |last: &str, switches: &[&str]| {
            let mut f = RdpFile::parse_str(last);
            let mut s: Vec<String> = switches.iter().map(|s| s.to_string()).collect();
            let changed = settle_protocol(&mut f, &mut s);
            assert_eq!(changed, f.to_text() != RdpFile::parse_str(last).to_text(), "{last} {switches:?}");
            // As the session takes them: the file, and the switches over it.
            let used = with_switches(&f, &s);
            (Protocol::of_file(&used), computer(&used).unwrap(), s)
        };
        // The dialog's last connection was another protocol's: that isn't this one's.
        let last = format!("{}:s:{}\nfull address:s:old\naudiomode:i:2\n", catalog::PROTOCOL_KEY, second.name());
        for last in ["", "full address:s:old\n", &last] {
            assert_eq!(settled(last, &["/v:pc", "/f"]), (*first, "pc".into(), vec!["/v:pc".into(), "/f".into()]), "{last}");
            assert_eq!(settled(last, &["/v:pc:3390"]), (*first, "pc:3390".into(), vec!["/v:pc:3390".into()]));
            assert_eq!(settled(last, &["/v:other", "-V:wall:5901"]), (*second, "wall:5901".into(), vec!["/v:other".into(), format!("-V:{}://wall:5901", second.name())]));
            assert_eq!(settled(last, &["/v:vm:5930"]), (*third, "vm:5930".into(), vec![format!("/v:{}://vm:5930", third.name())]));
            // Said by the user, it is so.
            assert_eq!(settled(last, &["/v:rdp://pc:5901"]), (*first, "pc:5901".into(), vec!["/v:rdp://pc:5901".into()]));
            assert_eq!(settled(last, &[&format!("/v:{}://vm:5901", third.name())]).0, *third);
        }
        let mut s = vec![format!("--set={}:s:{}", catalog::PROTOCOL_KEY, second.name()), "/v:pc:3389".to_string()];
        let before = s.clone();
        assert!(!settle_protocol(&mut RdpFile::new(), &mut s) && s == before);
    }

    #[test]
    fn switches_for_the_size_and_set_go_in_the_sessions_order() {
        assert_eq!(size(&switched("screen mode id:i:2\n", &["/w:1600", "/h:900"])), Size::Window(1600, 900));
        assert_eq!(size(&switched("", &["/f", "/w:1600", "/h:900"])), Size::FullScreen);
        // One without the other is no size (the session refuses it).
        assert!(switched("", &["/w:1600"]).get("desktopwidth").is_none());
        // --set goes over the file, the switches over --set, the last of a kind wins.
        let f = switched("audiomode:i:2\n", &["/v:a", "/v:b", "--set=full address:s:c", "--set=audiomode:i:1", "--title=One", "--title=Two"]);
        assert_eq!((computer(&f).as_deref(), f.get_int("audiomode"), f.get_str("rustytsc title")), (Some("b"), Some(1), Some("Two")));
        // Certificates add up, as in the session.
        let f = switched("rustytsc certificate fingerprints:s:sha256:aa\n", &["--cert-fingerprint=sha256:bb", "--cert-fingerprint=sha256:cc"]);
        assert_eq!(f.get_str("rustytsc certificate fingerprints"), Some("sha256:aa,sha256:bb,sha256:cc"));
    }

    #[test]
    fn switches_of_one_run_are_not_kept() {
        let of_the_run = ["--debug=host", "--log-file=/tmp/x.log", "--log-level=debug", "--allow=clipboard", "--trust-file", "--host-tab"];
        assert_eq!(switched("full address:s:pc\n", &of_the_run).to_text(), RdpFile::parse_str("full address:s:pc\n").to_text());
    }

    #[test]
    fn a_huge_window_size_in_the_file_sorts_last_without_overflow() {
        let f = RdpFile::parse_str("screen mode id:i:1\ndesktopwidth:i:100000\ndesktopheight:i:100000\n");
        let v = sizes(&f);
        assert_eq!(v.iter().position(|s| *s == Size::Window(100000, 100000)), Some(v.len() - 2), "{v:?}");
    }

    fn field(key: &str) -> Kind {
        Field::of(key).unwrap_or_else(|| panic!("no field {key}")).kind
    }

    #[test]
    fn every_shown_setting_is_a_field_once() {
        let fields = fields();
        let mut keys: Vec<_> = fields.iter().map(|f| f.setting.key).collect();
        let n = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), n);
        for s in catalog::SETTINGS {
            let shown = !matches!(s.widget, Widget::Part | Widget::Hidden);
            assert_eq!(fields.iter().any(|f| f.setting.key == s.key), shown, "{}", s.key);
        }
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
                Value::Number(n) => match f.kind {
                    Kind::Number { min, max, .. } => Value::Number(if n >= max { min } else { (n + 1).clamp(min, max) }),
                    _ => unreachable!(),
                },
            };
            f.kind.set(&mut file, &v);
            assert_eq!(f.kind.get(&file), v, "{}", f.setting.key);
            let text = file.to_text();
            assert!(text.contains("some future key:s:whatever") && text.contains("not a setting line"), "{}", f.setting.key);
            assert_eq!(f.kind.get(&RdpFile::parse_str(&text)), v, "{} after a save", f.setting.key);
            if f.setting.key != "full address" {
                assert!(f.kind.changed(&file), "{}", f.setting.key);
                f.kind.reset(&mut file);
                assert!(!f.kind.changed(&file), "{} after a reset", f.setting.key);
            }
        }
    }

    #[test]
    fn defaults_are_mstsc_s() {
        let f = RdpFile::new();
        assert_eq!(field("redirectclipboard").get(&f), Value::Bool(true));
        assert_eq!(field("drivestoredirect").get(&f), Value::Bool(false));
        assert_eq!(field("disable wallpaper").get(&f), Value::Bool(true));
        assert_eq!(field("session bpp").get(&f), Value::Index(3));
        assert_eq!(field("authentication level").get(&f), Value::Index(1)); // warn me
        assert_eq!(field("screen mode id").get(&f), Value::Index(sizes(&f).len() - 1)); // full screen
        assert_eq!(field("connection type").get(&f), Value::Index(0)); // auto-detect
        assert_eq!(field("rustytsc audio latency").get(&f), Value::Number(150));
        assert_eq!(field("rustytsc renderer").get(&f), Value::Index(0));
    }

    #[test]
    fn inverted_flags_write_the_disable_keys() {
        let mut f = RdpFile::new();
        field("disable wallpaper").set(&mut f, &Value::Bool(false));
        assert_eq!(f.get_int("disable wallpaper"), Some(1));
    }

    #[test]
    fn a_chosen_device_list_is_kept_while_on() {
        let mut f = RdpFile::parse_str("drivestoredirect:s:C:\\;DynamicDrives\n");
        let k = field("drivestoredirect");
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
        assert_eq!(field("screen mode id").get(&f), Value::Index(i));
        assert_eq!(*s.last().unwrap(), Size::FullScreen);
        let mut f = f;
        set_size(&mut f, Size::FullScreen);
        assert_eq!(size(&f), Size::FullScreen);
        assert_eq!(f.get_int("desktopwidth"), Some(1700)); // left for next time
    }

    #[test]
    fn speed_presets_set_the_switches() {
        let shown = ["disable wallpaper", "allow font smoothing", "allow desktop composition", "disable full window drag", "disable menu anims", "disable themes"];
        let mut f = RdpFile::new();
        set_speed(&mut f, 1);
        for key in shown {
            assert_eq!(field(key).get(&f), Value::Bool(false), "{key} on a modem");
        }
        assert_eq!(field("bitmapcachepersistenable").get(&f), Value::Bool(true));
        assert_eq!(f.get_int("networkautodetect"), Some(0));
        set_speed(&mut f, 6);
        for key in shown.iter().chain(&["bitmapcachepersistenable"]) {
            assert_eq!(field(key).get(&f), Value::Bool(true), "{key} on a LAN");
        }
        set_speed(&mut f, 7);
        assert_eq!(f.get_int("networkautodetect"), Some(1));
        assert_eq!(field("connection type").get(&f), Value::Index(0));
    }

    #[test]
    fn keyboard_settings_round_trip_together() {
        let mut f = RdpFile::new();
        let layout = field("rustytsc keyboard layout");
        let text = field("rustytsc local text");
        assert_eq!(layout.get(&f), Value::Number(0));
        assert_eq!(text.get(&f), Value::Bool(false));
        layout.set(&mut f, &Value::Number(1034));
        text.set(&mut f, &Value::Bool(true));
        let mut saved = RdpFile::parse_str(&f.to_text());
        assert_eq!(layout.get(&saved), Value::Number(1034));
        let setting = catalog::find("rustytsc local text").unwrap();
        assert!(setting.needs_met(&saved) && saved.config().local_text);
        field("rustytsc unicode input").set(&mut saved, &Value::Bool(false));
        assert!(!setting.needs_met(&saved) && !saved.config().local_text);
        assert_eq!(text.get(&saved), Value::Bool(true));
    }

    #[test]
    fn numbers_stay_in_range_and_words_match_any_case() {
        let mut f = RdpFile::parse_str("rustytsc audio latency:i:5000\nrustytsc renderer:s:SHM\n");
        assert_eq!(field("rustytsc audio latency").get(&f), Value::Number(150), "out of range reads as the default");
        assert_eq!(field("rustytsc renderer").get(&f), Value::Index(1));
        field("rustytsc audio latency").set(&mut f, &Value::Number(5));
        assert_eq!(f.get_int("rustytsc audio latency"), Some(20));
    }

    #[test]
    fn a_setting_for_another_protocol_is_hidden() {
        let protocol = Protocol::of_file(&RdpFile::parse_str(""));
        let plain = catalog::find("username").unwrap();
        let advanced = catalog::find("domain").unwrap();
        assert!(shown(plain, protocol, false) && shown(plain, protocol, true));
        assert!(!shown(advanced, protocol, false) && shown(advanced, protocol, true));
        // Not this protocol's: hidden, with the advanced settings shown too.
        let other = Setting { protocols: &[], ..*plain };
        assert!(!shown(&other, protocol, false) && !shown(&other, protocol, true));
        // Each protocol's own rows show for it alone, and the pages with nothing left
        // for a protocol are empty: the dialog hides those.
        let other = Protocol::of_file(&RdpFile::parse_str("full address:s:vnc://host\n"));
        assert_ne!(protocol, other);
        let pages = |p: Protocol| Page::ALL.into_iter().filter(|page| groups(*page).iter().flat_map(|g| &g.fields).any(|f| shown(f.setting, p, true))).map(Page::id).collect::<Vec<_>>();
        assert_eq!(pages(protocol), Page::ALL.map(Page::id));
        assert_eq!(pages(other), ["general", "display", "resources", "experience", "advanced", "security", "network", "graphics", "diagnostics"]);
        let rows = |p: Protocol, advanced: bool| fields().into_iter().filter(|f| shown(f.setting, p, advanced)).map(|f| f.setting.key).collect::<Vec<_>>();
        assert!(rows(protocol, true).iter().all(|k| !k.starts_with("vnc ")) && rows(protocol, true).contains(&"gatewayhostname"));
        let theirs = rows(other, false);
        for k in ["rustytsc protocol", "full address", "username", "vnc view only", "vnc quality", "vnc security", "vnc allow none", "screen mode id", "redirectclipboard", "keyboardhook", "audiomode"] {
            assert!(theirs.contains(&k), "{k}: {theirs:?}");
        }
        for k in ["gatewayhostname", "audiocapturemode", "audioqualitymode", "drivestoredirect", "connection type", "authentication level", "vnc compression", "vnc encoding"] {
            assert!(!theirs.contains(&k), "{k}");
        }
        assert!(rows(other, true).contains(&"vnc compression") && rows(other, true).contains(&"vnc encoding"));
        // The one row of its Network page is an advanced one, which every protocol has.
        assert!(!theirs.contains(&"rustytsc ssh tunnel") && Protocol::ALL.iter().all(|p| rows(*p, true).contains(&"rustytsc ssh tunnel")));
    }

    #[test]
    fn the_computer_typed_picks_a_protocol_only_by_naming_it() {
        let first = Protocol::of_file(&RdpFile::new());
        let second = Protocol::ALL[1];
        let scheme = format!("{}://", second.name());
        let mut f = RdpFile::new();
        // Typed a key at a time: the protocol follows once its name is whole.
        assert!(!set_computer(&mut f, "h"));
        assert!(!set_computer(&mut f, &scheme[..scheme.len() - 1]));
        assert_eq!(Protocol::of_file(&f), first);
        assert!(set_computer(&mut f, &format!("{scheme}host:5901")));
        assert_eq!((Protocol::of_file(&f), computer(&f).as_deref()), (second, Some("host:5901")));
        // The name taken off again: the protocol stays (the Protocol row changes it).
        assert!(!set_computer(&mut f, "host"));
        assert_eq!((Protocol::of_file(&f), computer(&f).as_deref()), (second, Some("host")));
        // What the recent computers keep says the protocol, and picking it picks both.
        assert_eq!(recent_name(&f), Some(format!("{scheme}host")));
        assert_eq!(recent_name(&RdpFile::parse_str("full address:s: pc:3390 \n")).as_deref(), Some("pc:3390"));
        assert_eq!(recent_name(&RdpFile::new()), None);
        // Nor what is no computer's name but a ticket, good for one connection.
        let last = Protocol::ALL[Protocol::ALL.len() - 1];
        let ticket = RdpFile::parse_str(&format!("full address:s:{}://[pvespiceproxy:6b347ed0:100:pve:61000::ab]:61000\n", last.name()));
        assert_eq!((recent_name(&ticket), computer(&ticket).as_deref()), (None, Some("machine 100 on pve")));
        pick_computer(&mut f, "pc:3390");
        assert_eq!((Protocol::of_file(&f), computer(&f).as_deref()), (first, Some("pc:3390")));
        pick_computer(&mut f, &format!("{scheme}host"));
        assert_eq!((Protocol::of_file(&f), computer(&f).as_deref()), (second, Some("host")));
    }

    /// The machine of a server that has many goes with it, and no list keeps the server alone.
    #[test]
    fn a_machine_stays_with_its_server() {
        let console = "rustytsc protocol:s:vnc\nfull address:s:pve\nvnc proxmox machine:s:100\n";
        let mut f = RdpFile::parse_str(console);
        assert_eq!(recent_name(&f), None);
        // (A computer typed a key at a time is still the server, on its way to be another.)
        set_computer(&mut f, "pve.example");
        assert_eq!(catalog::proxmox_machine(&f), Some("100"));
        let (wall, machine) = ("/v:vnc://wall".to_string(), "--set=vnc proxmox machine:s:web".to_string());
        assert_eq!(catalog::proxmox_machine(&with_switches(&f, std::slice::from_ref(&machine))), Some("web"));
        assert_eq!(catalog::proxmox_machine(&with_switches(&f, std::slice::from_ref(&wall))), None);
        assert_eq!(catalog::proxmox_machine(&with_switches(&f, &[machine, wall])), Some("web"));
        pick_computer(&mut f, "vnc://wall");
        assert_eq!((f.get("vnc proxmox machine").is_none(), computer(&f).as_deref()), (true, Some("wall")));
    }

    #[test]
    fn a_connection_is_saved_in_a_file_of_its_protocols_kind() {
        use std::path::Path;
        let rdp = RdpFile::parse_str("full address:s:pc.example:3390\n");
        assert_eq!(file_name(&rdp), "pc.example_3390.rdp");
        assert_eq!(file_name(&RdpFile::new()), "Connection.rdp");
        assert!(save_refusal(&rdp, Path::new("/a/b.rdp")).is_none() && save_refusal(&rdp, Path::new("/a/b.rustytsc")).is_none());
        let other = RdpFile::parse_str(&format!("full address:s:{}://[fd00::5]:5901\n", Protocol::ALL[1].name()));
        assert_eq!(file_name(&other), "[fd00__5]_5901.rustytsc");
        assert!(save_refusal(&other, Path::new("/a/b.rustytsc")).is_none() && save_refusal(&other, Path::new("/a/b")).is_none());
        assert!(save_refusal(&other, Path::new("/a/b.vnc")).unwrap().contains(".rustytsc") && save_refusal(&rdp, Path::new("/a/b.remmina")).unwrap().contains(".rdp"));
        let why = save_refusal(&other, Path::new("/a/b.RDP")).unwrap();
        assert!(why.contains(Protocol::ALL[1].label()) && why.contains(".rustytsc"), "{why}");
    }

    #[test]
    fn the_protocol_row_keeps_the_address_in_step() {
        let row = field("rustytsc protocol");
        let all: Vec<String> = Protocol::ALL.iter().map(|p| p.label().to_string()).collect();
        let mut f = RdpFile::parse_str("full address:s:host:5901\n");
        assert_eq!((row.options(&f), row.get(&f)), (all, Value::Index(0)));
        assert!(!row.changed(&f));
        // The second protocol: the key says so, and the rows shown follow the file.
        row.set(&mut f, &Value::Index(1));
        let chosen = Protocol::of_file(&f);
        assert_eq!((row.get(&f), chosen), (Value::Index(1), Protocol::ALL[1]));
        assert!(row.changed(&f) && f.get_str("full address") == Some("host:5901"));
        // An address that names the protocol picks it, with no key; choosing the first
        // again takes the name off the address, and so does the row's undo.
        let typed = RdpFile::parse_str(&format!("full address:s:{}://host\n", chosen.name()));
        assert_eq!(row.get(&typed), Value::Index(1));
        for back in [|k: Kind, f: &mut RdpFile| k.set(f, &Value::Index(0)), |k: Kind, f: &mut RdpFile| k.reset(f)] {
            let mut f = typed.clone();
            back(row, &mut f);
            assert_eq!((row.get(&f), f.get_str("full address"), f.get(catalog::PROTOCOL_KEY).is_some()), (Value::Index(0), Some("host"), false));
        }
        // No such choice: nothing changes.
        row.set(&mut f, &Value::Index(9));
        assert_eq!(row.get(&f), Value::Index(1));
    }

    #[test]
    fn search_finds_labels_keys_and_switches() {
        let hits = |q: &str| fields().into_iter().filter(|f| f.matches(q)).map(|f| f.setting.key).collect::<Vec<_>>();
        assert!(hits("proxy").contains(&"rustytsc proxy host"));
        assert!(hits("/span").contains(&"span monitors"));
        assert!(hits("Desktop Background").contains(&"disable wallpaper"));
        assert!(hits("tls version").contains(&"rustytsc tls min version"));
        assert!(hits("nothing like this").is_empty());
    }

    #[test]
    fn blank_text_adds_nothing() {
        let mut f = RdpFile::new();
        field("gatewayhostname").set(&mut f, &Value::Text("  ".into()));
        assert!(f.get("gatewayhostname").is_none());
        field("full address").set(&mut f, &Value::Text(" pc.example ".into()));
        assert_eq!(computer(&f).as_deref(), Some("pc.example"));
    }

    #[test]
    fn computer_is_where_the_session_connects() {
        let c = |s: &str| computer(&RdpFile::parse_str(s));
        assert_eq!(c("full address:s:pc.example\n").as_deref(), Some("pc.example"));
        assert_eq!(c("full address:s:pc.example:3390\n").as_deref(), Some("pc.example:3390"));
        assert_eq!(c("full address:s:pc.example\nalternate full address:s:alt.example\n").as_deref(), Some("alt.example"));
        assert_eq!(c("alternate full address:s:alt.example\n").as_deref(), Some("alt.example"));
        assert_eq!(c("full address:s:pc.example:3390\nserver port:i:4000\n").as_deref(), Some("pc.example:4000"));
        assert_eq!(c("full address:s:pc.example\nalternate full address:s: \n").as_deref(), Some("pc.example"));
        assert_eq!(c("full address:s:pc.example\nalternate full address:s:alt:x\n").as_deref(), Some("alt:x"));
        assert_eq!(c("full address:s: \n"), None);
    }

    #[test]
    fn entry_computer_reads_inherited_settings() {
        use directory::Value as DV;
        let mut d = directory::Directory::new();
        let g = d.add(d.root, directory::Kind::Group, "Work").unwrap();
        let pc = d.add(g, directory::Kind::Connection, "PC").unwrap();
        d.get_mut(g).unwrap().settings.insert("server port".into(), DV::Int(4000));
        d.get_mut(pc).unwrap().settings.insert("full address".into(), DV::Str("pc.example".into()));
        assert_eq!(entry_computer(&d, pc).as_deref(), Some("pc.example:4000"));
        d.get_mut(pc).unwrap().settings.insert("alternate full address".into(), DV::Str("alt.example".into()));
        assert_eq!(entry_computer(&d, pc).as_deref(), Some("alt.example:4000"));
        assert_eq!(entry_computer(&d, g), None);
    }

    #[test]
    fn an_entrys_computer_is_read_as_its_own_protocols() {
        use directory::Value as DV;
        let other = Protocol::ALL[1];
        let mut d = directory::Directory::new();
        let g = d.add(d.root, directory::Kind::Group, "Screens").unwrap();
        d.get_mut(g).unwrap().settings.insert(catalog::PROTOCOL_KEY.into(), DV::Str(other.name().into()));
        // Made new in the group: its protocol, whose usual port isn't said.
        let new = d.add_new(g, directory::Kind::Connection, "wall").unwrap();
        d.get_mut(new).unwrap().settings.insert("full address".into(), DV::Str(format!("wall.example:{}", other.default_port())));
        assert_eq!((entry_protocol(&d, new), entry_computer(&d, new).as_deref()), (other, Some("wall.example")));
        assert_eq!(entry_address(&d, new), Some(format!("{}://wall.example", other.name())));
        // One that was there keeps its own (the first), whose usual port is another.
        let old = d.add(g, directory::Kind::Connection, "pc").unwrap();
        d.get_mut(old).unwrap().settings.insert("full address".into(), DV::Str(format!("pc.example:{}", other.default_port())));
        assert_eq!(entry_protocol(&d, old), Protocol::ALL[0]);
        assert_eq!(entry_computer(&d, old), Some(format!("pc.example:{}", other.default_port())));
        assert_eq!(entry_address(&d, old), entry_computer(&d, old));
        assert_eq!((entry_protocol(&d, g), entry_address(&d, g)), (other, None));
    }

    #[test]
    fn entry_computer_keeps_the_port_in_the_address() {
        use directory::Value as DV;
        let mut d = directory::Directory::new();
        let pc = d.add(d.root, directory::Kind::Connection, "PC").unwrap();
        d.get_mut(pc).unwrap().settings.insert("full address".into(), DV::Str("127.0.0.1:33891".into()));
        assert_eq!(entry_computer(&d, pc).as_deref(), Some("127.0.0.1:33891"), "the default server port mustn't override it");
    }

    #[test]
    fn unsign_drops_the_signature() {
        let mut f = RdpFile::parse_str("full address:s:h\nsignscope:s:Full Address\nsignature:s:AAAA\n");
        unsign(&mut f);
        assert!(f.get("signature").is_none() && f.get("signscope").is_none());
        assert_eq!(computer(&f).as_deref(), Some("h"));
    }

    /// `edit` as it was: the file written out before and after every change.
    fn edit_by_text(file: &mut RdpFile, f: impl FnOnce(&mut RdpFile)) {
        let before = file.to_text();
        f(file);
        if file.to_text() != before && file.get("signature").is_some() {
            unsign(file);
        }
    }

    #[test]
    fn an_edit_drops_a_signature_only_when_the_file_changed() {
        let signed = "full address:s:h\nsignscope:s:Full Address\nsignature:s:AAAA\n";
        type Change = fn(&mut RdpFile);
        let changes: [(&str, Change); 6] = [
            ("a new value", |f| f.set("full address", rdpfile::Value::Str("other".into()))),
            ("the same value again", |f| f.set("full address", rdpfile::Value::Str("h".into()))),
            ("nothing", |_| {}),
            ("a new key", |f| f.set("audiomode", rdpfile::Value::Int(2))),
            ("the signature itself", |f| f.set("signature", rdpfile::Value::Str("BBBB".into()))),
            ("the signature removed", |f| {
                f.remove("signature");
            }),
        ];
        for start in [signed, "full address:s:h\n"] {
            for (what, change) in changes {
                let mut ours = RdpFile::parse_str(start);
                let mut theirs = RdpFile::parse_str(start);
                edit(&mut ours, change);
                edit_by_text(&mut theirs, change);
                assert_eq!(ours.to_text(), theirs.to_text(), "{what}, from {start:?}");
            }
        }
        // Unchanged, a signed file keeps its signature; changed, it loses it.
        let mut f = RdpFile::parse_str(signed);
        edit(&mut f, |_| {});
        assert!(f.get("signature").is_some());
        edit(&mut f, |f| f.set("audiomode", rdpfile::Value::Int(2)));
        assert!(f.get("signature").is_none() && f.get("signscope").is_none());
    }
}
