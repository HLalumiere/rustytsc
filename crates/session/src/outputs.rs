//! The compositor's outputs as [`layout::Output`]s, and the `/l` listing.
//!
//! IDs are given in reading order (top to bottom, then left to right, by logical
//! position), so they stay the same from run to run as long as the arrangement does.
//! These are the IDs `selectedmonitors` uses.
//!
//! Wayland itself doesn't say which monitor is the primary one (GNOME and KDE Plasma each
//! have a way of their own), and a compositor may leave out where they are. What can't be found out ([`Source`]) the user is asked once for
//! ([`crate::arrange`]).

use gio::glib::Variant;
use layout::{Orientation, Output};
use smithay_client_toolkit::output::{OutputInfo, OutputState};
use wayland_client::protocol::wl_output::WlOutput;

mod kde;

/// One output and the Wayland object it came from.
#[derive(Clone)]
pub struct LocalOutput {
    pub info: Output,
    pub wl: WlOutput,
    /// Its place as the compositor gives it (`info` has the user's, where they said it),
    /// and whether it comes from xdg-output, made to tell it.
    pub reported: Reported,
    /// What the compositor calls it (`AOC 27"`), if anything.
    pub model: String,
}

/// See [`LocalOutput::reported`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reported {
    pub x: i32,
    pub y: i32,
    pub xdg: bool,
}

/// All outputs that report a current mode, with IDs in reading order. Outputs without
/// xdg-output data fall back to their `wl_output` position and pixel size over scale.
pub fn local_outputs(state: &OutputState) -> Vec<LocalOutput> {
    let mut list: Vec<LocalOutput> =
        state.outputs().filter_map(|wl| state.info(&wl).and_then(|i| local(&i, wl))).collect();
    list.sort_by_key(|o| (o.info.logical_y, o.info.logical_x));
    for (n, o) in list.iter_mut().enumerate() {
        o.info.id = n as u32;
    }
    // (After the IDs, which files keep: they don't change with the user's answer.)
    if unplaced(&list) {
        if let Some(places) = crate::arrange::said(&list).and_then(|a| a.places) {
            for (o, (x, y)) in list.iter_mut().zip(places) {
                (o.info.logical_x, o.info.logical_y) = (x, y);
            }
        }
    }
    list
}

fn local(i: &OutputInfo, wl: WlOutput) -> Option<LocalOutput> {
    let info = convert(i)?;
    let reported = Reported { x: info.logical_x, y: info.logical_y, xdg: i.logical_position.is_some() };
    let model = i.description.clone().filter(|d| *d != info.name).unwrap_or_default();
    Some(LocalOutput { info, wl, reported, model })
}

/// Where the arrangement in use comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The desktop says all of it (or there is one monitor).
    Desktop,
    /// The user said what the desktop doesn't.
    User,
    /// Nobody did.
    Guess,
}

/// See [`Source`].
pub fn source(list: &[LocalOutput]) -> Source {
    let d = doubt(list);
    if !d.places && !d.primary {
        Source::Desktop
    } else if crate::arrange::said(list).is_some() {
        Source::User
    } else {
        Source::Guess
    }
}

/// What the desktop doesn't say of its monitors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Doubt {
    pub places: bool,
    pub primary: bool,
}

pub fn doubt(list: &[LocalOutput]) -> Doubt {
    let places = unplaced(list);
    // Mirrors show one desktop: which of them is primary makes no difference.
    let several = places || list.iter().any(|o| (o.reported.x, o.reported.y) != (list[0].reported.x, list[0].reported.y));
    Doubt { places, primary: several && known_primary(list).is_none() }
}

/// Whether the places the compositor gives can't be right: monitors over each other,
/// other than as mirrors (all of them at 0,0, from one that doesn't tell).
fn unplaced(list: &[LocalOutput]) -> bool {
    let reported: Vec<(Output, bool)> = list.iter().map(|o| (Output { logical_x: o.reported.x, logical_y: o.reported.y, ..o.info.clone() }, o.reported.xdg)).collect();
    cant_be(&reported)
}

/// See [`unplaced`]; the flag: xdg-output's place.
fn cant_be(list: &[(Output, bool)]) -> bool {
    let mirrors = |a: &Output, b: &Output| (a.logical_x, a.logical_y, a.logical_width, a.logical_height) == (b.logical_x, b.logical_y, b.logical_width, b.logical_height);
    list.iter().enumerate().any(|(i, (a, a_xdg))| list[..i].iter().any(|(b, b_xdg)| layout::overlap(a, b) && !(*a_xdg && *b_xdg && mirrors(a, b))))
}

/// The output Windows would call primary: the desktop's own primary one where it says
/// which (Wayland itself has no notion of it), else the one the user said, else a guess:
/// the one at the logical origin, or the first. Asked each time: it can change without
/// any output changing.
pub fn primary(list: &[LocalOutput]) -> u32 {
    if list.len() < 2 {
        return guess_primary(list.iter().map(|o| &o.info));
    }
    known_primary(list).or_else(|| crate::arrange::said(list).map(|a| a.primary)).unwrap_or_else(|| guess_primary(list.iter().map(|o| &o.info)))
}

/// The primary output, where the desktop says which.
fn known_primary(list: &[LocalOutput]) -> Option<u32> {
    let id = |name: &str| list.iter().find(|o| o.info.name == name).map(|o| o.info.id);
    if let Some(named) = gnome_primary().and_then(|n| id(&n)) {
        return Some(named);
    }
    if let Some(first) = kde::primary().and_then(|n| id(&n)) {
        return Some(first);
    }
    // GNOME, out of reach (the Flatpak's sandbox): the arrangement it saved.
    if std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.split(':').any(|d| d == "GNOME")) {
        let here: Vec<(&str, i32, i32)> = list.iter().map(|o| (o.info.name.as_str(), o.reported.x, o.reported.y)).collect();
        if let Some(saved) = gnome_saved().and_then(|xml| saved_primary(&xml, &here)).and_then(|n| id(&n)) {
            return Some(saved);
        }
    }
    // WSLg keeps Windows' coordinates, whose origin is the primary monitor's corner.
    list.iter().find(|o| (o.reported.x, o.reported.y) == (0, 0) && promptproto::is_wslg()).map(|o| o.info.id)
}

fn guess_primary<'a>(list: impl Iterator<Item = &'a Output> + Clone) -> u32 {
    let mut all = list.clone();
    list.clone().find(|o| o.logical_x == 0 && o.logical_y == 0).or_else(|| all.next()).map_or(0, |o| o.id)
}

/// GNOME's `monitors.xml`. In the Flatpak, `XDG_CONFIG_HOME` is the app's own folder:
/// the user's is in the home folder, which the sandbox sees.
fn gnome_saved() -> Option<String> {
    let sandboxed = std::path::Path::new("/.flatpak-info").exists();
    let folder = rdpfile::folders::xdg(if sandboxed { "HOST_XDG_CONFIG_HOME" } else { "XDG_CONFIG_HOME" }, ".config")?;
    let path = folder.join("monitors.xml");
    // (It holds a few kilobytes for each arrangement it knows.)
    (std::fs::metadata(&path).ok()?.len() < 4 << 20).then(|| std::fs::read_to_string(&path).ok())?
}

/// The primary monitor's connector in the arrangement of `monitors.xml` that has exactly
/// the monitors that are `here` (connector, x, y), where they are. `None` without one,
/// or when two of them disagree.
fn saved_primary(xml: &str, here: &[(&str, i32, i32)]) -> Option<String> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut path: Vec<Vec<u8>> = Vec::new();
    // The arrangement being read: its monitors, and the logical monitor being read.
    let (mut monitors, mut primary): (Vec<(String, i32, i32)>, Option<String>) = Default::default();
    let (mut x, mut y, mut is_primary, mut connectors): (i32, i32, bool, Vec<String>) = Default::default();
    let mut found: Option<String> = None;
    loop {
        match reader.read_event().ok()? {
            Event::Start(e) => {
                match e.name().as_ref() {
                    b"configuration" => (monitors, primary) = Default::default(),
                    b"logicalmonitor" => (x, y, is_primary, connectors) = Default::default(),
                    _ => {}
                }
                path.push(e.name().as_ref().to_vec());
            }
            Event::Text(t) => {
                let text = t.decode().ok()?;
                let text = text.trim();
                let parent = path.len().checked_sub(2).map(|i| path[i].as_slice());
                match (parent, path.last().map(Vec::as_slice)) {
                    (Some(b"logicalmonitor"), Some(b"x")) => x = text.parse().ok()?,
                    (Some(b"logicalmonitor"), Some(b"y")) => y = text.parse().ok()?,
                    (Some(b"logicalmonitor"), Some(b"primary")) => is_primary = text == "yes",
                    // (Not a disabled monitor's, which is in no logical one.)
                    (Some(b"monitorspec"), Some(b"connector")) if path.iter().any(|p| p == b"logicalmonitor") => connectors.push(text.to_string()),
                    _ => {}
                }
            }
            Event::End(e) => {
                path.pop();
                match e.name().as_ref() {
                    b"logicalmonitor" => {
                        if is_primary {
                            primary = connectors.first().cloned();
                        }
                        monitors.extend(connectors.drain(..).map(|c| (c, x, y)));
                    }
                    b"configuration" => {
                        let same = monitors.len() == here.len() && here.iter().all(|h| monitors.iter().any(|(c, x, y)| (c.as_str(), *x, *y) == *h));
                        if let (true, Some(p)) = (same, primary.take()) {
                            if found.as_ref().is_some_and(|f| *f != p) {
                                return None;
                            }
                            found = Some(p);
                        }
                    }
                    _ => {}
                }
            }
            Event::Eof => return found,
            _ => {}
        }
    }
}

/// The connector (such as `DP-1`, `wl_output`'s name for it too) of the monitor GNOME's
/// settings call primary. `None` elsewhere: Mutter isn't on the bus, and isn't started.
fn gnome_primary() -> Option<String> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
    let state = bus
        .call_sync(
            Some("org.gnome.Mutter.DisplayConfig"),
            "/org/gnome/Mutter/DisplayConfig",
            "org.gnome.Mutter.DisplayConfig",
            "GetCurrentState",
            None,
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            500,
            gio::Cancellable::NONE,
        )
        .ok()?;
    primary_connector(&state)
}

/// The primary logical monitor's first connector in GetCurrentState's answer: (serial,
/// monitors, logical monitors, properties), a logical monitor being (x, y, scale,
/// transform, primary, [(connector, vendor, product, serial)], properties).
fn primary_connector(state: &Variant) -> Option<String> {
    let logical = state.try_child_value(2)?;
    let primary = (0..logical.n_children()).map(|i| logical.child_value(i)).find(|m| m.try_child_value(4).and_then(|p| p.get::<bool>()) == Some(true))?;
    primary.try_child_value(5)?.try_child_value(0)?.try_child_value(0)?.get::<String>()
}

/// Convert sctk's output info; `None` without a usable mode.
fn convert(i: &OutputInfo) -> Option<Output> {
    let mode = i.modes.iter().find(|m| m.current).or(i.modes.first())?;
    let orientation = Orientation::from_wl_transform(u32::from(i.transform));
    let (mut pw, mut ph) = mode.dimensions;
    if matches!(orientation, Orientation::Portrait | Orientation::PortraitFlipped) {
        std::mem::swap(&mut pw, &mut ph);
    }
    if pw <= 0 || ph <= 0 {
        return None;
    }
    let int_scale = i.scale_factor.max(1);
    let (lx, ly) = i.logical_position.unwrap_or(i.location);
    let (lw, lh) = i.logical_size.filter(|&(w, h)| w > 0 && h > 0).unwrap_or((pw / int_scale, ph / int_scale));
    Some(Output {
        id: 0,
        name: i.name.clone().or_else(|| i.description.clone()).unwrap_or_default(),
        logical_x: lx,
        logical_y: ly,
        logical_width: lw,
        logical_height: lh,
        pixel_width: pw,
        pixel_height: ph,
        // The fractional scale, as the compositor's logical size implies it.
        scale: f64::from(pw) / f64::from(lw),
        physical_width_mm: i.physical_size.0.max(0) as u32,
        physical_height_mm: i.physical_size.1.max(0) as u32,
        orientation,
    })
}

/// A USB device for [`device_listing`]: what a module that shares them found here.
pub struct UsbLine {
    pub vid: u16,
    pub pid: u16,
    /// Kept here when all devices are shared.
    pub local: bool,
    pub name: String,
}

/// What `--list-devices` prints for the dialog's pickers: one line per monitor, then one per
/// USB device, tab-separated:
///
/// ```text
/// monitor  ID  WIDTHxHEIGHT  primary|-  NAME
/// usb      VID:PID  local|shared  NAME
/// arrangement  desktop|user|guess
/// ```
///
/// `arrangement`: who says where the monitors are and which is primary ([`Source`]).
/// `local`: kept here when all devices are shared. Names have no tabs or control characters.
pub fn device_listing(list: &[LocalOutput], usb: &[UsbLine]) -> String {
    let flat = |s: &str| crate::prompt::clean(s, false).replace(['\t', '\n', '\r'], " ");
    let primary = primary(list);
    let mut s = String::new();
    for o in list {
        let o = &o.info;
        s += &format!("monitor\t{}\t{}x{}\t{}\t{}\n", o.id, o.pixel_width, o.pixel_height, if o.id == primary { "primary" } else { "-" }, flat(&o.name));
    }
    let said = match source(list) {
        Source::Desktop => "desktop",
        Source::User => "user",
        Source::Guess => "guess",
    };
    s += &format!("arrangement\t{said}\n");
    for d in usb {
        let local = if d.local { "local" } else { "shared" };
        s += &format!("usb\t{:04x}:{:04x}\t{local}\t{}\n", d.vid, d.pid, flat(&d.name));
    }
    s
}

/// The `/l` text: one line per output with its ID, pixel size, position and scale.
pub fn listing(list: &[LocalOutput]) -> String {
    if list.is_empty() {
        return "no outputs found".into();
    }
    let primary = primary(list);
    let mut s = String::new();
    for o in list {
        let o = &o.info;
        s += &format!(
            "{}: {}x{} at {},{} (logical {}x{}, scale {:.2}){} {}\n",
            o.id,
            o.pixel_width,
            o.pixel_height,
            o.logical_x,
            o.logical_y,
            o.logical_width,
            o.logical_height,
            o.scale,
            if o.id == primary { " primary" } else { "" },
            crate::prompt::clean(&o.name, false),
        );
    }
    s
}

#[cfg(test)]
mod tests {
    use super::{cant_be, guess_primary, primary_connector, saved_primary, Output, Variant};

    fn at(id: u32, name: &str, x: i32, y: i32) -> Output {
        Output {
            id,
            name: name.into(),
            logical_x: x,
            logical_y: y,
            logical_width: 1920,
            logical_height: 1080,
            pixel_width: 1920,
            pixel_height: 1080,
            scale: 1.0,
            physical_width_mm: 0,
            physical_height_mm: 0,
            orientation: super::Orientation::Landscape,
        }
    }

    #[test]
    fn the_guess_is_the_screen_at_the_origin() {
        let list = [at(0, "A", -1920, 0), at(1, "B", 0, 0)];
        assert_eq!(guess_primary(list.iter()), 1);
        // Nothing at 0,0: a screen higher than another, one further left.
        assert_eq!(guess_primary([at(0, "HDMI-1", 720, 0), at(1, "DP-2", 0, 735)].iter()), 0);
        assert_eq!(guess_primary([].iter()), 0);
    }

    #[test]
    fn places_that_cant_be_are_seen() {
        let xdg = |v: Vec<Output>| v.into_iter().map(|o| (o, true)).collect::<Vec<_>>();
        // Side by side, with a gap, and mirrored: all as told.
        assert!(!cant_be(&xdg(vec![at(0, "A", 0, 0), at(1, "B", 1920, 0), at(2, "C", 5000, 0)])));
        assert!(!cant_be(&xdg(vec![at(0, "A", 0, 0), at(1, "B", 0, 0)])));
        // Partly over each other, or one place for all without xdg-output.
        assert!(cant_be(&xdg(vec![at(0, "A", 0, 0), at(1, "B", 900, 0)])));
        assert!(cant_be(&[(at(0, "A", 0, 0), false), (at(1, "B", 0, 0), false)]));
        let small = Output { logical_width: 1280, ..at(1, "B", 0, 0) };
        assert!(cant_be(&xdg(vec![at(0, "A", 0, 0), small])));
        assert!(!cant_be(&[]) && !cant_be(&[(at(0, "A", 0, 0), false)]));
    }

    #[test]
    fn gnomes_saved_arrangement_names_the_primary() {
        let logical = |c: &str, x: i32, primary: bool| {
            let primary = if primary { "<primary>yes</primary>" } else { "" };
            format!("<logicalmonitor><x>{x}</x><y>0</y><scale>1</scale>{primary}<monitor><monitorspec><connector>{c}</connector><vendor>A&amp;B</vendor></monitorspec><mode><width>1920</width></mode></monitor></logicalmonitor>")
        };
        let config = |inner: String| format!("<configuration>\n  {inner}<disabled><monitorspec><connector>DP-9</connector></monitorspec></disabled></configuration>");
        let two = config(logical("DP-2", 0, false) + &logical("DP-1", 1920, true));
        let other = config(logical("DP-1", 0, true) + &logical("DP-2", 1920, false));
        let one = config(logical("DP-2", 0, true));
        let xml = |c: &[&String]| format!("<monitors version=\"2\">{}</monitors>", c.iter().map(|c| c.as_str()).collect::<String>());
        let here = [("DP-1", 1920, 0), ("DP-2", 0, 0)];
        assert_eq!(saved_primary(&xml(&[&one, &other, &two]), &here).as_deref(), Some("DP-1"));
        // Not these monitors, not these places, or none saved.
        assert_eq!(saved_primary(&xml(&[&one, &other]), &here), None);
        assert_eq!(saved_primary(&xml(&[]), &here), None);
        // The same places twice, with another primary each: nothing is said.
        let twice = config(logical("DP-2", 0, true) + &logical("DP-1", 1920, false));
        assert_eq!(saved_primary(&xml(&[&two, &twice]), &here), None);
        assert_eq!(saved_primary("<monitors><configuration>", &here), None);
        assert_eq!(saved_primary("not xml", &here), None);
    }

    #[test]
    fn mutters_answer_names_the_primary() {
        let ty = gio::glib::VariantTy::new("(ua((ssss)a(siiddada{sv})a{sv})a(iiduba(ssss)a{sv})a{sv})").unwrap();
        let read = |s: &str| primary_connector(&Variant::parse(Some(ty), s).unwrap());
        let two = "(1, [], [(0, 735, 1.0, 0, false, [('DP-2', 'YMH', 'RX', '0')], {}), (4560, 367, 1.0, 0, true, [('DP-1', 'AOC', 'Q27', '1')], {})], {})";
        assert_eq!(read(two).as_deref(), Some("DP-1"));
        assert_eq!(read("(1, [], [], {})"), None);
        // Another shape than expected is no answer, not a crash.
        assert_eq!(primary_connector(&Variant::parse(None, "('x',)").unwrap()), None);
    }

    #[test]
    fn the_device_listing_has_a_line_for_each_usb_device() {
        use super::{device_listing, UsbLine};
        let usb = [
            UsbLine { vid: 0x46d, pid: 0xc52b, local: true, name: "Unifying\tReceiver".into() },
            UsbLine { vid: 0x1050, pid: 0x407, local: false, name: "YubiKey".into() },
        ];
        assert_eq!(device_listing(&[], &usb), "arrangement\tdesktop\nusb\t046d:c52b\tlocal\tUnifying?Receiver\nusb\t1050:0407\tshared\tYubiKey\n");
    }
}
