//! Shortcut capture (`keyboardhook`), as mstsc's "Apply Windows key combinations":
//! while our window has keyboard focus, ask the compositor to pass its own shortcuts
//! (Alt+Tab, Super, ...) to us, so they reach the remote computer.
//!
//! `keyboardhook:i:0` keeps them local, 1 sends them in a window too, and 2 (the
//! default) only in fullscreen. Uses `zwp_keyboard_shortcuts_inhibit_manager_v1`; the
//! compositor may refuse or offer the user a way out, and without the protocol shortcuts
//! stay local. Our own Ctrl+Alt shortcuts work either way, since we see the keys first.
//! Where they stay local, a Windows key pressed alone isn't sent to the remote computer:
//! compositors that act on it show it to the window too ([`App::key`]).

use rdpfile::KeyboardHook;
use wayland_client::globals::GlobalList;
use wayland_client::protocol::{wl_seat::WlSeat, wl_surface::WlSurface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
    zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1,
    zwp_keyboard_shortcuts_inhibitor_v1::{self, ZwpKeyboardShortcutsInhibitorV1},
};

use super::App;

/// Shortcut capture state.
pub(super) struct Shortcuts {
    manager: Option<ZwpKeyboardShortcutsInhibitManagerV1>,
    /// The inhibitor and the surface it is for.
    inhibitor: Option<(ZwpKeyboardShortcutsInhibitorV1, WlSurface)>,
    pub mode: KeyboardHook,
    /// The seat whose keyboard we use.
    pub seat: Option<WlSeat>,
    /// Our surface that has keyboard focus.
    pub focus: Option<WlSurface>,
    /// Said once that the compositor can't do it, or that it asks for each window.
    told: bool,
}

impl Shortcuts {
    /// Bind the manager if the compositor has it.
    pub(super) fn new(globals: &GlobalList, qh: &QueueHandle<App>) -> Self {
        Self {
            manager: globals.bind(qh, 1..=1, ()).ok(),
            inhibitor: None,
            mode: KeyboardHook::default(),
            seat: None,
            focus: None,
            told: false,
        }
    }

    /// The compositor offers shortcut capture.
    pub(super) fn available(&self) -> bool {
        self.manager.is_some()
    }

    /// Give the shortcuts back to the compositor.
    pub(super) fn release(&mut self) {
        if let Some((i, _)) = self.inhibitor.take() {
            i.destroy();
        }
    }
}

/// Whether shortcuts go to the remote computer in this mode and window state.
fn wanted(mode: KeyboardHook, fullscreen: bool) -> bool {
    match mode {
        KeyboardHook::Local => false,
        KeyboardHook::Remote => true,
        KeyboardHook::FullscreenOnly => fullscreen,
    }
}

impl App {
    /// Where Windows key combinations go (`keyboardhook`).
    pub fn set_keyboard_hook(&mut self, mode: KeyboardHook) {
        self.shortcuts.mode = mode;
        // Shown by the app: it holds them for us in its windows (never full screen
        // there: that is ours).
        if self.hosted.is_some() {
            self.host_send(hostproto::ToApp::Shortcuts(wanted(mode, false)));
        }
    }

    /// Windows key combinations are the remote computer's in the window or view shown now.
    pub(super) fn shortcuts_wanted(&self) -> bool {
        wanted(self.shortcuts.mode, self.win.as_ref().is_some_and(|w| w.fullscreen))
    }

    /// Capture or release the compositor's shortcuts after focus or fullscreen changes.
    pub(super) fn update_shortcuts(&mut self) {
        let fullscreen = self.win.as_ref().is_some_and(|w| w.fullscreen);
        let qh = self.qh();
        let s = &mut self.shortcuts;
        let target = s.focus.clone().filter(|_| wanted(s.mode, fullscreen));
        if s.inhibitor.as_ref().map(|(_, f)| f) == target.as_ref() {
            return;
        }
        s.release();
        let (Some(surface), Some(seat)) = (target, s.seat.clone()) else { return };
        let Some(m) = &s.manager else {
            if !s.told {
                s.told = true;
                eprintln!("note: this compositor can't pass shortcuts like Alt+Tab to the remote computer");
            }
            return;
        };
        // GNOME asks before it passes them on, and keeps the answer for an app it knows by
        // its desktop entry; for one without, it asks again for every window (a window for
        // each monitor, and new ones each time full screen starts).
        if !s.told {
            s.told = true;
            if super::caps::is_gnome() {
                if let Err(e) = super::caps::desktop_entry() {
                    eprintln!("note: GNOME will ask about shortcuts for every window: {e}");
                }
            }
        }
        let i = m.inhibit_shortcuts(&surface, &seat, &qh, ());
        s.inhibitor = Some((i, surface));
    }
}

impl Dispatch<ZwpKeyboardShortcutsInhibitManagerV1, ()> for App {
    /// The manager has no events.
    fn event(
        _: &mut Self,
        _: &ZwpKeyboardShortcutsInhibitManagerV1,
        _: <ZwpKeyboardShortcutsInhibitManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpKeyboardShortcutsInhibitorV1, ()> for App {
    /// The compositor turned capture on or off (it may let the user take shortcuts back).
    fn event(
        _: &mut Self,
        _: &ZwpKeyboardShortcutsInhibitorV1,
        ev: zwp_keyboard_shortcuts_inhibitor_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match ev {
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Active => eprintln!("shortcuts go to the remote computer"),
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Inactive => eprintln!("shortcuts stay local"),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_follow_mstsc() {
        assert!(!wanted(KeyboardHook::Local, true));
        assert!(wanted(KeyboardHook::Remote, false));
        assert!(wanted(KeyboardHook::FullscreenOnly, true));
        assert!(!wanted(KeyboardHook::FullscreenOnly, false));
    }
}
