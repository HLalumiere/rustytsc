//! A still picture made exact again.
//!
//! A server sends JPEG where we asked for a quality (in Tight), and what it sent stays
//! on screen as it came until that part of the desktop changes. Most servers leave it
//! at that (x11vnc and the others built on LibVNCServer): a photo or a film that
//! stopped keeps its JPEG marks for as long as it stands. TigerVNC's sends the part
//! again once the picture is quiet, as JPEG of its best quality: near the exact
//! picture (colours off by 4 of 255 at the most, measured on Xvnc 1.13), and not it.
//!
//! So we keep count of **what last came as JPEG** ([`Lossy`], by squares of [`TILE`]
//! pixels), and once no JPEG has come for [`QUIET`] the session asks for those parts
//! again, exact: SetEncodings without a JPEG quality (RFC 6143, 7.5.2, and Tight's
//! quality levels in the community specification: without one a server sends no JPEG),
//! a FramebufferUpdateRequest that isn't incremental for the part (7.5.3), and, when
//! its answer is in, SetEncodings as it was before. Nothing here is beyond the texts:
//! it is what a client does that wants a part of the picture again.
//!
//! **In pieces**, each no more than the link carries in [`PIECE`], as far as its speed
//! is known ([`budget`]): what moves next waits behind one piece at most. A piece's
//! answer says what exact pixels weigh on this desktop, for the size of the next.
//!
//! **What is not repaired:** parts that came as H.264 (a server that sends it would
//! send it again, and refines its own pictures), and anything on a server that sends
//! JPEG whatever was asked: an answer with JPEG in it is a failed try, and the wait
//! before the next doubles each time ([`wait`]).
//!
//! The map counts a rectangle's pixels square by square: Tight cuts what it sends where
//! it likes, and a square is exact again once exact rectangles of one update have
//! covered all of it.
use std::time::Duration;

/// The side of the map's squares, in pixels: JPEG's largest block.
pub const TILE: u16 = 16;
/// How long no JPEG must have come before a repair begins: the picture stands still.
pub const QUIET: Duration = Duration::from_millis(500);
/// What a piece may take to arrive.
pub const PIECE: Duration = Duration::from_millis(200);
/// How long a piece's answer is waited for.
pub const ANSWER: Duration = Duration::from_secs(3);
/// The longest wait before another try, after tries that failed.
pub const LONGEST: Duration = Duration::from_secs(60);
/// The pixels of a piece where the link's speed isn't known, and the least of any.
pub const UNKNOWN: u64 = 512 * 512;
pub const LEAST: u64 = 64 * 64;
/// What an exact pixel is taken to weigh, in bytes, before an answer has said: a photo's,
/// in Tight.
pub const WEIGHT: f64 = 1.0;

/// A rectangle of the desktop: x, y, width, height.
pub type Place = (u16, u16, u16, u16);

/// The wait before a repair, after `failures` tries in a row that failed: `quiet`,
/// doubled for each, and [`LONGEST`] at the most.
pub fn wait(quiet: Duration, failures: u32) -> Duration {
    quiet.saturating_mul(1 << failures.min(16)).min(LONGEST.max(quiet))
}

/// The pixels of a piece on a link of `kbps`, where an exact pixel weighs `weight` bytes.
pub fn budget(kbps: Option<u32>, weight: f64) -> u64 {
    match kbps {
        Some(kbps) => ((f64::from(kbps) * 125.0 * PIECE.as_secs_f64() / weight.max(0.01)) as u64).max(LEAST),
        None => UNKNOWN,
    }
}

/// What an exact pixel weighs, going by an answer of `bytes` for `pixels`.
pub fn weight(bytes: u64, pixels: u64) -> Option<f64> {
    (pixels > 0).then(|| (bytes as f64 / pixels as f64).clamp(0.01, 4.0))
}

/// Which squares of the desktop hold what came as JPEG.
#[derive(Debug, Clone, Default)]
pub struct Lossy {
    width: u16,
    height: u16,
    cols: usize,
    rows: usize,
    lossy: Vec<bool>,
    /// The pixels of each square that exact rectangles of the update being read have
    /// covered since JPEG last came for it, and one; 0 for a square they haven't
    /// touched. And the squares they have.
    covered: Vec<u16>,
    touched: Vec<usize>,
    count: usize,
}

impl Lossy {
    pub fn new(width: u16, height: u16) -> Self {
        let mut map = Self::default();
        map.resize(width, height);
        map
    }

    /// A desktop of this size, with nothing on it yet.
    pub fn resize(&mut self, width: u16, height: u16) {
        let (cols, rows) = (usize::from(width.div_ceil(TILE)), usize::from(height.div_ceil(TILE)));
        *self = Self { width, height, cols, rows, lossy: vec![false; cols * rows], covered: vec![0; cols * rows], touched: Vec::new(), count: 0 };
    }

    /// The squares a rectangle touches: columns and rows, each from and to (not
    /// included). None for one that is empty or outside the desktop.
    fn squares(&self, (x, y, w, h): Place) -> Option<(usize, usize, usize, usize)> {
        let (x1, y1) = ((u32::from(x) + u32::from(w)).min(self.width.into()), (u32::from(y) + u32::from(h)).min(self.height.into()));
        if w == 0 || h == 0 || u32::from(x) >= x1 || u32::from(y) >= y1 {
            return None;
        }
        let tile = u32::from(TILE);
        Some((usize::from(x / TILE), x1.div_ceil(tile) as usize, usize::from(y / TILE), y1.div_ceil(tile) as usize))
    }

    /// A square's place on the desktop, cut at the desktop's edges.
    fn place(&self, col: usize, row: usize) -> Place {
        let (x, y) = (col as u16 * TILE, row as u16 * TILE);
        (x, y, TILE.min(self.width - x), TILE.min(self.height - y))
    }

    fn set(&mut self, at: usize, lossy: bool) {
        if std::mem::replace(&mut self.lossy[at], lossy) != lossy {
            self.count = if lossy { self.count + 1 } else { self.count - 1 };
        }
    }

    /// A rectangle came as JPEG: every square it touches holds some of it.
    pub fn jpeg(&mut self, place: Place) {
        let Some((c0, c1, r0, r1)) = self.squares(place) else { return };
        for row in r0..r1 {
            for col in c0..c1 {
                let at = row * self.cols + col;
                self.set(at, true);
                // (What came exact before it lies under it now.)
                self.covered[at] = self.covered[at].min(1);
            }
        }
    }

    /// A rectangle came exact: a square is exact once such rectangles of this update
    /// have covered all of it. (Counted by pixels: some that lie over each other may
    /// say so too soon.)
    pub fn exact(&mut self, place: Place) {
        let Some((c0, c1, r0, r1)) = self.squares(place) else { return };
        let (x0, y0) = (u32::from(place.0), u32::from(place.1));
        let (x1, y1) = (x0 + u32::from(place.2), y0 + u32::from(place.3));
        for row in r0..r1 {
            for col in c0..c1 {
                let at = row * self.cols + col;
                if !self.lossy[at] {
                    continue;
                }
                let (tx, ty, tw, th) = self.place(col, row);
                let (tx, ty) = (u32::from(tx), u32::from(ty));
                let across = (tx + u32::from(tw)).min(x1).saturating_sub(tx.max(x0));
                let down = (ty + u32::from(th)).min(y1).saturating_sub(ty.max(y0));
                if self.covered[at] == 0 {
                    self.touched.push(at);
                    self.covered[at] = 1;
                }
                self.covered[at] = self.covered[at].saturating_add((across * down) as u16);
                if self.covered[at] > tw * th {
                    self.set(at, false);
                }
            }
        }
    }

    /// A rectangle was copied from `from` (CopyRect): it holds what its source held, as
    /// far as squares tell. Exact where no square of the source holds JPEG; else all of
    /// it is taken to hold some.
    pub fn copied(&mut self, from: (u16, u16), place: Place) {
        if self.clean((from.0, from.1, place.2, place.3)) {
            self.exact(place);
        } else {
            self.jpeg(place);
        }
    }

    /// The update is whole: the next one's rectangles count from nothing.
    pub fn end_update(&mut self) {
        for at in self.touched.drain(..) {
            self.covered[at] = 0;
        }
    }

    /// Whether anything on the desktop is as JPEG left it.
    pub fn any(&self) -> bool {
        self.count > 0
    }

    /// How many squares are.
    pub fn squares_left(&self) -> usize {
        self.count
    }

    /// Whether no square this rectangle touches holds JPEG.
    pub fn clean(&self, place: Place) -> bool {
        let Some((c0, c1, r0, r1)) = self.squares(place) else { return true };
        (r0..r1).all(|row| !self.lossy[row * self.cols + c0..row * self.cols + c1].contains(&true))
    }

    /// The next piece to ask for, of `most` pixels or fewer where one square isn't more:
    /// from the first row of squares that holds JPEG, the rows under it as long as theirs
    /// are over or under the ones above, as wide as the squares that hold some.
    pub fn piece(&self, most: u64) -> Option<Place> {
        let span = |row: usize| {
            let line = &self.lossy[row * self.cols..(row + 1) * self.cols];
            Some((line.iter().position(|l| *l)?, line.iter().rposition(|l| *l)? + 1))
        };
        let first = (0..self.rows).find(|row| span(*row).is_some())?;
        let (mut c0, mut c1) = span(first)?;
        let tile = u64::from(TILE);
        // One row of squares that is too wide alone: its left end.
        let fit = ((most / (tile * tile)).max(1)) as usize;
        if c1 - c0 > fit {
            c1 = c0 + fit;
            let (x, y, _, h) = self.place(c0, first);
            let (lx, _, lw, _) = self.place(c1 - 1, first);
            return Some((x, y, lx + lw - x, h));
        }
        let mut last = first;
        for row in first + 1..self.rows {
            let Some((n0, n1)) = span(row) else { break };
            let (w0, w1) = (c0.min(n0), c1.max(n1));
            if n0 >= c1 || n1 <= c0 || ((w1 - w0) * (row + 1 - first)) as u64 * tile * tile > most {
                break;
            }
            (c0, c1, last) = (w0, w1, row);
        }
        let (x, y, _, _) = self.place(c0, first);
        let (lx, ly, lw, lh) = self.place(c1 - 1, last);
        Some((x, y, lx + lw - x, ly + lh - y))
    }
}

/// What a repair did, for whoever watches the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Told {
    /// A piece is asked for: its place, and the squares that hold JPEG, it included.
    Asked(Place, usize),
    /// Its answer came, exact: the bytes it weighed, and the squares still to do.
    Came(u64, usize),
    /// Its answer had JPEG in it, or none came: the try failed, for this many in a row.
    Failed(u32),
}

impl std::fmt::Display for Told {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Told::Asked((x, y, w, h), left) => write!(f, "asked for {w}×{h} at {x},{y} again, exact ({left} squares hold JPEG)"),
            Told::Came(bytes, 0) => write!(f, "came exact in {bytes} bytes: nothing on screen is as JPEG left it"),
            Told::Came(bytes, left) => write!(f, "came exact in {bytes} bytes ({left} squares still hold JPEG)"),
            Told::Failed(tries) => write!(f, "didn't come exact (try {tries}): the server sent JPEG all the same, or nothing"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_square_holds_jpeg_until_exact_rectangles_of_one_update_cover_it() {
        let mut map = Lossy::new(100, 40);
        assert!(!map.any() && map.piece(u64::MAX).is_none());
        // 20×20 at 10,10 touches the squares 0..2 both ways.
        map.jpeg((10, 10, 20, 20));
        assert_eq!((map.squares_left(), map.piece(u64::MAX)), (4, Some((0, 0, 32, 32))));
        // Exact over a part of each: nothing is exact yet.
        map.exact((0, 0, 32, 8));
        assert_eq!(map.squares_left(), 4);
        // The rest of the upper two, in two rectangles of the same update.
        map.exact((0, 8, 20, 8));
        map.exact((20, 8, 12, 8));
        assert_eq!((map.squares_left(), map.piece(u64::MAX)), (2, Some((0, 16, 32, 16))));
        // What an update covered doesn't count for the next.
        map.exact((0, 16, 32, 8));
        map.end_update();
        map.exact((0, 24, 32, 8));
        assert_eq!(map.squares_left(), 2);
        map.exact((0, 16, 32, 8));
        assert!(!map.any());
    }

    #[test]
    fn jpeg_over_an_exact_square_begins_its_count_anew() {
        let mut map = Lossy::new(64, 64);
        // However often in one update: a whole square exact, JPEG over it, one pixel
        // exact over that. The rest of it is JPEG.
        for _ in 0..300 {
            map.jpeg((0, 0, 16, 16));
            map.exact((0, 0, 16, 16));
            assert!(!map.any());
            map.jpeg((0, 0, 16, 16));
            map.exact((3, 3, 1, 1));
            assert_eq!(map.squares_left(), 1);
        }
        assert_eq!(map.touched.len(), 1);
        map.end_update();
        map.exact((0, 0, 16, 16));
        assert!(!map.any());
    }

    #[test]
    fn the_desktops_last_squares_are_as_large_as_what_is_left_of_it() {
        // 100×40: the last column is 4 wide, the last row 8 high.
        let mut map = Lossy::new(100, 40);
        map.jpeg((90, 30, 10, 10));
        assert_eq!((map.squares_left(), map.piece(u64::MAX)), (4, Some((80, 16, 20, 24))));
        map.exact((80, 16, 20, 24));
        assert!(!map.any());
        // Outside the desktop, or empty: nothing.
        map.jpeg((100, 0, 5, 5));
        map.jpeg((0, 0, 0, 5));
        assert!(!map.any() && map.clean((0, 0, 100, 40)) && map.clean((200, 200, 5, 5)));
    }

    #[test]
    fn a_copy_holds_what_its_source_held() {
        let mut map = Lossy::new(96, 32);
        map.jpeg((0, 0, 16, 16));
        // From a square that holds JPEG: the copy does.
        map.copied((0, 0), (32, 0, 16, 16));
        assert_eq!((map.squares_left(), map.clean((32, 0, 16, 16))), (2, false));
        // From squares that hold none, over one that does: exact.
        map.end_update();
        map.copied((64, 0), (32, 0, 16, 16));
        assert_eq!((map.squares_left(), map.clean((32, 0, 16, 16))), (1, true));
    }

    #[test]
    fn a_piece_is_no_larger_than_asked_where_a_square_isnt() {
        let mut map = Lossy::new(160, 160);
        map.jpeg((0, 0, 160, 160));
        let tile = u64::from(TILE) * u64::from(TILE);
        // All of it; three rows of squares; one row; a part of one row; one square.
        assert_eq!(map.piece(u64::MAX), Some((0, 0, 160, 160)));
        assert_eq!(map.piece(30 * tile), Some((0, 0, 160, 48)));
        assert_eq!(map.piece(10 * tile), Some((0, 0, 160, 16)));
        assert_eq!(map.piece(4 * tile), Some((0, 0, 64, 16)));
        assert_eq!(map.piece(1), Some((0, 0, 16, 16)));
        // Two parts side by side that don't touch: the first row's squares, then down
        // only where the rows lie over each other.
        let mut map = Lossy::new(160, 160);
        map.jpeg((0, 0, 32, 32));
        map.jpeg((96, 32, 32, 32));
        assert_eq!(map.piece(u64::MAX), Some((0, 0, 32, 32)));
        map.exact((0, 0, 32, 32));
        assert_eq!(map.piece(u64::MAX), Some((96, 32, 32, 32)));
    }

    #[test]
    fn the_wait_doubles_with_each_try_that_failed_and_a_piece_follows_the_link() {
        let quiet = Duration::from_millis(500);
        assert_eq!((wait(quiet, 0), wait(quiet, 1), wait(quiet, 3), wait(quiet, 30)), (quiet, quiet * 2, quiet * 8, LONGEST));
        // 8000 kbit/s is a megabyte a second: 200 000 pixels of one byte in a fifth.
        assert_eq!((budget(Some(8000), 1.0), budget(Some(8000), 0.5), budget(Some(1), 1.0), budget(None, 1.0)), (200_000, 400_000, LEAST, UNKNOWN));
        assert_eq!((weight(500, 1000), weight(1, 1_000_000), weight(5, 0)), (Some(0.5), Some(0.01), None));
    }
}
