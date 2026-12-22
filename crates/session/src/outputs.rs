//! The compositor's outputs as [`layout::Output`]s, and the `/l` listing.
//!
//! IDs are given in reading order (top to bottom, then left to right, by logical
//! position), so they stay the same from run to run as long as the arrangement does.
//! These are the IDs `selectedmonitors` uses.

use layout::{Orientation, Output};
use smithay_client_toolkit::output::{OutputInfo, OutputState};
use wayland_client::protocol::wl_output::WlOutput;

/// One output and the Wayland object it came from.
#[derive(Clone)]
pub struct LocalOutput {
    pub info: Output,
    pub wl: WlOutput,
}

/// All outputs that report a current mode, with IDs in reading order. Outputs without
/// xdg-output data fall back to their `wl_output` position and pixel size over scale.
pub fn local_outputs(state: &OutputState) -> Vec<LocalOutput> {
    let mut list: Vec<LocalOutput> =
        state.outputs().filter_map(|wl| state.info(&wl).and_then(|i| convert(&i)).map(|info| LocalOutput { info, wl })).collect();
    list.sort_by_key(|o| (o.info.logical_y, o.info.logical_x));
    for (n, o) in list.iter_mut().enumerate() {
        o.info.id = n as u32;
    }
    list
}

/// The output Windows would call primary: the one at the logical origin, else the first.
/// Wayland has no notion of a primary output.
pub fn primary(list: &[LocalOutput]) -> u32 {
    list.iter().find(|o| o.info.logical_x == 0 && o.info.logical_y == 0).or(list.first()).map_or(0, |o| o.info.id)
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
/// ```
///
/// `local`: kept here when all devices are shared. Names have no tabs or control characters.
pub fn device_listing(list: &[LocalOutput], usb: &[UsbLine]) -> String {
    let flat = |s: &str| crate::prompt::clean(s, false).replace(['\t', '\n', '\r'], " ");
    let primary = primary(list);
    let mut s = String::new();
    for o in list {
        let o = &o.info;
        s += &format!("monitor\t{}\t{}x{}\t{}\t{}\n", o.id, o.pixel_width, o.pixel_height, if o.id == primary { "primary" } else { "-" }, flat(&o.name));
    }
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
    #[test]
    fn the_device_listing_has_a_line_for_each_usb_device() {
        use super::{device_listing, UsbLine};
        let usb = [
            UsbLine { vid: 0x46d, pid: 0xc52b, local: true, name: "Unifying\tReceiver".into() },
            UsbLine { vid: 0x1050, pid: 0x407, local: false, name: "YubiKey".into() },
        ];
        assert_eq!(device_listing(&[], &usb), "usb\t046d:c52b\tlocal\tUnifying?Receiver\nusb\t1050:0407\tshared\tYubiKey\n");
    }
}
