//! Dead keys and the Compose key for local text. Keys from our windows (Wayland) and
//! from the app's tabs (GTK, which hands over keysyms uncomposed) both come through here.
//!
//! SCTK's composed text isn't used: it also feeds its compose state with shortcuts, and
//! again with a held key when the modifiers change, so that letting go of Shift before a
//! dead diaeresis ends the sequence early.

use smithay_client_toolkit::seat::keyboard::Keysym;
use std::ffi::OsString;
use xkbcommon::xkb::{self, compose};

#[derive(Default)]
pub struct Composer {
    /// None until the first key, or for a locale with no compose table.
    state: Option<compose::State>,
    loaded: bool,
    /// The last key that typed something, and what: its repeats type the same.
    last: Option<(u32, String)>,
}

impl Composer {
    /// What a press of key `evdev` types: empty for a key that makes no text, or for a
    /// `shortcut`, and None for one that only takes part in a sequence (or breaks it
    /// off), which the server must not see.
    pub fn press(&mut self, evdev: u32, keysym: Keysym, repeat: bool, shortcut: bool) -> Option<String> {
        let plain = || keysym.key_char().map(String::from).unwrap_or_default();
        if repeat {
            return Some(match &self.last {
                Some((key, text)) if *key == evdev && !shortcut => text.clone(),
                _ => plain(),
            });
        }
        self.last = None;
        if shortcut {
            // Modifiers leave a sequence as it is; any other shortcut ends it.
            if !keysym.is_modifier_key() {
                self.reset();
            }
            return Some(String::new());
        }
        self.load();
        let text = match self.state.as_mut() {
            Some(state) => match state.feed(keysym) {
                // A modifier.
                compose::FeedResult::Ignored => return Some(String::new()),
                compose::FeedResult::Accepted => match state.status() {
                    compose::Status::Nothing => plain(),
                    compose::Status::Composed => state.utf8().unwrap_or_default(),
                    compose::Status::Composing | compose::Status::Cancelled => return None,
                },
            },
            None => plain(),
        };
        self.last = Some((evdev, text.clone()));
        Some(text)
    }

    /// Forget a sequence begun (the keyboard went elsewhere).
    pub fn reset(&mut self) {
        if let Some(state) = self.state.as_mut() {
            state.reset();
        }
        self.last = None;
    }

    /// The locale's table, found as SCTK finds it.
    fn load(&mut self) {
        if std::mem::replace(&mut self.loaded, true) {
            return;
        }
        let locale = ["LC_ALL", "LC_CTYPE", "LANG"].iter().find_map(|name| std::env::var_os(name).filter(|v| !v.is_empty())).unwrap_or_else(|| OsString::from("C"));
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        match compose::Table::new_from_locale(&context, &locale, compose::COMPILE_NO_FLAGS) {
            Ok(table) => self.state = Some(compose::State::new(&table, compose::STATE_NO_FLAGS)),
            Err(()) => eprintln!("keyboard: no compose table for this locale, dead keys won't combine"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dead_keys_and_compose_type_one_character_every_time() {
        let table = "<dead_acute> <a> : \"á\"\n<dead_diaeresis> <u> : \"ü\"\n<Multi_key> <apostrophe> <e> : \"é\"\n";
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let table = compose::Table::new_from_buffer(&context, table, "C", compose::FORMAT_TEXT_V1, compose::COMPILE_NO_FLAGS).unwrap();
        let mut c = Composer { state: Some(compose::State::new(&table, compose::STATE_NO_FLAGS)), loaded: true, last: None };
        let mut press = |key, sym, repeat, shortcut| c.press(key, sym, repeat, shortcut);
        let text = |s: &str| Some(s.to_owned());

        // The second time as the first: no accent is left waiting anywhere.
        for _ in 0..2 {
            assert_eq!(press(40, Keysym::dead_acute, false, false), None);
            assert_eq!(press(30, Keysym::a, false, false), text("á"));
            assert_eq!(press(30, Keysym::a, true, false), text("á"));
        }
        // Shift going down or up in between changes nothing.
        assert_eq!(press(40, Keysym::dead_diaeresis, false, false), None);
        assert_eq!(press(42, Keysym::Shift_L, false, false), text(""));
        assert_eq!(press(22, Keysym::u, false, false), text("ü"));

        assert_eq!(press(100, Keysym::Multi_key, false, false), None);
        assert_eq!(press(40, Keysym::apostrophe, false, false), None);
        assert_eq!(press(18, Keysym::e, false, false), text("é"));

        // A key that doesn't fit ends the sequence and is dropped, as on the desktop.
        assert_eq!(press(40, Keysym::dead_acute, false, false), None);
        assert_eq!(press(105, Keysym::Left, false, false), None);
        assert_eq!(press(105, Keysym::Left, false, false), text(""));

        // A shortcut goes through, and the accent before it is gone.
        assert_eq!(press(40, Keysym::dead_acute, false, false), None);
        assert_eq!(press(29, Keysym::Control_L, false, false), text(""));
        assert_eq!(press(46, Keysym::c, false, true), text(""));
        assert_eq!(press(30, Keysym::a, false, false), text("a"));
    }
}
