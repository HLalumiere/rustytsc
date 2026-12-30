//! Raw bindings to spice-client-glib (spice-gtk's half without GTK, LGPL-2.1).
//!
//! The library is loaded at run time, as libsecret is: rustytsc starts without it, and
//! only a SPICE connection says that it is missing. So nothing of it is needed to build
//! either, and what is used of it is declared here by hand.
//!
//! Most of its interface is GObject's own (properties and signals, which `glib` reaches
//! by name, checking their types as it goes). Only what has no such form is a function
//! here. The signatures and values are those of spice-gtk 0.42's `channel-display.h`,
//! `channel-inputs.h`, `channel-playback.h`, `channel-record.h` and `spice-session.c`, and spice-protocol's `enums.h`; the library
//! has kept its ABI (`libspice-client-glib-2.0.so.8`) since 2012.

use std::ffi::{c_char, c_int, c_uint, c_void, CStr};
use std::sync::OnceLock;

use glib::gobject_ffi::GObject;

/// The library's file, by the name of its ABI.
pub const SONAME: &str = "libspice-client-glib-2.0.so.8";

/// `SpiceChannelEvent`: what a channel's `channel-event` signal says.
pub mod event {
    pub const OPENED: i32 = 10;
    pub const SWITCHING: i32 = 11;
    pub const CLOSED: i32 = 12;
    pub const ERROR_CONNECT: i32 = 20;
    pub const ERROR_TLS: i32 = 21;
    pub const ERROR_LINK: i32 = 22;
    pub const ERROR_AUTH: i32 = 23;
    pub const ERROR_IO: i32 = 24;
}

/// A channel's kind (its `channel-type` property).
pub mod channel {
    pub const MAIN: i32 = 1;
    pub const DISPLAY: i32 = 2;
    pub const INPUTS: i32 = 3;
    pub const CURSOR: i32 = 4;
    /// The machine's sound.
    pub const PLAYBACK: i32 = 5;
    /// This computer's microphone.
    pub const RECORD: i32 = 6;
    /// A USB device of this computer's.
    pub const USBREDIR: i32 = 9;
    /// This computer's folders, over WebDAV.
    pub const WEBDAV: i32 = 11;
}

/// What a display channel's server can be asked for (`SPICE_DISPLAY_CAP_…`).
pub mod display {
    pub const PREF_COMPRESSION: u32 = 6;
    pub const PREF_VIDEO_CODEC: u32 = 12;
}

/// What the machine's agent can do: a bit each in the main channel's `agent-caps-0`
/// (`VD_AGENT_CAP_…`).
pub mod agent {
    /// It takes where the pointer is, and on which display.
    pub const MOUSE_STATE: u32 = 1;
    /// It takes the monitors' sizes.
    pub const MONITORS_CONFIG: u32 = 1 << 1;
    /// Its clipboard says what it holds, and gives it when asked.
    pub const CLIPBOARD_BY_DEMAND: u32 = 1 << 5;
    /// Its text's lines end in CR LF.
    pub const LINEEND_CRLF: u32 = 1 << 9;
}

/// The clipboard as the agent has it.
pub mod clipboard {
    /// `VD_AGENT_CLIPBOARD_SELECTION_CLIPBOARD`: what is copied, not what is only selected.
    pub const COPIED: u32 = 0;
    /// `VD_AGENT_CLIPBOARD_…`: what it holds.
    pub const NONE: u32 = 0;
    pub const UTF8_TEXT: u32 = 1;
    pub const PNG: u32 = 2;
    pub const BMP: u32 = 3;
}

/// `SpiceMouseMode`: the main channel's `mouse-mode` property.
pub mod mouse {
    /// The guest's mouse takes how far ours moved.
    pub const SERVER: i32 = 1;
    /// It takes where ours is (a tablet, or the guest's agent).
    pub const CLIENT: i32 = 2;
}

/// `SpiceMouseButton`. A button's bit in a mask is `1 << (button - 1)`.
pub mod button {
    pub const LEFT: i32 = 1;
    pub const MIDDLE: i32 = 2;
    pub const RIGHT: i32 = 3;
    /// The wheel, a step away from the user.
    pub const UP: i32 = 4;
    pub const DOWN: i32 = 5;
    pub const SIDE: i32 = 6;
    pub const EXTRA: i32 = 7;
}

/// `SpiceSurfaceFmt`: how a primary surface holds its pixels.
pub mod surface {
    pub const RGB555: i32 = 16;
    pub const RGB565: i32 = 80;
    pub const XRGB32: i32 = 32;
    pub const ARGB32: i32 = 96;
}

/// `SpiceDisplayPrimary`: a display channel's picture. `data` is the library's, good
/// until its thread's main loop runs again.
#[repr(C)]
pub struct DisplayPrimary {
    pub format: c_int,
    pub width: c_int,
    pub height: c_int,
    pub stride: c_int,
    pub shmid: c_int,
    pub data: *mut u8,
    /// The server says the picture is one to show.
    pub marked: c_int,
}

/// `GError`'s start, as `spice_channel_get_error` gives it.
pub type GError = glib::ffi::GError;

macro_rules! library {
    ($($(#[$doc:meta])* $name:ident: $symbol:literal, fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        /// The library's functions. (Every channel is its GObject.) To be called on the
        /// thread that runs GLib's default main context, and on no other.
        pub struct Library {
            $($(#[$doc])* pub $name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
            /// Never unloaded: GObject keeps the types it registers for good.
            _library: libloading::Library,
        }

        impl Library {
            fn open() -> Result<Self, String> {
                // SAFETY: a system library with no more to its initialisation than any
                // GObject library's, looked for where the system's loader looks.
                let library = unsafe { libloading::Library::new(SONAME) }.map_err(|e| e.to_string())?;
                Ok(Library {
                    // SAFETY: each symbol has the signature its header gives it.
                    $($name: unsafe { *library.get($symbol.to_bytes_with_nul()).map_err(|e| e.to_string())? },)*
                    _library: library,
                })
            }
        }
    };
}

/// libphodav's part in shared folders: its virtual folders, one of which is at the top of the
/// session's server (`webdav-server`, its `root-file`).
#[derive(Clone, Copy)]
pub struct Phodav {
    /// A virtual folder at a path from the top one: the caller's reference.
    pub new_dir: unsafe extern "C" fn(*mut GObject, *const c_char, *mut *mut GError) -> *mut GObject,
    /// Puts a real folder into a virtual one, by its own name: whether that was free.
    pub attach: unsafe extern "C" fn(*mut GObject, *mut gio::ffi::GFile) -> c_int,
}

impl Library {
    /// Have GStreamer, which plays the machine's video and sound, read what plugins there are.
    /// The library does it with the first display otherwise, and the connections it has begun
    /// wait: moments, or many seconds the first time on a slow disk.
    pub fn ready_media(&self) -> Result<(), String> {
        type Init = unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char, *mut *mut GError) -> c_int;
        // SAFETY: as in `open`; without arguments to read, and without wanting to know why not.
        unsafe {
            let init = self._library.get::<Init>(c"gst_init_check".to_bytes_with_nul()).map_err(|e| e.to_string())?;
            (init(std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) != 0).then_some(()).ok_or_else(|| "it doesn't start".into())
        }
    }

    /// The libphodav this library uses, whichever its version: found through it.
    pub fn phodav(&self) -> Result<Phodav, String> {
        // SAFETY: as in `open`: the signatures are its header's, since 2.5.
        unsafe {
            Ok(Phodav {
                new_dir: *self._library.get(c"phodav_virtual_dir_new_dir".to_bytes_with_nul()).map_err(|e| e.to_string())?,
                attach: *self._library.get(c"phodav_virtual_dir_attach_real_child".to_bytes_with_nul()).map_err(|e| e.to_string())?,
            })
        }
    }
}

library! {
    version: c"spice_util_get_version_string", fn() -> *const c_char;
    session_new: c"spice_session_new", fn() -> *mut GObject;
    /// Whether the connection began; how it goes, the channels say.
    session_connect: c"spice_session_connect", fn(*mut GObject) -> c_int;
    /// From an idle call later on; `disconnected` is the signal that it is done.
    session_disconnect: c"spice_session_disconnect", fn(*mut GObject);
    /// Sends files to the agent, from a list that ends in a null. The flags do nothing; the
    /// progress is of them all.
    file_copy: c"spice_main_channel_file_copy_async", fn(*mut GObject, *mut *mut gio::ffi::GFile, c_uint, *mut gio::ffi::GCancellable, gio::ffi::GFileProgressCallback, Pointer, gio::ffi::GAsyncReadyCallback, Pointer);
    file_copied: c"spice_main_channel_file_copy_finish", fn(*mut GObject, *mut gio::ffi::GAsyncResult, *mut *mut GError) -> c_int;
    channel_can: c"spice_channel_test_capability", fn(*mut GObject, u32) -> c_int;
    /// How the server packs pictures from now on (`SpiceImageCompression`).
    prefer_compression: c"spice_display_channel_change_preferred_compression", fn(*mut GObject, c_int);
    /// The video codecs to use from now on, the best first (`SpiceVideoCodecType`): whether
    /// the server was asked.
    prefer_codecs: c"spice_display_channel_change_preferred_video_codec_types", fn(*mut GObject, *const c_int, usize, *mut *mut GError) -> c_int;
    /// The session's USB devices; null and an error where there can be none. The session's own.
    usb_manager: c"spice_usb_device_manager_get", fn(*mut GObject, *mut *mut GError) -> *mut GObject;
    /// The devices plugged in here, each a reference of the array's: the caller's to free.
    usb_devices: c"spice_usb_device_manager_get_devices", fn(*mut GObject) -> *mut glib::ffi::GPtrArray;
    usb_device_type: c"spice_usb_device_get_type", fn() -> glib::ffi::GType;
    /// Printed by a format of the caller's that takes the maker, the name and the IDs, as
    /// strings, and the bus and the address, as numbers: the caller's to free.
    usb_description: c"spice_usb_device_get_description", fn(Pointer, *const c_char) -> *mut c_char;
    /// Hands a device to the machine, by a channel that is free. The callback gets the manager.
    usb_connect: c"spice_usb_device_manager_connect_device_async", fn(*mut GObject, Pointer, *mut gio::ffi::GCancellable, gio::ffi::GAsyncReadyCallback, Pointer);
    /// Whether that worked, or why not.
    usb_connected: c"spice_usb_device_manager_connect_device_finish", fn(*mut GObject, *mut gio::ffi::GAsyncResult, *mut *mut GError) -> c_int;
    channel_connect: c"spice_channel_connect", fn(*mut GObject) -> c_int;
    /// Why the channel failed, or null. The channel's own.
    channel_get_error: c"spice_channel_get_error", fn(*mut GObject) -> *const GError;
    /// False when there is no such surface.
    display_get_primary: c"spice_display_channel_get_primary", fn(*mut GObject, u32, *mut DisplayPrimary) -> c_int;
    /// Across, down, and the buttons held.
    inputs_motion: c"spice_inputs_channel_motion", fn(*mut GObject, c_int, c_int, c_int);
    /// Across, down, the display they are on, and the buttons held.
    inputs_position: c"spice_inputs_channel_position", fn(*mut GObject, c_int, c_int, c_int, c_int);
    inputs_button_press: c"spice_inputs_channel_button_press", fn(*mut GObject, c_int, c_int);
    inputs_button_release: c"spice_inputs_channel_button_release", fn(*mut GObject, c_int, c_int);
    /// An XT set 1 scancode, with 0x100 for one behind an 0xe0.
    inputs_key_press: c"spice_inputs_channel_key_press", fn(*mut GObject, c_uint);
    inputs_key_release: c"spice_inputs_channel_key_release", fn(*mut GObject, c_uint);
    /// Which display, whether it is on, and whether to tell the agent soon by itself.
    main_update_display_enabled: c"spice_main_channel_update_display_enabled", fn(*mut GObject, c_int, c_int, c_int);
    /// Which display, its place and size, and whether to tell the agent soon by itself.
    main_update_display: c"spice_main_channel_update_display", fn(*mut GObject, c_int, c_int, c_int, c_int, c_int, c_int);
    /// Tell the agent now. False when it isn't there.
    main_send_monitor_config: c"spice_main_channel_send_monitor_config", fn(*mut GObject) -> c_int;
    /// Our clipboard holds something else: which selection, the types, and how many.
    main_clipboard_grab: c"spice_main_channel_clipboard_selection_grab", fn(*mut GObject, c_uint, *mut u32, c_int);
    /// Our clipboard holds nothing any more.
    main_clipboard_release: c"spice_main_channel_clipboard_selection_release", fn(*mut GObject, c_uint);
    /// The machine's clipboard, please: which selection, and as which type.
    main_clipboard_request: c"spice_main_channel_clipboard_selection_request", fn(*mut GObject, c_uint, u32);
    /// Ours, as the machine asked for it: which selection, the type, the bytes (copied).
    main_clipboard_notify: c"spice_main_channel_clipboard_selection_notify", fn(*mut GObject, c_uint, u32, *const u8, usize);
    /// How long until what came last is heard, in milliseconds: video waits as long.
    playback_set_delay: c"spice_playback_channel_set_delay", fn(*mut GObject, u32);
    /// The microphone's samples (copied), their bytes, and a time that nothing reads.
    record_send_data: c"spice_record_channel_send_data", fn(*mut GObject, *mut c_void, usize, u32);
    /// Bit 0 scroll, 1 num, 2 caps lock.
    inputs_set_key_locks: c"spice_inputs_channel_set_key_locks", fn(*mut GObject, c_uint);
}

/// The library, loaded the first time it is asked for; else why it can't be.
pub fn library() -> Result<&'static Library, &'static str> {
    static LIBRARY: OnceLock<Result<Library, String>> = OnceLock::new();
    LIBRARY.get_or_init(Library::open).as_ref().map_err(String::as_str)
}

impl Library {
    /// The library's version ("0.42").
    pub fn version(&self) -> String {
        // SAFETY: a string that lives as long as the library, which is never unloaded.
        unsafe { text((self.version)()) }
    }
}

/// A C string's text, with what isn't UTF-8 replaced; empty for null.
///
/// # Safety
/// `s` is null or points to a string that ends in a zero byte.
pub unsafe fn text(s: *const c_char) -> String {
    if s.is_null() {
        return String::new();
    }
    // SAFETY: as the caller says.
    unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned()
}

/// `SpiceDisplayMonitorConfig`: a display that a channel's surface shows.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct MonitorConfig {
    pub id: c_uint,
    pub surface_id: c_uint,
    pub x: c_uint,
    pub y: c_uint,
    pub width: c_uint,
    pub height: c_uint,
}

/// A pointer as GObject's signals carry it.
pub type Pointer = *mut c_void;
