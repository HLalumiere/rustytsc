//! USB devices of this computer's, handed to the machine by the library: it takes them from
//! this system, by a helper that asks the desktop's own rules where a user may not, and
//! gives them back at the end. Which ones, the session says.

use std::ffi::CStr;

use glib::translate::{from_glib_full, from_glib_none, ToGlibPtr};
use glib::Object;
use spice_sys::{Library, Pointer};

/// The maker, the name, the IDs, the bus and the address (each of them has to be printed).
const FORMAT: &CStr = c"%s\n%s\n%s\n%d\n%d";

/// A device as the library has it.
#[derive(Clone)]
pub struct Device {
    boxed: glib::Value,
    /// (The library's emulated devices say 65535: no bus of this computer's.)
    pub bus: u16,
    pub address: u8,
}

/// Where a device is plugged in, from its description.
fn place(description: &str) -> Option<(u16, u8)> {
    let mut parts = description.rsplit('\n');
    let address = parts.next()?.parse().ok()?;
    Some((parts.next()?.parse().ok()?, address))
}

impl Device {
    /// The device in a signal's value.
    pub fn of(library: &Library, value: &glib::Value) -> Option<Self> {
        // SAFETY: a boxed value, as asked first; the library's own device, which `value`
        // holds, and a string of the caller's.
        let description = unsafe {
            if !value.type_().is_a(glib::Type::BOXED) {
                return None;
            }
            let device = glib::gobject_ffi::g_value_get_boxed(value.to_glib_none().0);
            if device.is_null() {
                return None;
            }
            let s = (library.usb_description)(device, FORMAT.as_ptr());
            let text = spice_sys::text(s);
            glib::ffi::g_free(s.cast());
            text
        };
        let (bus, address) = place(&description)?;
        Some(Self { boxed: value.clone(), bus, address })
    }

    fn pointer(&self) -> Pointer {
        // SAFETY: a boxed value, seen in `of`.
        unsafe { glib::gobject_ffi::g_value_get_boxed(self.boxed.to_glib_none().0) }
    }
}

/// The session's USB devices; why there can be none.
pub fn manager(library: &Library, session: &Object) -> Result<Object, String> {
    let mut error = std::ptr::null_mut();
    // SAFETY: our session, on its thread. The manager is the session's: a reference of ours.
    unsafe {
        let manager = (library.usb_manager)(session.to_glib_none().0, &mut error);
        if !error.is_null() {
            return Err(from_glib_full::<_, glib::Error>(error).to_string());
        }
        if manager.is_null() {
            return Err("the library has no support for them".into());
        }
        Ok(from_glib_none(manager))
    }
}

/// The devices plugged in now.
pub fn devices(library: &Library, manager: &Object) -> Vec<Device> {
    // SAFETY: the manager's own type of device, registered since it exists; the array and
    // its references are ours, each device copied into a value before they go.
    unsafe {
        let all = (library.usb_devices)(manager.to_glib_none().0);
        if all.is_null() {
            return Vec::new();
        }
        let kind: glib::Type = glib::translate::from_glib((library.usb_device_type)());
        let found = (0..(*all).len as usize)
            .filter_map(|i| {
                let value = glib::Value::from_type(kind);
                glib::gobject_ffi::g_value_set_boxed(value.to_glib_none().0.cast_mut(), (*(*all).pdata.add(i)).cast_const());
                Device::of(library, &value)
            })
            .collect();
        glib::ffi::g_ptr_array_unref(all);
        found
    }
}

/// Hand `device` to the machine; `done` hears whether it worked, on this thread.
pub fn connect(library: &'static Library, manager: &Object, device: &Device, done: impl FnOnce(Result<(), String>) + 'static) {
    struct Waiting(&'static Library, Box<dyn FnOnce(Result<(), String>)>);
    unsafe extern "C" fn came(manager: *mut glib::gobject_ffi::GObject, result: *mut gio::ffi::GAsyncResult, data: Pointer) {
        // SAFETY: the box given with this call, which the library makes once.
        let waiting = unsafe { Box::from_raw(data.cast::<Waiting>()) };
        let mut error = std::ptr::null_mut();
        // SAFETY: the callback's own arguments.
        let worked = unsafe { (waiting.0.usb_connected)(manager, result, &mut error) } != 0;
        // SAFETY: an error is ours to free.
        let why = (!error.is_null()).then(|| unsafe { from_glib_full::<_, glib::Error>(error) }.to_string());
        let how = if worked { Ok(()) } else { Err(why.unwrap_or_else(|| "it didn't say why".into())) };
        // (Nothing may unwind into the library.)
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (waiting.1)(how)));
    }
    let data = Box::into_raw(Box::new(Waiting(library, Box::new(done))));
    // SAFETY: the manager and one of its devices, both held by the caller; the library
    // copies the device, and gives `data` back to `came`.
    unsafe { (library.usb_connect)(manager.to_glib_none().0, device.pointer(), std::ptr::null_mut(), Some(came), data.cast()) };
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// An emulated CD of the library's, at bus 65535: a device that takes nothing from
    /// this computer.
    pub fn emulate(manager: &Object, image: &str) {
        let image = std::ffi::CString::new(image).unwrap();
        let mut error: *mut glib::ffi::GError = std::ptr::null_mut();
        // SAFETY: the library as loaded already; its header's signature.
        unsafe {
            let library = libloading::Library::new("libspice-client-glib-2.0.so.8").unwrap();
            let make = library
                .get::<unsafe extern "C" fn(*mut glib::gobject_ffi::GObject, *const std::ffi::c_char, *mut *mut glib::ffi::GError) -> i32>(b"spice_usb_device_manager_create_shared_cd_device\0")
                .unwrap();
            assert!(make(manager.to_glib_none().0, image.as_ptr(), &mut error) != 0);
        }
    }

    #[test]
    fn a_devices_place_is_read_from_the_end() {
        assert_eq!(place("Maker\nName\n[1234:5678]\n3\n12"), Some((3, 12)));
        // A device names itself as it likes.
        assert_eq!(place("9\n9\nName\n1\n2\n[1234:5678]\n3\n12"), Some((3, 12)));
        for bad in ["", "12", "Maker\nName\n[1234:5678]\n3\n1200", "a\nb"] {
            assert_eq!(place(bad), None, "{bad}");
        }
    }
}
