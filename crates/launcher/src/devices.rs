//! What the pickers offer: the monitors and USB devices `rustytsc-session
//! --list-devices` reports (the session links what reads them; this process stays
//! GTK only), and the lists the `.rdp` keys hold.

use std::path::Path;

use rdpfile::RdpFile;

/// A local monitor, with the ID `selectedmonitors` uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Monitor {
    pub id: u32,
    pub size: String,
    pub primary: bool,
    pub name: String,
}

/// A USB device, as `usbdevicestoredirect` names it (`vid:pid`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usb {
    pub id: String,
    /// Kept on this computer when every device is shared (input, storage, audio...).
    pub local: bool,
    pub name: String,
}

/// What `--list-devices` printed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Devices {
    pub monitors: Vec<Monitor>,
    pub usb: Vec<Usb>,
    /// The desktop doesn't say where the monitors are or which is the primary one: the
    /// user can (`rustytsc-session --arrange`).
    pub arrangeable: bool,
}

impl Devices {
    /// Read the listing. Lines it doesn't know are skipped.
    pub fn parse(text: &str) -> Devices {
        let mut out = Devices::default();
        for line in text.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            match f.as_slice() {
                ["monitor", id, size, primary, name] => {
                    if let Ok(id) = id.parse() {
                        out.monitors.push(Monitor { id, size: size.to_string(), primary: *primary == "primary", name: name.to_string() });
                    }
                }
                ["arrangement", who] => out.arrangeable = *who != "desktop",
                ["usb", id, local, name] if is_vid_pid(id) => out.usb.push(Usb { id: id.to_ascii_lowercase(), local: *local == "local", name: name.to_string() }),
                _ => {}
            }
        }
        out
    }

    /// Run `session --list-devices` (it connects to the display for the monitors).
    pub fn list(session: &Path) -> Result<Devices, String> {
        let out = std::process::Command::new(session).arg("--list-devices").stdin(std::process::Stdio::null()).output().map_err(|e| format!("{}: {e}", session.display()))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(err.lines().last().unwrap_or("couldn't list the devices").to_string());
        }
        Ok(Devices::parse(&String::from_utf8_lossy(&out.stdout)))
    }
}

fn is_vid_pid(s: &str) -> bool {
    let Some((v, p)) = s.split_once(':') else { return false };
    [v, p].iter().all(|h| h.len() == 4 && h.chars().all(|c| c.is_ascii_hexdigit()))
}

/// The items of a list key: `;`-separated for devices, `,` for `selectedmonitors`.
pub fn items(f: &RdpFile, key: &str) -> Vec<String> {
    let sep = separator(key);
    f.get_str(key).unwrap_or("").split(sep).map(str::trim).filter(|i| !i.is_empty()).map(str::to_string).collect()
}

/// Whether the list `key` can hold `item` as it is: not one that would be read back as
/// others (a folder `/home/me/work;old` as all of `/home/me/work`, and `old`).
pub fn can_hold(key: &str, item: &str) -> bool {
    !item.is_empty() && item.trim() == item && !item.contains(separator(key)) && !item.contains(char::is_control)
}

/// Write a list key; duplicates are kept once (in any case, but for folders: `/data/Photos`
/// and `/data/photos` are two). What the list [can't hold](can_hold) is left out.
pub fn set_items(f: &mut RdpFile, key: &str, items: &[String]) {
    let mut seen: Vec<String> = Vec::new();
    for i in items.iter().map(|i| i.trim()).filter(|i| can_hold(key, i)) {
        if !seen.iter().any(|s| if i.starts_with('/') { s == i } else { s.eq_ignore_ascii_case(i) }) {
            seen.push(i.to_string());
        }
    }
    // None chosen: no line at all (an empty one means the same and reads as a mistake).
    if seen.is_empty() {
        f.remove(key);
    } else {
        f.set_str(key, seen.join(&separator(key).to_string()));
    }
}

fn separator(key: &str) -> char {
    if key.eq_ignore_ascii_case("selectedmonitors") {
        ','
    } else {
        ';'
    }
}

/// How a list reads in a row's subtitle.
pub fn summary(key: &str, items: &[String]) -> String {
    match (key, items) {
        (_, []) if key == "selectedmonitors" => "All monitors".into(),
        (_, []) => "None".into(),
        (_, [one]) if one == "*" => "All".into(),
        _ => items.iter().map(|i| if i == "DynamicDrives" { "drives connected later" } else { i.as_str() }).collect::<Vec<_>>().join(", "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_parses_and_skips_junk() {
        let d = Devices::parse("monitor\t0\t2560x1440\tprimary\trdp-0\nmonitor\t1\t1920x1080\t-\tDELL U2720Q\nusb\t046D:0825\tshared\tLogitech Webcam C270\nusb\tzz:yy\tshared\tbad\nsomething else\n");
        assert_eq!(d.monitors.len(), 2);
        assert!(!d.arrangeable && !Devices::parse("arrangement\tdesktop\n").arrangeable);
        assert!(Devices::parse("arrangement\tguess\n").arrangeable && Devices::parse("arrangement\tuser\n").arrangeable);
        assert!(d.monitors[0].primary && !d.monitors[1].primary);
        assert_eq!(d.monitors[1].name, "DELL U2720Q");
        assert_eq!(d.usb, [Usb { id: "046d:0825".into(), local: false, name: "Logitech Webcam C270".into() }]);
    }

    #[test]
    fn a_folder_the_list_cant_hold_shares_no_other() {
        // Review 2026-12-24 R105.
        let mut f = RdpFile::new();
        let key = "drivestoredirect";
        for bad in ["/home/me/work;old", "/home/me/ends ", "/home/me/two\nlines", ""] {
            assert!(!can_hold(key, bad), "{bad:?}");
        }
        set_items(&mut f, key, &["/data/Photos".into(), "/home/me/work;old".into(), "/data/photos".into(), "/data/Photos".into(), "DynamicDrives".into(), "dynamicdrives".into()]);
        assert_eq!(items(&f, key), ["/data/Photos", "/data/photos", "DynamicDrives"]);
        assert!(can_hold(key, "/home/me/a, b") && !can_hold("selectedmonitors", "1,2"));
    }

    #[test]
    fn lists_round_trip_with_their_separator() {
        let mut f = RdpFile::parse_str("drivestoredirect:s:/data; DynamicDrives;;/data\nselectedmonitors:s:0, 2\n");
        assert_eq!(items(&f, "drivestoredirect"), ["/data", "DynamicDrives", "/data"]);
        assert_eq!(items(&f, "selectedmonitors"), ["0", "2"]);
        let drives = items(&f, "drivestoredirect");
        set_items(&mut f, "drivestoredirect", &drives);
        assert_eq!(f.get_str("drivestoredirect"), Some("/data;DynamicDrives"));
        set_items(&mut f, "selectedmonitors", &["1".into(), "0".into()]);
        assert_eq!(f.get_str("selectedmonitors"), Some("1,0"));
        set_items(&mut f, "selectedmonitors", &[]);
        assert_eq!(f.get_str("selectedmonitors"), None, "none chosen writes no line");
        assert_eq!(summary("selectedmonitors", &[]), "All monitors");
        assert_eq!(summary("drivestoredirect", &["*".into()]), "All");
        assert_eq!(summary("drivestoredirect", &["/data".into(), "DynamicDrives".into()]), "/data, drives connected later");
    }
}
