//! Dynamic resolution: keep the remote desktop the same size as the window, in device
//! pixels, so nothing is stretched. When the window's size or scale changes, the new
//! size is asked of the server [`SETTLE`] after the last change (dragging an edge sends
//! one request, not one per step). Until the server redraws, the compositor stretches
//! the old desktop.
//!
//! On only when the `.rdp` file allows it (`dynamic resolution`, on by default) and smart
//! sizing is off; the server must also take a size (RDP: Display Control). A server may
//! say so only once the session runs, or take it back: the desktop follows from then
//! on ([`App::resize_begins`]), and is scaled to its view until then and after.

use std::time::Duration;

use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::shell::WaylandSurface;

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

/// The remote desktop's scale, for a desktop on one monitor.
#[derive(Default)]
pub(super) struct RemoteScale {
    /// The file's own (`desktopscalefactor`, `devicescalefactor`); `None`: this computer's.
    given: (Option<u32>, Option<u32>),
    /// The one the server was last told.
    told: Option<(u32, u32)>,
}

impl RemoteScale {
    /// The desktop's and the device's, in percent, where a pixel is `local` of a logical one.
    fn at(&self, local: f64) -> (u32, u32) {
        (self.given.0.unwrap_or_else(|| layout::desktop_scale_factor(local)), self.given.1.unwrap_or_else(|| layout::device_scale_factor(local)))
    }
}

/// The most requests kept in flight; an older one landing after that counts as the
/// server's own size.
const IN_FLIGHT: usize = 8;

/// What was asked of the server, to tell whether a size still needs asking.
#[derive(Default)]
pub(super) struct Asked {
    /// The sizes asked for since the desktop last reached the newest, oldest first
    /// (the tab and slow drags send several before the first lands). The last one is
    /// the size on its way.
    in_flight: Vec<(u32, u32)>,
    /// The last request the server answered with another size: (asked, got). Asking
    /// for it again while the desktop is still at that size would only loop.
    answered: Option<((u32, u32), (u32, u32))>,
    /// The desktop size last seen.
    seen: Option<(u32, u32)>,
}

impl Asked {
    /// Whether `want` needs asking, the desktop being `current`: not if it is the size
    /// already on the way (or, nothing being on the way, the desktop's), nor if the
    /// server just answered that request with the current size.
    fn needs(&self, want: (u32, u32), current: (u32, u32)) -> bool {
        let pending = self.in_flight.last().copied();
        want != pending.unwrap_or(current) && (pending.is_some() || self.answered != Some((want, current)))
    }

    /// `want` was asked of the server.
    fn sent(&mut self, want: (u32, u32)) {
        if self.in_flight.len() == IN_FLIGHT {
            self.in_flight.remove(0);
        }
        self.in_flight.push(want);
    }

    /// The desktop is `size` now. True if it changed: what the window wants is then
    /// compared again (the server may have applied an older request after a newer one
    /// was skipped, or chosen another size).
    pub(super) fn desktop(&mut self, size: (u32, u32)) -> bool {
        if self.seen == Some(size) {
            return false;
        }
        self.seen = Some(size);
        let newest = self.in_flight.last().copied();
        // The oldest request of that size: the same size asked twice (B, A, B) lands
        // first as the older one, with the rest still on their way.
        match self.in_flight.iter().position(|&s| s == size) {
            // The newest request landed (any older ones in it were coalesced): nothing
            // is on its way any more.
            Some(i) if i + 1 == self.in_flight.len() => {
                self.in_flight.clear();
                self.answered = None;
            }
            // An older request landed: the newer ones are still on their way.
            Some(i) => {
                self.in_flight.drain(..=i);
            }
            // A size never asked for: the server's answer to the newest request (or a
            // change of its own, with nothing asked).
            None => {
                self.answered = newest.map(|asked| (asked, size));
                self.in_flight.clear();
            }
        }
        true
    }

    /// The connection was lost and made again: a request in flight went with it, and
    /// the new connection's first size is compared again, even if it is the old one.
    pub(super) fn reconnected(&mut self) {
        *self = Self::default();
    }
}

impl App {
    /// The scale the remote desktop starts at: the file's (`desktop`, `device`), where it
    /// gives one a server takes, else that of the view it is shown in.
    pub fn start_scale(&mut self, desktop: Option<u32>, device: Option<u32>) -> (u32, u32) {
        self.remote_scale.given = (desktop.filter(|d| (100..=500).contains(d)), device.filter(|d| matches!(d, 100 | 140 | 180)));
        let scale = self.remote_scale.at(self.local_scale());
        self.remote_scale.told = Some(scale);
        scale
    }

    /// Device pixels per logical one where the desktop is shown, or will be.
    fn local_scale(&self) -> f64 {
        if let Some(scale) = self.host_scale() {
            return scale;
        }
        match self.win.as_ref().filter(|w| w.configured) {
            Some(w) => w.scale,
            None => self.start_output().map_or(1.0, |o| o.info.scale),
        }
    }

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
        // The scale changes with the monitor the view is on, the size not always.
        let scale = self.remote_scale.at(self.local_scale());
        let rescale = self.remote_scale.told != Some(scale);
        let resize = self.resize_asked.needs(want, current);
        if !resize && !rescale {
            return;
        }
        self.resize_timer = self
            .loop_handle
            .insert_source(Timer::from_duration(settle), move |_, _, app: &mut App| {
                app.resize_timer = None;
                if let Some(s) = &app.session {
                    if rescale {
                        s.set_desktop_scale(scale.0, scale.1);
                        app.remote_scale.told = Some(scale);
                    }
                    if resize {
                        s.resize_desktop(want.0, want.1);
                        app.resize_asked.sent(want);
                    }
                }
                TimeoutAction::Drop
            })
            .ok();
    }

    /// The connection takes a size from now on, having said so during the session: the
    /// desktop follows the window or the tab, as the settings say. A size asked for at
    /// the start is the window's first, where its size is ours to choose, so the
    /// desktop is asked for that one; without one the desktop keeps its own size until
    /// the window's changes.
    pub(super) fn resize_begins(&mut self) {
        // Nothing asked of the connection before counts now.
        self.resize_asked.reconnected();
        if !self.dynamic_resolution || self.session.is_none() {
            return;
        }
        if self.shown_by_app() {
            if let Some(tab) = self.host_size().filter(|_| self.host_resizes()) {
                self.follow_size_after(even(tab), Duration::ZERO);
            }
            return;
        }
        let start = self.start_size.take();
        let ours = self.win.as_ref().is_some_and(|w| takes_start_size(w.configured, w.floating, w.fullscreen, w.view.is_some()));
        if let (Some(start), true) = (start, ours) {
            eprintln!("the desktop can take a size: asking for {}x{}", start.0, start.1);
            if let Some(win) = self.win.as_mut() {
                win.natural = Some(start);
                win.suggested = None;
            }
            self.apply_size();
            self.frame_place();
            if self.win.as_ref().is_some_and(|w| w.configured) {
                if let Some(win) = &self.win {
                    win.window.commit();
                }
                let qh = self.qh();
                self.present(&qh);
            }
        }
        self.follow_window_size();
    }

    /// The desktop's size is `size` now (a graphics reset, or a classic frame): if it
    /// changed, ask again for what the window or tab wants, should it differ.
    pub(super) fn desktop_size_seen(&mut self, size: (u32, u32)) {
        let changed = self.resize_asked.desktop(size);
        if changed {
            // A layout of monitors that waited for this size, or one that goes by the
            // desktop's own: once this frame is done with.
            self.layout_follows_desktop();
        }
        if !changed || self.plan.is_some() {
            return;
        }
        if self.shown_by_app() {
            if let Some(tab) = self.host_size().filter(|_| self.host_resizes()) {
                self.follow_size_after(even(tab), Duration::ZERO);
            }
        } else if self.dynamic_resolution {
            self.follow_window_size();
        } else if self.win.as_ref().is_some_and(|w| follows_desktop(w.configured, w.floating, w.fullscreen, w.suggested, w.chosen)) {
            // The other way round: the window has the desktop's size.
            if let Some(win) = self.win.as_mut() {
                win.suggested = None;
            }
            self.apply_size();
            self.place_configured();
            // Drawn at its new size with the next picture, whatever that changes.
            if let Some(win) = self.win.as_mut() {
                win.damage = vec![remote::Rect { x: 0, y: 0, width: size.0 as i32, height: size.1 as i32 }];
            }
        }
    }
}

/// Whether a window goes on having the desktop's size as that changes: one whose size is
/// ours to choose, and that neither the user nor the compositor (`suggested`) has given
/// another than we chose last (`chosen`).
fn follows_desktop(configured: bool, floating: bool, fullscreen: bool, suggested: Option<(u32, u32)>, chosen: Option<(u32, u32)>) -> bool {
    configured && floating && !fullscreen && (suggested.is_none() || suggested == chosen)
}

/// Whether a window takes the size asked for at the start: one whose size is ours to
/// choose (not yet configured, or left floating), showing the whole desktop.
fn takes_start_size(configured: bool, floating: bool, fullscreen: bool, has_view: bool) -> bool {
    !has_view && !fullscreen && (floating || !configured)
}

#[cfg(test)]
mod tests {
    use super::{follows_desktop, takes_start_size, target, Asked, RemoteScale};

    #[test]
    fn the_files_scale_wins_over_this_computers() {
        let mut s = RemoteScale::default();
        assert_eq!([1.0, 1.25, 2.0].map(|l| s.at(l)), [(100, 100), (125, 140), (200, 180)]);
        s.given = (Some(150), None);
        assert_eq!(s.at(1.0), (150, 100));
        s.given = (None, Some(180));
        assert_eq!(s.at(1.25), (125, 180));
    }

    #[test]
    fn a_window_of_the_desktops_size_follows_it() {
        let ours = Some((1280, 720));
        assert!(follows_desktop(true, true, false, None, ours));
        // The compositor repeats the size we chose.
        assert!(follows_desktop(true, true, false, ours, ours));
        // Sized by the user or the compositor, or not there yet (its first configure
        // takes the size there is then).
        assert!(!follows_desktop(true, true, false, Some((1000, 700)), ours));
        assert!(!follows_desktop(true, true, false, Some((1000, 700)), None));
        assert!(!follows_desktop(true, false, false, None, ours));
        assert!(!follows_desktop(true, true, true, None, ours));
        assert!(!follows_desktop(false, true, false, None, ours));
    }

    #[test]
    fn a_start_size_is_for_a_window_whose_size_is_ours() {
        // Not configured yet, or floating: ours.
        assert!(takes_start_size(false, false, false, false));
        assert!(takes_start_size(true, true, false, false));
        // Maximized or tiled, full screen, or showing one monitor of several: not ours.
        assert!(!takes_start_size(true, false, false, false));
        assert!(!takes_start_size(true, true, true, false));
        assert!(!takes_start_size(false, false, true, false));
        assert!(!takes_start_size(true, true, false, true));
    }

    #[test]
    fn device_pixels_in_range() {
        assert_eq!(target((1600, 900), 1.0), (1600, 900));
        assert_eq!(target((1281, 721), 1.0), (1280, 721));
        assert_eq!(target((1280, 720), 1.5), (1920, 1080));
        assert_eq!(target((100, 100), 1.0), (200, 200));
        assert_eq!(target((6000, 6000), 2.0), (8192, 8192));
    }

    /// Back to the current size while a request is in flight: that is asked too, and
    /// when the older request lands, nothing loops.
    #[test]
    fn back_to_the_current_size_is_asked() {
        let mut a = Asked::default();
        a.desktop((1600, 900));
        assert!(a.needs((2560, 1380), (1600, 900)));
        a.sent((2560, 1380));
        // Restored before the server applied it.
        assert!(a.needs((1600, 900), (1600, 900)));
        a.sent((1600, 900));
        // The older request lands, then the newer one.
        assert!(a.desktop((2560, 1380)));
        assert!(!a.needs((1600, 900), (2560, 1380)), "the newer request is still on its way");
        assert!(a.desktop((1600, 900)));
        assert!(!a.needs((1600, 900), (1600, 900)));
    }

    /// Several requests in flight that land in order: the newest isn't asked again
    /// while the older ones land.
    #[test]
    fn requests_landing_in_order_ask_nothing_more() {
        let mut a = Asked::default();
        a.desktop((1600, 900));
        let sizes = [(1700, 900), (1800, 900), (1900, 900), (2000, 900), (2100, 900)];
        for s in sizes {
            assert!(a.needs(s, (1600, 900)));
            a.sent(s);
        }
        let newest = sizes[4];
        for s in sizes {
            assert!(a.desktop(s));
            assert!(!a.needs(newest, s), "{newest:?} is on its way or there at {s:?}");
        }
        // Back at a size asked before, now that nothing is in flight: asked again.
        assert!(a.needs(sizes[0], newest));
    }

    /// The server coalesced the older requests: the newest landing ends them all, and
    /// a size it then answers with is its own.
    #[test]
    fn the_newest_landing_ends_the_older_ones() {
        let mut a = Asked::default();
        a.desktop((1600, 900));
        a.sent((1700, 900));
        a.sent((1800, 900));
        assert!(a.desktop((1800, 900)));
        assert!(a.desktop((1700, 900)));
        assert!(a.needs((1800, 900), (1700, 900)), "the server's own change: asked again");
    }

    /// One size asked twice with another between (a tab toggling full screen twice):
    /// its first landing is the older request, so the rest is still on its way and
    /// nothing is asked again as the others land in order.
    #[test]
    fn a_size_asked_twice_lands_as_the_older_first() {
        let (a_size, b_size) = ((1600, 900), (2560, 1440));
        let mut a = Asked::default();
        a.desktop(a_size);
        for s in [b_size, a_size, b_size] {
            a.sent(s);
        }
        assert!(a.desktop(b_size));
        assert!(!a.needs(b_size, b_size), "the newest B is still on its way");
        assert!(a.desktop(a_size));
        assert!(!a.needs(b_size, a_size), "the newest B is still on its way");
        assert!(a.desktop(b_size));
        assert!(!a.needs(b_size, b_size));
        // Nothing is in flight any more: another size is asked.
        assert!(a.needs(a_size, b_size));
    }

    /// A size already asked for isn't asked again; one the server answered with
    /// another size isn't asked again while the desktop stays at its answer.
    #[test]
    fn no_repeats_and_no_loop() {
        let mut a = Asked::default();
        a.desktop((1600, 900));
        a.sent((8000, 8000));
        assert!(!a.needs((8000, 8000), (1600, 900)));
        assert!(a.desktop((4096, 4096)));
        assert!(!a.needs((8000, 8000), (4096, 4096)));
        assert!(!a.desktop((4096, 4096)), "the same size again is no change");
        // Another size is asked; so is the refused one once the desktop moved on.
        assert!(a.needs((1600, 900), (4096, 4096)));
        a.sent((1600, 900));
        a.desktop((1600, 900));
        assert!(a.needs((8000, 8000), (1600, 900)));
    }

    /// After a reconnect, the window's size is asked again: the request in flight was
    /// lost, whatever size the new connection starts at.
    #[test]
    fn reconnect_forgets_the_request() {
        let mut a = Asked::default();
        a.desktop((1600, 900));
        a.sent((1920, 1080));
        a.reconnected();
        assert!(a.desktop((1600, 900)));
        assert!(a.needs((1920, 1080), (1600, 900)));
    }
}
