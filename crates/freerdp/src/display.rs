//! Dynamic resolution through the Display Control channel (MS-RDPEDISP): ask the server
//! to resize the desktop, for example to follow the window.
//!
//! The channel's interface is kept when it connects; requests wait until the server has
//! sent its capabilities (only then may layouts be sent). The capabilities arrive on the
//! dynamic-channel thread, which wakes the session thread to send a waiting request.
//! Requests are only ever sent from the session thread.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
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
    /// Most monitors the server accepts in a layout (0 until its capabilities arrive).
    max_monitors: AtomicU32,
    /// Counts the capabilities received, each from a channel just opened.
    opened: AtomicU32,
    /// A requested layout not sent yet (newest wins).
    pending: Mutex<Option<Pending>>,
    /// Wakes the session thread (its command event).
    wake: AtomicPtr<c_void>,
    /// The last size or layout requested: a reconnect or a redirection connects with it,
    /// not with what the session started with.
    latest: Mutex<Option<Latest>>,
    /// The scale last set ([`rescale`](Self::rescale)); `None`: the connection's own.
    scale: Mutex<Option<Scale>>,
}

/// What the desktop was last asked to be.
#[derive(Clone)]
pub(crate) enum Latest {
    Size(u32, u32, Scale),
    Layout(layout::Layout),
}

struct Pending {
    monitors: Vec<sys::DISPLAY_CONTROL_MONITOR_LAYOUT>,
    /// The channel (as `opened` counts them) sending it failed on: it is closing, so the
    /// request waits for the next one.
    failed_on: Option<u32>,
}

impl Display {
    /// Not connected; `wake` is the session loop's command event.
    pub(crate) fn new(wake: *mut c_void) -> Self {
        Self {
            disp: AtomicPtr::new(std::ptr::null_mut()),
            ready: AtomicBool::new(false),
            max_monitors: AtomicU32::new(0),
            opened: AtomicU32::new(0),
            pending: Mutex::new(None),
            wake: AtomicPtr::new(wake),
            latest: Mutex::new(None),
            scale: Mutex::new(None),
        }
    }

    /// Queue a desktop size, at the scale last set or else the connection's `own`;
    /// [`flush`](Self::flush) sends it when the channel is ready.
    pub(crate) fn request(&self, width: u32, height: u32, own: Scale) {
        let (w, h) = clamp(width, height);
        let scale = self.scale.lock().unwrap_or_else(std::sync::PoisonError::into_inner).unwrap_or(own);
        self.set_pending(vec![monitor(w, h, scale)]);
        self.set_latest(Latest::Size(w, h, scale));
    }

    /// The desktop's scale from now on. It goes with the size last asked for, or with
    /// `now`, the desktop's own, if none was. (A layout has its monitors' scales.)
    pub(crate) fn rescale(&self, scale: Scale, now: (u32, u32)) {
        *self.scale.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(scale);
        let (w, h) = match self.latest() {
            Some(Latest::Layout(_)) => return,
            Some(Latest::Size(w, h, _)) => (w, h),
            None => now,
        };
        self.request(w, h, scale);
    }

    /// Queue a whole monitor layout (monitors changed while connected); sent like
    /// [`request`](Self::request).
    pub(crate) fn request_layout(&self, l: &layout::Layout) {
        self.set_pending(layout_monitors(l));
        self.set_latest(Latest::Layout(l.clone()));
    }

    fn set_latest(&self, latest: Latest) {
        *self.latest.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(latest);
    }

    /// The last size or layout requested, if any.
    pub(crate) fn latest(&self) -> Option<Latest> {
        self.latest.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    fn set_pending(&self, monitors: Vec<sys::DISPLAY_CONTROL_MONITOR_LAYOUT>) {
        *self.pending() = Some(Pending { monitors, failed_on: None });
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, Option<Pending>> {
        self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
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
        let Some(send) = (*disp).SendMonitorLayout else { return };
        // (Read before sending: a channel opened while it fails is another one.)
        let channel = self.opened.load(Ordering::Acquire);
        let Some(request) = self.pending().take_if(|p| p.failed_on != Some(channel)) else { return };
        // A copy goes out: the next channel may take more monitors.
        let mut monitors = request.monitors.clone();
        fit_max(&mut monitors, self.max_monitors.load(Ordering::Acquire));
        if monitors.is_empty() {
            return;
        }
        let rc = send(disp, monitors.len() as u32, monitors.as_mut_ptr());
        if rc != 0 {
            let first = &monitors[0];
            eprintln!(
                "display control: layout of {} monitor(s), first {}x{}, failed ({rc:#x})",
                monitors.len(),
                first.Width,
                first.Height
            );
            self.pending().get_or_insert(Pending { failed_on: Some(channel), ..request });
        }
    }
}

/// Keep at most `max` monitors (0: no limit known), the primary first.
fn fit_max(monitors: &mut Vec<sys::DISPLAY_CONTROL_MONITOR_LAYOUT>, max: u32) {
    if max == 0 || monitors.len() <= max as usize {
        return;
    }
    monitors.sort_by_key(|m| m.Flags & sys::DISPLAY_CONTROL_MONITOR_PRIMARY == 0);
    monitors.truncate(max as usize);
}

/// A layout's monitors as Display Control sends them: desktop coordinates with the
/// primary at the origin, sizes kept in the protocol's range.
fn layout_monitors(l: &layout::Layout) -> Vec<sys::DISPLAY_CONTROL_MONITOR_LAYOUT> {
    l.monitors
        .iter()
        .map(|m| {
            let (w, h) = clamp(m.width().max(0) as u32, m.height().max(0) as u32);
            sys::DISPLAY_CONTROL_MONITOR_LAYOUT {
                Flags: if m.primary { sys::DISPLAY_CONTROL_MONITOR_PRIMARY } else { 0 },
                Left: m.left,
                Top: m.top,
                Width: w,
                Height: h,
                PhysicalWidth: m.physical_width_mm,
                PhysicalHeight: m.physical_height_mm,
                Orientation: m.orientation as u32,
                DesktopScaleFactor: m.desktop_scale_factor,
                DeviceScaleFactor: m.device_scale_factor,
            }
        })
        .collect()
}


/// The scale a resize asks for, in percent: the desktop's and the device's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Scale {
    pub(crate) desktop: u32,
    pub(crate) device: u32,
}

impl Scale {
    /// From the connection's settings; 100% for values Display Control doesn't allow.
    pub(crate) fn of(settings: &crate::SettingsRef) -> Self {
        use sys::FreeRDP_Settings_Keys_UInt32 as U;
        Self::from_factors(settings.get_u32(U::FreeRDP_DesktopScaleFactor), settings.get_u32(U::FreeRDP_DeviceScaleFactor))
    }

    pub(crate) fn from_factors(desktop: u32, device: u32) -> Self {
        Self {
            desktop: if (100..=500).contains(&desktop) { desktop } else { 100 },
            device: if matches!(device, 100 | 140 | 180) { device } else { 100 },
        }
    }
}

impl Default for Scale {
    fn default() -> Self {
        Self { desktop: 100, device: 100 }
    }
}

/// One primary monitor of `width`×`height` pixels at `scale`, with a physical size for
/// 96 DPI (servers ignore sizes outside 10..=10000 mm, so it's kept in range).
fn monitor(width: u32, height: u32, scale: Scale) -> sys::DISPLAY_CONTROL_MONITOR_LAYOUT {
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
        DesktopScaleFactor: scale.desktop,
        DeviceScaleFactor: scale.device,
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
unsafe extern "C" fn caps(disp: *mut sys::DispClientContext, max_monitors: u32, _a: u32, _b: u32) -> u32 {
    crate::session::guard(0, || {
        let display = (*disp).custom as *const Display;
        if let Some(d) = display.as_ref() {
            d.max_monitors.store(max_monitors, Ordering::Release);
            d.opened.fetch_add(1, Ordering::AcqRel);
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

    /// The layout waiting to be sent.
    fn waiting(d: &Display) -> Option<Vec<sys::DISPLAY_CONTROL_MONITOR_LAYOUT>> {
        d.pending().as_ref().map(|p| p.monitors.clone())
    }

    #[test]
    fn sizes_are_kept_in_protocol_range() {
        assert_eq!(clamp(1601, 901), (1600, 901));
        assert_eq!(clamp(100, 50), (200, 200));
        assert_eq!(clamp(9000, 9000), (8192, 8192));
        let m = monitor(2560, 1440, Scale::default());
        assert_eq!((m.Width, m.Height, m.Flags), (2560, 1440, sys::DISPLAY_CONTROL_MONITOR_PRIMARY));
        assert_eq!((m.PhysicalWidth, m.PhysicalHeight), (677, 381));
        assert_eq!((m.DesktopScaleFactor, m.DeviceScaleFactor), (100, 100));
    }

    /// Review 2026-12-20 #70: a resize keeps the connection's scale; values Display
    /// Control doesn't allow ask for 100%.
    #[test]
    fn a_resize_keeps_the_connections_scale() {
        let mut s = crate::Settings::new().unwrap();
        s.set_u32(sys::FreeRDP_Settings_Keys_UInt32::FreeRDP_DesktopScaleFactor, 150).unwrap();
        s.set_u32(sys::FreeRDP_Settings_Keys_UInt32::FreeRDP_DeviceScaleFactor, 140).unwrap();
        let d = Display::new(std::ptr::null_mut());
        d.request(1280, 720, Scale::of(&s));
        let m = waiting(&d).unwrap()[0];
        assert_eq!((m.DesktopScaleFactor, m.DeviceScaleFactor), (150, 140));
        assert_eq!(Scale::from_factors(0, 0), Scale::default());
        assert_eq!(Scale::from_factors(501, 120), Scale::default());
        assert_eq!(Scale::from_factors(500, 180), Scale { desktop: 500, device: 180 });
    }

    #[test]
    fn requests_wait_for_capabilities() {
        let d = Display::new(std::ptr::null_mut());
        d.request(1280, 720, Scale::default());
        unsafe { d.flush() }; // not ready: kept
        let size = |d: &Display| waiting(d).map(|v| v.iter().map(|m| (m.Width, m.Height)).collect::<Vec<_>>());
        assert_eq!(size(&d), Some(vec![(1280, 720)]));
        d.request(1920, 1080, Scale::default()); // newest wins
        assert_eq!(size(&d), Some(vec![(1920, 1080)]));
    }

    fn two_monitors() -> layout::Layout {
        let out = |id, x, w| layout::Output {
            id,
            name: String::new(),
            logical_x: x,
            logical_y: 0,
            logical_width: w,
            logical_height: 1440,
            pixel_width: w,
            pixel_height: 1440,
            scale: 1.0,
            physical_width_mm: 600,
            physical_height_mm: 340,
            orientation: layout::Orientation::Landscape,
        };
        layout::build(&[out(1, 0, 2560), out(2, 2560, 1920)], 2, &layout::Mode::Multimon { selected: vec![] }).unwrap()
    }

    /// A send that fails (the server is closing the channel) loses nothing: the request
    /// goes out on the next channel, whole, unless a newer one took its place.
    #[test]
    fn a_layout_that_couldnt_be_sent_goes_out_on_the_next_channel() {
        use std::sync::atomic::AtomicUsize;
        static SENT: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());
        static FAILED: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "C" fn fails(_: *mut sys::DispClientContext, _: u32, _: *mut sys::DISPLAY_CONTROL_MONITOR_LAYOUT) -> u32 {
            FAILED.fetch_add(1, Ordering::SeqCst);
            20 // CHANNEL_RC_NOT_OPEN
        }
        unsafe extern "C" fn sends(_: *mut sys::DispClientContext, n: u32, m: *mut sys::DISPLAY_CONTROL_MONITOR_LAYOUT) -> u32 {
            SENT.lock().unwrap().push((n, (*m).Width));
            0
        }
        let d = Display::new(std::ptr::null_mut());
        let mut closing: sys::DispClientContext = unsafe { std::mem::zeroed() };
        let mut next: sys::DispClientContext = unsafe { std::mem::zeroed() };
        let next = &raw mut next;
        closing.SendMonitorLayout = Some(fails);
        unsafe { (*next).SendMonitorLayout = Some(sends) };
        unsafe {
            connected(&d, &mut closing);
            caps(&mut closing, 1, 0, 0);
            d.request_layout(&two_monitors());
            (0..3).for_each(|_| d.flush());
            assert_eq!(FAILED.load(Ordering::SeqCst), 1, "not tried again on a channel that is closing");
            connected(&d, next);
            d.flush();
            assert!(SENT.lock().unwrap().is_empty(), "no capabilities yet");
            caps(next, 2, 0, 0);
            (0..3).for_each(|_| d.flush());
            assert_eq!(SENT.lock().unwrap()[..], [(2, 1920)], "both monitors, once");
            // A newer request is tried at once, and replaces one that failed.
            (*next).SendMonitorLayout = Some(fails);
            d.request(800, 600, Scale::default());
            d.flush();
            (*next).SendMonitorLayout = Some(sends);
            d.request(1024, 768, Scale::default());
            (0..3).for_each(|_| d.flush());
            assert_eq!(SENT.lock().unwrap()[1..], [(1, 1024)]);
        }
    }

    #[test]
    fn layouts_keep_positions_and_primary() {
        let ms = layout_monitors(&two_monitors());
        assert_eq!(ms.len(), 2);
        let primary: Vec<_> = ms.iter().filter(|m| m.Flags & sys::DISPLAY_CONTROL_MONITOR_PRIMARY != 0).collect();
        assert_eq!(primary.len(), 1);
        assert_eq!((primary[0].Left, primary[0].Top, primary[0].Width), (0, 0, 1920));
        let other = ms.iter().find(|m| m.Flags == 0).unwrap();
        assert_eq!((other.Left, other.Width, other.Height), (-2560, 2560, 1440));
        assert_eq!((other.PhysicalWidth, other.DesktopScaleFactor), (600, 100));
    }

    #[test]
    fn too_many_monitors_keep_the_primary() {
        let mut ms = layout_monitors(&two_monitors());
        fit_max(&mut ms, 0);
        assert_eq!(ms.len(), 2);
        fit_max(&mut ms, 1);
        assert_eq!(ms.len(), 1);
        assert_ne!(ms[0].Flags & sys::DISPLAY_CONTROL_MONITOR_PRIMARY, 0);
    }
}
