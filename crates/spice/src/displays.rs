//! A machine's displays as one desktop.
//!
//! A machine has several displays in one of two ways. Each may be a device's of its own,
//! or an output with a picture of its own (QEMU's virtio graphics; QXL under Windows):
//! then each is a display channel, and nothing says where it lies beside the others. Or
//! one device has several outputs (QXL under Linux): then one channel's surface holds
//! them all, and the server says which part of it each one shows. The surface may be
//! wider than what they show.
//!
//! The machine's displays are numbered, and its agent takes a layout and the pointer by
//! those numbers. A guest that isn't told where they lie, or doesn't listen (the agent has
//! no word for it yet), puts them from left to right in that order.
//!
//! A display that is off is not told of as such: QEMU goes on showing a picture for it, a
//! line of text on black, as large as its last one was. So one that was asked off is taken
//! to be off. (A guest takes some seconds for it, in which it moves the windows there.)

use remote::Rect;

/// The most displays a machine is taken to have (the library's own limit).
pub const MOST: usize = 16;

/// The picture of QEMU's for a display that was never on, and the first one a device makes,
/// are no larger than this; no system shows a second display so small unless it was asked to.
const OFF: (i32, i32) = (640, 480);

/// A display channel with a picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub channel: i32,
    pub surface: (i32, i32),
    /// The parts of it that are displays, by number, as the server says; none: it doesn't.
    pub monitors: Vec<(i32, Rect)>,
}

impl Shown {
    /// The parts said to be displays are of another surface: the server says the new ones
    /// a moment after it.
    pub fn unsettled(&self) -> bool {
        !self.monitors.iter().any(|(_, r)| inside(r, self.surface))
    }
}

/// A display of the machine's: a part of a channel's surface, and its place in the desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Head {
    pub number: i32,
    pub channel: i32,
    pub from: Rect,
    pub x: i32,
    pub y: i32,
}

impl Head {
    fn place(&self) -> Rect {
        Rect { x: self.x, y: self.y, ..self.from }
    }
}

/// The displays that are on, in one desktop that begins at 0, 0.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Desktop {
    pub heads: Vec<Head>,
    pub width: i32,
    pub height: i32,
}

/// These places, moved so that they begin at 0, 0.
pub fn from_zero(mut places: Vec<Rect>) -> Vec<Rect> {
    let (x, y) = (places.iter().map(|r| r.x).min().unwrap_or(0), places.iter().map(|r| r.y).min().unwrap_or(0));
    for r in &mut places {
        (r.x, r.y) = (r.x - x, r.y - y);
    }
    places
}

fn inside(r: &Rect, (width, height): (i32, i32)) -> bool {
    r.x >= 0 && r.y >= 0 && r.width > 0 && r.height > 0 && r.width <= width - r.x && r.height <= height - r.y
}

fn meet(a: &Rect, b: &Rect) -> Option<Rect> {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    let (right, bottom) = ((a.x + a.width).min(b.x + b.width), (a.y + a.height).min(b.y + b.height));
    (x < right && y < bottom).then_some(Rect { x, y, width: right - x, height: bottom - y })
}

impl Desktop {
    /// The desktop these make, `asked` being the places asked for last, by number, if any
    /// were: further ones are off then. One channel's displays are where its surface has them. Several channels' are where
    /// they were asked to be, if they have the sizes asked for, else side by side.
    pub fn of(shown: &[Shown], asked: &[Rect]) -> Self {
        let several = shown.len() > 1;
        let mut heads: Vec<Head> = Vec::new();
        for s in shown {
            let whole = Rect { x: 0, y: 0, width: s.surface.0, height: s.surface.1 };
            let mut monitors: Vec<(i32, Rect)> = s.monitors.iter().filter(|(_, r)| inside(r, s.surface)).copied().collect();
            if monitors.is_empty() {
                monitors.push((0, whole));
            }
            for (id, from) in monitors {
                // (A display that shows the same as another is one of ours.)
                if !heads.iter().any(|h| h.channel == s.channel && h.from == from) {
                    heads.push(Head { number: if s.channel == 0 { id } else { s.channel }, channel: s.channel, from, x: from.x, y: from.y });
                }
            }
        }
        let wanted = |h: &Head| usize::try_from(h.number).ok().and_then(|n| asked.get(n)).filter(|r| (r.width, r.height) == (h.from.width, h.from.height));
        let on = |h: &Head| asked.is_empty() || (h.number as usize) < asked.len();
        if heads.iter().any(on) {
            heads.retain(on);
        }
        if several {
            heads.retain(|h| h.number == 0 || h.from.width > OFF.0 || h.from.height > OFF.1 || wanted(h).is_some());
        }
        heads.sort_by_key(|h| h.number);
        if several && heads.iter().all(|h| wanted(h).is_some()) {
            for h in &mut heads {
                let r = asked[h.number as usize];
                (h.x, h.y) = (r.x, r.y);
            }
        } else if several {
            let (mut left, mut channel) = (0, None);
            let mut shift = (0, 0);
            for i in 0..heads.len() {
                if channel != Some(heads[i].channel) {
                    channel = Some(heads[i].channel);
                    let of_it = || heads.iter().filter(|h| Some(h.channel) == channel).map(|h| h.from);
                    shift = (left - of_it().map(|r| r.x).min().unwrap_or(0), -of_it().map(|r| r.y).min().unwrap_or(0));
                    left += of_it().map(|r| r.x + r.width).max().unwrap_or(0) - of_it().map(|r| r.x).min().unwrap_or(0);
                }
                let h = &mut heads[i];
                (h.x, h.y) = (h.from.x + shift.0, h.from.y + shift.1);
            }
        }
        let places = from_zero(heads.iter().map(Head::place).collect());
        for (h, r) in heads.iter_mut().zip(places) {
            (h.x, h.y) = (r.x, r.y);
        }
        let (width, height) = (heads.iter().map(|h| h.x + h.from.width).max().unwrap_or(0), heads.iter().map(|h| h.y + h.from.height).max().unwrap_or(0));
        Self { heads, width, height }
    }

    /// Each display's part of the desktop.
    pub fn screens(&self) -> Vec<Rect> {
        self.heads.iter().map(Head::place).collect()
    }

    /// The displays are as asked: these, there, and no other.
    pub fn is(&self, asked: &[Rect]) -> bool {
        self.heads.len() == asked.len() && self.heads.iter().zip(asked).zip(0..).all(|((h, r), n)| h.number == n && h.place() == *r)
    }

    /// The display that (`x`, `y`) of the desktop is on, or the nearest, and the place on it.
    pub fn at(&self, x: i32, y: i32) -> Option<(i32, i32, i32)> {
        let within = |h: &Head| (x.clamp(h.x, h.x + h.from.width - 1), y.clamp(h.y, h.y + h.from.height - 1));
        let far = |h: &Head| {
            let (nx, ny) = within(h);
            i64::from(x - nx).pow(2) + i64::from(y - ny).pow(2)
        };
        let h = self.heads.iter().min_by_key(|h| far(h))?;
        let (nx, ny) = within(h);
        Some((h.number, nx - h.x, ny - h.y))
    }

    /// The parts of `rect` of `channel`'s surface that show, and how far each moves to its
    /// place in the desktop.
    pub fn parts(&self, channel: i32, rect: Rect) -> impl Iterator<Item = (Rect, i32, i32)> + '_ {
        self.heads.iter().filter(move |h| h.channel == channel).filter_map(move |h| Some((meet(&h.from, &rect)?, h.x - h.from.x, h.y - h.from.y)))
    }

    /// The displays cover all of it.
    pub fn full(&self) -> bool {
        let area = |w: i32, h: i32| i64::from(w) * i64::from(h);
        self.heads.iter().map(|h| area(h.from.width, h.from.height)).sum::<i64>() >= area(self.width, self.height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect { x, y, width, height }
    }
    fn channel(channel: i32, width: i32, height: i32) -> Shown {
        Shown { channel, surface: (width, height), monitors: vec![(0, rect(0, 0, width, height))] }
    }

    #[test]
    fn displays_of_their_own_lie_side_by_side_or_as_asked() {
        let two = [channel(0, 1000, 700), channel(1, 800, 600)];
        let d = Desktop::of(&two, &[]);
        assert_eq!((d.width, d.height, d.screens()), (1800, 700, vec![rect(0, 0, 1000, 700), rect(1000, 0, 800, 600)]));
        assert!(!d.full());
        // As asked, once they have the sizes.
        let asked = [rect(0, 0, 1000, 700), rect(200, 700, 800, 600)];
        let d = Desktop::of(&two, &asked);
        assert_eq!((d.width, d.height, d.is(&asked)), (1000, 1300, true));
        let d = Desktop::of(&[channel(0, 1000, 700), channel(1, 1024, 768)], &asked);
        assert_eq!((d.screens()[1], d.is(&asked)), (rect(1000, 0, 1024, 768), false));
        // One was asked for: the other is off, whatever it shows still.
        let d = Desktop::of(&two, &asked[..1]);
        assert_eq!((d.width, d.is(&asked[..1])), (1000, true));
    }

    #[test]
    fn a_display_that_is_off_is_left_out() {
        // QEMU's picture for it, and a device's first one.
        for (w, h) in [(640, 480), (64, 64)] {
            let shown = [channel(0, 1280, 800), channel(1, w, h)];
            assert_eq!(Desktop::of(&shown, &[]).screens(), [rect(0, 0, 1280, 800)]);
            // But for one asked to be so small, or the first.
            assert_eq!(Desktop::of(&shown, &[rect(0, 0, 1280, 800), rect(1280, 0, w, h)]).heads.len(), 2);
            assert_eq!(Desktop::of(&[channel(0, w, h), channel(1, 1280, 800)], &[]).heads.len(), 2);
            assert_eq!(Desktop::of(&[channel(0, w, h)], &[]).heads.len(), 1);
        }
        assert_eq!(Desktop::of(&[], &[]), Desktop::default());
    }

    #[test]
    fn one_surface_with_several_displays() {
        // As Linux has them on QXL: the surface is wider than what they show.
        let shown = |monitors| [Shown { channel: 0, surface: (1856, 768), monitors }];
        let both = vec![(0, rect(0, 0, 1024, 768)), (1, rect(1024, 0, 800, 600))];
        let d = Desktop::of(&shown(both.clone()), &[]);
        assert_eq!((d.width, d.height, d.heads.len()), (1824, 768, 2));
        assert!(!shown(both.clone())[0].unsettled() && shown(vec![]).iter().chain(&shown(vec![(0, rect(0, 0, 1900, 768))])).all(Shown::unsettled));
        assert_eq!(d.at(1100, 20), Some((1, 76, 20)));
        // One part of it is all of the desktop then.
        let d = Desktop::of(&shown(both[1..].to_vec()), &[]);
        assert_eq!((d.width, d.height, d.screens()), (800, 600, vec![rect(0, 0, 800, 600)]));
        assert_eq!(d.parts(0, rect(1000, 0, 100, 10)).collect::<Vec<_>>(), [(rect(1024, 0, 76, 10), -1024, 0)]);
        // One was asked for: the other goes, unless it is the only one there is.
        let one = [rect(0, 0, 1024, 768)];
        assert_eq!(Desktop::of(&shown(both.clone()), &one).screens(), one);
        assert_eq!(Desktop::of(&shown(both[1..].to_vec()), &one).heads.len(), 1);
        // Two that show the same are one. What isn't in the surface isn't believed.
        assert_eq!(Desktop::of(&shown(vec![both[0], (1, both[0].1)]), &[]).heads.len(), 1);
        assert_eq!(Desktop::of(&shown(vec![(0, rect(0, 0, 2000, 768)), (1, rect(-1, 0, 5, 5)), (2, rect(i32::MAX, 0, i32::MAX, 5))]), &[]).screens(), [rect(0, 0, 1856, 768)]);
    }

    #[test]
    fn a_place_is_on_the_display_there_or_the_nearest() {
        let d = Desktop::of(&[channel(0, 1000, 700), channel(1, 800, 600)], &[]);
        for ((x, y), is) in [((0, 0), (0, 0, 0)), ((999, 699), (0, 999, 699)), ((1000, 0), (1, 0, 0)), ((1500, 690), (1, 500, 599)), ((5000, -5), (1, 799, 0))] {
            assert_eq!(d.at(x, y), Some(is), "{x},{y}");
        }
        assert_eq!(Desktop::default().at(1, 1), None);
        assert_eq!(d.parts(1, rect(10, 10, 20, 20)).collect::<Vec<_>>(), [(rect(10, 10, 20, 20), 1000, 0)]);
    }
}
