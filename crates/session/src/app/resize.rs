//! Dynamic resolution: keep the remote desktop the same size as the window, in device
//! pixels, so nothing is stretched. When the window's size or scale changes, the new
//! size is asked of the server [`SETTLE`] after the last change (dragging an edge sends
//! one request, not one per step). Until the server redraws, the compositor stretches
//! the old desktop.
//!
//! On only when the `.rdp` file allows it (`dynamic resolution`, on by default) and smart
//! sizing is off; the server must also support Display Control.

use std::time::Duration;

use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};

use super::App;

/// Quiet time after the last size change before asking the server.
const SETTLE: Duration = Duration::from_millis(300);

/// The desktop size for a window `logical` big at `scale`: device pixels, kept in the
/// protocol's range (sides 200..=8192, even width).
fn target(logical: (u32, u32), scale: f64) -> (u32, u32) {
    let px = |v: u32| (v as f64 * scale).round() as u32;
    even((px(logical.0), px(logical.1)))
}

/// A desktop size in device pixels kept in the protocol's range.
pub(super) fn even(px: (u32, u32)) -> (u32, u32) {
    (px.0.clamp(200, 8192) & !1, px.1.clamp(200, 8192))
}

impl App {
    /// The window's size or scale may have changed: ask for a matching desktop once
    /// things settle. Does nothing if the desktop already matches or that size was
    /// already asked for.
    pub(super) fn follow_window_size(&mut self) {
        if !self.dynamic_resolution || self.session.is_none() {
            return;
        }
        let Some(win) = self.win.as_ref().filter(|w| w.configured && w.size.0 > 0 && w.size.1 > 0) else { return };
        let want = target(win.size, win.scale);
        self.follow_size(want);
    }

    /// Ask for a `want` desktop once things settle (unless it is the size already, or
    /// asked for).
    pub(super) fn follow_size(&mut self, want: (u32, u32)) {
        self.follow_size_after(want, SETTLE);
    }

    /// As [`follow_size`](Self::follow_size), after `settle` of quiet (the app's view
    /// settles its size itself: none then).
    pub(super) fn follow_size_after(&mut self, want: (u32, u32), settle: Duration) {
        if !self.dynamic_resolution || self.session.is_none() {
            return;
        }
        let current = {
            let d = self.shared.desktop();
            (d.width, d.height)
        };
        if let Some(t) = self.resize_timer.take() {
            self.loop_handle.remove(t);
        }
        if want == current || Some(want) == self.resize_sent {
            return;
        }
        self.resize_timer = self
            .loop_handle
            .insert_source(Timer::from_duration(settle), move |_, _, app: &mut App| {
                app.resize_timer = None;
                if let Some(s) = &app.session {
                    s.resize_desktop(want.0, want.1);
                    app.resize_sent = Some(want);
                }
                TimeoutAction::Drop
            })
            .ok();
    }
}

#[cfg(test)]
mod tests {
    use super::target;

    #[test]
    fn device_pixels_in_range() {
        assert_eq!(target((1600, 900), 1.0), (1600, 900));
        assert_eq!(target((1281, 721), 1.0), (1280, 721));
        assert_eq!(target((1280, 720), 1.5), (1920, 1080));
        assert_eq!(target((100, 100), 1.0), (200, 200));
        assert_eq!(target((6000, 6000), 2.0), (8192, 8192));
    }
}
