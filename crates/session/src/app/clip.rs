//! Text clipboard between the Wayland selection and the remote session.
//!
//! * Local copy: when the selection changes to something with text, the server is
//!   offered CF_UNICODETEXT. Its paste requests are answered by reading the selection
//!   on a helper thread (the source app may take a while to write).
//! * Remote copy: we become the selection owner, offering text MIME types. A local paste
//!   fetches the text from the server once and serves it from a cache until the remote
//!   clipboard changes again.
//!
//! Our own selection carries [`OWNER_MIME`] so its echo isn't mistaken for a local copy.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use freerdp::{ClipFormat, CF_OEMTEXT, CF_TEXT, CF_UNICODETEXT};
use smithay_client_toolkit::data_device_manager::{
    data_device::{DataDevice, DataDeviceHandler},
    data_offer::{DataOfferHandler, DragOffer, SelectionOffer},
    data_source::{CopyPasteSource, DataSourceHandler},
    DataDeviceManagerState, WritePipe,
};
use smithay_client_toolkit::delegate_data_device;
use wayland_client::protocol::{wl_data_device::WlDataDevice, wl_data_device_manager::DndAction, wl_data_source::WlDataSource};
use wayland_client::{Connection, QueueHandle};

use super::App;
use crate::bridge::{ClipEvent, Event};
use crate::cliptext::{self, OWNER_MIME, TEXT_MIMES};
use crate::pipe;

/// Clipboard state on the Wayland thread.
#[derive(Default)]
pub struct Clip {
    pub manager: Option<DataDeviceManagerState>,
    pub device: Option<DataDevice>,
    /// Our selection, while the remote side owns the clipboard.
    source: Option<CopyPasteSource>,
    /// The channel is up (MonitorReady seen).
    ready: bool,
    /// Text format the server offers (CF_UNICODETEXT preferred), if it offers text.
    remote_format: Option<u32>,
    /// Remote text already fetched for the current remote clipboard.
    remote_text: Option<String>,
    /// A data request to the server is outstanding.
    requested: bool,
    /// Local pastes waiting for the server's data.
    waiting: Vec<WritePipe>,
    /// The local selection and the MIME type to read it as, when it has text.
    local: Option<(SelectionOffer, &'static str)>,
    /// We last offered text to the server (so a cleared selection is worth reporting).
    offered_text: bool,
    /// A helper thread is reading the local selection for the server.
    reading: bool,
    /// Server data requests that came in during that read, in order (`None`: answer
    /// with a failure, past [`MAX_QUEUED_REQUESTS`]). CLIPRDR replies carry no request
    /// id, so each must be answered in turn, never ahead of an earlier one.
    queued: VecDeque<Option<u32>>,
}

/// Server requests that each get a read of the local selection while one is running.
const MAX_QUEUED_REQUESTS: usize = 4;

impl Clip {
    /// Empty state; `manager` is None when the compositor has no wl_data_device_manager.
    pub fn new(manager: Option<DataDeviceManagerState>) -> Self {
        Self { manager, ..Default::default() }
    }
}

/// True for the Windows formats we can produce from text.
fn is_text_format(f: u32) -> bool {
    matches!(f, CF_UNICODETEXT | CF_TEXT | CF_OEMTEXT)
}

impl App {
    /// Handle a clipboard message from the session or a helper thread.
    pub(super) fn clip_event(&mut self, ev: ClipEvent) {
        match ev {
            ClipEvent::Ready => {
                self.clip.ready = true;
                self.clip.queued.clear();
                self.offer_local();
            }
            ClipEvent::Formats(f) => self.on_remote_formats(&f),
            ClipEvent::Data { format, data } => self.on_remote_data(format, data),
            ClipEvent::Request(format) => self.on_data_request(format),
            ClipEvent::LocalText { format, text } => {
                self.clip.reading = false;
                let data = text.map(|t| {
                    if format == CF_UNICODETEXT {
                        cliptext::to_unicode_text(&t)
                    } else {
                        cliptext::to_ansi_text(&t)
                    }
                });
                if let Some(s) = &self.session {
                    s.clipboard_respond(data);
                }
                // Then the requests that waited, in order, until one starts a new read.
                while !self.clip.reading {
                    match self.clip.queued.pop_front() {
                        Some(Some(format)) => self.on_data_request(format),
                        Some(None) => {
                            if let Some(s) = &self.session {
                                s.clipboard_respond(None);
                            }
                        }
                        None => break,
                    }
                }
            }
        }
    }

    /// Look at the current Wayland selection and tell the server what it offers. Our own
    /// selection is ignored; a selection without text clears the remote clipboard (once).
    fn offer_local(&mut self) {
        if !self.clip.ready {
            return;
        }
        let offer = self.clip.device.as_ref().and_then(|d| d.data().selection_offer());
        let mimes = offer.as_ref().map(|o| o.with_mime_types(|m| m.to_vec())).unwrap_or_default();
        if mimes.iter().any(|m| m == OWNER_MIME) {
            return;
        }
        let text = cliptext::pick_mime(&mimes);
        self.clip.local = offer.zip(text);
        let formats = match text {
            Some(_) => vec![ClipFormat { id: CF_UNICODETEXT, name: None }],
            None if self.clip.offered_text => Vec::new(),
            None => return,
        };
        self.clip.offered_text = text.is_some();
        if let Some(s) = &self.session {
            s.clipboard_offer(formats);
        }
    }

    /// Something was copied remotely: take the Wayland selection if it is text, else
    /// give it up if we held it. Pending local pastes of the old content get nothing.
    fn on_remote_formats(&mut self, formats: &[ClipFormat]) {
        self.clip.remote_text = None;
        self.clip.requested = false;
        self.clip.waiting.clear();
        self.clip.offered_text = false;
        let has = |id| formats.iter().any(|f| f.id == id);
        self.clip.remote_format = [CF_UNICODETEXT, CF_TEXT, CF_OEMTEXT].into_iter().find(|&f| has(f));
        let (Some(manager), Some(device)) = (&self.clip.manager, &self.clip.device) else { return };
        if self.clip.remote_format.is_some() {
            let mimes = TEXT_MIMES.iter().copied().chain([OWNER_MIME]);
            let source = manager.create_copy_paste_source(&self.qh, mimes);
            source.set_selection(device, self.last_serial);
            self.clip.source = Some(source);
        } else if self.clip.source.take().is_some() {
            device.unset_selection(self.last_serial);
        }
    }

    /// The server's text arrived: cache it and serve every waiting paste.
    fn on_remote_data(&mut self, format: u32, data: Option<Vec<u8>>) {
        self.clip.requested = false;
        let text = data.map(|d| match format {
            CF_UNICODETEXT => cliptext::from_unicode_text(&d),
            _ => cliptext::from_ansi_text(&d),
        });
        self.clip.remote_text = text.clone();
        for fd in self.clip.waiting.drain(..) {
            if let Some(t) = &text {
                write_async(fd, t.clone());
            }
        }
    }

    /// A local app pastes our (remote) selection.
    fn on_send_request(&mut self, mime: &str, fd: WritePipe) {
        if mime == OWNER_MIME {
            return;
        }
        if let Some(t) = &self.clip.remote_text {
            write_async(fd, t.clone());
            return;
        }
        let Some(format) = self.clip.remote_format else { return };
        self.clip.waiting.push(fd);
        if !self.clip.requested {
            if let Some(s) = &self.session {
                self.clip.requested = s.clipboard_request(format);
            }
        }
    }

    /// The server pastes our local selection: read it on a helper thread, which posts
    /// the text back as [`ClipEvent::LocalText`]. Only one read runs at a time and it
    /// gives up after [`READ_TIMEOUT`], so a server spamming requests or a local app
    /// that never writes can't pile up threads. A request during a read waits for it
    /// (replies must keep the requests' order). Fails at once for non-text formats.
    fn on_data_request(&mut self, format: u32) {
        if self.clip.reading {
            let room = self.clip.queued.len() < MAX_QUEUED_REQUESTS;
            self.clip.queued.push_back(room.then_some(format));
            return;
        }
        let pipe = match (&self.clip.local, &self.tx) {
            (Some((offer, mime)), Some(_)) if is_text_format(format) => {
                offer.receive(mime.to_string()).ok()
            }
            _ => None,
        };
        let (Some(mut pipe), Some(tx)) = (pipe, self.tx.clone()) else {
            if let Some(s) = &self.session {
                s.clipboard_respond(None);
            }
            return;
        };
        self.clip.reading = true;
        std::thread::spawn(move || {
            let text = pipe::read_all(&mut pipe, cliptext::MAX_TEXT, READ_TIMEOUT)
                .ok()
                .map(|b| String::from_utf8_lossy(&b).into_owned());
            let _ = tx.send(Event::Clip(ClipEvent::LocalText { format, text }));
        });
    }
}

/// How long the source app gets to hand over the local selection.
const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a pasting app gets to take the remote text.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Most paste writes in flight; further pastes get nothing until one finishes.
const MAX_WRITERS: usize = 8;

/// Paste writes currently running.
static WRITERS: AtomicUsize = AtomicUsize::new(0);

/// Write `text` to a paste target on a helper thread (it may read slowly), then close
/// it. Gives up after [`WRITE_TIMEOUT`]; beyond [`MAX_WRITERS`] the paste is dropped.
fn write_async(mut fd: WritePipe, text: String) {
    if WRITERS.fetch_add(1, Ordering::AcqRel) >= MAX_WRITERS {
        WRITERS.fetch_sub(1, Ordering::AcqRel);
        return;
    }
    std::thread::spawn(move || {
        let _ = pipe::write_all(&mut fd, text.as_bytes(), WRITE_TIMEOUT);
        WRITERS.fetch_sub(1, Ordering::AcqRel);
    });
}

impl DataDeviceHandler for App {
    /// Drag-and-drop isn't supported yet (M4); drags over the window are ignored.
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, _: f64, _: f64, _: &wayland_client::protocol::wl_surface::WlSurface) {}
    /// Drag-and-drop: ignored (see `enter`).
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}
    /// Drag-and-drop: ignored (see `enter`).
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, _: f64, _: f64) {}

    /// The Wayland selection changed (or we gained focus): re-offer it to the server.
    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        self.offer_local();
    }

    /// Drag-and-drop: ignored (see `enter`).
    fn drop_performed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}
}

impl DataOfferHandler for App {
    /// Drag-and-drop offers: ignored (no drag-and-drop yet).
    fn source_actions(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: DndAction) {}
    /// Drag-and-drop offers: ignored (no drag-and-drop yet).
    fn selected_action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: DndAction) {}
}

impl DataSourceHandler for App {
    /// Only relevant for drag-and-drop sources; ours are selection sources.
    fn accept_mime(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: Option<String>) {}

    /// Someone pastes what was copied remotely.
    fn send_request(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, mime: String, fd: WritePipe) {
        self.on_send_request(&mime, fd);
    }

    /// Another client took the selection: drop ours.
    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
        if self.clip.source.as_ref().is_some_and(|s| s.inner() == source) {
            self.clip.source = None;
        }
    }

    /// Drag-and-drop source event: never happens for selection sources.
    fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}
    /// Drag-and-drop source event: never happens for selection sources.
    fn dnd_finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}
    /// Drag-and-drop source event: never happens for selection sources.
    fn action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: DndAction) {}
}

delegate_data_device!(App);
