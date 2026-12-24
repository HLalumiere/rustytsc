//! A queue of fixed size between one producer and one consumer, neither of which ever
//! waits for the other: how [`crate::Player::play`] hands its blocks to the thread that
//! plays them. That thread is PipeWire's real-time one, where nothing may wait on a lock
//! a thread of normal priority holds (the scheduler may leave that thread out for longer
//! than a quantum) nor allocate. Each side's handle is its own and can't be cloned, so
//! there is never more than one of either.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

struct Inner<T> {
    slots: Box<[UnsafeCell<T>]>,
    /// Items written so far; only the producer stores it.
    head: AtomicU64,
    /// Items read so far; only the consumer stores it.
    tail: AtomicU64,
    /// The producer is gone: nothing more will come.
    closed: AtomicBool,
}

// SAFETY: a slot is written only by the producer while it is free (between head and
// tail + capacity), read only by the consumer while it is full (between tail and head),
// and the two indices, stored with Release and loaded with Acquire, hand it from one to
// the other.
unsafe impl<T: Send> Sync for Inner<T> {}

impl<T> Inner<T> {
    fn slot(&self, at: u64) -> *mut T {
        self.slots[(at % self.slots.len() as u64) as usize].get()
    }
}

/// The writing end.
pub(crate) struct Producer<T> {
    inner: Arc<Inner<T>>,
}

/// The reading end.
pub(crate) struct Consumer<T> {
    inner: Arc<Inner<T>>,
}

/// A queue holding at most `capacity` items (at least one), made here with all its room.
pub(crate) fn ring<T: Copy + Default>(capacity: usize) -> (Producer<T>, Consumer<T>) {
    let inner = Arc::new(Inner {
        slots: (0..capacity.max(1)).map(|_| UnsafeCell::new(T::default())).collect(),
        head: AtomicU64::new(0),
        tail: AtomicU64::new(0),
        closed: AtomicBool::new(false),
    });
    (Producer { inner: inner.clone() }, Consumer { inner })
}

impl<T: Copy> Producer<T> {
    /// Room left now (it only grows until the next write).
    pub(crate) fn free(&self) -> usize {
        let i = &self.inner;
        let used = i.head.load(Ordering::Relaxed) - i.tail.load(Ordering::Acquire);
        i.slots.len() - used as usize
    }

    /// Items written so far.
    pub(crate) fn written(&self) -> u64 {
        self.inner.head.load(Ordering::Relaxed)
    }

    /// Add all of `items`, or none of them if there isn't room: false then.
    pub(crate) fn push_slice(&mut self, items: &[T]) -> bool {
        if items.len() > self.free() {
            return false;
        }
        let i = &self.inner;
        let head = i.head.load(Ordering::Relaxed);
        let cap = i.slots.len();
        let at = (head % cap as u64) as usize;
        let first = items.len().min(cap - at);
        // The two pieces they lie in, as `pop_slices` has them (the second is empty unless
        // they wrap around the end).
        // SAFETY: these slots are free (checked above), so the consumer doesn't read them
        // until head moves past them, below; UnsafeCell<T> is laid out as T, and may be
        // written through a shared reference.
        unsafe {
            let base = UnsafeCell::raw_get(i.slots.as_ptr());
            std::ptr::copy_nonoverlapping(items.as_ptr(), base.add(at), first);
            std::ptr::copy_nonoverlapping(items.as_ptr().add(first), base, items.len() - first);
        }
        i.head.store(head + items.len() as u64, Ordering::Release);
        true
    }

    /// Add `item`, if there is room.
    pub(crate) fn push(&mut self, item: T) -> bool {
        self.push_slice(std::slice::from_ref(&item))
    }
}

impl<T> Drop for Producer<T> {
    fn drop(&mut self) {
        self.inner.closed.store(true, Ordering::Release);
    }
}

impl<T: Copy> Consumer<T> {
    /// Items waiting.
    pub(crate) fn len(&self) -> usize {
        let i = &self.inner;
        (i.head.load(Ordering::Acquire) - i.tail.load(Ordering::Relaxed)) as usize
    }

    /// Items read (or skipped) so far.
    pub(crate) fn read(&self) -> u64 {
        self.inner.tail.load(Ordering::Relaxed)
    }

    /// The next item, if any.
    pub(crate) fn pop(&mut self) -> Option<T> {
        if self.len() == 0 {
            return None;
        }
        let i = &self.inner;
        let tail = i.tail.load(Ordering::Relaxed);
        // SAFETY: the slot is full (len above), so the producer doesn't write it.
        let item = unsafe { *i.slot(tail) };
        i.tail.store(tail + 1, Ordering::Release);
        Some(item)
    }

    /// Give the next `n` items (at most those waiting) to `f`, as the two pieces they lie
    /// in (the second is empty unless they wrap around the end), then take them off.
    pub(crate) fn pop_slices<R>(&mut self, n: usize, f: impl FnOnce(&[T], &[T]) -> R) -> R {
        let n = n.min(self.len());
        let i = &self.inner;
        let tail = i.tail.load(Ordering::Relaxed);
        let cap = i.slots.len();
        let at = (tail % cap as u64) as usize;
        let first = n.min(cap - at);
        // SAFETY: these slots are full (n is at most len), so the producer doesn't write
        // them until tail moves past them, below; UnsafeCell<T> is laid out as T.
        let base = i.slots.as_ptr() as *const T;
        let (a, b) = unsafe { (std::slice::from_raw_parts(base.add(at), first), std::slice::from_raw_parts(base, n - first)) };
        let r = f(a, b);
        i.tail.store(tail + n as u64, Ordering::Release);
        r
    }

    /// Take off the next `n` items (at most those waiting) unread.
    pub(crate) fn skip(&mut self, n: usize) {
        self.pop_slices(n, |_, _| ());
    }

    /// The producer is gone: once this is true, what is waiting is all there will be.
    pub(crate) fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_come_out_in_order_across_the_end() {
        let (mut p, mut c) = ring::<i16>(5);
        assert!(p.push_slice(&[1, 2, 3]));
        assert_eq!(c.pop(), Some(1));
        assert_eq!(p.free(), 3);
        // Room for three: 4, 5, 6 wrap around the end.
        assert!(!p.push_slice(&[4, 5, 6, 7]));
        assert!(p.push_slice(&[4, 5, 6]));
        assert_eq!(p.free(), 0);
        assert!(!p.push(8));
        assert_eq!(c.len(), 5);
        assert_eq!(c.pop_slices(2, |a, b| (a.to_vec(), b.to_vec())), (vec![2, 3], vec![]));
        // 6 went into the first slot.
        assert_eq!(c.pop_slices(3, |a, b| (a.to_vec(), b.to_vec())), (vec![4, 5], vec![6]));
        assert_eq!((c.pop(), c.len()), (None, 0));
        assert_eq!((p.written(), c.read()), (6, 6));
        // More than is waiting: only what is there.
        assert!(p.push_slice(&[9]));
        assert_eq!(c.pop_slices(10, |a, b| a.len() + b.len()), 1);
        c.skip(3);
        assert_eq!(c.read(), 7);
        assert!(!c.is_closed());
        drop(p);
        assert!(c.is_closed());
    }

    /// One thread writes a counting sequence in blocks of every size, the other reads it
    /// back as it comes: nothing is lost, repeated or out of order.
    #[test]
    fn two_threads_pass_a_sequence_through_unchanged() {
        const N: u64 = 2_000_000;
        let (mut p, mut c) = ring::<u64>(1000);
        let writer = std::thread::spawn(move || {
            let (mut next, mut size) = (0u64, 1u64);
            while next < N {
                let block: Vec<u64> = (next..(next + size).min(N)).collect();
                while !p.push_slice(&block) {
                    std::thread::yield_now();
                }
                next += block.len() as u64;
                size = size % 997 + 1;
            }
        });
        let mut expected = 0u64;
        while expected < N {
            let take = (expected % 13 + 1) as usize;
            let got = c.pop_slices(take, |a, b| {
                for &v in a.iter().chain(b) {
                    assert_eq!(v, expected);
                    expected += 1;
                }
                a.len() + b.len()
            });
            if got == 0 {
                std::thread::yield_now();
            }
        }
        writer.join().unwrap();
        assert!(c.is_closed() && c.len() == 0);
    }
}
