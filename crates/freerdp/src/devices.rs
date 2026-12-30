//! Cameras and USB devices from an `.rdp` file, as Linux has them.
//!
//! mstsc's values name Windows devices: `camerastoredirect` holds `*` or camera symbolic links
//! (`\\?\usb#vid_046d&pid_0825...`), `usbdevicestoredirect` holds `*`, device instance IDs
//! (`USB\VID_046D&PID_0825\...`) and device setup classes (`{GUID}`), each entry possibly
//! negated with `-`. FreeRDP would hand them to its channels as `device:<value>`, which the
//! camera channel ignores (it shares every camera for any value) and the USB channel reads only
//! for `*`, and then only for devices plugged in later. So both keys are translated here and
//! the channels are added with arguments FreeRDP understands.

/// A USB device present on this computer (from sysfs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbDevice {
    pub bus: u8,
    pub addr: u8,
    pub vid: u16,
    pub pid: u16,
    /// The device class, then every interface's class.
    pub classes: Vec<u8>,
    pub name: String,
    /// Its serial number, if it has one: what Windows ends its instance ID with.
    pub serial: Option<String>,
}

/// Classes kept local, as FreeRDP does by default (and as mstsc does, which redirects these
/// through their own channels): audio, HID, mass storage, hubs, smart cards. And wireless
/// adapters (0xE0, Bluetooth mostly), which FreeRDP would share: this computer's keyboard,
/// mouse or headset may hang on it. A file that names one by its ID still shares it.
const KEPT_LOCAL: [u8; 6] = [0x01, 0x03, 0x08, 0x09, 0x0B, 0xE0];
/// Video, also kept local while cameras go through the camera channel.
const VIDEO: u8 = 0x0E;
/// "Miscellaneous": devices combining several functions (webcams with a microphone,
/// headsets with buttons). FreeRDP's hot-plug filter looks at a device's interfaces only
/// when its class is 0 (per interface), so for these it can't see a camera or a keyboard
/// inside: devices plugged in later of this class stay local.
const MISC: u8 = 0xEF;

/// What to load for cameras and USB devices.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DevicePlan {
    /// Load the camera channel (it shares every camera Linux has).
    pub cameras: bool,
    /// The USB channel's arguments, after its name; `None` to leave it out.
    pub usb: Option<Vec<String>>,
    /// The devices there now that are shared.
    pub chosen: Vec<UsbDevice>,
    /// Devices plugged in later are shared too, but for those with one of these classes.
    pub later: Option<Vec<u8>>,
    /// One line per key, saying what is shared and what was skipped.
    pub notes: Vec<String>,
}

impl DevicePlan {
    pub fn is_empty(&self) -> bool {
        !self.cameras && self.usb.is_none() && self.notes.is_empty()
    }
}

/// Translate the file's camera and USB keys. `present` lists this computer's USB devices.
pub fn plan(file: &rdpfile::RdpFile, present: &[UsbDevice]) -> DevicePlan {
    let mut out = DevicePlan::default();
    let items = |key: &str| -> Vec<String> {
        file.get_str(key)
            .unwrap_or("")
            .split(';')
            .map(str::trim)
            .filter(|i| !i.is_empty())
            .map(str::to_string)
            .collect()
    };

    // Cameras. FreeRDP's camera channel can't pick cameras, so only `*` is honored: sharing
    // every camera for a file that names one would share more than it asked for.
    let cams = items("camerastoredirect");
    if !cams.is_empty() {
        let wanted: Vec<&String> = cams.iter().filter(|c| !c.starts_with('-')).collect();
        let excluded = cams.len() - wanted.len();
        if wanted.iter().any(|c| c.as_str() == "*") && excluded > 0 {
            // Sharing all would share the excluded ones too.
            out.notes.push("cameras: none shared; the file excludes some cameras, and every camera or none can be shared from Linux".to_string());
        } else if wanted.iter().any(|c| c.as_str() == "*") {
            out.cameras = true;
            out.notes.push("cameras: sharing all".to_string());
        } else if !wanted.is_empty() {
            out.notes.push(format!(
                "cameras: none shared; the file names Windows cameras ({}), and only * can be shared from Linux",
                wanted.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
            ));
        }
    }

    // USB devices.
    let usb = items("usbdevicestoredirect");
    if usb.is_empty() {
        return out;
    }
    let mut kept_local: Vec<u8> = KEPT_LOCAL.to_vec();
    if out.cameras {
        kept_local.push(VIDEO);
    }
    let local = |d: &UsbDevice| d.classes.iter().any(|c| kept_local.contains(c));
    let mut all = false;
    let mut chosen: Vec<&UsbDevice> = Vec::new();
    let mut excluded: Vec<(u16, u16)> = Vec::new();
    // An exclusion that can't be matched here (a Windows class): `*` then shares nothing,
    // since it could include what the file leaves out.
    let mut unmatched_exclusion = false;
    let mut skipped: Vec<String> = Vec::new();
    for item in &usb {
        if let Some(neg) = item.strip_prefix('-') {
            match vid_pid(neg) {
                Some(id) => excluded.push(id),
                None => {
                    unmatched_exclusion = true;
                    skipped.push(format!("{item} (a Windows class)"));
                }
            }
            continue;
        }
        if item == "*" {
            all = true;
            continue;
        }
        if item.starts_with('{') {
            skipped.push(format!("{item} (a Windows device class)"));
            continue;
        }
        match vid_pid(item) {
            Some((v, p)) => {
                let mut found: Vec<&UsbDevice> = present.iter().filter(|d| d.vid == v && d.pid == p).collect();
                if found.is_empty() {
                    skipped.push(format!("{v:04x}:{p:04x} (not plugged in)"));
                }
                // An instance ID names one device: of several alike, the one with its
                // serial number, or none, for sharing all would share more than was asked.
                if let (Some(instance), true) = (instance(item), found.len() > 1) {
                    let alike = found.len();
                    found.retain(|d| d.serial.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(instance)));
                    if found.len() != 1 {
                        found.clear();
                        skipped.push(format!("{v:04x}:{p:04x} ({alike} such devices are plugged in, and the file names one that can't be told from the others)"));
                    }
                }
                for d in found {
                    // A camera already goes through the camera channel; as USB too, it would
                    // be taken from Linux under it.
                    if out.cameras && d.classes.contains(&VIDEO) {
                        skipped.push(format!("{} (a camera, shared as one)", describe(d)));
                    } else {
                        chosen.push(d);
                    }
                }
            }
            None => skipped.push(format!("{item} (not a USB device)")),
        }
    }
    if all && !unmatched_exclusion {
        chosen.extend(present.iter().filter(|d| !local(d)));
    }
    chosen.retain(|d| !excluded.contains(&(d.vid, d.pid)));
    chosen.sort_by_key(|d| (d.bus, d.addr));
    chosen.dedup_by_key(|d| (d.bus, d.addr));
    // Devices plugged in later: only for `*`, and not when the file excludes some, since
    // FreeRDP's hot-plugging can't leave them out.
    let hotplug = all && excluded.is_empty() && !unmatched_exclusion;
    // Plugged in later, a device of class EF can't be looked into: it stays local.
    let mut hotplug_local = kept_local.clone();
    hotplug_local.push(MISC);

    let mut args = Vec::new();
    if !chosen.is_empty() {
        args.push("addr".to_string());
        // FreeRDP reads both numbers as hex.
        args.push(format!("dev:{}", chosen.iter().map(|d| format!("{:x}:{:x}", d.bus, d.addr)).collect::<Vec<_>>().join("#")));
    }
    if hotplug {
        args.push("auto".to_string());
        args.push(format!("filter:{}", hotplug_local.iter().map(|c| format!("{c:02x}")).collect::<Vec<_>>().join("#")));
    }
    let mut note = if chosen.is_empty() {
        "usb: no device shared now".to_string()
    } else {
        format!("usb: sharing {}", chosen.iter().map(|d| describe(d)).collect::<Vec<_>>().join(", "))
    };
    if hotplug {
        note.push_str("; devices plugged in later are shared too (keyboards, mice, sound, storage, hubs, smart cards, wireless adapters, ");
        note.push_str(if out.cameras { "cameras and devices combining several functions stay local)" } else { "and devices combining several functions stay local)" });
    } else if all && unmatched_exclusion {
        note.push_str("; * shares nothing, since the file excludes Windows classes, which can't be matched here");
    } else if all {
        note.push_str("; devices plugged in later aren't (the file excludes some)");
    }
    if !skipped.is_empty() {
        note.push_str(&format!("; skipped {}", skipped.join(", ")));
    }
    out.notes.push(note);
    if !args.is_empty() {
        out.usb = Some(args);
    }
    out.chosen = chosen.into_iter().cloned().collect();
    out.later = hotplug.then_some(hotplug_local);
    out
}

/// Whether `d` stays on this computer when every USB device is shared (audio, input,
/// storage, hubs and smart cards go through their own channels; Bluetooth is this
/// computer's own).
pub fn kept_local(d: &UsbDevice) -> bool {
    d.classes.iter().any(|c| KEPT_LOCAL.contains(c))
}

pub fn describe(d: &UsbDevice) -> String {
    if d.name.is_empty() {
        format!("{:04x}:{:04x}", d.vid, d.pid)
    } else {
        format!("{} ({:04x}:{:04x})", d.name, d.vid, d.pid)
    }
}

/// A device's own name as safe to print: its control and direction-changing characters
/// (a device could send terminal escapes) as `?`.
pub(crate) fn printable(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() || matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}') { '?' } else { c })
        .collect()
}

/// `USB\VID_046D&PID_0825\...` (any case) or `046d:0825`.
fn vid_pid(s: &str) -> Option<(u16, u16)> {
    let hex = |t: &str| (t.len() == 4).then(|| u16::from_str_radix(t, 16).ok()).flatten();
    if let Some((a, b)) = s.split_once(':') {
        if let (Some(v), Some(p)) = (hex(a), hex(b)) {
            return Some((v, p));
        }
    }
    let up = s.to_ascii_uppercase();
    let v = up.find("VID_")?;
    let p = up.find("PID_")?;
    Some((hex(up.get(v + 4..v + 8)?)?, hex(up.get(p + 4..p + 8)?)?))
}

/// The part of a device instance ID that tells one device from others alike, after
/// `USB\VID_046D&PID_0825\`: its serial number, or a number Windows made up.
fn instance(s: &str) -> Option<&str> {
    s.split('\\').nth(2).filter(|i| !i.is_empty())
}

/// This computer's USB devices, from `/sys/bus/usb/devices` (none if it can't be read).
pub fn present_usb() -> Vec<UsbDevice> {
    let root = std::path::Path::new("/sys/bus/usb/devices");
    let Ok(dir) = std::fs::read_dir(root) else { return Vec::new() };
    let read = |p: &std::path::Path, f: &str| std::fs::read_to_string(p.join(f)).ok().map(|s| s.trim().to_string());
    let mut out = Vec::new();
    for e in dir.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.contains(':') {
            continue; // an interface
        }
        let p = e.path();
        let (Some(bus), Some(addr), Some(vid), Some(pid)) = (read(&p, "busnum"), read(&p, "devnum"), read(&p, "idVendor"), read(&p, "idProduct")) else {
            continue;
        };
        let (Ok(bus), Ok(addr), Ok(vid), Ok(pid)) = (bus.parse(), addr.parse(), u16::from_str_radix(&vid, 16), u16::from_str_radix(&pid, 16)) else {
            continue;
        };
        let mut classes: Vec<u8> = read(&p, "bDeviceClass").and_then(|c| u8::from_str_radix(&c, 16).ok()).into_iter().collect();
        if let Ok(sub) = std::fs::read_dir(&p) {
            for i in sub.flatten() {
                let n = i.file_name().to_string_lossy().into_owned();
                if n.starts_with(&format!("{name}:")) {
                    if let Some(c) = read(&i.path(), "bInterfaceClass").and_then(|c| u8::from_str_radix(&c, 16).ok()) {
                        classes.push(c);
                    }
                }
            }
        }
        let label = printable(&[read(&p, "manufacturer"), read(&p, "product")].into_iter().flatten().collect::<Vec<_>>().join(" "));
        out.push(UsbDevice { bus, addr, vid, pid, classes, name: label, serial: read(&p, "serial") });
    }
    out.sort_by_key(|d| (d.bus, d.addr));
    out
}

/// The shared devices this user can't open (libusb needs write access to the device node),
/// as a line to show, or `None` if all can be opened.
pub fn unwritable(chosen: &[String], present: &[UsbDevice]) -> Option<String> {
    let mut bad = Vec::new();
    for d in present {
        if !chosen.iter().any(|a| a == &format!("{:x}:{:x}", d.bus, d.addr)) {
            continue;
        }
        let node = format!("/dev/bus/usb/{:03}/{:03}", d.bus, d.addr);
        if std::fs::OpenOptions::new().write(true).open(&node).is_err() {
            bad.push(format!("{} ({node})", describe(d)));
        }
    }
    (!bad.is_empty()).then(|| {
        format!("usb: can't open {}; give your user write access to it (a udev rule, see docs/LIVE-TESTS.md)", bad.join(", "))
    })
}

/// The `bus:addr` pairs a plan's USB arguments name.
pub fn chosen_addrs(args: &[String]) -> Vec<String> {
    args.iter()
        .find_map(|a| a.strip_prefix("dev:"))
        .map(|l| l.split('#').map(str::to_string).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(bus: u8, addr: u8, vid: u16, pid: u16, classes: &[u8], name: &str) -> UsbDevice {
        UsbDevice { bus, addr, vid, pid, classes: classes.to_vec(), name: name.into(), serial: None }
    }

    fn present() -> Vec<UsbDevice> {
        vec![
            dev(1, 1, 0x1d6b, 0x0002, &[0x09, 0x09], "Linux root hub"),
            dev(1, 2, 0x046d, 0x0825, &[0xEF, 0x0E, 0x0E, 0x01, 0x01], "Logitech Webcam"),
            dev(1, 3, 0x046d, 0xc52b, &[0x00, 0x03, 0x03], "Logitech Receiver"),
            dev(1, 12, 0x0403, 0x6001, &[0x00, 0xFF], "FTDI Serial"),
        ]
    }

    fn file(text: &str) -> rdpfile::RdpFile {
        rdpfile::RdpFile::parse_str(text)
    }

    #[test]
    fn nothing_asked_nothing_loaded() {
        assert!(plan(&file("full address:s:h\n"), &present()).is_empty());
        assert!(plan(&file("camerastoredirect:s:\nusbdevicestoredirect:s:\n"), &present()).is_empty());
    }

    /// `*` leaves this computer its Bluetooth; naming the adapter shares it.
    #[test]
    fn wireless_adapters_only_by_id() {
        let mut here = present();
        here.push(dev(1, 3, 0x0e8d, 0x0616, &[0xEF, 0xE0, 0xE0, 0xE0], "Wireless_Device"));
        assert!(kept_local(here.last().unwrap()));
        let addrs = |f: &str| chosen_addrs(&plan(&file(f), &here).usb.unwrap());
        assert_eq!(addrs("usbdevicestoredirect:s:*\n"), chosen_addrs(&plan(&file("usbdevicestoredirect:s:*\n"), &present()).usb.unwrap()));
        assert_eq!(addrs("usbdevicestoredirect:s:0e8d:0616\n"), ["1:3"]);
    }

    #[test]
    fn cameras_only_for_star() {
        let p = plan(&file("camerastoredirect:s:*\n"), &[]);
        assert!(p.cameras);
        assert_eq!(p.notes, ["cameras: sharing all"]);
        let p = plan(&file("camerastoredirect:s:*;-\\\\?\\usb#vid_046d&pid_0825\n"), &[]);
        assert!(!p.cameras, "all would include the excluded one");
        assert!(p.notes[0].starts_with("cameras: none shared; the file excludes"));
        let p = plan(&file("camerastoredirect:s:\\\\?\\usb#vid_046d&pid_0825&mi_00#7&1\n"), &[]);
        assert!(!p.cameras, "FreeRDP can't pick one camera, so none rather than all");
        assert!(p.notes[0].starts_with("cameras: none shared"));
    }

    #[test]
    fn usb_star_shares_present_devices_and_hotplug_but_keeps_input_local() {
        let p = plan(&file("usbdevicestoredirect:s:*\n"), &present());
        // The webcam (video and audio interfaces) stays local by its audio class.
        assert_eq!(p.usb.as_deref().unwrap(), ["addr", "dev:1:c", "auto", "filter:01#03#08#09#0b#e0#ef"]);
        assert!(p.notes[0].starts_with("usb: sharing FTDI Serial (0403:6001); devices plugged in later"), "{}", p.notes[0]);
    }

    #[test]
    fn with_cameras_on_video_devices_stay_local() {
        let mut list = present();
        list.push(dev(2, 4, 0x0c45, 0x6366, &[0xEF, 0x0E, 0x0E], "USB Camera"));
        let p = plan(&file("usbdevicestoredirect:s:*\n"), &list);
        assert_eq!(p.usb.as_ref().unwrap()[1], "dev:1:c#2:4", "a camera alone is shared as USB");
        let p = plan(&file("camerastoredirect:s:*\nusbdevicestoredirect:s:*\n"), &list);
        assert_eq!(p.usb.as_deref().unwrap(), ["addr", "dev:1:c", "auto", "filter:01#03#08#09#0b#e0#0e#ef"]);
        // Named explicitly while cameras are shared: kept as a camera.
        let p = plan(&file("camerastoredirect:s:*\nusbdevicestoredirect:s:0c45:6366\n"), &list);
        assert_eq!(p.usb, None);
        assert!(p.notes[1].contains("USB Camera (0c45:6366) (a camera, shared as one)"), "{}", p.notes[1]);
    }

    #[test]
    fn instance_ids_pick_devices_by_vendor_and_product() {
        let p = plan(&file("usbdevicestoredirect:s:USB\\VID_046D&PID_C52B\\5&2;USB\\VID_1234&PID_5678\\1\n"), &present());
        // Named explicitly, so even a class kept local by `*` is shared; nothing plugged in later.
        assert_eq!(p.usb.as_deref().unwrap(), ["addr", "dev:1:3"]);
        assert!(p.notes[0].contains("skipped 1234:5678 (not plugged in)"), "{}", p.notes[0]);
        let p = plan(&file("usbdevicestoredirect:s:0403:6001\n"), &present());
        assert_eq!(p.usb.as_deref().unwrap(), ["addr", "dev:1:c"]);
    }

    #[test]
    fn an_instance_id_shares_one_device_of_several_alike() {
        let alike = |a: &str, b: &str| {
            let mut list = present();
            list.push(dev(2, 5, 0x0403, 0x6001, &[0x00, 0xFF], "FTDI Serial"));
            list[3].serial = Some(a.into());
            list[4].serial = Some(b.into());
            list
        };
        let named = file("usbdevicestoredirect:s:USB\\VID_0403&PID_6001\\A1B2C3\n");
        let p = plan(&named, &alike("FFFF", "a1b2c3"));
        assert_eq!(p.usb.as_deref().unwrap(), ["addr", "dev:2:5"]);
        // Neither has that serial number, or both do.
        for list in [alike("FFFF", "EEEE"), alike("A1B2C3", "A1B2C3")] {
            let p = plan(&named, &list);
            assert_eq!(p.usb, None);
            assert!(p.notes[0].contains("skipped 0403:6001 (2 such devices are plugged in"), "{}", p.notes[0]);
        }
        // Without an instance the file names every device of the kind.
        let p = plan(&file("usbdevicestoredirect:s:0403:6001\n"), &alike("FFFF", "EEEE"));
        assert_eq!(p.usb.as_deref().unwrap(), ["addr", "dev:1:c#2:5"]);
    }

    #[test]
    fn exclusions_turn_off_hotplug() {
        let p = plan(&file("usbdevicestoredirect:s:*;-USB\\VID_0403&PID_6001\n"), &present());
        assert_eq!(p.usb, None);
        assert_eq!(p.notes, ["usb: no device shared now; devices plugged in later aren't (the file excludes some)"]);
    }

    #[test]
    fn an_excluded_windows_class_stops_star() {
        let p = plan(&file("usbdevicestoredirect:s:*;-{4d36e967-e325-11ce-bfc1-08002be10318};0403:6001\n"), &present());
        // Only the device named outright; nothing for `*`, now or later.
        assert_eq!(p.usb.as_deref().unwrap(), ["addr", "dev:1:c"]);
        assert!(p.notes[0].contains("* shares nothing"), "{}", p.notes[0]);
    }

    #[test]
    fn device_names_are_printable() {
        assert_eq!(printable("Evil\u{1b}]0;x\u{7}\u{202E}Cam"), "Evil?]0;x??Cam");
    }

    #[test]
    fn windows_classes_are_skipped() {
        let p = plan(&file("usbdevicestoredirect:s:{36fc9e60-c465-11cf-8056-444553540000}\n"), &present());
        assert_eq!(p.usb, None);
        assert!(p.notes[0].contains("(a Windows device class)"));
    }

    #[test]
    fn reads_vendor_and_product() {
        assert_eq!(vid_pid("USB\\VID_046D&PID_0825\\5&2a"), Some((0x046d, 0x0825)));
        assert_eq!(vid_pid("usb\\vid_046d&pid_0825"), Some((0x046d, 0x0825)));
        assert_eq!(vid_pid("046d:0825"), Some((0x046d, 0x0825)));
        assert_eq!(vid_pid("{36fc9e60-c465-11cf-8056-444553540000}"), None);
        assert_eq!(chosen_addrs(&["addr".into(), "dev:1:c#2:4".into()]), ["1:c", "2:4"]);
    }
}
