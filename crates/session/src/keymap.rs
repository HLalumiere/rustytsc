//! Linux evdev key codes (what `wl_keyboard.key` reports) to RDP scancodes.
//!
//! Scancodes are physical key positions, so this table doesn't depend on the local
//! keyboard layout: the server applies its own. Values use FreeRDP's `RDP_SCANCODE_*`
//! encoding, with 0x100 marking an E0-prefixed (extended) key.

/// The extended-key bit in FreeRDP's scancode encoding.
pub const EXT: u32 = 0x100;
/// Pause/Break. It isn't an ordinary make/break key; see [`is_pause`].
pub const PAUSE: u32 = 0x46 | EXT;
/// Scroll Lock.
pub const SCROLL_LOCK: u32 = 0x46;

/// RDP scancode for an evdev key code, or `None` for keys RDP has no code for (most
/// multimedia and vendor keys).
pub fn scancode(evdev: u32) -> Option<u32> {
    let sc = match evdev {
        // KEY_ESC..KEY_KPDOT and KEY_102ND..KEY_F12 are set-1 scancodes as is.
        1..=83 | 86..=88 => evdev,
        89 => 0x73,        // KEY_RO (JP)
        92 => 0x79,        // KEY_HENKAN (JP convert)
        93 => 0x70,        // KEY_KATAKANAHIRAGANA
        94 => 0x7B,        // KEY_MUHENKAN (JP non-convert)
        96 => 0x1C | EXT,  // KEY_KPENTER
        97 => 0x1D | EXT,  // KEY_RIGHTCTRL
        98 => 0x35 | EXT,  // KEY_KPSLASH
        99 => 0x37 | EXT,  // KEY_SYSRQ (Print Screen)
        100 => 0x38 | EXT, // KEY_RIGHTALT (AltGr)
        102 => 0x47 | EXT, // KEY_HOME
        103 => 0x48 | EXT, // KEY_UP
        104 => 0x49 | EXT, // KEY_PAGEUP
        105 => 0x4B | EXT, // KEY_LEFT
        106 => 0x4D | EXT, // KEY_RIGHT
        107 => 0x4F | EXT, // KEY_END
        108 => 0x50 | EXT, // KEY_DOWN
        109 => 0x51 | EXT, // KEY_PAGEDOWN
        110 => 0x52 | EXT, // KEY_INSERT
        111 => 0x53 | EXT, // KEY_DELETE
        113 => 0x20 | EXT, // KEY_MUTE
        114 => 0x2E | EXT, // KEY_VOLUMEDOWN
        115 => 0x30 | EXT, // KEY_VOLUMEUP
        116 => 0x5E | EXT, // KEY_POWER
        117 => 0x59,       // KEY_KPEQUAL
        119 => PAUSE,      // KEY_PAUSE
        121 => 0x7E,       // KEY_KPCOMMA (ABNT C2)
        122 => 0x72,       // KEY_HANGEUL
        123 => 0x71,       // KEY_HANJA
        124 => 0x7D,       // KEY_YEN
        125 => 0x5B | EXT, // KEY_LEFTMETA
        126 => 0x5C | EXT, // KEY_RIGHTMETA
        127 => 0x5D | EXT, // KEY_COMPOSE (Menu/Apps)
        128 => 0x68 | EXT, // KEY_STOP (browser stop)
        140 => 0x21 | EXT, // KEY_CALC
        142 => 0x5F | EXT, // KEY_SLEEP
        143 => 0x63 | EXT, // KEY_WAKEUP
        155 => 0x6C | EXT, // KEY_MAIL
        156 => 0x66 | EXT, // KEY_BOOKMARKS (browser favorites)
        157 => 0x6B | EXT, // KEY_COMPUTER (launch app 1)
        158 => 0x6A | EXT, // KEY_BACK
        159 => 0x69 | EXT, // KEY_FORWARD
        163 => 0x19 | EXT, // KEY_NEXTSONG
        164 => 0x22 | EXT, // KEY_PLAYPAUSE
        165 => 0x10 | EXT, // KEY_PREVIOUSSONG
        166 => 0x24 | EXT, // KEY_STOPCD
        172 => 0x32 | EXT, // KEY_HOMEPAGE
        173 => 0x67 | EXT, // KEY_REFRESH
        183..=193 => 0x64 + (evdev - 183), // KEY_F13..KEY_F23
        194 => 0x76,                       // KEY_F24
        217 => 0x65 | EXT,                 // KEY_SEARCH
        226 => 0x6D | EXT,                 // KEY_MEDIA (media select)
        _ => return None,
    };
    Some(sc)
}

/// True for the Pause key. Without Ctrl it must be sent as FreeRDP's special pause
/// sequence on press (and nothing on release); with Ctrl it is Ctrl+Break, an ordinary
/// extended key. This matches xfreerdp.
pub fn is_pause(scancode: u32) -> bool {
    scancode == PAUSE
}

/// Whether a Pause press or release goes out as an ordinary key (Ctrl+Break): a press
/// with Ctrl down, or the release of a press that went out so (`sent_down`), whatever
/// Ctrl is by then. Otherwise a press is the pause sequence and a release nothing.
pub fn pause_as_key(down: bool, ctrl: bool, sent_down: bool) -> bool {
    if down {
        ctrl
    } else {
        sent_down
    }
}

/// True for Shift, Ctrl, Alt and the Windows keys, left or right.
pub fn is_modifier(scancode: u32) -> bool {
    matches!(scancode, 0x2A | 0x36 | 0x1D | 0x38 | 0x11D | 0x138 | 0x15B | 0x15C)
}

/// Left Ctrl's scancode.
pub const LEFT_CTRL: u32 = 0x1D;

/// Either Ctrl.
pub fn is_ctrl(scancode: u32) -> bool {
    matches!(scancode, LEFT_CTRL | 0x11D)
}

/// AltGr's scancode, the right Alt.
pub const ALT_GR: u32 = 0x138;

/// Either Alt (AltGr is the right one).
pub fn is_alt(scancode: u32) -> bool {
    matches!(scancode, 0x38 | ALT_GR)
}

/// Either Windows key.
pub fn is_win(scancode: u32) -> bool {
    matches!(scancode, 0x15B | 0x15C)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_block_is_identity() {
        assert_eq!(scancode(1), Some(0x01)); // Esc
        assert_eq!(scancode(30), Some(0x1E)); // A
        assert_eq!(scancode(57), Some(0x39)); // Space
        assert_eq!(scancode(86), Some(0x56)); // the ISO key left of Z
        assert_eq!(scancode(88), Some(0x58)); // F12
        assert_eq!(scancode(84), None);
        assert_eq!(scancode(0), None);
    }

    #[test]
    fn extended_keys_match_freerdp() {
        // Values from FreeRDP's include/freerdp/scancode.h.
        assert_eq!(scancode(97), Some(0x11D)); // RDP_SCANCODE_RCONTROL
        assert_eq!(scancode(100), Some(0x138)); // RDP_SCANCODE_RMENU
        assert_eq!(scancode(125), Some(0x15B)); // RDP_SCANCODE_LWIN
        assert_eq!(scancode(111), Some(0x153)); // RDP_SCANCODE_DELETE
        assert_eq!(scancode(99), Some(0x137)); // RDP_SCANCODE_PRINTSCREEN
        assert_eq!(scancode(158), Some(0x16A)); // RDP_SCANCODE_BROWSER_BACK
        assert_eq!(scancode(122), Some(0x72)); // RDP_SCANCODE_HANGUL
        assert_eq!(scancode(193), Some(0x6E)); // RDP_SCANCODE_F23
        assert!(is_pause(scancode(119).unwrap()));
    }

    #[test]
    fn ctrl_break_is_released_after_ctrl() {
        // Ctrl down, Pause down: Ctrl+Break goes down.
        assert!(pause_as_key(true, true, false));
        // Ctrl up first, then Pause up: it still goes up.
        assert!(pause_as_key(false, false, true));
        // Plain Pause: the sequence on press, nothing on release, even with Ctrl down
        // by then.
        assert!(!pause_as_key(true, false, false));
        assert!(!pause_as_key(false, true, false));
    }

    #[test]
    fn modifier_keys() {
        // Shift, Ctrl, Alt, Meta, left then right.
        for k in [42, 54, 29, 97, 56, 100, 125, 126] {
            assert!(is_modifier(scancode(k).unwrap()), "evdev {k}");
        }
        // A, Caps Lock, Num Lock.
        for k in [30, 58, 69] {
            assert!(!is_modifier(scancode(k).unwrap()), "evdev {k}");
        }
    }

    #[test]
    fn no_two_keys_share_a_scancode() {
        let mut seen = std::collections::HashMap::new();
        for k in 0..256 {
            if let Some(sc) = scancode(k) {
                assert!(seen.insert(sc, k).is_none(), "evdev {k} and {} both give {sc:#x}", seen[&sc]);
            }
        }
    }
}
