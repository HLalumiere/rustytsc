//! Which copies' files can still be asked for, both ways, when something else has been
//! copied since: a paste of files that is under way goes on, as with Windows' own client,
//! where both sides do the clipboard's locks (MS-RDPECLIP, CB_CAN_LOCK_CLIPDATA).
//!
//! * **The server's copies** ([`Theirs`]): a lock asks the server to keep a copy's files
//!   for us, and our requests name it. Each copy of files is locked as it comes (as
//!   Windows' client does: afterwards would be too late). Once something else is copied,
//!   one that was pasted here is held, until nothing has been asked of it for [`KEEP`];
//!   one that wasn't is let go at once. Nobody tells when a paste is done: a local
//!   program reads the files when it likes, through the mount.
//! * **Our copies** ([`Ours`]): the server locks them in the same way, by numbers of its
//!   own, and says itself when it is done with one. Whatever it says, one that something
//!   else took the place of goes once the server has read nothing of it for
//!   [`KEEP_OURS`]. A server without locks reads the files it last asked for, until it has
//!   asked for others: offering something without files ends nothing, nor does offering
//!   the same again (as we do each time the focus comes back).
//!
//! This module only keeps the books; nothing here calls FreeRDP or waits.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long a copy of the server's that was pasted is kept after something else was
/// copied and nothing more was asked of it: a paste may pause, for a question ("replace
/// this file?") or a slow disk.
pub(crate) const KEEP: Duration = Duration::from_secs(300);
/// How long files of ours that aren't on our clipboard any more are kept after the server
/// last read one, with or without a lock on them.
pub(crate) const KEEP_OURS: Duration = Duration::from_secs(600);
/// The most copies held beside the one the server's clipboard has; then the one that has
/// been quiet longest goes.
pub(crate) const MOST_HELD: usize = 4;
/// The most of those whose files are being copied here first (no mount): file managers
/// begin such a copy by only looking at the clipboard, so it may be for nobody.
const MOST_COPYING: usize = 1;
/// The most of its locks the server may have on our copies; then the oldest goes.
const MOST_LOCKS: usize = 100;

/// Files copied on the server.
#[derive(Debug)]
pub(crate) struct Copied {
    /// The server's format list they came with, as `Files::list` counts them.
    pub list: u64,
    /// The lock the server keeps them by; `None` where there are no locks: then they can
    /// be asked for until the server's next list.
    pub lock: Option<u32>,
    /// Let go of: nothing may be asked any more.
    gone: AtomicBool,
    /// A paste was given them (or waits for them).
    pasted: AtomicBool,
    /// When they were last of use.
    used: Mutex<Instant>,
}

impl Copied {
    pub(crate) fn new(list: u64, lock: Option<u32>) -> Arc<Self> {
        Arc::new(Self { list, lock, gone: AtomicBool::new(false), pasted: AtomicBool::new(false), used: Mutex::new(Instant::now()) })
    }

    /// Whether the files can still be asked for, the server's list being `now`.
    pub(crate) fn there(&self, now: u64) -> bool {
        !self.gone.load(Ordering::Acquire) && (self.lock.is_some() || self.list == now)
    }

    /// Something was asked of it, or answered.
    pub(crate) fn touch(&self) {
        *self.used.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }

    fn used(&self) -> Instant {
        *self.used.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A paste has it, from now on or no more.
    pub(crate) fn set_pasted(&self, pasted: bool) {
        self.pasted.store(pasted, Ordering::Release);
    }

    /// It is let go of.
    pub(crate) fn end(&self) {
        self.gone.store(true, Ordering::Release);
    }
}

/// One copy of the server's, and the helper (its place among them) whose mount shows its
/// files, if one does.
#[derive(Debug)]
pub(crate) struct Place {
    pub copied: Arc<Copied>,
    pub slot: Option<usize>,
}

/// The server's copies: the one its clipboard holds, and those held beside it. What a call
/// returns was let go of: the caller sees to its lock and its helper.
#[derive(Debug, Default)]
pub(crate) struct Theirs {
    now: Option<Place>,
    held: Vec<Place>,
}

impl Theirs {
    /// Another copy, on the server (`next`, if it has files) or here (`None`).
    #[must_use]
    pub(crate) fn turn(&mut self, next: Option<Arc<Copied>>) -> Vec<Place> {
        let last = std::mem::replace(&mut self.now, next.map(|copied| Place { copied, slot: None }));
        let Some(last) = last else { return Vec::new() };
        if last.copied.lock.is_none() || !last.copied.pasted.load(Ordering::Acquire) {
            return vec![last];
        }
        last.copied.touch();
        self.held.push(last);
        let mut gone = Vec::new();
        if self.held.iter().filter(|p| p.slot.is_none()).count() > MOST_COPYING {
            // (In the order they came: each is busy until it is done.)
            let i = self.held.iter().position(|p| p.slot.is_none());
            gone.extend(i.map(|i| self.held.remove(i)));
        }
        if self.held.len() > MOST_HELD {
            let quietest = (0..self.held.len()).min_by_key(|&i| self.held[i].copied.used());
            gone.extend(quietest.map(|i| self.held.remove(i)));
        }
        gone
    }

    /// The copy that came with the server's list `of`, if its clipboard still holds it.
    pub(crate) fn of(&mut self, of: u64) -> Option<&mut Place> {
        self.now.as_mut().filter(|p| p.copied.list == of)
    }

    /// The first of the helpers' places `slots` that shows nobody's files.
    pub(crate) fn free_slot(&self, mut slots: impl Iterator<Item = usize>) -> Option<usize> {
        slots.find(|&slot| !self.now.iter().chain(&self.held).any(|p| p.slot == Some(slot)))
    }

    /// The held ones nothing was asked of for `keep`, at `now`.
    #[must_use]
    pub(crate) fn quiet(&mut self, now: Instant, keep: Duration) -> Vec<Place> {
        let (gone, held) = std::mem::take(&mut self.held).into_iter().partition(|p| now.saturating_duration_since(p.copied.used()) >= keep);
        self.held = held;
        gone
    }

    /// No paste wants `copied` any more: it goes now if it is held, and else with the next
    /// copy.
    #[must_use]
    pub(crate) fn done(&mut self, copied: &Arc<Copied>) -> Option<Place> {
        copied.set_pasted(false);
        let i = self.held.iter().position(|p| Arc::ptr_eq(&p.copied, copied))?;
        Some(self.held.remove(i))
    }

    /// All of them, as the channel goes.
    #[must_use]
    pub(crate) fn end(&mut self) -> Vec<Place> {
        self.now.take().into_iter().chain(std::mem::take(&mut self.held)).collect()
    }

    /// Whether any are held.
    pub(crate) fn holds(&self) -> bool {
        !self.held.is_empty()
    }
}

/// Files of one copy of ours that the server asked for, and the key by which FreeRDP's
/// helper keeps them.
#[derive(Debug)]
struct Known {
    copy: u64,
    key: u32,
    /// When the server last read one, or our clipboard last held them.
    used: Instant,
}

/// A file list that the server asked for and we are making.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Asked {
    /// Which of its requests it answers.
    request: u64,
    /// The copy our clipboard held then.
    copy: u64,
    pub key: u32,
}

/// What a list is that was made for one of the server's requests ([`Ours::begin`]).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Made {
    /// New files: the helper is to keep them.
    New(Asked),
    /// The same copy's, asked for again.
    Known,
    /// Nobody's: its request was answered without it.
    Late,
}

/// Our copies, as the server may ask for their files. The keys that a call returns are of
/// no more use: the caller has the helper forget them.
#[derive(Debug, Default)]
pub(crate) struct Ours {
    /// Counts our format lists, to tell our copies apart.
    copy: u64,
    /// The files known: those the server last asked for, and earlier ones it has a lock on.
    known: Vec<Known>,
    /// The key of those it last asked for, which it means by a request that names no lock
    /// (0: none yet), and their `text/uri-list`.
    last: u32,
    uris: Vec<u8>,
    /// The server's data requests are numbered: how many there were, and how many of them
    /// are answered (in their order).
    requests: u64,
    answered: u64,
    /// Those for a file list that aren't answered, oldest first, and the copy each is for:
    /// something else may be offered before the list is made, or the same again, and the
    /// server's locks are on the copy it asked about.
    lists: VecDeque<(u64, u64)>,
    /// The server's locks, oldest first, and the copy each keeps.
    locks: Vec<(u32, u64)>,
    last_key: u32,
}

impl Ours {
    /// We tell the server of another copy.
    #[must_use]
    pub(crate) fn turn(&mut self, now: Instant) -> Vec<u32> {
        for k in self.known.iter_mut().filter(|k| k.copy == self.copy) {
            k.used = now;
        }
        self.copy += 1;
        self.sort_out()
    }

    /// The server asks for our data, for a file list if `files`.
    pub(crate) fn asks(&mut self, files: bool) {
        self.requests += 1;
        if files {
            self.lists.push_back((self.requests, self.copy));
        }
    }

    /// The request the session answers next, if any waits.
    pub(crate) fn next_request(&self) -> Option<u64> {
        (self.answered < self.requests).then_some(self.answered + 1)
    }

    /// The server starts anew: what it asked before isn't answered any more.
    #[must_use]
    pub(crate) fn starts(&mut self) -> Vec<u32> {
        self.answered = self.requests;
        self.lists.clear();
        self.sort_out()
    }

    /// The oldest of its requests is answered.
    #[must_use]
    pub(crate) fn answered(&mut self) -> Vec<u32> {
        let Some(request) = self.next_request() else { return Vec::new() };
        self.answered = request;
        self.lists.pop_front_if(|(r, _)| *r == request);
        self.sort_out()
    }

    /// The list for `request` is to be made, of the files `uris`.
    pub(crate) fn begin(&mut self, request: u64, uris: &[u8]) -> Made {
        let next = self.next_request().filter(|next| *next == request);
        let Some(&(_, copy)) = self.lists.front().filter(|(r, _)| Some(*r) == next) else { return Made::Late };
        if self.known.iter().any(|k| k.copy == copy && k.key == self.last) && self.uris == uris {
            return Made::Known;
        }
        self.last_key = self.last_key.checked_add(1).unwrap_or(1);
        Made::New(Asked { request, copy, key: self.last_key })
    }

    /// The helper has the files `uris` now, for `asked`. `Err` with their key if they are
    /// nobody's: the request was answered without them meanwhile (the copy they are of is
    /// gone).
    pub(crate) fn known(&mut self, asked: Asked, uris: &[u8], now: Instant) -> Result<Vec<u32>, u32> {
        if self.next_request() != Some(asked.request) {
            return Err(asked.key);
        }
        // Other files for the same copy take the place of the first.
        let (same, known) = std::mem::take(&mut self.known).into_iter().partition(|k: &Known| k.copy == asked.copy);
        self.known = known;
        self.known.push(Known { copy: asked.copy, key: asked.key, used: now });
        (self.last, self.uris) = (asked.key, uris.to_vec());
        let mut gone = self.sort_out();
        gone.extend(same.into_iter().map(|k: Known| k.key));
        Ok(gone)
    }

    /// The server locks what our clipboard holds, as `id`.
    #[must_use]
    pub(crate) fn lock(&mut self, id: u32) -> Vec<u32> {
        self.locks.retain(|(i, _)| *i != id);
        self.locks.push((id, self.copy));
        if self.locks.len() > MOST_LOCKS {
            self.locks.remove(0);
        }
        self.sort_out()
    }

    /// The server is done with what it locked as `id`.
    #[must_use]
    pub(crate) fn unlock(&mut self, id: u32) -> Vec<u32> {
        self.locks.retain(|(i, _)| *i != id);
        self.sort_out()
    }

    /// The server reads one of our files, at `now`: the key of those it means, by its
    /// `lock` on them, or the ones it last asked for.
    pub(crate) fn read(&mut self, lock: Option<u32>, now: Instant) -> Option<u32> {
        let known = match lock {
            Some(id) => {
                let copy = self.locks.iter().find(|(i, _)| *i == id)?.1;
                self.known.iter_mut().find(|k| k.copy == copy)?
            }
            None => self.known.iter_mut().find(|k| k.key == self.last)?,
        };
        known.used = now;
        Some(known.key)
    }

    /// Files that our clipboard doesn't hold any more, and that the server has read nothing
    /// of for `keep`, at `now`.
    #[must_use]
    pub(crate) fn quiet(&mut self, now: Instant, keep: Duration) -> Vec<u32> {
        let copy = self.copy;
        let (gone, known): (Vec<_>, Vec<_>) = std::mem::take(&mut self.known).into_iter().partition(|k| k.copy != copy && now.saturating_duration_since(k.used) >= keep);
        self.known = known;
        let mut keys = self.sort_out();
        keys.extend(gone.into_iter().map(|k| k.key));
        keys
    }

    /// Whether any files are kept that our clipboard doesn't hold any more.
    pub(crate) fn holds(&self) -> bool {
        self.known.iter().any(|k| k.copy != self.copy)
    }

    /// Let go of the files that no lock keeps, but for those last asked for, and of the
    /// locks on copies whose files aren't known, and aren't being asked for either. (A
    /// server may have asked very often: the copies it asked for are in their order.)
    fn sort_out(&mut self) -> Vec<u32> {
        let (kept, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.known).into_iter().partition(|k| k.key == self.last || self.locks.iter().any(|(_, copy)| *copy == k.copy));
        self.known = kept;
        self.locks.retain(|(_, copy)| *copy == self.copy || self.known.iter().any(|k| k.copy == *copy) || self.lists.binary_search_by_key(copy, |(_, c)| *c).is_ok());
        gone.into_iter().map(|k| k.key).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lists(places: &[Place]) -> Vec<u64> {
        places.iter().map(|p| p.copied.list).collect()
    }

    /// A copy that was pasted outlives the next one, by its lock; one nobody pasted, or
    /// without a lock, goes with it.
    #[test]
    fn a_pasted_copy_is_held_by_its_lock() {
        let mut t = Theirs::default();
        let first = Copied::new(1, Some(11));
        assert!(t.turn(Some(first.clone())).is_empty());
        assert!(t.of(1).is_some() && t.of(2).is_none());
        assert_eq!(lists(&t.turn(Some(Copied::new(2, Some(12))))), [1], "never pasted");
        t.of(2).unwrap().copied.set_pasted(true);
        t.of(2).unwrap().slot = Some(0);
        // Something without files is copied there, then something here.
        assert!(t.turn(None).is_empty() && t.holds());
        assert!(t.of(2).is_none(), "no new paste of it");
        assert!(t.turn(None).is_empty());
        let (third, unlocked) = (Copied::new(5, Some(15)), Copied::new(6, None));
        assert!(t.turn(Some(third.clone())).is_empty());
        assert!(third.there(5) && third.there(6), "its lock keeps it");
        assert!(unlocked.there(6) && !unlocked.there(7), "only until the next list");
        unlocked.set_pasted(true);
        assert_eq!(lists(&t.turn(Some(unlocked))), [5]);
        assert_eq!(lists(&t.turn(None)), [6]);
        assert_eq!(lists(&t.end()), [2]);
        third.end();
        assert!(!third.there(5));
    }

    #[test]
    fn held_copies_go_once_quiet() {
        let mut t = Theirs::default();
        let copies: Vec<_> = (0..2).map(|n| Copied::new(n, Some(n as u32))).collect();
        for (slot, c) in copies.iter().enumerate() {
            c.set_pasted(true);
            assert!(t.turn(Some(c.clone())).is_empty());
            t.of(c.list).unwrap().slot = Some(slot);
        }
        assert!(t.turn(None).is_empty());
        let start = Instant::now();
        assert!(t.quiet(start, KEEP).is_empty());
        // The second is read again later.
        *copies[1].used.lock().unwrap() = start + KEEP / 2;
        assert_eq!(lists(&t.quiet(start + KEEP, KEEP)), [0]);
        assert!(t.holds());
        assert_eq!(lists(&t.quiet(start + KEEP * 2, KEEP)), [1]);
        assert!(!t.holds());
    }

    /// Locks never pile up: with one copy pasted after the other, the quietest goes.
    #[test]
    fn only_so_many_copies_are_held() {
        let mut t = Theirs::default();
        let start = Instant::now();
        let mut gone = Vec::new();
        for n in 0..8 {
            let c = Copied::new(n, Some(n as u32));
            c.set_pasted(true);
            gone.extend(lists(&t.turn(Some(c))));
            t.of(n).unwrap().slot = t.free_slot(0..=MOST_HELD);
            // Copy 0 is in use all along, the others were one after the other.
            for p in &t.held {
                let list = p.copied.list;
                *p.copied.used.lock().unwrap() = if list == 0 { start + KEEP } else { start - Duration::from_millis(100 - list) };
            }
        }
        assert_eq!(gone, [1, 2, 3], "0 is in use: {t:?}");
        assert_eq!(t.held.len(), MOST_HELD);
    }

    /// Of copies being fetched without a mount only the last goes on beside the newest.
    #[test]
    fn one_copy_is_fetched_beside_the_newest() {
        let mut t = Theirs::default();
        let mut copy = |list, slot| {
            let c = Copied::new(list, Some(list as u32));
            c.set_pasted(true);
            let gone = lists(&t.turn(Some(c)));
            t.of(list).unwrap().slot = slot;
            gone
        };
        assert_eq!([copy(1, None), copy(2, Some(0)), copy(3, None)], [[], [], []] as [[u64; 0]; 3]);
        assert_eq!(copy(4, None), [1]);
        assert_eq!(copy(5, None), [3]);
    }

    #[test]
    fn a_copy_done_with_goes_at_once() {
        let mut t = Theirs::default();
        let c = Copied::new(1, Some(1));
        c.set_pasted(true);
        assert!(t.turn(Some(c.clone())).is_empty());
        assert!(t.done(&c).is_none(), "the clipboard still holds it");
        c.set_pasted(true);
        assert!(t.turn(None).is_empty());
        assert_eq!(t.done(&c).unwrap().copied.list, 1);
        assert!(t.done(&c).is_none() && !t.holds());
    }

    /// Each copy shown has a helper of its own, of those that can show files.
    #[test]
    fn copies_shown_have_a_helper_each() {
        let mut t = Theirs::default();
        let mut show = |list: u64, slots: &[usize]| {
            let c = Copied::new(list, Some(list as u32));
            c.set_pasted(true);
            let _ = t.turn(Some(c));
            let slot = t.free_slot(slots.iter().copied());
            t.of(list).unwrap().slot = slot;
            slot
        };
        assert_eq!(show(1, &[0, 1, 2]), Some(0));
        assert_eq!(show(2, &[0, 2]), Some(2));
        assert_eq!(show(3, &[0, 2]), None, "nobody gives theirs up");
        assert_eq!(show(4, &[0, 1, 2]), Some(1));
    }

    /// The server asks for the list of our copy, and we make it.
    fn asked(o: &mut Ours, uris: &[u8]) -> u32 {
        o.asks(true);
        let a = new(o, uris);
        assert_eq!(o.known(a, uris, Instant::now()), Ok(vec![]));
        assert!(o.answered().is_empty());
        a.key
    }

    /// The list for the next request, of files that aren't known.
    fn new(o: &mut Ours, uris: &[u8]) -> Asked {
        match o.begin(o.next_request().unwrap(), uris) {
            Made::New(a) => a,
            made => panic!("{made:?}"),
        }
    }

    /// The server's lock keeps a copy of ours, and its requests find the files they mean.
    #[test]
    fn our_copies_stay_while_locked() {
        let t = Instant::now();
        let mut o = Ours::default();
        assert!(o.turn(t).is_empty());
        assert_eq!(o.read(None, t), None, "its files aren't known yet");
        assert!(o.lock(7).is_empty(), "locked before they are asked for, as Windows does");
        let first = asked(&mut o, b"a");
        assert_eq!([o.read(None, t), o.read(Some(7), t), o.read(Some(8), t)], [Some(first), Some(first), None]);
        o.asks(true);
        assert_eq!(o.begin(o.next_request().unwrap(), b"a"), Made::Known, "the same copy's again");
        assert!(o.answered().is_empty());
        // Text is copied, then the same files: they may hold something else by now.
        assert!(o.turn(t).is_empty());
        assert_eq!(o.read(Some(7), t), Some(first));
        assert!(o.turn(t).is_empty());
        assert!(o.lock(8).is_empty());
        let second = asked(&mut o, b"a");
        assert_ne!(first, second);
        assert_eq!([o.read(None, t), o.read(Some(7), t), o.read(Some(8), t)], [Some(second), Some(first), Some(second)]);
        assert_eq!(o.unlock(7), [first]);
        assert_eq!(o.read(Some(7), t), None);
        // Unlocked while the clipboard still holds it: it can be pasted again.
        assert!(o.unlock(8).is_empty());
        assert_eq!(o.read(None, t), Some(second));
    }

    /// A server without locks reads on whatever is offered, until it has asked for other
    /// files: as FreeRDP's helper has it.
    #[test]
    fn without_locks_the_last_files_asked_for_stay() {
        let t = Instant::now();
        let mut o = Ours::default();
        let first = asked(&mut o, b"a");
        // Text, and twice the same again, as the focus comes back.
        for _ in 0..3 {
            assert!(o.turn(t).is_empty());
            assert_eq!(o.read(None, t), Some(first));
        }
        // Other files: the first ones stay until the list of these is there.
        assert!(o.turn(t).is_empty());
        o.asks(true);
        let a = new(&mut o, b"b");
        assert_eq!(o.read(None, t), Some(first));
        assert_eq!(o.known(a, b"b", t), Ok(vec![first]));
        assert_eq!(o.read(None, t), Some(a.key));
    }

    /// The server locks a copy and asks for its list; while that is made the same is
    /// offered again. The list is for the copy it asked about, and its lock finds it.
    #[test]
    fn a_list_is_for_the_copy_it_was_asked_of() {
        let t = Instant::now();
        let mut o = Ours::default();
        assert!(o.turn(t).is_empty() && o.lock(7).is_empty());
        o.asks(true);
        assert!(o.turn(t).is_empty() && o.lock(8).is_empty());
        let a = new(&mut o, b"a");
        assert!(o.known(a, b"a", t) == Ok(vec![]) && o.answered().is_empty());
        assert_eq!([o.read(Some(7), t), o.read(Some(8), t), o.read(None, t)], [Some(a.key), None, Some(a.key)]);
        // The other copy's list, asked for behind a request for something else.
        o.asks(false);
        o.asks(true);
        assert!(o.turn(t).is_empty());
        assert!(o.answered().is_empty());
        let b = new(&mut o, b"a");
        assert!(o.known(b, b"a", t) == Ok(vec![]) && o.answered().is_empty());
        assert_eq!([o.read(Some(7), t), o.read(Some(8), t)], [Some(a.key), Some(b.key)]);
        // Nothing asked any more: a lock on a copy whose files nobody knows goes.
        assert!(o.turn(t).is_empty() && o.lock(9).is_empty());
        assert!(o.turn(t).is_empty());
        assert_eq!(o.locks.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [7, 8]);
    }

    #[test]
    fn files_found_too_late_are_nobodys() {
        let t = Instant::now();
        let mut o = Ours::default();
        o.asks(true);
        let (request, late) = (o.next_request().unwrap(), new(&mut o, b"a"));
        // Another copy: the request is answered with nothing, and the server asks again.
        assert!(o.turn(t).is_empty() && o.answered().is_empty());
        assert_eq!(o.begin(request, b"a"), Made::Late);
        o.asks(true);
        assert_eq!(o.begin(request, b"a"), Made::Late);
        assert_eq!(o.known(late, b"a", t), Err(late.key));
        assert_eq!(o.read(None, t), None);
        // Other files for the same copy take the place of the first.
        let b = new(&mut o, b"b");
        assert_eq!(o.known(b, b"b", t), Ok(vec![]));
        let c = new(&mut o, b"c");
        assert_eq!(o.known(c, b"c", t), Ok(vec![b.key]));
        // A list isn't made for a request for something else.
        assert!(o.answered().is_empty());
        o.asks(false);
        assert_eq!(o.begin(o.next_request().unwrap(), b"c"), Made::Late);
    }

    /// What our clipboard doesn't hold any more goes once the server has read nothing of it
    /// for long, locked or not; what it holds stays.
    #[test]
    fn our_earlier_copies_go_once_quiet() {
        let t = Instant::now();
        let mut o = Ours::default();
        assert!(o.lock(1).is_empty());
        let first = asked(&mut o, b"a");
        assert!(!o.holds() && o.quiet(t + KEEP_OURS * 9, KEEP_OURS).is_empty(), "the clipboard holds it");
        let t = t + KEEP_OURS * 9;
        assert!(o.turn(t).is_empty() && o.holds());
        assert_eq!(o.read(Some(1), t + KEEP_OURS / 2), Some(first));
        assert!(o.quiet(t + KEEP_OURS, KEEP_OURS).is_empty());
        assert_eq!(o.quiet(t + KEEP_OURS * 3 / 2, KEEP_OURS), [first]);
        assert!(!o.holds() && o.locks.is_empty());
        assert_eq!([o.read(Some(1), t), o.read(None, t)], [None, None]);
        // Without a lock the same. An earlier copy that is still read stays, and isn't
        // taken for it.
        assert!(o.lock(2).is_empty());
        let second = asked(&mut o, b"a");
        assert!(o.turn(t).is_empty());
        let third = asked(&mut o, b"b");
        assert!(o.turn(t).is_empty() && o.holds());
        assert_eq!(o.read(Some(2), t + KEEP_OURS), Some(second));
        assert_eq!(o.quiet(t + KEEP_OURS, KEEP_OURS), [third]);
        assert_eq!([o.read(None, t), o.read(Some(2), t)], [None, Some(second)]);
    }

    /// A server that only ever locks can't fill the memory.
    #[test]
    fn the_servers_locks_are_bounded() {
        let t = Instant::now();
        let mut o = Ours::default();
        let mut gone = 0;
        for n in 0..1000u32 {
            gone += o.turn(t).len() + o.lock(n).len();
            o.asks(true);
            let a = new(&mut o, &n.to_le_bytes());
            gone += o.known(a, &n.to_le_bytes(), t).unwrap().len() + o.answered().len();
        }
        assert_eq!(o.locks.len(), MOST_LOCKS);
        assert!(o.known.len() <= MOST_LOCKS && gone + o.known.len() == 1000, "{gone}");
        assert!(o.read(Some(0), t).is_none() && o.read(Some(999), t).is_some() && o.read(Some(950), t).is_some());
        // The same number again is for the copy of now.
        let _ = o.lock(950);
        assert_eq!((o.locks.len(), o.read(Some(950), t)), (MOST_LOCKS, o.read(None, t)));
        // Locks on copies whose files were never asked for don't stay either.
        let mut o = Ours::default();
        for n in 0..50 {
            let _ = o.turn(t);
            let _ = o.lock(n);
        }
        assert_eq!(o.locks.len(), 1);
    }

    /// A server that asks without an end doesn't hold up the session that answers it.
    #[test]
    fn many_requests_are_answered_in_time() {
        for files in [false, true] {
            let (mut o, now) = (Ours::default(), Instant::now());
            let _ = o.lock(7);
            (0..100_000).for_each(|_| o.asks(files));
            o.asks(true);
            let _ = o.turn(now);
            (0..100_000).for_each(|_| drop(o.answered()));
            assert!(now.elapsed() < Duration::from_secs(5), "{:?}", now.elapsed());
            // The last is for the copy before, whose lock stays until it is answered.
            assert_eq!(o.locks.len(), 1);
            let Made::New(asked) = o.begin(o.next_request().unwrap(), b"file:///a") else { panic!("its turn came") };
            assert_eq!((asked.copy, o.known(asked, b"file:///a", now).unwrap().len()), (0, 0));
            assert!(o.answered().is_empty() && o.next_request().is_none() && o.answered().is_empty());
            assert_eq!(o.read(Some(7), now), Some(asked.key));
        }
    }
}
