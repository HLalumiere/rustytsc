//! Location redirection (MS-RDPELOC): tell the server where this computer is.
//!
//! FreeRDP's location channel sends nothing on its own: when the server says it is ready,
//! it calls the client's `LocationStart` (meant to start a position source), then sends
//! its "client ready" PDU, and positions go out through `LocationSend`. A position sent
//! from inside `LocationStart` would reach the server before "client ready", so ours is
//! sent a moment later from a thread of its own. The handler may tell more of them for as
//! long as the channel is open; those go out as they come.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::session::{guard, state};
use crate::{sys, Position};

/// How long after `LocationStart` returns the position goes out: FreeRDP sends "client
/// ready" right after it returns. Nothing tells us when it has, so the position is sent
/// again a little later, in case a busy channel thread sent it late (a base location only
/// replaces the one before).
const AFTER_READY: [Duration; 2] = [Duration::from_millis(200), Duration::from_secs(2)];

/// The channel while it runs, and the thread sending on it.
#[derive(Default)]
pub(crate) struct Channel {
    run: Mutex<Run>,
    /// Wakes the thread when the channel closes, so it ends at once.
    closed: Condvar,
}

#[derive(Default)]
struct Run {
    /// The channel's interface (cleared by `LocationStop`), so a late send never uses a
    /// closed channel.
    loc: Option<Ptr>,
    /// Counts the closings: a thread sends only on the channel it was started for.
    number: u64,
    /// A thread is sending on this channel. A server can say it is ready as often as it
    /// likes; one thread answers.
    sending: bool,
    /// "Client ready" is out as far as we know: positions may go.
    open: bool,
    /// The last position the handler told.
    latest: Option<Position>,
    /// Sending one, or failing to, was said in the log.
    said: bool,
    /// What the handler tells positions from, for as long as this is kept.
    source: Option<Box<dyn Send>>,
}

struct Ptr(*mut sys::LocationClientContext);
// Only used under the lock, and only while the channel runs.
unsafe impl Send for Ptr {}

impl Channel {
    fn lock(&self) -> MutexGuard<'_, Run> {
        self.run.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The server is ready on `loc`. Which run a thread is to send for, or `None` while
    /// one does already.
    fn start(&self, loc: *mut sys::LocationClientContext) -> Option<u64> {
        let mut run = self.lock();
        run.loc = Some(Ptr(loc));
        (!std::mem::replace(&mut run.sending, true)).then_some(run.number)
    }

    /// The channel closed: whatever sends on it stops.
    fn stop(&self) {
        let mut run = self.lock();
        let next = Run { number: run.number + 1, ..Run::default() };
        let old = std::mem::replace(&mut *run, next);
        self.closed.notify_all();
        // Its source may be telling a position now, and wait for the lock.
        drop(run);
        drop(old);
    }

    /// The thread for run `number` is done (or couldn't be started).
    fn done(&self, number: u64) {
        let mut run = self.lock();
        if run.number == number {
            run.sending = false;
        }
    }

    /// Wait until `at`. False, at once, if run `number` is over by then.
    fn wait(&self, number: u64, at: Instant) -> bool {
        let left = at.saturating_duration_since(Instant::now());
        let (run, _) = self.closed.wait_timeout_while(self.lock(), left, |run| run.number == number).unwrap_or_else(PoisonError::into_inner);
        run.number == number
    }

    /// Keep what the handler tells positions from until run `number` is over.
    fn keep(&self, number: u64, source: Box<dyn Send>) {
        let mut run = self.lock();
        let unused = if run.number == number { run.source.replace(source) } else { Some(source) };
        drop(run);
        drop(unused);
    }

    /// The handler told a position for run `number`: it goes out now, or once it may.
    fn tell(&self, number: u64, p: Position, version: u32) {
        let mut run = self.lock();
        if run.number != number || !p.is_valid() {
            return;
        }
        run.latest = Some(p);
        if run.open {
            run.send(version);
        }
    }

    /// "Client ready" is out by now: what was told, if anything, goes.
    fn ready(&self, number: u64, version: u32) {
        let mut run = self.lock();
        if run.number == number {
            run.open = true;
            run.send(version);
        }
    }
}

impl Run {
    /// Send the last position told as the base location, if there is one.
    fn send(&mut self, version: u32) {
        let (Some(p), Some(Ptr(loc))) = (self.latest, self.loc.as_ref()) else { return };
        let loc = *loc;
        let Some(send) = (unsafe { (*loc).LocationSend }) else { return };
        // Base location: latitude and longitude (double), altitude (INT32).
        let rc = unsafe { send(loc, sys::LOCATION_PDUTYPE::PDUTYPE_BASE_LOCATION3D, 3, p.latitude, p.longitude, p.altitude) };
        if std::mem::replace(&mut self.said, true) {
            return;
        }
        if rc == sys::CHANNEL_RC_OK {
            eprintln!("location: sent this computer's position (protocol version {version:#x})");
        } else {
            eprintln!("location: sending the position failed ({rc:#x})");
        }
    }
}

/// The server opened the location channel: hook our start and stop.
///
/// # Safety
/// `ctx` must be a live session context and `loc` the channel's interface.
pub(crate) unsafe fn connected(ctx: *mut sys::rdpContext, loc: *mut sys::LocationClientContext) {
    if loc.is_null() {
        return;
    }
    (*loc).custom = ctx.cast();
    (*loc).LocationStart = Some(start);
    (*loc).LocationStop = Some(stop);
}

/// The server is ready for positions (dynamic-channel thread).
unsafe extern "C" fn start(loc: *mut sys::LocationClientContext, version: u32, _flags: u32) -> u32 {
    guard(sys::CHANNEL_RC_OK, || {
        let ctx = (*loc).custom as *mut sys::rdpContext;
        if ctx.is_null() {
            return sys::CHANNEL_RC_OK;
        }
        let st = state(ctx);
        let Some(number) = st.location.start(loc) else { return sys::CHANNEL_RC_OK };
        let channel = Arc::clone(&st.location);
        let source = st.handler().location(Box::new(move |p| channel.tell(number, p, version)));
        let Some(source) = source else {
            // (Said once a channel: it stays marked as answered.)
            eprintln!("location: the remote asked where this computer is; no position to send (--location sets one)");
            return sys::CHANNEL_RC_OK;
        };
        st.location.keep(number, source);
        let channel = Arc::clone(&st.location);
        let ready = Instant::now();
        let spawned = std::thread::Builder::new().name("rdp-location".into()).spawn(move || {
            for after in AFTER_READY {
                if !channel.wait(number, ready + after) {
                    return;
                }
                channel.ready(number, version);
            }
            channel.done(number);
        });
        if spawned.is_err() {
            st.location.done(number);
            eprintln!("location: couldn't start sending the position");
        }
        sys::CHANNEL_RC_OK
    })
}

/// The channel closes.
unsafe extern "C" fn stop(loc: *mut sys::LocationClientContext) -> u32 {
    guard(sys::CHANNEL_RC_OK, || {
        let ctx = (*loc).custom as *mut sys::rdpContext;
        if !ctx.is_null() {
            state(ctx).location.stop();
        }
        sys::CHANNEL_RC_OK
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_outside_the_protocols_ranges_are_not_sent() {
        let p = |latitude, longitude, altitude| crate::Position { latitude, longitude, altitude };
        assert!(p(45.5, -73.6, 30).is_valid());
        assert!(!p(91.0, 0.0, 0).is_valid());
        assert!(!p(0.0, -181.0, 0).is_valid());
        assert!(!p(0.0, 0.0, i32::MAX).is_valid());
        assert!(!p(f64::NAN, 0.0, 0).is_valid());
        assert!(AFTER_READY.windows(2).all(|w| w[0] < w[1]), "sends in order");
    }

    #[test]
    fn nothing_is_sent_on_a_closed_channel() {
        // No channel (never opened, or stopped): returns without touching anything.
        let c = Channel::default();
        c.tell(0, SOMEWHERE, 0x20000);
        c.ready(0, 0x20000);
        assert!(!c.lock().said);
    }

    const SOMEWHERE: Position = Position { latitude: 1.0, longitude: 2.0, altitude: 3 };

    static SENT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    unsafe extern "C" fn count(_: *mut sys::LocationClientContext, _: sys::LOCATION_PDUTYPE::Type, _: usize, _: ...) -> u32 {
        SENT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        sys::CHANNEL_RC_OK
    }

    #[test]
    fn positions_wait_for_client_ready_then_go_as_they_come() {
        let sent = || SENT.load(std::sync::atomic::Ordering::Relaxed);
        let mut loc: sys::LocationClientContext = unsafe { std::mem::zeroed() };
        loc.LocationSend = Some(count);
        let c = Channel::default();
        let run = c.start(&mut loc).unwrap();
        c.tell(run, SOMEWHERE, 0x20000);
        assert_eq!(sent(), 0, "before client ready");
        c.ready(run, 0x20000);
        assert_eq!(sent(), 1);
        c.tell(run, Position { latitude: 2.0, ..SOMEWHERE }, 0x20000);
        assert_eq!(sent(), 2);
        c.tell(run, Position { latitude: 200.0, ..SOMEWHERE }, 0x20000);
        assert_eq!(sent(), 2, "out of range");
        // The handler's source is let go with the channel; one that comes too late, at once.
        let kept = Arc::new(());
        c.keep(run, Box::new(Arc::clone(&kept)));
        assert_eq!(Arc::strong_count(&kept), 2);
        c.stop();
        c.keep(run, Box::new(Arc::clone(&kept)));
        assert_eq!(Arc::strong_count(&kept), 1);
        c.tell(run, SOMEWHERE, 0x20000);
        assert_eq!(sent(), 2, "closed");
    }

    #[test]
    fn one_thread_sends_on_a_channel_however_often_the_server_is_ready() {
        // (Never sent on, so the interface is only a number here.)
        let loc = std::ptr::dangling_mut();
        let c = Channel::default();
        let long = || Instant::now() + Duration::from_secs(600);
        let first = c.start(loc).unwrap();
        assert!((0..100).all(|_| c.start(loc).is_none()));
        assert!(c.wait(first, Instant::now()));
        // Closed while its thread waits: that ends at once, and a new channel has its own.
        std::thread::scope(|s| {
            let waiting = s.spawn(|| c.wait(first, long()));
            c.stop();
            assert!(!waiting.join().unwrap());
        });
        let second = c.start(loc).unwrap();
        // The old thread neither sends on the new channel nor ends its turn.
        c.tell(first, SOMEWHERE, 0x20000);
        assert_eq!(c.lock().latest, None);
        c.done(first);
        assert!(c.start(loc).is_none());
        c.done(second);
        assert_eq!(c.start(loc), Some(second));
    }
}
