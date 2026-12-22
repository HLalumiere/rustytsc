//! Keyboard and mouse input for the remote side.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    /// Back
    X1,
    /// Forward
    X2,
}

/// Input for the remote session.
///
/// Coordinates are **framebuffer** pixels: (0,0) is the top-left corner of the whole
/// remote desktop, the same origin as the picture's. With several monitors that differs
/// from monitor coordinates, which put the primary at (0,0) and can be negative (convert
/// with the `layout` crate's `Layout::to_framebuffer`). Values outside 0..=65535 are
/// clamped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputEvent {
    /// A key by its scancode: XT set 1 with the 0x100 extended bit (RDP's scancodes, as
    /// FreeRDP's `RDP_SCANCODE_*`). `keysym` is what the key types in the local layout,
    /// as an X keysym, or 0 where that isn't known: a protocol that names keys by what
    /// they type (RFB) goes by it, one that names them by their place (RDP) ignores it.
    /// A release needs none: the module remembers what it pressed.
    Key { scancode: u32, down: bool, repeat: bool, keysym: u32 },
    /// The Pause key (press only), sent as its special E1-prefixed sequence. Ctrl+Pause
    /// is Ctrl+Break: send that as an ordinary `Key` with Pause's scancode instead.
    Pause,
    /// A UTF-16 code unit, for IME/compose input that has no scancode.
    Unicode { code: u16, down: bool },
    MouseMove { x: i32, y: i32 },
    MouseButton { button: MouseButton, down: bool, x: i32, y: i32 },
    /// Relative motion (pointer locked): sent as relative events when the server takes
    /// them (RDP 10.12+), else added to the last position and sent as an absolute move.
    RelMove { dx: i32, dy: i32 },
    /// A button while the pointer is locked: no position, so the remote cursor stays put.
    RelButton { button: MouseButton, down: bool },
    /// Wheel steps in 1/120 units. Positive means up (vertical) or right (horizontal).
    Wheel { delta: i16, horizontal: bool },
    /// Window gained focus. Lock-key state: bit0 scroll, bit1 num, bit2 caps, bit3 kana.
    FocusIn { toggle_states: u16 },
    /// The local lock-key state changed while focused: set the server's to match (same
    /// bits as [`InputEvent::FocusIn`]).
    SyncLocks { toggle_states: u16 },
}

impl InputEvent {
    /// The lock-key state this event sets on the server, if it sets one.
    pub fn toggle_states(&self) -> Option<u16> {
        match *self {
            InputEvent::FocusIn { toggle_states } | InputEvent::SyncLocks { toggle_states } => Some(toggle_states),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_state_comes_from_focus_and_sync() {
        assert_eq!(InputEvent::FocusIn { toggle_states: 0x2 }.toggle_states(), Some(0x2));
        assert_eq!(InputEvent::SyncLocks { toggle_states: 0x6 }.toggle_states(), Some(0x6));
        assert_eq!(InputEvent::SyncLocks { toggle_states: 0 }.toggle_states(), Some(0));
        assert_eq!(InputEvent::Key { scancode: 0x45, down: true, repeat: false, keysym: 0 }.toggle_states(), None);
        assert_eq!(InputEvent::MouseMove { x: 1, y: 2 }.toggle_states(), None);
    }
}
