//! What a connection tells the Wayland thread, and the state the two share, whatever
//! the protocol: a module's glue (RDP's is [`crate::bridge`]) sends [`Event`]s and fills
//! [`Shared`].

use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use remote::{ClipFormat, ClipboardEvent, EndReason};
use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::clipformat::MAX_DATA;
use crate::cursor::CursorShape;
use crate::desktop::Desktop;

/// What the session tells the Wayland thread.
pub enum Event {
    /// Signed in as this user (as typed at logon, untrusted until cleaned).
    SignedIn(String),
    /// Connected with this desktop size.
    Connected(u32, u32),
    /// The session's bytes aren't encrypted, as its sign-in was settled: the window's
    /// title and the bar say so. Sent before [`Event::Connected`].
    Unencrypted,
    /// What the connection can do changed: its server has shown more of itself (a
    /// desktop that takes a new size), or less.
    Capabilities(remote::Capabilities),
    /// The remote desktop's own screens: the parts of its picture that its server shows
    /// as monitors, in the picture's pixels (none: it says nothing of them).
    Screens(Vec<remote::Rect>),
    /// The server's word on a size or a layout of monitors we asked for: taken, or not.
    /// Only from a connection that answers; one that doesn't is taken at its word that
    /// it can.
    LayoutAnswer(bool),
    /// New pixels in the shared desktop.
    Paint,
    /// One frame of graphics-pipeline ops for the GPU.
    Gfx(remote::GfxFrame),
    /// The server changed the pointer shape.
    Cursor(CursorShape),
    Clip(ClipEvent),
    /// The server takes no Unicode input.
    NoUnicode,
    /// The connection broke; auto-reconnect tries again (attempt, of at most).
    Reconnecting(u32, u32),
    /// The remote computer restarts, and the session waits for it: how far it is.
    Restarting(promptproto::Restart),
    /// The session is on a new connection: auto-reconnect brought it back, or the server
    /// sent it to another computer (then no `Reconnecting` came before).
    Reconnected,
    /// What only RDP has, in its module's own terms (RemoteApp's windows).
    Rdp(crate::bridge::RdpEvent),
    /// The session is over; the process should exit.
    Ended(EndReason),
    /// A message from the live test runner, for the test panel.
    Test(panelproto::ToSession),
}

/// Clipboard messages for the Wayland thread (owned copies of the channel's data).
pub enum ClipEvent {
    /// The clipboard channel is up.
    Ready,
    /// The remote clipboard now offers these formats.
    Formats(Vec<ClipFormat>),
    /// Remote data we asked for (`None`: the server failed the request), and the server's
    /// format list it belongs to (see `remote::ClipboardEvent::RemoteData`).
    Data { format: u32, data: Option<Vec<u8>>, list: u64 },
    /// The server pastes our clipboard in this format.
    Request(u32),
    /// A helper thread finished read number `read` of the local selection, for a `Request`.
    LocalData { read: u64, data: Option<Vec<u8>> },
    /// A helper thread converted remote data of this kind, fetched by request number
    /// `request` (`None`: it didn't convert).
    Converted { kind: crate::clipformat::Kind, request: u64, data: Option<Vec<u8>> },
}

impl ClipEvent {
    /// A module's clipboard event, copied out of its buffers. Remote data over the size
    /// limit is treated as a failed request.
    pub fn of(ev: ClipboardEvent<'_>) -> Self {
        match ev {
            ClipboardEvent::Ready => ClipEvent::Ready,
            ClipboardEvent::RemoteFormats(f) => ClipEvent::Formats(f.to_vec()),
            ClipboardEvent::RemoteData { format, data, list } => ClipEvent::Data {
                format,
                data: data.filter(|d| d.len() <= MAX_DATA).map(<[u8]>::to_vec),
                list,
            },
            ClipboardEvent::DataRequest { format } => ClipEvent::Request(format),
        }
    }
}

/// State shared by the handler and the Wayland thread.
pub struct Shared {
    pub desktop: Mutex<Desktop>,
    /// A `Paint` is queued and not yet handled, so further paints needn't send another.
    pub paint_queued: AtomicBool,
    /// Server frames received so far (for the statistics overlay).
    pub frames: AtomicU64,
    /// Graphics-pipeline frames sent to the Wayland thread and not yet run.
    pub gfx_queued: std::sync::atomic::AtomicUsize,
    /// Pixel bytes in those frames.
    pub gfx_bytes: std::sync::atomic::AtomicUsize,
    /// Pixels those frames draw, and the one being run.
    pub gfx_cover: AtomicU64,
    /// The Wayland thread no longer runs frames (it is shutting down): queuing one must
    /// not wait for room, or the channel thread (and so the session's teardown) would
    /// wait forever.
    pub closing: AtomicBool,
    /// Remote audio playback, for the statistics overlay.
    pub audio: Arc<audio::Stats>,
    /// How long drawing's stages take, for `--debug=stats`.
    pub times: DrawTimes,
    /// Ask for the graphics pipeline as GPU ops (the client draws with the GPU; off
    /// once it falls back to shm).
    pub gpu_pipeline: AtomicBool,
}

/// Drawing's stages without the graphics pipeline (classic bitmaps), timed.
#[derive(Default)]
pub struct DrawTimes {
    /// FreeRDP decoding a paint batch (session thread).
    pub decode: remote::Timing,
    /// The session thread waiting for the desktop lock to copy a batch in.
    pub lock_wait: remote::Timing,
    /// Copying a batch's damage into the desktop.
    pub copy: remote::Timing,
    /// From the first paint not yet drawn to the Wayland thread drawing it.
    pub to_draw: remote::Timing,
    /// Uploading damage to the GPU (desktop lock held).
    pub upload: remote::Timing,
    /// The main window's draw and swap.
    pub swap: remote::Timing,
    /// When the first paint not yet drawn came.
    pub paint_since: std::sync::Mutex<Option<std::time::Instant>>,
}

impl Shared {
    /// A session's shared state with nothing in it yet.
    #[cfg(test)]
    pub fn for_tests() -> Arc<Self> {
        Arc::new(Shared {
            desktop: Mutex::new(Default::default()),
            paint_queued: AtomicBool::new(false),
            frames: Default::default(),
            gfx_queued: Default::default(),
            gfx_bytes: Default::default(),
            gfx_cover: Default::default(),
            closing: AtomicBool::new(false),
            audio: Default::default(),
            times: Default::default(),
            gpu_pipeline: AtomicBool::new(false),
        })
    }

    /// Lock the desktop. A panic while it was held (caught at the FFI boundary) leaves
    /// at worst a partly copied frame, so a poisoned lock is used anyway rather than
    /// turning that panic into a crash of the Wayland thread.
    pub fn desktop(&self) -> MutexGuard<'_, Desktop> {
        self.desktop.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Hand a frame of GPU steps to the Wayland thread, from a module's thread.
    /// Frames are acknowledged once shown, which paces a well-behaved server; one that
    /// sends regardless is held back here, so the queue (frames carry pixels) can't grow
    /// without bound: past [`MAX_QUEUED_FRAMES`] or [`MAX_QUEUED_BYTES`] the module's
    /// thread waits. So it does while frames that draw a great deal wait or run
    /// ([`remote::MAX_BATCH_COVER`]), and the window's own events get their turn between
    /// them. Once the Wayland thread is closing, frames are dropped instead.
    pub fn queue_frame(&self, tx: &Sender<Event>, frame: remote::GfxFrame) {
        use std::sync::atomic::Ordering;
        let s = self;
        s.frames.fetch_add(1, Ordering::Relaxed); // a desktop update, for the overlay
        loop {
            if s.closing.load(Ordering::Acquire) {
                return;
            }
            if room(s.gfx_queued.load(Ordering::Acquire), s.gfx_bytes.load(Ordering::Acquire), s.gfx_cover.load(Ordering::Acquire)) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let (bytes, cover) = (frame.bytes(), frame.cover());
        s.gfx_queued.fetch_add(1, Ordering::AcqRel);
        s.gfx_bytes.fetch_add(bytes, Ordering::AcqRel);
        s.gfx_cover.fetch_add(cover, Ordering::AcqRel);
        if tx.send(Event::Gfx(frame)).is_err() {
            s.gfx_queued.fetch_sub(1, Ordering::AcqRel);
            s.gfx_bytes.fetch_sub(bytes, Ordering::AcqRel);
            s.gfx_cover.fetch_sub(cover, Ordering::AcqRel);
        }
    }
}

/// Whether another frame may be queued beside `queued` ones, which hold `bytes` and, with
/// the one being run, draw `cover` pixels. One always may once nothing waits or runs,
/// however much it holds or draws.
fn room(queued: usize, bytes: usize, cover: u64) -> bool {
    queued < MAX_QUEUED_FRAMES && (queued == 0 || bytes < MAX_QUEUED_BYTES) && cover < remote::MAX_BATCH_COVER
}

/// Graphics frames that may wait for the Wayland thread before the channel thread waits
/// too (each holds the pixels of its updates).
pub const MAX_QUEUED_FRAMES: usize = 32;

/// Pixel bytes that may wait in queued frames before the channel thread waits too (a
/// frame may be big: see [`remote::MAX_BATCH_BYTES`]).
pub const MAX_QUEUED_BYTES: usize = 256 << 20;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_waits_for_room_but_never_for_ever() {
        assert!(room(0, 0, 0) && room(MAX_QUEUED_FRAMES - 1, MAX_QUEUED_BYTES - 1, remote::MAX_BATCH_COVER - 1));
        assert!(!room(MAX_QUEUED_FRAMES, 0, 0) && !room(1, MAX_QUEUED_BYTES, 0));
        // Frames of a few bytes that draw a great deal: also while the last one runs.
        assert!(!room(1, 100, remote::MAX_BATCH_COVER) && !room(0, 0, remote::MAX_BATCH_COVER));
    }
}
