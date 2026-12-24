//! Location redirection (MS-RDPELOC): tell the server where this computer is.
//!
//! FreeRDP's location channel sends nothing on its own: when the server says it is ready,
//! it calls the client's `LocationStart` (meant to start a position source), then sends
//! its "client ready" PDU, and positions go out through `LocationSend`. A position sent
//! from inside `LocationStart` would reach the server before "client ready", so ours is
//! sent a moment later from a thread of its own.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::session::{guard, state};
use crate::sys;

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
        *run = Run { number: run.number + 1, ..Run::default() };
        self.closed.notify_all();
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

    /// Send `p` as the base location, if run `number` of the channel still goes on.
    fn send(&self, number: u64, p: crate::Position, version: u32, again: bool) {
        let run = self.lock();
        let Some(Ptr(loc)) = run.loc.as_ref().filter(|_| run.number == number) else { return };
        let loc = *loc;
        let Some(send) = (unsafe { (*loc).LocationSend }) else { return };
        // Base location: latitude and longitude (double), altitude (INT32).
        let rc = unsafe { send(loc, sys::LOCATION_PDUTYPE::PDUTYPE_BASE_LOCATION3D, 3, p.latitude, p.longitude, p.altitude) };
        if rc == sys::CHANNEL_RC_OK {
            if !again {
                eprintln!("location: sent this computer's position (protocol version {version:#x})");
            }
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
        let Some(p) = st.handler().location().filter(crate::Position::is_valid) else {
            // (Said once a channel: it stays marked as answered.)
            eprintln!("location: the remote asked where this computer is; no position to send (--location sets one)");
            return sys::CHANNEL_RC_OK;
        };
        let channel = Arc::clone(&st.location);
        let ready = Instant::now();
        let spawned = std::thread::Builder::new().name("rdp-location".into()).spawn(move || {
            for (n, after) in AFTER_READY.into_iter().enumerate() {
                if !channel.wait(number, ready + after) {
                    return;
                }
                channel.send(number, p, version, n > 0);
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
        Channel::default().send(0, crate::Position { latitude: 1.0, longitude: 2.0, altitude: 3 }, 0x20000, false);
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
        c.send(first, crate::Position { latitude: 1.0, longitude: 2.0, altitude: 3 }, 0x20000, false);
        c.done(first);
        assert!(c.start(loc).is_none());
        c.done(second);
        assert_eq!(c.start(loc), Some(second));
    }
}
