//! Dynamic resolution through the Display Control channel (MS-RDPEDISP): ask the server
//! to resize the desktop, for example to follow the window.
//!
//! The channel's interface is kept when it connects; requests wait until the server has
//! sent its capabilities (only then may layouts be sent). The capabilities arrive on the
//! dynamic-channel thread, which wakes the session thread to send a waiting request.
//! Requests are only ever sent from the session thread.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::Mutex;

use crate::sys;

/// Smallest and largest sides MS-RDPEDISP allows (the width must also be even).
const MIN_SIDE: u32 = 200;
const MAX_SIDE: u32 = 8192;

/// Display Control state, shared by the session thread and the channel callbacks.
pub(crate) struct Display {
    /// The channel's interface, while connected.
    disp: AtomicPtr<sys::DispClientContext>,
    /// The server sent its capabilities, so layouts may be sent.
    ready: AtomicBool,
    /// A requested size not sent yet (newest wins).
    pending: Mutex<Option<(u32, u32)>>,
    /// Wakes the session thread (its command event).
    wake: AtomicPtr<c_void>,
}

impl Display {
    /// Not connected; `wake` is the session loop's command event.
    pub(crate) fn new(wake: *mut c_void) -> Self {
        Self {
            disp: AtomicPtr::new(std::ptr::null_mut()),
            ready: AtomicBool::new(false),
            pending: Mutex::new(None),
            wake: AtomicPtr::new(wake),
        }
    }

    /// Queue a desktop size; [`flush`](Self::flush) sends it when the channel is ready.
    pub(crate) fn request(&self, width: u32, height: u32) {
        *self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(clamp(width, height));
    }

    /// Send the waiting request, if any and if the channel is ready. Session thread only.
    ///
    /// # Safety
    /// Must run on the session thread while the channel interface (if set) is alive.
    pub(crate) unsafe fn flush(&self) {
        if !self.ready.load(Ordering::Acquire) {
            return;
        }
        let disp = self.disp.load(Ordering::Acquire);
        if disp.is_null() {
            return;
        }
        let Some((width, height)) = self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() else {
            return;
        };
        let Some(send) = (*disp).SendMonitorLayout else { return };
        let mut layout = monitor(width, height);
        let rc = send(disp, 1, &mut layout);
        if rc != 0 {
            eprintln!("display control: resize to {width}x{height} failed ({rc:#x})");
        }
    }
}

/// One primary monitor of `width`×`height` pixels at 100%, with a physical size for 96
/// DPI (servers ignore sizes outside 10..=10000 mm, so it's kept in range).
fn monitor(width: u32, height: u32) -> sys::DISPLAY_CONTROL_MONITOR_LAYOUT {
    let mm = |px: u32| ((px as f64 * 25.4 / 96.0).round() as u32).clamp(10, 10_000);
    sys::DISPLAY_CONTROL_MONITOR_LAYOUT {
        Flags: sys::DISPLAY_CONTROL_MONITOR_PRIMARY,
        Left: 0,
        Top: 0,
        Width: width,
        Height: height,
        PhysicalWidth: mm(width),
        PhysicalHeight: mm(height),
        Orientation: 0,
        DesktopScaleFactor: 100,
        DeviceScaleFactor: 100,
    }
}

/// A size the protocol accepts: sides in 200..=8192, width even.
pub(crate) fn clamp(width: u32, height: u32) -> (u32, u32) {
    (width.clamp(MIN_SIDE, MAX_SIDE) & !1, height.clamp(MIN_SIDE, MAX_SIDE))
}

/// The channel connected (any thread): keep its interface and wait for capabilities.
///
/// # Safety
/// `disp` must be the channel's live interface; `display` must outlive it.
pub(crate) unsafe fn connected(display: &Display, disp: *mut sys::DispClientContext) {
    (*disp).custom = display as *const Display as *mut c_void;
    (*disp).DisplayControlCaps = Some(caps);
    display.ready.store(false, Ordering::Release);
    display.disp.store(disp, Ordering::Release);
}

/// The channel went away: forget the interface.
pub(crate) fn disconnected(display: &Display) {
    display.disp.store(std::ptr::null_mut(), Ordering::Release);
    display.ready.store(false, Ordering::Release);
}

/// The server's capabilities (dynamic-channel thread): layouts may now be sent, so wake
/// the session thread to send any waiting request.
unsafe extern "C" fn caps(disp: *mut sys::DispClientContext, _max_monitors: u32, _a: u32, _b: u32) -> u32 {
    crate::session::guard(0, || {
        let display = (*disp).custom as *const Display;
        if let Some(d) = display.as_ref() {
            d.ready.store(true, Ordering::Release);
            let wake = d.wake.load(Ordering::Acquire);
            if !wake.is_null() {
                sys::SetEvent(wake);
            }
        }
        0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_kept_in_protocol_range() {
        assert_eq!(clamp(1601, 901), (1600, 901));
        assert_eq!(clamp(100, 50), (200, 200));
        assert_eq!(clamp(9000, 9000), (8192, 8192));
        let m = monitor(2560, 1440);
        assert_eq!((m.Width, m.Height, m.Flags), (2560, 1440, sys::DISPLAY_CONTROL_MONITOR_PRIMARY));
        assert_eq!((m.PhysicalWidth, m.PhysicalHeight), (677, 381));
    }

    #[test]
    fn requests_wait_for_capabilities() {
        let d = Display::new(std::ptr::null_mut());
        d.request(1280, 720);
        unsafe { d.flush() }; // not ready: kept
        assert_eq!(*d.pending.lock().unwrap(), Some((1280, 720)));
        d.request(1920, 1080); // newest wins
        assert_eq!(*d.pending.lock().unwrap(), Some((1920, 1080)));
    }
}
