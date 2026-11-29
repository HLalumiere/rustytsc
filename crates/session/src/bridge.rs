//! The FreeRDP [`Handler`]: runs on FreeRDP's threads, answers prompts on the terminal,
//! copies paints into the shared [`Desktop`] and wakes the Wayland thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use freerdp::{
    AuthRequest, CertificateDecision, CertificateInfo, Credentials, DisconnectReason, Frame, Handler,
    LogonError,
};
use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::desktop::Desktop;
use crate::prompt;

/// What the session tells the Wayland thread.
pub enum Event {
    /// Connected with this desktop size.
    Connected(u32, u32),
    /// New pixels in the shared desktop.
    Paint,
    /// The session is over; the process should exit.
    Ended(DisconnectReason),
}

/// State shared by the handler and the Wayland thread.
pub struct Shared {
    pub desktop: Mutex<Desktop>,
    /// A `Paint` is queued and not yet handled, so further paints needn't send another.
    pub paint_queued: AtomicBool,
}

pub struct Bridge {
    pub shared: Arc<Shared>,
    pub tx: Sender<Event>,
    /// Offer "always trust" for certificates (false in `/public` mode).
    pub allow_store: bool,
    /// Authentication requests answered so far; the third one gives up.
    pub auth_count: u32,
}

impl Handler for Bridge {
    /// Prompt on the terminal; give up after two rejected attempts.
    fn authenticate(&mut self, req: &AuthRequest) -> Option<Credentials> {
        self.auth_count += 1;
        if self.auth_count > 3 {
            eprintln!("Too many failed attempts.");
            return None;
        }
        prompt::credentials(req)
    }

    /// Prompt on the terminal; rejects without one.
    fn verify_certificate(&mut self, cert: &CertificateInfo) -> CertificateDecision {
        prompt::certificate(cert, self.allow_store)
    }

    /// Tell the Wayland thread to create the window.
    fn connected(&mut self, width: u32, height: u32) {
        let _ = self.tx.send(Event::Connected(width, height));
    }

    /// Copy the damage into the shared desktop and queue one `Paint` if none is pending.
    fn frame(&mut self, frame: &Frame<'_>) {
        let changed = self.shared.desktop.lock().unwrap().update(frame);
        if changed && !self.shared.paint_queued.swap(true, Ordering::AcqRel) {
            let _ = self.tx.send(Event::Paint);
        }
    }

    /// Server logon notices are informational; print them.
    fn logon_error(&mut self, err: &LogonError) {
        eprintln!("server: {} / {}", err.kind_name, err.data_name);
    }

    /// Forward the reason; the Wayland loop exits on it.
    fn disconnected(&mut self, reason: DisconnectReason) {
        let _ = self.tx.send(Event::Ended(reason));
    }
}
