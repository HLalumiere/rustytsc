//! Clipboard between the Wayland selection and the remote session: text, HTML and
//! images (see [`crate::clipformat`] for the conversions).
//!
//! * Local copy: when the selection changes, the server is offered what it holds (text
//!   as CF_UNICODETEXT, HTML as "HTML Format", images as "PNG" and CF_DIB). Its paste
//!   requests are answered by reading the selection on a helper thread (the source app
//!   may take a while to write, and images convert there).
//! * Remote copy: we become the selection owner, offering the MIME types of what the
//!   server has. A local paste fetches that kind from the server once and serves it from
//!   a cache until the remote clipboard changes again; one request is in flight at a
//!   time (responses don't name their format), others wait their turn.
//!
//! Our own selection carries [`OWNER_MIME`] so its echo isn't mistaken for a local copy.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use freerdp::ClipFormat;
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
use crate::clipformat::{self, Kind, Remote, MAX_DATA};
use crate::cliptext::OWNER_MIME;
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
    /// What the remote clipboard offers, one format per kind.
    remote: Vec<Remote>,
    /// Remote data already fetched (and converted) for the current remote clipboard;
    /// `None` if the server failed it or it didn't convert.
    cache: HashMap<Kind, Option<Vec<u8>>>,
    /// The kind of the data request in flight to the server.
    fetching: Option<Kind>,
    /// Local pastes waiting for the server's data.
    waiting: Vec<(Kind, String, WritePipe)>,
    /// The local selection and the MIME type to read each kind it holds as.
    local: Option<(SelectionOffer, Vec<(Kind, &'static str)>)>,
    /// We last offered the server something (so a cleared selection is worth reporting).
    offered: bool,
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
            ClipEvent::Converted { kind, data } => self.serve_remote(kind, data),
            ClipEvent::Request(format) => self.on_data_request(format),
            ClipEvent::LocalData(data) => {
                self.clip.reading = false;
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
    /// selection is ignored; a selection with nothing we handle clears the remote
    /// clipboard (once).
    fn offer_local(&mut self) {
        if !self.clip.ready {
            return;
        }
        let offer = self.clip.device.as_ref().and_then(|d| d.data().selection_offer());
        let mimes = offer.as_ref().map(|o| o.with_mime_types(|m| m.to_vec())).unwrap_or_default();
        if mimes.iter().any(|m| m == OWNER_MIME) {
            return;
        }
        let kinds: Vec<(Kind, &'static str)> = Kind::ALL.into_iter().filter_map(|k| k.pick(&mimes).map(|m| (k, m))).collect();
        let formats: Vec<ClipFormat> = clipformat::offer_for(&kinds.iter().map(|(k, _)| *k).collect::<Vec<_>>())
            .into_iter()
            .map(|(id, name)| ClipFormat { id, name: name.map(String::from) })
            .collect();
        let any = !kinds.is_empty();
        debug(|| format!("local selection {mimes:?}; offering {kinds:?}"));
        self.clip.local = offer.filter(|_| any).map(|o| (o, kinds));
        if !any && !self.clip.offered {
            return;
        }
        self.clip.offered = any;
        if let Some(s) = &self.session {
            s.clipboard_offer(formats);
        }
    }

    /// Something was copied remotely: take the Wayland selection if it holds anything we
    /// handle, else give it up if we held it. Pending local pastes of the old content get
    /// nothing.
    fn on_remote_formats(&mut self, formats: &[ClipFormat]) {
        self.clip.cache.clear();
        self.clip.fetching = None;
        self.clip.waiting.clear();
        self.clip.offered = false;
        let list: Vec<(u32, Option<&str>)> = formats.iter().map(|f| (f.id, f.name.as_deref())).collect();
        self.clip.remote = clipformat::remote_formats(&list);
        // Remote files only where they can be pasted (FreeRDP's FUSE mount works).
        let files_ok = self.session.as_ref().is_some_and(|s| s.clipboard_files().available());
        self.clip.remote.retain(|r| files_ok || r.kind() != Kind::Files);
        debug(|| format!("remote offers {list:?}; using {:?}", self.clip.remote));
        let (Some(manager), Some(device)) = (&self.clip.manager, &self.clip.device) else { return };
        if self.clip.remote.is_empty() {
            if self.clip.source.take().is_some() {
                device.unset_selection(self.last_serial);
            }
            return;
        }
        let mimes: Vec<&str> = self.clip.remote.iter().flat_map(|r| r.kind().mimes().iter().copied()).chain([OWNER_MIME]).collect();
        let source = manager.create_copy_paste_source(&self.qh, mimes);
        source.set_selection(device, self.last_serial);
        self.clip.source = Some(source);
    }

    /// The server's data for the request in flight. Text and HTML convert here; images
    /// (a bitmap to PNG can take a moment) on a helper thread.
    fn on_remote_data(&mut self, format: u32, data: Option<Vec<u8>>) {
        let Some(kind) = self.clip.fetching else { return };
        let Some(remote) = self.clip.remote.iter().copied().find(|r| r.kind() == kind && r.id() == format) else {
            self.serve_remote(kind, None);
            return;
        };
        let files = self.session.as_ref().map(|s| s.clipboard_files());
        match (remote, data, &self.tx) {
            (Remote::Dib(_) | Remote::Files(_), Some(d), Some(tx)) => {
                let tx = tx.clone();
                std::thread::spawn(move || {
                    let data = match remote {
                        Remote::Files(_) => files.and_then(|f| f.uris_from_server(&d)),
                        _ => remote.to_local(&d),
                    };
                    let _ = tx.send(Event::Clip(ClipEvent::Converted { kind, data }));
                });
            }
            (_, data, _) => self.serve_remote(kind, data.and_then(|d| remote.to_local(&d))),
        }
    }

    /// Remote data of `kind` is ready: cache it, serve the pastes waiting for it, and
    /// fetch the next kind someone waits for.
    fn serve_remote(&mut self, kind: Kind, data: Option<Vec<u8>>) {
        if self.clip.fetching != Some(kind) {
            return; // the remote clipboard changed meanwhile
        }
        debug(|| format!("remote {kind:?} data: {}", data.as_ref().map_or("failed".to_string(), |d| format!("{} bytes", d.len()))));
        self.clip.fetching = None;
        let waiting = std::mem::take(&mut self.clip.waiting);
        for (k, mime, fd) in waiting {
            if k != kind {
                self.clip.waiting.push((k, mime, fd));
            } else if let Some(d) = &data {
                write_async(fd, for_mime(&mime, d));
            }
        }
        self.clip.cache.insert(kind, data);
        self.fetch_next();
    }

    /// Ask the server for the first kind a paste waits for, unless a request is in flight.
    fn fetch_next(&mut self) {
        if self.clip.fetching.is_some() {
            return;
        }
        let Some(&(kind, _, _)) = self.clip.waiting.first() else { return };
        let Some(remote) = self.clip.remote.iter().copied().find(|r| r.kind() == kind) else {
            self.clip.waiting.retain(|(k, _, _)| *k != kind);
            return self.fetch_next();
        };
        if let Some(s) = &self.session {
            if s.clipboard_request(remote.id()) {
                self.clip.fetching = Some(kind);
                return;
            }
        }
        self.clip.waiting.retain(|(k, _, _)| *k != kind);
    }

    /// A local app pastes our (remote) selection.
    fn on_send_request(&mut self, mime: &str, fd: WritePipe) {
        debug(|| format!("local paste asks for {mime}"));
        let Some(kind) = Kind::of_mime(mime) else { return };
        if let Some(cached) = self.clip.cache.get(&kind) {
            if let Some(d) = cached {
                write_async(fd, for_mime(mime, d));
            }
            return;
        }
        self.clip.waiting.push((kind, mime.to_string(), fd));
        self.fetch_next();
    }

    /// The server pastes our local selection in our format `format`: read the kind it
    /// stands for on a helper thread, which converts it and posts it back as
    /// [`ClipEvent::LocalData`]. Only one read runs at a time and it gives up after
    /// [`READ_TIMEOUT`], so a server spamming requests or a local app that never writes
    /// can't pile up threads. A request during a read waits for it (replies must keep the
    /// requests' order). Fails at once for formats we didn't offer.
    fn on_data_request(&mut self, format: u32) {
        debug(|| format!("server pastes format {format:#x}"));
        if self.clip.reading {
            let room = self.clip.queued.len() < MAX_QUEUED_REQUESTS;
            self.clip.queued.push_back(room.then_some(format));
            return;
        }
        let read = clipformat::local_request(format).and_then(|(kind, convert)| {
            let (offer, kinds) = self.clip.local.as_ref()?;
            let mime = kinds.iter().find(|(k, _)| *k == kind)?.1;
            Some((offer.receive(mime.to_string()).ok()?, convert))
        });
        let (Some((mut pipe, convert)), Some(tx)) = (read, self.tx.clone()) else {
            if let Some(s) = &self.session {
                s.clipboard_respond(None);
            }
            return;
        };
        self.clip.reading = true;
        let files = (format == clipformat::OUR_FILES).then(|| self.session.as_ref().map(|s| s.clipboard_files())).flatten();
        std::thread::spawn(move || {
            let mut data = pipe::read_all(&mut pipe, MAX_DATA, READ_TIMEOUT).ok().and_then(|b| convert(&b));
            // A file list: the server's packed descriptors (FreeRDP then serves the contents).
            if let Some(f) = &files {
                data = data.and_then(|uris| f.files_for_server(&uris));
            }
            let _ = tx.send(Event::Clip(ClipEvent::LocalData(data)));
        });
    }
}

/// With `RUSTYTSC_DEBUG=clip`, say what the clipboard does (format lists, requests).
fn debug(msg: impl FnOnce() -> String) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var("RUSTYTSC_DEBUG").is_ok_and(|v| v.split(',').any(|p| p == "clip"))) {
        eprintln!("clipboard: {}", crate::prompt::clean(&msg(), false));
    }
}

/// Cached remote data in the shape `mime` wants (GNOME's file list differs from a uri-list).
fn for_mime(mime: &str, data: &[u8]) -> Vec<u8> {
    if mime == "x-special/gnome-copied-files" {
        clipformat::gnome_copied_files(data)
    } else {
        data.to_vec()
    }
}

/// How long the source app gets to hand over the local selection.
const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a pasting app gets to take the remote data.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Most paste writes in flight; further pastes get nothing until one finishes.
const MAX_WRITERS: usize = 8;

/// Paste writes currently running.
static WRITERS: AtomicUsize = AtomicUsize::new(0);

/// Write `data` to a paste target on a helper thread (it may read slowly), then close
/// it. Gives up after [`WRITE_TIMEOUT`]; beyond [`MAX_WRITERS`] the paste is dropped.
fn write_async(mut fd: WritePipe, data: Vec<u8>) {
    if WRITERS.fetch_add(1, Ordering::AcqRel) >= MAX_WRITERS {
        WRITERS.fetch_sub(1, Ordering::AcqRel);
        return;
    }
    std::thread::spawn(move || {
        let _ = pipe::write_all(&mut fd, &data, WRITE_TIMEOUT);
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
