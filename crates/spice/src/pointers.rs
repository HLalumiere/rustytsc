//! Which display's pointer shows.
//!
//! Each of a machine's graphics cards has a pointer of its own, and says of it alone when
//! it has a shape, moves or is hidden. Under Windows with two QXL cards, the one that the
//! pointer isn't on is given each new shape too, and hides it again at once; the other is
//! told of nothing but moves, which the server passes on only where they bring a hidden
//! pointer back. So what one display says never speaks for another.

use std::collections::BTreeMap;

/// What a display has last said of its pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Said {
    /// It has no shape.
    Nothing,
    /// It is hidden, and has a shape to come back with or not.
    Hidden { shape: bool },
    /// It shows.
    Shape,
}

/// What is to be seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Shows {
    #[default]
    Default,
    Hidden,
    /// The shape of this display.
    Shape(i32),
}

#[derive(Debug, Default)]
pub struct Pointers {
    said: BTreeMap<i32, Said>,
    /// The displays that have shown a pointer, the latest last.
    recent: Vec<i32>,
    /// The display our pointer is on.
    on: i32,
    shows: Shows,
}

impl Pointers {
    /// Display `number` has a new shape, which shows. (Some even where it was this
    /// display's before: the shape is another.)
    pub fn set(&mut self, number: i32) -> Option<Shows> {
        self.seen(number);
        let changed = self.now();
        changed.or((self.shows == Shows::Shape(number)).then_some(self.shows))
    }

    /// Its pointer moves, and so is no longer hidden.
    pub fn moved(&mut self, number: i32) -> Option<Shows> {
        if matches!(self.said.get(&number), Some(Said::Shape | Said::Hidden { shape: true })) {
            self.seen(number);
        }
        self.now()
    }

    pub fn hide(&mut self, number: i32) -> Option<Shows> {
        let shape = matches!(self.said.get(&number), Some(Said::Shape | Said::Hidden { shape: true }));
        self.said.insert(number, Said::Hidden { shape });
        self.now()
    }

    pub fn reset(&mut self, number: i32) -> Option<Shows> {
        self.said.insert(number, Said::Nothing);
        self.now()
    }

    /// Our pointer is on display `number` now.
    pub fn on(&mut self, number: i32) -> Option<Shows> {
        self.on = number;
        self.now()
    }

    fn seen(&mut self, number: i32) {
        self.said.insert(number, Said::Shape);
        self.recent.retain(|n| *n != number);
        self.recent.push(number);
    }

    /// What is to be seen now, where that has changed.
    fn now(&mut self) -> Option<Shows> {
        let shape = |n: &i32| self.said.get(n) == Some(&Said::Shape);
        // The display our pointer is on, then the latest that shows one. (A display may be
        // a part of another's picture, with no pointer of its own; and in the moment after
        // our pointer has crossed to a display, the machine hasn't followed yet.)
        let shows = if let Some(n) = std::iter::once(&self.on).chain(self.recent.iter().rev()).find(|n| shape(n)) {
            Shows::Shape(*n)
        } else {
            match self.said.get(&self.on).or_else(|| self.said.get(self.recent.last()?)) {
                Some(Said::Hidden { .. }) => Shows::Hidden,
                _ => Shows::Default,
            }
        };
        (std::mem::replace(&mut self.shows, shows) != shows).then_some(shows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_displays_pointer_is_as_it_says() {
        let mut p = Pointers::default();
        assert_eq!(p.moved(0), None, "nothing to bring back");
        assert_eq!(p.set(0), Some(Shows::Shape(0)));
        assert_eq!(p.set(0), Some(Shows::Shape(0)), "another shape");
        assert_eq!(p.moved(0), None);
        assert_eq!(p.hide(0), Some(Shows::Hidden));
        assert_eq!(p.hide(0), None);
        assert_eq!(p.moved(0), Some(Shows::Shape(0)));
        assert_eq!(p.reset(0), Some(Shows::Default));
        assert_eq!(p.moved(0), None, "its shape is gone");
        assert_eq!(p.hide(0), Some(Shows::Hidden));
        assert_eq!(p.moved(0), None);
    }

    /// Windows with two QXL cards, as read from their rings.
    #[test]
    fn a_display_that_hides_its_pointer_hides_no_others() {
        let mut p = Pointers::default();
        assert_eq!(p.set(0), Some(Shows::Shape(0)));
        for _ in 0..3 {
            // (Not for a moment either: that would flicker.)
            assert_eq!((p.set(1), p.hide(1)), (None, None));
            assert_eq!((p.moved(1), p.hide(1)), (None, None));
            assert_eq!(p.moved(0), None);
        }
        // Across to the second display, where the machine follows a moment later, and back.
        assert_eq!(p.on(1), None);
        assert_eq!(p.moved(1), Some(Shows::Shape(1)));
        assert_eq!((p.set(0), p.hide(0)), (None, None));
        assert_eq!(p.on(0), None);
        assert_eq!(p.moved(0), Some(Shows::Shape(0)));
        assert_eq!(p.hide(1), None);
        // Hidden on both, as by a program that types or plays a film.
        assert_eq!(p.hide(0), Some(Shows::Hidden));
        assert_eq!(p.on(1), None);
    }

    /// Where our pointer is isn't known (the machine takes how far the mouse moves), or is
    /// a part of the first display's picture.
    #[test]
    fn the_latest_shows_where_the_display_under_the_pointer_says_nothing() {
        let mut p = Pointers::default();
        assert_eq!(p.hide(1), None, "a second display that never had one");
        assert_eq!(p.set(1), Some(Shows::Shape(1)));
        assert_eq!(p.hide(1), Some(Shows::Hidden));
        assert_eq!(p.set(0), Some(Shows::Shape(0)));
        assert_eq!(p.on(2), None);
        assert_eq!(p.hide(0), Some(Shows::Hidden));
        assert_eq!(p.moved(1), Some(Shows::Shape(1)));
    }
}
