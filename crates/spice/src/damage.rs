//! What changed of a picture since it was last copied.

use remote::Rect;

/// Rectangles kept apart; with more, they become the one around them all.
const MOST: usize = 16;

/// The parts of a `width`×`height` picture that changed: rectangles inside it that don't
/// overlap.
#[derive(Debug, Default)]
pub struct Damage {
    width: i32,
    height: i32,
    rects: Vec<Rect>,
}

impl Damage {
    /// Nothing changed yet of a picture of this size.
    pub fn new(width: i32, height: i32) -> Self {
        Self { width: width.max(0), height: height.max(0), rects: Vec::new() }
    }

    /// All of it.
    pub fn all(&mut self) {
        self.rects.clear();
        self.add(0, 0, self.width, self.height);
    }

    /// This rectangle, as far as it is in the picture (the server's numbers: any).
    pub fn add(&mut self, x: i32, y: i32, width: i32, height: i32) {
        let right = x.saturating_add(width.max(0)).min(self.width);
        let bottom = y.saturating_add(height.max(0)).min(self.height);
        let (x, y) = (x.max(0), y.max(0));
        if right <= x || bottom <= y {
            return;
        }
        let mut new = Rect { x, y, width: right - x, height: bottom - y };
        // Joined with each it meets; the larger one may meet others.
        while let Some(i) = self.rects.iter().position(|r| meets(r, &new)) {
            new = around(&self.rects.swap_remove(i), &new);
        }
        self.rects.push(new);
        if self.rects.len() > MOST {
            let all = self.rects.drain(..).reduce(|a, b| around(&a, &b));
            self.rects.extend(all);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    /// What changed, which is then none.
    pub fn take(&mut self) -> Vec<Rect> {
        std::mem::take(&mut self.rects)
    }
}

fn meets(a: &Rect, b: &Rect) -> bool {
    a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
}

fn around(a: &Rect, b: &Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    Rect { x, y, width: (a.x + a.width).max(b.x + b.width) - x, height: (a.y + a.height).max(b.y + b.height) - y }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect { x, y, width, height }
    }

    #[test]
    fn a_rectangle_is_cut_to_the_picture() {
        let mut d = Damage::new(100, 50);
        d.add(-10, -10, 20, 20);
        d.add(90, 40, i32::MAX, i32::MAX);
        assert_eq!(d.take(), [r(0, 0, 10, 10), r(90, 40, 10, 10)]);
        for (x, y, w, h) in [(100, 0, 5, 5), (0, 50, 5, 5), (0, 0, 0, 5), (0, 0, -5, 5), (i32::MIN, 0, 5, 5), (i32::MAX, 0, i32::MAX, 5)] {
            d.add(x, y, w, h);
            assert!(d.is_empty(), "{x},{y} {w}x{h}");
        }
        d.all();
        assert_eq!(d.take(), [r(0, 0, 100, 50)]);
        let mut none = Damage::new(-1, 5);
        none.all();
        assert!(none.is_empty());
    }

    #[test]
    fn rectangles_that_meet_become_one_and_many_become_one() {
        let mut d = Damage::new(1000, 1000);
        d.add(0, 0, 10, 10);
        d.add(20, 0, 10, 10);
        assert_eq!(d.rects.len(), 2);
        // Over both: all three are one.
        d.add(5, 5, 20, 10);
        assert_eq!(d.take(), [r(0, 0, 30, 15)]);
        // Side by side isn't over each other.
        d.add(0, 0, 10, 10);
        d.add(10, 0, 10, 10);
        assert_eq!(d.take().len(), 2);
        for i in 0..=MOST as i32 {
            d.add(i * 20, i * 20, 10, 10);
        }
        assert_eq!(d.take(), [r(0, 0, MOST as i32 * 20 + 10, MOST as i32 * 20 + 10)]);
    }
}
