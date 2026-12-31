//! Reading on where FreeRDP stops short, behind a gateway.
//!
//! Since 3.35.0 FreeRDP's TLS reads end at each record that holds none of the session's own
//! data (a session ticket, a key update), and the session then waits for its socket to have
//! more. Behind a gateway there are two layers of TLS: what follows such a record may have
//! left the socket already, with the gateway's packet, and nothing wakes the session for it.
//! At the sign-in both sides then wait until it times out. The same goes, in every version,
//! for data that comes in one piece with a gateway's keep-alive.
//!
//! So a read that found nothing is made again, a few times: there is no telling from here
//! whether something is left, and where nothing is, it costs a look at the socket.

use std::ffi::c_int;
use std::sync::OnceLock;

use crate::settings::SettingsRef;
use crate::sys;

/// How often: a server sends two tickets after the handshake, unless it is told otherwise.
const AGAIN: usize = 8;

/// FreeRDP's own callback, the same one for every context.
static READ: OnceLock<unsafe extern "C" fn(*mut sys::rdpTransport, *mut sys::wStream) -> c_int> = OnceLock::new();

/// Have `ctx` read so, if its settings name a gateway. False if that can't be.
///
/// # Safety
/// `ctx` must be a fresh context with its settings.
pub(crate) unsafe fn install(ctx: *mut sys::rdpContext) -> bool {
    if !SettingsRef::from_raw((*ctx).settings).get_bool(sys::FreeRDP_Settings_Keys_Bool::FreeRDP_GatewayEnabled) {
        return true;
    }
    let theirs = sys::freerdp_get_io_callbacks(ctx);
    if theirs.is_null() {
        return false;
    }
    let mut ours = *theirs;
    let Some(read) = ours.ReadPdu else { return false };
    READ.get_or_init(|| read);
    ours.ReadPdu = Some(read_pdu);
    sys::freerdp_set_io_callbacks(ctx, &ours) != 0
}

/// FreeRDP's `ReadPdu` (session thread): the length of a whole PDU, 0 for none yet (what
/// came of it stays in `s`), less for an error.
unsafe extern "C" fn read_pdu(transport: *mut sys::rdpTransport, s: *mut sys::wStream) -> c_int {
    let Some(read) = READ.get() else { return -1 };
    until_some(|| read(transport, s))
}

fn until_some(mut read: impl FnMut() -> c_int) -> c_int {
    (0..AGAIN).map(|_| read()).find(|&n| n != 0).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_reads_past_records_without_data_and_stops() {
        let after = |mut empty: usize, then: c_int| {
            let mut reads = 0;
            let got = until_some(|| {
                reads += 1;
                if empty == 0 { return then }
                empty -= 1;
                0
            });
            (got, reads)
        };
        assert_eq!(after(0, 200), (200, 1), "data at once is one read");
        assert_eq!(after(3, 200), (200, 4), "a keep-alive and two tickets");
        assert_eq!(after(2, -1), (-1, 3), "an error ends it");
        assert_eq!(after(usize::MAX, 0), (0, AGAIN), "the session gets back to its other events");
    }
}
