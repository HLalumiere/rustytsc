//! FreeRDP finds channel add-ins (and rdpsnd's devices) by name through an add-in
//! provider. Ours puts our own in front of FreeRDP's static table: the `rustytsc` rdpsnd
//! device ([`crate::audio`]) and the mouse cursor channel ([`crate::mousecursor`]), which
//! FreeRDP has no client for. Every other lookup goes through unchanged.

use std::ffi::{c_char, CStr};

use crate::sys;

/// Put our provider in front (it replaces any earlier one, so calling again is harmless).
///
/// # Safety
/// Before the channels load (pre-connect).
pub(crate) unsafe fn register() {
    sys::freerdp_register_addin_provider(Some(provider), 0);
}

/// FreeRDP's add-in lookup with ours in front.
unsafe extern "C" fn provider(name: *const c_char, subsystem: *const c_char, ty: *const c_char, flags: u32) -> sys::PVIRTUALCHANNELENTRY {
    let is = |p: *const c_char, s: &CStr| !p.is_null() && CStr::from_ptr(p) == s;
    if is(name, c"rdpsnd") && is(subsystem, crate::audio::DEVICE) {
        // FreeRDP casts the generic entry back to the rdpsnd device entry type.
        type DeviceEntry = unsafe extern "C" fn(sys::PFREERDP_RDPSND_DEVICE_ENTRY_POINTS) -> u32;
        let entry: DeviceEntry = crate::audio::device_entry;
        return std::mem::transmute::<Option<DeviceEntry>, sys::PVIRTUALCHANNELENTRY>(Some(entry));
    }
    if is(name, crate::mousecursor::ADDIN) && subsystem.is_null() && flags & sys::FREERDP_ADDIN_CHANNEL_DYNAMIC != 0 {
        // drdynvc casts it back to a dynamic channel's entry.
        type DvcEntry = unsafe extern "C" fn(*mut sys::IDRDYNVC_ENTRY_POINTS) -> u32;
        let entry: DvcEntry = crate::mousecursor::entry;
        return std::mem::transmute::<Option<DvcEntry>, sys::PVIRTUALCHANNELENTRY>(Some(entry));
    }
    sys::freerdp_channels_load_static_addin_entry(name, subsystem, ty, flags)
}
