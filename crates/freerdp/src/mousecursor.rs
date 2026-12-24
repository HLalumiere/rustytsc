//! The mouse cursor channel (MS-RDPEMSC): pointer shapes and positions on a dynamic
//! channel of their own, `Microsoft::Windows::RDS::MouseCursor`, in place of the main
//! channel's pointer updates. It lets them travel over UDP with the rest of the session.
//! This is the client: ours is older than FreeRDP's own (3.35), which our build leaves out.
//!
//! When the server opens the channel the client advertises version 1, the server
//! confirms, and from then on sends shapes, cached shapes and positions. Shapes are
//! MS-RDPBCGR's TS_POINTERATTRIBUTE (or the large one), cached by index the way the main
//! channel caches them; the client keeps the index to shape-id map.
//!
//! **Thread:** the callbacks run on drdynvc's channel thread.

use std::ffi::CStr;
use std::sync::{Mutex, PoisonError};

use crate::handler::PointerUpdate;
use crate::pointer::{new_shape, next_id, Shape};
use crate::session::{guard, state};
use crate::sys;

/// The add-in name drdynvc looks up, and the channel the server opens.
pub(crate) const ADDIN: &CStr = c"mousecursor";
const CHANNEL: &CStr = c"Microsoft::Windows::RDS::MouseCursor";
/// Set to 0 to leave the channel out (pointers then stay on the main channel).
const ENV: &str = "RUSTYTSC_MOUSE_CURSOR_CHANNEL";

/// RDP_MOUSE_CURSOR_CAPS_ADVERTISE_PDU with one capability set, version 1: header
/// (PDUTYPE_CS_CAPS_ADVERTISE, no update type), then signature "CAPS", version, size 12.
const CAPS_ADVERTISE: [u8; 16] = [0x01, 0, 0, 0, b'C', b'A', b'P', b'S', 1, 0, 0, 0, 12, 0, 0, 0];

const PDU_CAPS_CONFIRM: u8 = 0x02;
const PDU_MOUSEPTR_UPDATE: u8 = 0x03;
const UPDATE_SYSTEM_NULL: u8 = 0x05;
const UPDATE_SYSTEM_DEFAULT: u8 = 0x06;
const UPDATE_POSITION: u8 = 0x08;
const UPDATE_CACHED: u8 = 0x0A;
const UPDATE_POINTER: u8 = 0x0B;
const UPDATE_LARGE_POINTER: u8 = 0x0C;

/// Cache slots kept at most, whatever index the server uses (it should stay below the
/// pointer cache size we advertised).
const MAX_SLOTS: usize = 512;
const OK: u32 = 0;
const ERROR_INTERNAL_ERROR: u32 = 1359;

/// Before the channels load (pre-connect): ask drdynvc for our mouse cursor channel,
/// unless `RUSTYTSC_MOUSE_CURSOR_CHANNEL=0`. Returns false if FreeRDP refuses.
///
/// # Safety
/// `settings` must be the live settings of a context being connected.
pub(crate) unsafe fn install(settings: *mut sys::rdpSettings) -> bool {
    if std::env::var_os(ENV).is_some_and(|v| v == "0") {
        return true;
    }
    crate::addins::register();
    let args = [ADDIN.as_ptr()];
    sys::freerdp_client_add_dynamic_channel(settings, args.len(), args.as_ptr()) != 0
}

/// FreeRDP's plugin first (allocated and zeroed by FreeRDP), then ours.
#[repr(C)]
struct Plugin {
    base: sys::GENERIC_DYNVC_PLUGIN,
    ctx: *mut sys::rdpContext,
    /// Owned (from `Box::into_raw`), freed when the plugin terminates.
    cache: *mut Mutex<Cache>,
}

/// The server's pointer cache: the shape id in each slot (0: empty).
#[derive(Default)]
struct Cache {
    ids: Vec<u64>,
    /// Said once in the log that updates come this way.
    told: bool,
}

/// The channel callbacks FreeRDP copies into each channel it opens.
struct Callbacks(sys::IWTSVirtualChannelCallback);
// Function pointers and a null interface pointer, never written.
unsafe impl Sync for Callbacks {}
static CALLBACKS: Callbacks = Callbacks(sys::IWTSVirtualChannelCallback {
    OnDataReceived: Some(on_data_received),
    OnOpen: Some(on_open),
    OnClose: Some(on_close),
    pInterface: std::ptr::null_mut(),
});

extern "C" {
    fn free(p: *mut std::ffi::c_void);
}

/// drdynvc loads the add-in: register a listener for the channel through FreeRDP's
/// generic plugin.
pub(crate) unsafe extern "C" fn entry(ep: *mut sys::IDRDYNVC_ENTRY_POINTS) -> u32 {
    guard(ERROR_INTERNAL_ERROR, || {
        sys::freerdp_generic_DVCPluginEntry(
            ep,
            c"com.rustytsc.mousecursor".as_ptr(),
            CHANNEL.as_ptr(),
            std::mem::size_of::<Plugin>(),
            std::mem::size_of::<sys::GENERIC_CHANNEL_CALLBACK>(),
            &CALLBACKS.0,
            Some(init),
            Some(terminate),
        )
    })
}

unsafe extern "C" fn init(plugin: *mut sys::GENERIC_DYNVC_PLUGIN, ctx: *mut sys::rdpContext, settings: *mut sys::rdpSettings) -> u32 {
    guard(ERROR_INTERNAL_ERROR, || {
        let Some(p) = (plugin as *mut Plugin).as_mut() else { return ERROR_INTERNAL_ERROR };
        if ctx.is_null() {
            return ERROR_INTERNAL_ERROR;
        }
        let slots = sys::freerdp_settings_get_uint32(settings, sys::FreeRDP_Settings_Keys_UInt32::FreeRDP_PointerCacheSize) as usize;
        p.ctx = ctx;
        p.cache = Box::into_raw(Box::new(Mutex::new(Cache { ids: vec![0; slots.clamp(1, MAX_SLOTS)], told: false })));
        OK
    })
}

unsafe extern "C" fn terminate(plugin: *mut sys::GENERIC_DYNVC_PLUGIN) {
    guard((), || {
        let Some(p) = (plugin as *mut Plugin).as_mut() else { return };
        if !p.cache.is_null() {
            drop(Box::from_raw(p.cache));
            p.cache = std::ptr::null_mut();
        }
    })
}

unsafe fn plugin_of<'a>(cb: *mut sys::IWTSVirtualChannelCallback) -> Option<(&'a mut sys::GENERIC_CHANNEL_CALLBACK, &'a Plugin)> {
    let cb = (cb as *mut sys::GENERIC_CHANNEL_CALLBACK).as_mut()?;
    let p = (cb.plugin as *const Plugin).as_ref()?;
    (!p.cache.is_null() && !p.ctx.is_null()).then_some((cb, p))
}

/// The server opened the channel: advertise version 1.
unsafe extern "C" fn on_open(cb: *mut sys::IWTSVirtualChannelCallback) -> u32 {
    guard(ERROR_INTERNAL_ERROR, || {
        let Some((cb, _)) = plugin_of(cb) else { return ERROR_INTERNAL_ERROR };
        let Some(channel) = cb.channel.as_mut() else { return ERROR_INTERNAL_ERROR };
        let Some(write) = channel.Write else { return ERROR_INTERNAL_ERROR };
        eprintln!("mouse cursor channel: open, asking for version 1");
        write(channel, CAPS_ADVERTISE.len() as u32, CAPS_ADVERTISE.as_ptr(), std::ptr::null_mut())
    })
}

/// The channel closed: drop the cached shapes and the callback (FreeRDP allocated it).
unsafe extern "C" fn on_close(cb: *mut sys::IWTSVirtualChannelCallback) -> u32 {
    guard(OK, || {
        if let Some((generic, p)) = plugin_of(cb) {
            let ids = std::mem::take(&mut lock(p).ids);
            let mut handler = state(p.ctx).handler();
            for id in ids.iter().copied().filter(|&id| id != 0) {
                handler.pointer(PointerUpdate::Free { id });
            }
            drop(handler);
            if let Some(listener) = p.base.listener_callback.as_mut() {
                if std::ptr::eq(listener.channel_callback, generic) {
                    listener.channel_callback = std::ptr::null_mut();
                }
            }
        }
        free(cb.cast());
        OK
    })
}

fn lock(p: &Plugin) -> std::sync::MutexGuard<'_, Cache> {
    // Set in `init` and only freed in `terminate`, after the channel closed.
    unsafe { &*p.cache }.lock().unwrap_or_else(PoisonError::into_inner)
}

unsafe extern "C" fn on_data_received(cb: *mut sys::IWTSVirtualChannelCallback, s: *mut sys::wStream) -> u32 {
    guard(ERROR_INTERNAL_ERROR, || {
        let Some((_, p)) = plugin_of(cb) else { return ERROR_INTERNAL_ERROR };
        let Some(stream) = s.as_ref() else { return ERROR_INTERNAL_ERROR };
        let len = sys::Stream_GetRemainingLength(s);
        let data = if len == 0 || stream.pointer.is_null() { &[][..] } else { std::slice::from_raw_parts(stream.pointer, len) };
        // Messages that don't parse are ignored (MS-RDPEMSC 3.1.5.1).
        if let Some(pdu) = parse(data) {
            apply(p, pdu);
        }
        OK
    })
}

/// Carry out one message from the server.
unsafe fn apply(p: &Plugin, pdu: Pdu<'_>) {
    let mut cache = lock(p);
    if !matches!(pdu, Pdu::Confirm { .. }) && !cache.told {
        cache.told = true;
        eprintln!("mouse cursor channel: pointer updates arrive on it");
    }
    let update = match pdu {
        Pdu::Confirm { version } => {
            eprintln!("mouse cursor channel: the server confirmed version {version}");
            return;
        }
        Pdu::Hidden => PointerUpdate::Hidden,
        Pdu::Default => PointerUpdate::Default,
        Pdu::Position { x, y } => PointerUpdate::Position { x: x.into(), y: y.into() },
        Pdu::Cached { index } => match cache.ids.get(index as usize) {
            Some(&id) if id != 0 => PointerUpdate::Set { id },
            _ => PointerUpdate::Default,
        },
        Pdu::Shape { cache_index, shape } => {
            let id = next_id();
            new_shape(p.ctx, id, &shape);
            let i = cache_index as usize;
            if i >= cache.ids.len() && i < MAX_SLOTS {
                cache.ids.resize(i + 1, 0);
            }
            let old = cache.ids.get_mut(i).map_or(0, |slot| std::mem::replace(slot, id));
            let mut handler = state(p.ctx).handler();
            handler.pointer(PointerUpdate::Set { id });
            if old != 0 {
                handler.pointer(PointerUpdate::Free { id: old });
            }
            // A slot beyond what we keep: shown, but not kept.
            if i >= MAX_SLOTS {
                handler.pointer(PointerUpdate::Free { id });
            }
            return;
        }
    };
    drop(cache);
    state(p.ctx).handler().pointer(update);
}

/// A message from the server.
#[derive(Debug, PartialEq, Eq)]
enum Pdu<'a> {
    Confirm { version: u32 },
    Hidden,
    Default,
    Position { x: u16, y: u16 },
    Cached { index: u16 },
    Shape { cache_index: u16, shape: Shape<'a> },
}

/// Read one message (little-endian, MS-RDPEMSC 2.2). `None` for anything malformed or
/// not meant for a client.
fn parse(b: &[u8]) -> Option<Pdu<'_>> {
    let mut r = Reader(b);
    let (pdu, update, _reserved) = (r.u8()?, r.u8()?, r.u16()?);
    match (pdu, update) {
        (PDU_CAPS_CONFIRM, _) => {
            let (_signature, version, _size) = (r.u32()?, r.u32()?, r.u32()?);
            Some(Pdu::Confirm { version })
        }
        (PDU_MOUSEPTR_UPDATE, UPDATE_SYSTEM_NULL) => Some(Pdu::Hidden),
        (PDU_MOUSEPTR_UPDATE, UPDATE_SYSTEM_DEFAULT) => Some(Pdu::Default),
        (PDU_MOUSEPTR_UPDATE, UPDATE_POSITION) => Some(Pdu::Position { x: r.u16()?, y: r.u16()? }),
        (PDU_MOUSEPTR_UPDATE, UPDATE_CACHED) => Some(Pdu::Cached { index: r.u16()? }),
        (PDU_MOUSEPTR_UPDATE, UPDATE_POINTER | UPDATE_LARGE_POINTER) => {
            let large = update == UPDATE_LARGE_POINTER;
            let (xor_bpp, cache_index, hx, hy, width, height) = (r.u16()?, r.u16()?, r.u16()?, r.u16()?, r.u16()?, r.u16()?);
            let (and_len, xor_len) = if large { (r.u32()?, r.u32()?) } else { (r.u16()?.into(), r.u16()?.into()) };
            let xor = r.bytes(xor_len as usize)?;
            let and = r.bytes(and_len as usize)?;
            let shape = Shape { width: width.into(), height: height.into(), hotspot: (hx.into(), hy.into()), xor_bpp: xor_bpp.into(), xor, and };
            Some(Pdu::Shape { cache_index, shape })
        }
        _ => None,
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.bytes(1)?[0])
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.bytes(2)?.try_into().ok()?))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.bytes(4)?.try_into().ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_advertisement_is_the_specs_example() {
        // MS-RDPEMSC 4.1.1.
        let dump = [0x01, 0x00, 0x00, 0x00, 0x43, 0x41, 0x50, 0x53, 0x01, 0x00, 0x00, 0x00, 0x0c, 0x00, 0x00, 0x00];
        assert_eq!(CAPS_ADVERTISE, dump);
    }

    #[test]
    fn the_specs_examples_parse() {
        // 4.1.2: the server confirms version 1.
        let confirm = [0x02, 0x00, 0x00, 0x00, 0x43, 0x41, 0x50, 0x53, 0x01, 0x00, 0x00, 0x00, 0x0c, 0x00, 0x00, 0x00];
        assert_eq!(parse(&confirm), Some(Pdu::Confirm { version: 1 }));
        // 4.2.1: the pointer moves to (120, 100).
        assert_eq!(parse(&[0x03, 0x08, 0x00, 0x00, 0x78, 0x00, 0x64, 0x00]), Some(Pdu::Position { x: 120, y: 100 }));
        // 4.2.2: a 48×48, 24 bpp shape for slot 0, hotspot (14, 15).
        let mut shape = vec![0x03, 0x0b, 0x00, 0x00, 0x18, 0x00, 0x00, 0x00, 0x0e, 0x00, 0x0f, 0x00, 0x30, 0x00, 0x30, 0x00, 0x20, 0x01, 0x00, 0x1b];
        shape.extend(std::iter::repeat_n(0x00, 6912));
        shape.extend(std::iter::repeat_n(0xff, 288));
        let Some(Pdu::Shape { cache_index, shape: s }) = parse(&shape) else { panic!("no shape") };
        assert_eq!((cache_index, s.width, s.height, s.hotspot, s.xor_bpp), (0, 48, 48, (14, 15), 24));
        assert_eq!((s.xor.len(), s.and.len()), (6912, 288));
        assert!(s.xor.iter().all(|&b| b == 0) && s.and.iter().all(|&b| b == 0xff));
    }

    #[test]
    fn the_other_updates_parse() {
        assert_eq!(parse(&[0x03, 0x05, 0, 0]), Some(Pdu::Hidden));
        assert_eq!(parse(&[0x03, 0x06, 0, 0]), Some(Pdu::Default));
        assert_eq!(parse(&[0x03, 0x0a, 0, 0, 7, 0]), Some(Pdu::Cached { index: 7 }));
        // A large shape: 32-bit mask lengths. 2×1 at 32 bpp: XOR 8 bytes, AND 2 bytes.
        let mut large = vec![0x03, 0x0c, 0, 0, 32, 0, 3, 0, 1, 0, 0, 0, 2, 0, 1, 0, 2, 0, 0, 0, 8, 0, 0, 0];
        large.extend([1, 2, 3, 4, 5, 6, 7, 8, 0x80, 0]);
        let Some(Pdu::Shape { cache_index, shape: s }) = parse(&large) else { panic!("no shape") };
        assert_eq!((cache_index, s.width, s.height, s.hotspot, s.xor_bpp), (3, 2, 1, (1, 0), 32));
        assert_eq!((s.xor, s.and), (&[1, 2, 3, 4, 5, 6, 7, 8][..], &[0x80, 0][..]));
    }

    #[test]
    fn drdynvc_is_asked_for_the_channel_and_finds_ours() {
        let s = crate::Settings::new().unwrap();
        let p = s.as_ptr();
        unsafe {
            assert!(install(p));
            let a = sys::freerdp_dynamic_channel_collection_find(p, ADDIN.as_ptr());
            assert!(!a.is_null() && (*a).argc == 1);
            // What drdynvc gets when it loads the add-in by name: our entry.
            let found = sys::freerdp_load_channel_addin_entry(ADDIN.as_ptr(), std::ptr::null(), std::ptr::null(), sys::FREERDP_ADDIN_CHANNEL_DYNAMIC);
            let ours: unsafe extern "C" fn(*mut sys::IDRDYNVC_ENTRY_POINTS) -> u32 = entry;
            assert_eq!(found.map(|f| f as usize), Some(ours as usize));
            // Other add-ins still come from FreeRDP.
            let disp = sys::freerdp_load_channel_addin_entry(c"disp".as_ptr(), std::ptr::null(), std::ptr::null(), sys::FREERDP_ADDIN_CHANNEL_DYNAMIC);
            assert!(disp.is_some_and(|f| f as usize != ours as usize));
        }
    }

    #[test]
    fn short_or_unknown_messages_are_ignored() {
        assert_eq!(parse(&[]), None);
        assert_eq!(parse(&[0x03, 0x08, 0, 0, 0x78]), None);
        assert_eq!(parse(&[0x03, 0x0b, 0, 0, 24, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 0, 2, 0, 4, 0, 0]), None);
        // A client's own advertisement, and an update type that doesn't exist.
        assert_eq!(parse(&CAPS_ADVERTISE), None);
        assert_eq!(parse(&[0x03, 0x07, 0, 0]), None);
    }
}
