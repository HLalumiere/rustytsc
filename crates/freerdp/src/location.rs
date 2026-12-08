//! Location redirection (MS-RDPELOC): tell the server where this computer is.
//!
//! FreeRDP's location channel sends nothing on its own: when the server says it is ready,
//! it calls the client's `LocationStart`, and positions go out through `LocationSend`.
//! Ours asks the handler for a position then and sends it as the base location.

use crate::session::{guard, state};
use crate::sys;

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
        let position = state(ctx).handler().location();
        let Some(p) = position.filter(valid) else {
            eprintln!("location: the remote asked where this computer is; no position to send (--location sets one)");
            return sys::CHANNEL_RC_OK;
        };
        let Some(send) = (*loc).LocationSend else { return sys::CHANNEL_RC_OK };
        // Base location: latitude and longitude (double), altitude (INT32).
        let rc = send(loc, sys::LOCATION_PDUTYPE::PDUTYPE_BASE_LOCATION3D, 3, p.latitude, p.longitude, p.altitude);
        if rc == sys::CHANNEL_RC_OK {
            eprintln!("location: sent this computer's position (protocol version {version:#x})");
        } else {
            eprintln!("location: sending the position failed ({rc:#x})");
        }
        rc
    })
}

unsafe extern "C" fn stop(_loc: *mut sys::LocationClientContext) -> u32 {
    sys::CHANNEL_RC_OK
}

/// Within the ranges MS-RDPELOC allows (the altitude is a FOUR_BYTE_SIGNED_INTEGER).
fn valid(p: &crate::Position) -> bool {
    (-90.0..=90.0).contains(&p.latitude) && (-180.0..=180.0).contains(&p.longitude) && (-0x1FFF_FFFF..=0x1FFF_FFFF).contains(&p.altitude)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_outside_the_protocols_ranges_are_not_sent() {
        let p = |latitude, longitude, altitude| crate::Position { latitude, longitude, altitude };
        assert!(valid(&p(45.5, -73.6, 30)));
        assert!(!valid(&p(91.0, 0.0, 0)));
        assert!(!valid(&p(0.0, -181.0, 0)));
        assert!(!valid(&p(0.0, 0.0, i32::MAX)));
        assert!(!valid(&p(f64::NAN, 0.0, 0)));
    }
}
