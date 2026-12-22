//! What a connection can do.

/// What a connection can do: its protocol, and where the protocol leaves it open, its
/// server. The session's bar, the app's menus and the dialog ask this, never which
/// protocol the connection uses, and hide what it can't do.
///
/// Read today: `resize` (how the desktop fits a view, and the app's scaling menus). The
/// others get their readers as the things they hide become shared: RemoteApp, devices
/// and the gateway with RDP's extensions and the dialog (V1's steps 4 and 5), sound, the
/// clipboard, files and monitors with the second protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// The remote desktop can take the size we ask for.
    pub resize: bool,
    /// The remote desktop can take a layout of several monitors.
    pub monitors: bool,
    /// Remote sound plays here.
    pub sound: bool,
    /// The clipboard carries more than plain text (HTML, RTF, pictures).
    pub rich_clipboard: bool,
    /// Files can be copied and pasted between the two sides.
    pub files: bool,
    /// Local devices can be redirected (drives, printers, cameras, USB, smart cards).
    pub devices: bool,
    /// Single remote programs show in windows of their own (RemoteApp).
    pub remote_app: bool,
    /// The connection can go through a gateway.
    pub gateway: bool,
}

impl Capabilities {
    /// Everything: RDP's, whose server decides the details later without telling.
    pub const ALL: Self = Self { resize: true, monitors: true, sound: true, rich_clipboard: true, files: true, devices: true, remote_app: true, gateway: true };

    /// Nothing but the picture, the keyboard and the mouse.
    pub const NONE: Self = Self { resize: false, monitors: false, sound: false, rich_clipboard: false, files: false, devices: false, remote_app: false, gateway: false };

    /// As bits, for sending between the session and the app: bit 0 `resize`, then the
    /// fields in their order.
    pub fn bits(self) -> u32 {
        [self.resize, self.monitors, self.sound, self.rich_clipboard, self.files, self.devices, self.remote_app, self.gateway]
            .iter()
            .enumerate()
            .fold(0, |bits, (i, on)| bits | (u32::from(*on) << i))
    }

    /// From [`bits`](Self::bits); bits this version doesn't know are ignored.
    pub fn from_bits(bits: u32) -> Self {
        let on = |i: u32| bits & (1 << i) != 0;
        Self { resize: on(0), monitors: on(1), sound: on(2), rich_clipboard: on(3), files: on(4), devices: on(5), remote_app: on(6), gateway: on(7) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bits_go_both_ways() {
        assert_eq!(Capabilities::NONE.bits(), 0);
        assert_eq!(Capabilities::ALL.bits(), 0xFF);
        assert_eq!(Capabilities { resize: true, ..Capabilities::NONE }.bits(), 1);
        assert_eq!(Capabilities { gateway: true, ..Capabilities::NONE }.bits(), 0x80);
        for bits in 0..=0xFF {
            assert_eq!(Capabilities::from_bits(bits).bits(), bits);
        }
        // A later version's bits are ignored, not an error.
        assert_eq!(Capabilities::from_bits(0xFFFF_FF01), Capabilities { resize: true, ..Capabilities::NONE });
    }
}
