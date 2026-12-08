//! Window icons from pixels (`xdg_toplevel_icon_manager_v1`): RemoteApp windows show the
//! icon their program has on the remote computer, as with mstsc.
//!
//! Only where the compositor offers the protocol (KDE Plasma 6.1 and later, for one).
//! Elsewhere, WSLg included, every window shows the application's icon from its desktop
//! entry (`scripts/install-desktop.sh`).

use smithay_client_toolkit::shell::xdg::window::Window;
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use wayland_client::globals::GlobalList;
use wayland_client::protocol::wl_shm;
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::xdg::toplevel_icon::v1::client::{
    xdg_toplevel_icon_manager_v1::{self, XdgToplevelIconManagerV1},
    xdg_toplevel_icon_v1::XdgToplevelIconV1,
};

use super::App;

/// The compositor's icon manager, if it has one.
pub(super) struct ToplevelIcons {
    manager: Option<XdgToplevelIconManagerV1>,
    /// Said whether the remote computer's icons can be shown.
    told: bool,
}

impl ToplevelIcons {
    pub(super) fn new(globals: &GlobalList, qh: &QueueHandle<App>) -> Self {
        Self { manager: globals.bind(qh, 1..=1, ()).ok(), told: false }
    }

    /// The compositor takes window icons from pixels.
    pub(super) fn available(&self) -> bool {
        self.manager.is_some()
    }

    /// Give `window` these icons (each made square), from its next commit. Returns the
    /// buffers holding them, to keep while the window lives (the protocol forbids reusing
    /// their memory). Says once per session whether the icons can be shown.
    pub(super) fn set(&mut self, window: &Window, icons: &[&freerdp::RailIcon], pool: &mut SlotPool, qh: &QueueHandle<App>) -> Vec<Buffer> {
        if icons.is_empty() {
            return Vec::new();
        }
        if !self.told {
            self.told = true;
            eprintln!(
                "remoteapp: the remote computer sends window icons; {}",
                if self.manager.is_some() { "shown on its windows" } else { "this compositor can't show them (no xdg_toplevel_icon_manager_v1), so windows show rustytsc's" }
            );
        }
        let Some(manager) = &self.manager else { return Vec::new() };
        let icon = manager.create_icon(qh, ());
        let mut buffers = Vec::new();
        for i in icons {
            let side = i.width.max(i.height);
            let Ok((buffer, canvas)) = pool.create_buffer(side as i32, side as i32, side as i32 * 4, wl_shm::Format::Argb8888) else { continue };
            square_premultiplied(i, canvas);
            icon.add_buffer(buffer.wl_buffer(), 1);
            buffers.push(buffer);
        }
        // Applied with the window's next commit.
        manager.set_icon(window.xdg_toplevel(), Some(&icon));
        icon.destroy();
        buffers
    }
}

/// `--debug=rail`: save `icon` as `rustytsc-icon-<pid>-<window>-<small|big>.png` in the
/// temporary directory (a new file, readable only by you), to check how it decoded. A
/// window's icon sent again isn't saved again.
pub(super) fn save(icon: &freerdp::RailIcon, window: u32, big: bool) {
    use std::os::unix::fs::OpenOptionsExt;
    let path = std::env::temp_dir().join(format!("rustytsc-icon-{}-{window}-{}.png", std::process::id(), if big { "big" } else { "small" }));
    let rgba: Vec<u8> = icon.bgra.chunks(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
    let file = match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return,
        file => file,
    };
    let written = file.map_err(|e| e.to_string()).and_then(|f| {
        let mut enc = png::Encoder::new(std::io::BufWriter::new(f), icon.width, icon.height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().and_then(|mut w| w.write_image_data(&rgba)).map_err(|e| e.to_string())
    });
    match written {
        Ok(()) => eprintln!("rail: saved the icon as {}", path.display()),
        Err(e) => eprintln!("rail: couldn't save the icon: {e}"),
    }
}

/// `icon` centred in a square canvas (`canvas` is side×side×4 bytes), premultiplied as
/// wl_shm's ARGB8888 is.
fn square_premultiplied(icon: &freerdp::RailIcon, canvas: &mut [u8]) {
    let (w, h) = (icon.width as usize, icon.height as usize);
    let side = w.max(h);
    canvas.fill(0);
    let (dx, dy) = ((side - w) / 2, (side - h) / 2);
    for y in 0..h {
        for x in 0..w {
            let s = &icon.bgra[(y * w + x) * 4..][..4];
            let a = u16::from(s[3]);
            let pre = |c: u8| ((u16::from(c) * a + 127) / 255) as u8;
            let d = &mut canvas[((y + dy) * side + x + dx) * 4..][..4];
            d.copy_from_slice(&[pre(s[0]), pre(s[1]), pre(s[2]), s[3]]);
        }
    }
}

impl Dispatch<XdgToplevelIconManagerV1, ()> for App {
    fn event(_: &mut Self, _: &XdgToplevelIconManagerV1, _: xdg_toplevel_icon_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        // Preferred sizes: the remote computer's icons come at the sizes it has.
    }
}

impl Dispatch<XdgToplevelIconV1, ()> for App {
    fn event(_: &mut Self, _: &XdgToplevelIconV1, _: <XdgToplevelIconV1 as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_centred_in_a_square_and_premultiplied() {
        // 2 wide, 1 high: white opaque, then white at half alpha.
        let icon = freerdp::RailIcon { width: 2, height: 1, bgra: vec![255, 255, 255, 255, 255, 255, 255, 128].into() };
        let mut canvas = vec![7u8; 2 * 2 * 4];
        square_premultiplied(&icon, &mut canvas);
        assert_eq!(&canvas[..8], &[255, 255, 255, 255, 128, 128, 128, 128], "the top row, as given");
        assert!(canvas[8..].iter().all(|&b| b == 0), "the padding row is clear");
    }
}
