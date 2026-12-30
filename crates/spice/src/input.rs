//! The session's input in the inputs channel's terms.

use remote::{InputEvent, MouseButton};
use spice_sys::button;

/// One call of the inputs channel. `held`: the mask of the buttons that are down, with
/// the one pressed and without the one let go, as the library's own widget says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Key { scancode: u32, down: bool },
    /// The locks to be on: bit 0 scroll, 1 num, 2 caps lock.
    Locks(u32),
    Position { x: i32, y: i32, held: i32 },
    Motion { dx: i32, dy: i32, held: i32 },
    Button { button: i32, down: bool, held: i32 },
}

/// The mouse as the server was told of it.
#[derive(Debug, Default)]
pub struct Input {
    held: i32,
    at: (i32, i32),
    /// The desktop's size: a place is inside it.
    size: (i32, i32),
    /// The guest's mouse takes motion, not a place (SPICE's "server" mouse mode).
    relative: bool,
    /// What the wheel turned beyond whole steps, in 120ths.
    wheel: i32,
}

impl Input {
    pub fn resized(&mut self, width: i32, height: i32) {
        self.size = (width, height);
    }

    pub fn set_relative(&mut self, relative: bool) {
        self.relative = relative;
    }

    /// The guest's mouse takes motion.
    pub fn relative(&self) -> bool {
        self.relative
    }

    /// The pointer goes to `x`, `y`: a place, or how far that is from the last one.
    fn go(&mut self, x: i32, y: i32) -> Option<Step> {
        let from = self.at;
        self.at = (x.clamp(0, (self.size.0 - 1).max(0)), y.clamp(0, (self.size.1 - 1).max(0)));
        let (dx, dy) = (self.at.0 - from.0, self.at.1 - from.1);
        match self.relative {
            false => Some(Step::Position { x: self.at.0, y: self.at.1, held: self.held }),
            true if (dx, dy) != (0, 0) => Some(Step::Motion { dx, dy, held: self.held }),
            true => None,
        }
    }

    fn button(&mut self, button: i32, down: bool) -> Step {
        let bit = 1 << (button - 1);
        self.held = if down { self.held | bit } else { self.held & !bit };
        Step::Button { button, down, held: self.held }
    }

    /// The calls `ev` comes to. What SPICE has no word for comes to none: a character
    /// with no key, and a wheel that turns sideways.
    pub fn steps(&mut self, ev: InputEvent) -> Vec<Step> {
        let key = |scancode, down| Step::Key { scancode, down };
        match ev {
            // (A repeat too: a guest's keyboard repeats only as it is told to.)
            InputEvent::Key { scancode, down, .. } => vec![key(scancode, down)],
            // e1 1d 45, e1 9d c5: as the library's widget sends it.
            InputEvent::Pause => vec![key(0x21d, true), key(0x45, true), key(0x21d, false), key(0x45, false)],
            InputEvent::Unicode { .. } => Vec::new(),
            InputEvent::MouseMove { x, y } => self.go(x, y).into_iter().collect(),
            InputEvent::MouseButton { button, down, x, y } => {
                let mut steps: Vec<Step> = self.go(x, y).into_iter().collect();
                steps.push(self.button(number(button), down));
                steps
            }
            InputEvent::RelMove { dx, dy } if self.relative => vec![Step::Motion { dx, dy, held: self.held }],
            InputEvent::RelMove { dx, dy } => self.go(self.at.0.saturating_add(dx), self.at.1.saturating_add(dy)).into_iter().collect(),
            InputEvent::RelButton { button, down } => vec![self.button(number(button), down)],
            InputEvent::Wheel { horizontal: true, .. } => Vec::new(),
            InputEvent::Wheel { delta, .. } => {
                self.wheel += i32::from(delta);
                let (turned, up) = (self.wheel / 120, self.wheel > 0);
                self.wheel -= turned * 120;
                let button = if up { button::UP } else { button::DOWN };
                (0..turned.abs()).flat_map(|_| [self.button(button, true), self.button(button, false)]).collect()
            }
            InputEvent::FocusIn { toggle_states } | InputEvent::SyncLocks { toggle_states } => vec![Step::Locks(u32::from(toggle_states) & 7)],
        }
    }
}

fn number(button: MouseButton) -> i32 {
    match button {
        MouseButton::Left => button::LEFT,
        MouseButton::Middle => button::MIDDLE,
        MouseButton::Right => button::RIGHT,
        MouseButton::X1 => button::SIDE,
        MouseButton::X2 => button::EXTRA,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(relative: bool) -> Input {
        Input { size: (800, 600), relative, ..Input::default() }
    }

    #[test]
    fn a_place_stays_in_the_desktop_and_names_the_buttons_held() {
        let mut i = input(false);
        assert_eq!(i.steps(InputEvent::MouseMove { x: 5, y: 6 }), [Step::Position { x: 5, y: 6, held: 0 }]);
        assert_eq!(
            i.steps(InputEvent::MouseButton { button: MouseButton::Right, down: true, x: 900, y: -4 }),
            [Step::Position { x: 799, y: 0, held: 0 }, Step::Button { button: 3, down: true, held: 4 }]
        );
        assert_eq!(i.steps(InputEvent::RelButton { button: MouseButton::X2, down: true }), [Step::Button { button: 7, down: true, held: 0x44 }]);
        assert_eq!(i.steps(InputEvent::RelButton { button: MouseButton::Right, down: false }), [Step::Button { button: 3, down: false, held: 0x40 }]);
        // Locked here, with a mouse that takes a place: the place moves.
        assert_eq!(i.steps(InputEvent::RelMove { dx: -9, dy: i32::MAX }), [Step::Position { x: 790, y: 599, held: 0x40 }]);
        // No desktop yet: its corner.
        assert_eq!(Input::default().steps(InputEvent::MouseMove { x: 5, y: 6 }), [Step::Position { x: 0, y: 0, held: 0 }]);
    }

    #[test]
    fn a_mouse_that_takes_motion_gets_how_far_the_pointer_went() {
        let mut i = input(false);
        i.steps(InputEvent::MouseMove { x: 100, y: 100 });
        i.set_relative(true);
        assert_eq!(i.steps(InputEvent::MouseMove { x: 110, y: 95 }), [Step::Motion { dx: 10, dy: -5, held: 0 }]);
        assert_eq!(i.steps(InputEvent::MouseMove { x: 110, y: 95 }), []);
        // Locked: past the desktop's edge too, and ours stays where it was.
        assert_eq!(i.steps(InputEvent::RelMove { dx: 5000, dy: 0 }), [Step::Motion { dx: 5000, dy: 0, held: 0 }]);
        assert_eq!(i.steps(InputEvent::MouseMove { x: 111, y: 95 }), [Step::Motion { dx: 1, dy: 0, held: 0 }]);
    }

    #[test]
    fn the_wheel_turns_in_whole_steps() {
        let mut i = input(false);
        let wheel = |delta| InputEvent::Wheel { delta, horizontal: false };
        assert_eq!(i.steps(wheel(60)), []);
        assert_eq!(i.steps(wheel(60)), [Step::Button { button: 4, down: true, held: 8 }, Step::Button { button: 4, down: false, held: 0 }]);
        assert_eq!(i.steps(wheel(-300)).len(), 4);
        assert_eq!(i.steps(wheel(-60)), [Step::Button { button: 5, down: true, held: 16 }, Step::Button { button: 5, down: false, held: 0 }]);
        assert_eq!(i.steps(InputEvent::Wheel { delta: 120, horizontal: true }), []);
    }

    #[test]
    fn keys_go_by_their_place_and_locks_by_their_bits() {
        let mut i = input(false);
        assert_eq!(i.steps(InputEvent::Key { scancode: 0x148, down: true, repeat: true, keysym: 0xff52 }), [Step::Key { scancode: 0x148, down: true }]);
        assert_eq!(i.steps(InputEvent::Pause).len(), 4);
        assert_eq!(i.steps(InputEvent::FocusIn { toggle_states: 0xE }), [Step::Locks(6)]);
    }
}
