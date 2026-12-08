//! Location redirection (MS-RDPELOC): tell the server where this computer is.
//!
//! FreeRDP's location channel sends nothing on its own: when the server says it is ready,
//! it calls the client's `LocationStart` (meant to start a position source), then sends
//! its "client ready" PDU, and positions go out through `LocationSend`. A position sent
//! from inside `LocationStart` would reach the server before "client ready", so ours is
//! sent a moment later from a thread of its own.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::session::{guard, state};
use crate::sys;

/// How long after `LocationStart` returns the position goes out: FreeRDP sends "client
/// ready" right after it returns. Nothing tells us when it has, so the position is sent
/// again a little later, in case a busy channel thread sent it late (a base location only
/// replaces the one before).
const AFTER_READY: [Duration; 2] = [Duration::from_millis(200), Duration::from_secs(2)];

/// The channel's interface while it runs (cleared by `LocationStop`), so a late send never
/// uses a closed channel.
#[derive(Default)]
pub(crate) struct Channel(Mutex<Option<Ptr>>);

struct Ptr(*mut sys::LocationClientContext);
// Only used under the lock, and only while the channel runs.
unsafe impl Send for Ptr {}

impl Channel {
    fn set(&self, p: Option<*mut sys::LocationClientContext>) {
        *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = p.map(Ptr);
    }

    /// Send `p` as the base location, if the channel still runs.
    fn send(&self, p: crate::Position, version: u32, again: bool) {
        let guard = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(Ptr(loc)) = *guard else { return };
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
        st.location.set(Some(loc));
        let Some(p) = st.handler().location().filter(crate::Position::is_valid) else {
            eprintln!("location: the remote asked where this computer is; no position to send (--location sets one)");
            return sys::CHANNEL_RC_OK;
        };
        let channel = Arc::clone(&st.location);
        let spawned = std::thread::Builder::new().name("rdp-location".into()).spawn(move || {
            let mut slept = Duration::ZERO;
            for (n, at) in AFTER_READY.into_iter().enumerate() {
                std::thread::sleep(at - slept);
                slept = at;
                channel.send(p, version, n > 0);
            }
        });
        if spawned.is_err() {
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
            state(ctx).location.set(None);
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
        Channel::default().send(crate::Position { latitude: 1.0, longitude: 2.0, altitude: 3 }, 0x20000, false);
    }
}
