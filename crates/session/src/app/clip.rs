//! Clipboard between the Wayland selection and the remote session: text, HTML and
//! images (see [`crate::clipformat`] for the conversions).
//!
//! * Local copy: when the selection changes, the server is offered what it holds (text
//!   as CF_UNICODETEXT, HTML as "HTML Format", images as "PNG" and CF_DIB). Its paste
//!   requests are answered by reading the selection on a helper thread (the source app
//!   may take a while to write, and images convert there).
//! * Remote copy: we become the selection owner, offering the MIME types of what the
//!   server has. A local paste fetches that kind from the server once and serves it from
//!   a cache until the remote clipboard changes again (a fetch that failed is asked
//!   again after [`FAILED_FOR`]); one request is in flight at a
//!   time (responses don't name their format), others wait their turn. A request the
//!   server doesn't answer in time fails its pastes; until its data comes (and is
//!   cached), nothing else is asked and pastes of what isn't cached fail at once. The
//!   same holds for a reply still owed when the remote clipboard changes, which is
//!   dropped when it comes. Either way for at most [`OWED_LIMIT`]. Files being copied for
//!   a paste ([`Fetching`]) are the exception: the paste waits on across a change, where
//!   the server keeps them for it. A channel that starts
//!   again (a reconnection) starts with nothing remote: what was asked on the old one is
//!   dropped, and so is our selection.
//!
//! Our own selection carries [`owner_mime`] so its echo isn't mistaken for a local copy;
//! another session's (marked with its own) is offered like any local copy.
//!
//! Shown by the app (in a tab or its window), the session has no keyboard focus, so no
//! Wayland selection: the app stands in for it. It says what its clipboard offers
//! ([`ToSession::ClipOffer`]) and gives the data when asked ([`ToApp::ClipRequest`]);
//! a remote copy goes to it as [`ToApp::ClipOffer`] and its pastes come as
//! [`ToSession::ClipRequest`]. The rest (formats, conversions, the server's order) is
//! the same either way.

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use remote::ClipFormat;
use hostproto::{ToApp, ToSession, CLIP_CHUNK};
use smithay_client_toolkit::reexports::calloop::{
    timer::{TimeoutAction, Timer},
    RegistrationToken,
};
use smithay_client_toolkit::data_device_manager::{
    data_device::{DataDevice, DataDeviceHandler},
    data_offer::{DataOfferHandler, DragOffer, SelectionOffer},
    data_source::{CopyPasteSource, DataSourceHandler},
    DataDeviceManagerState, WritePipe,
};
use wayland_client::protocol::{wl_data_device::WlDataDevice, wl_data_device_manager::DndAction, wl_data_source::WlDataSource};
use wayland_client::{Connection, QueueHandle};

use super::App;
use crate::events::{ClipEvent, Event};
use crate::clipformat::{self, Kind, Remote, MAX_DATA};
use crate::cliptext::owner_mime;
use crate::pipe;

/// Where a local paste of the remote clipboard goes.
enum Target {
    /// A Wayland client's pipe (it pastes our own selection).
    Pipe(WritePipe),
    /// The app (something pastes its clipboard, which stands for ours): its number for
    /// the paste.
    App(u32),
}

impl Target {
    /// Whether the paste still waits: a program that gave up has closed its pipe. (The app
    /// doesn't say.)
    fn waits(&self) -> bool {
        match self {
            Target::Pipe(fd) => pipe::has_reader(fd),
            Target::App(_) => true,
        }
    }
}

/// The server's files on their way to a paste, on a helper thread: where they have to be
/// copied first, that can take long.
struct Fetching {
    /// The request they answer.
    request: u64,
    /// A paste wants them still; the copying asks.
    wanted: Arc<AtomicBool>,
}

/// Where the local clipboard is read from.
enum Local {
    /// The Wayland selection.
    Wayland(SelectionOffer),
    /// The app's clipboard.
    App,
}

/// A read of the app's clipboard for the server, under way.
struct AppRead {
    mime: String,
    data: Vec<u8>,
    convert: clipformat::Convert,
    files: Option<Box<dyn remote::FileCopy>>,
    /// Gives up after [`Clip::read_timeout`].
    timer: Option<RegistrationToken>,
}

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
    /// Remote data already fetched (and converted) for the current remote clipboard.
    cache: HashMap<Kind, Arc<Vec<u8>>>,
    /// Kinds whose fetch failed (the server refused it, it didn't convert, a file copy
    /// failed), and when: pastes of them fail at once for [`FAILED_FOR`], then ask again.
    failed: HashMap<Kind, Instant>,
    /// The kind of the data request in flight to the server, until its data is cached.
    fetching: Option<Kind>,
    /// When the server was sent the data request it hasn't answered yet.
    awaiting: Option<Instant>,
    /// Counts our data requests and the remote clipboard's changes: a conversion that
    /// finishes for an older one is dropped.
    request: u64,
    /// Gives up on the request in flight after [`FETCH_TIMEOUT`], until its data comes.
    fetch_timer: Option<RegistrationToken>,
    /// No paste waits for the reply the server owes ([`Clip::awaiting`]): its request
    /// was given up on, or its remote clipboard is gone. No other request is sent until
    /// it comes (it would be read as the other's reply), or for [`OWED_LIMIT`].
    gave_up: bool,
    /// Local pastes waiting for the server's data.
    waiting: Vec<(Kind, String, Target)>,
    /// The files being fetched, until they are here.
    files: Option<Fetching>,
    /// Pastes waiting for files of an earlier remote clipboard, by the request the files
    /// answer.
    late: Vec<(u64, Vec<(String, Target)>)>,
    /// The local selection and the MIME type to read each kind it holds as.
    local: Option<(Local, Vec<(Kind, &'static str)>)>,
    /// What the app's clipboard offers, as it last said.
    app_offer: Vec<String>,
    /// The local selection is another session's remote copy, which that session fetches
    /// from its server when it is read ([`REMOTE_READ_TIMEOUT`]).
    local_remote: bool,
    /// A read of the app's clipboard in flight.
    app_read: Option<AppRead>,
    /// We last offered the server something (so a cleared selection is worth reporting).
    offered: bool,
    /// A helper thread is reading the local selection for the server.
    reading: bool,
    /// Counts those reads as they begin, and as they are ended early: one with an older
    /// number stops, and what it gives is dropped.
    read: Arc<AtomicU64>,
    /// What the local selection was last seen to offer.
    seen: Vec<String>,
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

    /// A read of the local selection begins: its number.
    fn begin_read(&mut self) -> u64 {
        self.reading = true;
        self.read.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// End the read under way, if any, and forget the requests waiting behind it: how
    /// many the server still has to have an answer to.
    fn end_reads(&mut self) -> usize {
        self.read.fetch_add(1, Ordering::AcqRel);
        let waiting = self.queued.len();
        self.queued.clear();
        if std::mem::take(&mut self.reading) { waiting + 1 } else { 0 }
    }

    /// Read number `read` is done: false if it was ended before.
    fn end_read(&mut self, read: u64) -> bool {
        self.read.load(Ordering::Acquire) == read && std::mem::take(&mut self.reading)
    }

    /// The local selection offers `mimes` now, by the app's word (`told`) or by the
    /// compositor's: whether it is another than before. The app tells of each copy once.
    /// The compositor also tells of the one there is each time we get the focus: one that
    /// offers the same is taken for that, and a paste goes on across it.
    fn sees(&mut self, mimes: &[String], told: bool) -> bool {
        let other = told || self.seen != mimes;
        self.seen = mimes.to_vec();
        other
    }

    /// How long the local selection's owner gets to hand it over.
    fn read_timeout(&self) -> Duration {
        if self.local_remote { REMOTE_READ_TIMEOUT } else { READ_TIMEOUT }
    }

    /// A data request for `kind` went to the server.
    fn sent(&mut self, kind: Kind, now: Instant) {
        self.request += 1;
        self.fetching = Some(kind);
        self.awaiting = Some(now);
        self.gave_up = false;
    }

    /// The server sent data: the kind of the request it answers, or `None` when no
    /// request wants it (a late reply for a remote clipboard that's gone is dropped, as
    /// is data that answers no request).
    fn reply(&mut self) -> Option<Kind> {
        // Data nobody asked for (or a second answer to one request) is nobody's: taken
        // for the kind whose first answer still converts, it would end that fetch and
        // drop what the conversion gives, files copied by it included.
        self.awaiting.take()?;
        self.gave_up = false;
        if self.fetching.is_none() {
            debug(|| "dropped a late reply for an older remote clipboard".to_string());
        }
        self.fetching
    }

    /// The remote clipboard changes while files are fetched: the pastes that wait for them
    /// do so still. With none, nobody wants the files. (Where the server doesn't keep them,
    /// the fetch fails now, and these pastes with it.)
    fn keep_late(&mut self) {
        let Some(f) = self.files.take() else { return };
        let (files, others) = std::mem::take(&mut self.waiting).into_iter().partition::<Vec<_>, _>(|(k, _, _)| *k == Kind::Files);
        self.waiting = others;
        let (waits, left): (Vec<_>, Vec<_>) = files.into_iter().partition(|(_, _, t)| t.waits());
        // (A program that has closed its pipe is answered by dropping ours.)
        drop(left);
        if waits.is_empty() {
            f.wanted.store(false, Ordering::Release);
        } else {
            self.late.push((f.request, waits.into_iter().map(|(_, mime, t)| (mime, t)).collect()));
        }
    }

    /// Files are here for request `request`, or failed: the pastes of an earlier remote
    /// clipboard that waited for them, if it is one's.
    fn take_late(&mut self, request: u64) -> Option<Vec<(String, Target)>> {
        let i = self.late.iter().position(|(r, _)| *r == request)?;
        Some(self.late.remove(i).1)
    }

    /// The remote clipboard changed: the request in flight is no longer wanted, but a
    /// reply it still owes keeps others from going out.
    fn drop_request(&mut self) {
        self.request += 1;
        self.fetching = None;
        self.gave_up = self.awaiting.is_some();
    }

    /// What a paste of `kind` gets without asking the server: `Some(Some(data))` from the
    /// cache, `Some(None)` if its fetch failed less than [`FAILED_FOR`] ago (file managers
    /// read the clipboard again and again, and a copy that fails late mustn't start over
    /// on each), `None` if it is to be fetched.
    fn cached(&mut self, kind: Kind, now: Instant) -> Option<Option<Arc<Vec<u8>>>> {
        if let Some(d) = self.cache.get(&kind) {
            return Some(Some(d.clone()));
        }
        let failed = *self.failed.get(&kind)?;
        if now.saturating_duration_since(failed) < FAILED_FOR {
            return Some(None);
        }
        self.failed.remove(&kind);
        None
    }

    /// Keep what a fetch of `kind` gave: its data, or that it failed (`None`) at `now`.
    fn store(&mut self, kind: Kind, data: Option<Arc<Vec<u8>>>, now: Instant) {
        match data {
            Some(d) => {
                self.failed.remove(&kind);
                self.cache.insert(kind, d);
            }
            None => {
                self.failed.insert(kind, now);
            }
        }
    }

    /// Whether the server owes a reply no paste waits for (see [`Clip::gave_up`]). Past
    /// [`OWED_LIMIT`] the reply is taken to be lost and forgotten.
    fn owes_reply(&mut self, now: Instant) -> bool {
        let Some(sent) = self.awaiting.filter(|_| self.gave_up) else { return false };
        if now.saturating_duration_since(sent) < OWED_LIMIT {
            return true;
        }
        debug(|| "the server never gave its clipboard data; asking again".to_string());
        self.request += 1;
        self.awaiting = None;
        self.gave_up = false;
        self.fetching = None;
        false
    }
}

impl App {
    /// Handle a clipboard message from the session or a helper thread.
    pub(super) fn clip_event(&mut self, ev: ClipEvent) {
        match ev {
            ClipEvent::Ready => {
                self.clip.ready = true;
                // A new channel (a reconnection): what the old one asked of either side
                // won't be answered there, and the server's clipboard was emptied (we
                // sent it an empty list), so ours lets go of the old remote copy.
                self.clip.awaiting = None;
                self.clip.end_reads();
                self.end_app_read();
                self.clip.offered = false;
                self.forget_remote();
                self.drop_remote_selection();
                self.offer_local();
            }
            ClipEvent::Formats(f) => self.on_remote_formats(&f),
            ClipEvent::Data { format, data, list } => self.on_remote_data(format, data, list),
            ClipEvent::Converted { kind, request, data } => self.serve_remote(kind, request, data),
            ClipEvent::Request(format) => self.on_data_request(format),
            ClipEvent::LocalData { read, data } => {
                if !self.clip.end_read(read) {
                    return; // of a selection or a channel that is gone
                }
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

    /// Look at the local clipboard (the Wayland selection, or the app's when it shows
    /// us) and tell the server what it offers. Remote data (ours or the app's for us) is
    /// ignored; a clipboard with nothing we handle clears the remote clipboard (once).
    pub(super) fn offer_local(&mut self) {
        if !self.clip.ready {
            return;
        }
        let from_app = self.shown_by_app();
        let (offer, mimes) = if from_app {
            (Some(Local::App), self.clip.app_offer.clone())
        } else {
            let offer = self.clip.device.as_ref().and_then(|d| d.data().selection_offer());
            let mimes = offer.as_ref().map(|o| o.with_mime_types(|m| m.to_vec())).unwrap_or_default();
            (offer.map(Local::Wayland), mimes)
        };
        // What the server asked for was the last copy, which may be slow to come: it gets
        // nothing of it any more, so that it can ask for this one.
        if self.clip.sees(&mimes, from_app) {
            self.end_app_read();
            for _ in 0..self.clip.end_reads() {
                if let Some(s) = &self.session {
                    s.clipboard_respond(None);
                }
            }
        }
        if mimes.iter().any(|m| m == owner_mime()) {
            self.clip.local = None;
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
        self.clip.local_remote = mimes.iter().any(|m| hostproto::is_owner_mime(m));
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
        self.forget_remote();
        self.clip.offered = false;
        let list: Vec<(u32, Option<&str>)> = formats.iter().map(|f| (f.id, f.name.as_deref())).collect();
        self.clip.remote = clipformat::remote_formats(&list);
        // Remote files only where both sides do file copy (pasted through FreeRDP's FUSE
        // mount, or copied when pasted where it can't be made).
        let files_ok = self.session.as_ref().and_then(|s| s.file_copy()).is_some_and(|f| f.available());
        self.clip.remote.retain(|r| files_ok || r.kind() != Kind::Files);
        debug(|| format!("remote offers {list:?}; using {:?}", self.clip.remote));
        let mimes: Vec<&str> = self.clip.remote.iter().flat_map(|r| r.kind().mimes().iter().copied()).chain([owner_mime()]).collect();
        if self.shown_by_app() {
            // The app's clipboard stands for ours (empty: it lets go of it).
            let mimes: Vec<String> = if self.clip.remote.is_empty() { Vec::new() } else { mimes.iter().map(|m| m.to_string()).collect() };
            // It holds ours now (it doesn't tell us of its own): nothing to offer back.
            // Empty, it lets go of ours alone: another's copy stays, and stays known.
            if !mimes.is_empty() || self.clip.app_offer.iter().any(|m| m == owner_mime()) {
                self.clip.app_offer = mimes.clone();
            }
            self.host_send(ToApp::ClipOffer { mimes });
            return;
        }
        let (Some(manager), Some(device)) = (&self.clip.manager, &self.clip.device) else { return };
        if self.clip.remote.is_empty() {
            if self.clip.source.take().is_some() {
                device.unset_selection(self.last_serial);
            }
            return;
        }
        let source = manager.create_copy_paste_source(&self.qh, mimes);
        source.set_selection(device, self.last_serial);
        self.clip.source = Some(source);
    }

    /// The remote clipboard's content is gone: forget what was fetched of it (a request
    /// in flight, or a conversion, is dropped when it ends), and the pastes waiting for
    /// it get nothing, but for those whose files are on their way.
    fn forget_remote(&mut self) {
        self.clip.keep_late();
        self.clip.drop_request();
        self.clip.cache.clear();
        self.clip.failed.clear();
        self.end_fetch_timer();
        self.fail_all_waiting();
    }

    /// The channel started again: let go of our selection (or the app's that stands for
    /// it), whose data the server no longer has.
    fn drop_remote_selection(&mut self) {
        self.clip.remote.clear();
        if self.clip.app_offer.iter().any(|m| m == owner_mime()) {
            self.clip.app_offer.clear();
            self.host_send(ToApp::ClipOffer { mimes: Vec::new() });
        }
        if let (Some(_), Some(device)) = (self.clip.source.take(), &self.clip.device) {
            device.unset_selection(self.last_serial);
        }
    }

    /// The server's data for the request in flight. Small text and HTML convert here;
    /// images (a bitmap to PNG can take a moment), file lists and large text on a helper
    /// thread ([`Remote::converts_on_helper`]). `list` names the server's format list the
    /// data is of (a file list's files are asked for by their place in it).
    fn on_remote_data(&mut self, format: u32, data: Option<Vec<u8>>, list: u64) {
        // Late or not, this is the answer to the request in flight: it is cached.
        let Some(kind) = self.clip.reply() else { return };
        self.end_fetch_timer();
        let request = self.clip.request;
        let Some(remote) = self.clip.remote.iter().copied().find(|r| r.kind() == kind && r.id() == format) else {
            self.serve_remote(kind, request, None);
            return;
        };
        let files = self.session.as_ref().and_then(|s| s.file_copy());
        match (data, &self.tx) {
            (Some(d), Some(tx)) if remote.converts_on_helper(d.len()) => {
                let tx = tx.clone();
                let wanted = Arc::new(AtomicBool::new(true));
                if kind == Kind::Files {
                    self.clip.files = Some(Fetching { request, wanted: wanted.clone() });
                }
                std::thread::spawn(move || {
                    // An answer always goes back, None if the conversion panicked: the
                    // fetch would otherwise wait for it forever.
                    let data = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match remote {
                        Remote::Files(_) => files.and_then(|f| {
                            let mut notice = crate::notify::Paste::default();
                            let mut tell = |c| {
                                notice.update(c);
                                wanted.load(Ordering::Acquire)
                            };
                            f.uris_from_server(&d, list, &mut tell)
                        }),
                        _ => remote.to_local(d),
                    }))
                    .unwrap_or_else(|_| {
                        eprintln!("clipboard: converting the remote data failed");
                        None
                    });
                    let _ = tx.send(Event::Clip(ClipEvent::Converted { kind, request, data }));
                });
            }
            (data, _) => self.serve_remote(kind, request, data.and_then(|d| remote.to_local(d))),
        }
    }

    /// Remote data of `kind`, fetched by request number `request`, is ready: cache it,
    /// serve the pastes waiting for it, and fetch the next kind someone waits for.
    fn serve_remote(&mut self, kind: Kind, request: u64, data: Option<Vec<u8>>) {
        if let Some(pastes) = self.clip.take_late(request) {
            debug(|| format!("files of an earlier remote clipboard: {}", if data.is_some() { "here" } else { "failed" }));
            let data = data.map(Arc::new);
            for (mime, target) in pastes {
                self.answer_shared(target, &mime, data.clone());
            }
            return;
        }
        if self.clip.files.as_ref().is_some_and(|f| f.request == request) {
            self.clip.files = None;
        }
        if self.clip.fetching != Some(kind) || self.clip.request != request {
            return; // the remote clipboard changed meanwhile
        }
        debug(|| format!("remote {kind:?} data: {}", data.as_ref().map_or("failed".to_string(), |d| format!("{} bytes", d.len()))));
        self.clip.fetching = None;
        self.end_fetch_timer();
        let data = data.map(Arc::new);
        let waiting = std::mem::take(&mut self.clip.waiting);
        for (k, mime, target) in waiting {
            if k != kind {
                self.clip.waiting.push((k, mime, target));
            } else {
                self.answer_shared(target, &mime, data.clone());
            }
        }
        self.clip.store(kind, data, Instant::now());
        self.fetch_next();
    }

    /// Ask the server for the first kind a paste waits for, unless a request is in flight.
    fn fetch_next(&mut self) {
        if self.clip.fetching.is_some() {
            return;
        }
        if self.clip.owes_reply(Instant::now()) {
            return self.fail_all_waiting();
        }
        let Some(&(kind, _, _)) = self.clip.waiting.first() else { return };
        let Some(remote) = self.clip.remote.iter().copied().find(|r| r.kind() == kind) else {
            self.fail_waiting(kind);
            return self.fetch_next();
        };
        if let Some(s) = &self.session {
            if s.clipboard_request(remote.id()) {
                self.clip.sent(kind, Instant::now());
                let request = self.clip.request;
                self.clip.fetch_timer = self
                    .loop_handle
                    .insert_source(Timer::from_duration(FETCH_TIMEOUT), move |_, _, app: &mut App| {
                        if app.clip.request == request {
                            app.clip.fetch_timer = None;
                            debug(|| "the server didn't give its clipboard in time".to_string());
                            app.give_up_fetch();
                        }
                        TimeoutAction::Drop
                    })
                    .ok();
                return;
            }
        }
        // The server can't be asked: not for the other kinds waiting either.
        self.fail_all_waiting();
    }

    /// The request in flight wasn't answered in time: the pastes waiting get nothing.
    /// It stays in flight (a reply to it may still come, and is cached then), and until
    /// then (or [`OWED_LIMIT`]) pastes of what isn't cached fail at once.
    fn give_up_fetch(&mut self) {
        self.end_fetch_timer();
        if self.clip.fetching.is_none() {
            return;
        }
        self.clip.gave_up = true;
        self.fail_all_waiting();
    }

    /// Stop the timer on the request in flight, if any.
    fn end_fetch_timer(&mut self) {
        if let Some(t) = self.clip.fetch_timer.take() {
            self.loop_handle.remove(t);
        }
    }

    /// The pastes waiting for `kind` get nothing.
    fn fail_waiting(&mut self, kind: Kind) {
        let (failed, kept) = std::mem::take(&mut self.clip.waiting).into_iter().partition(|(k, _, _)| *k == kind);
        self.clip.waiting = kept;
        for (_, mime, target) in failed {
            self.answer(target, &mime, None);
        }
    }

    /// Every paste waiting gets nothing.
    fn fail_all_waiting(&mut self) {
        for (_, mime, target) in std::mem::take(&mut self.clip.waiting) {
            self.answer(target, &mime, None);
        }
    }

    /// Give a paste of the remote clipboard its data as `mime` (`None`: it failed).
    fn answer(&self, target: Target, mime: &str, data: Option<&[u8]>) {
        match target {
            Target::Pipe(fd) => {
                if let Some(d) = data {
                    write_async(fd, Arc::new(for_mime(mime, d).into_owned()));
                }
            }
            Target::App(paste) => {
                let d = data.filter(|d| {
                    let room = queue_takes(self.host_queued(), d.len());
                    if !room {
                        debug(|| "the app has too much clipboard data to read already".to_string());
                    }
                    room
                });
                let Some(d) = d else {
                    self.host_send(ToApp::ClipFailed { paste });
                    return;
                };
                let d = for_mime(mime, d);
                let mut chunks = d.chunks(CLIP_CHUNK).peekable();
                if chunks.peek().is_none() {
                    self.host_send(ToApp::ClipData { paste, data: Vec::new(), more: false });
                }
                while let Some(c) = chunks.next() {
                    self.host_send_any(&ToApp::clip_chunk(paste, c, chunks.peek().is_some()));
                }
            }
        }
    }

    /// [`answer`](Self::answer) with data the cache keeps: a paste into a pipe shares it
    /// with the writing thread instead of copying it (up to 64 MB).
    fn answer_shared(&self, target: Target, mime: &str, data: Option<Arc<Vec<u8>>>) {
        match (target, data) {
            (Target::Pipe(fd), Some(d)) if mime != GNOME_FILES => write_async(fd, d),
            (target, data) => self.answer(target, mime, data.as_deref().map(Vec::as_slice)),
        }
    }

    /// A local app pastes our (remote) selection, or the app's that stands for it.
    fn on_send_request(&mut self, mime: &str, target: Target) {
        debug(|| format!("local paste asks for {mime}"));
        if hostproto::is_owner_mime(mime) {
            return self.answer(target, mime, Some(&[]));
        }
        let Some(kind) = Kind::of_mime(mime) else { return self.answer(target, mime, None) };
        if let Some(cached) = self.clip.cached(kind, Instant::now()) {
            return self.answer_shared(target, mime, cached);
        }
        if self.clip.owes_reply(Instant::now()) {
            debug(|| "the server still owes its last clipboard data".to_string());
            return self.answer(target, mime, None);
        }
        self.clip.waiting.push((kind, mime.to_string(), target));
        self.fetch_next();
    }

    /// A clipboard message from the app.
    pub(super) fn clip_from_app(&mut self, m: ToSession) {
        match m {
            ToSession::ClipOffer { mimes } => {
                self.clip.app_offer = mimes;
                if self.shown_by_app() {
                    self.offer_local();
                }
            }
            ToSession::ClipRequest { paste, mime } => self.on_send_request(&mime, Target::App(paste)),
            ToSession::ClipData { mime, data, more } => {
                let Some(r) = self.clip.app_read.as_mut().filter(|r| r.mime == mime) else { return };
                if r.data.len() + data.len() > MAX_DATA {
                    debug(|| "the app's clipboard data is too big".to_string());
                    return self.finish_app_read(false);
                }
                r.data.extend_from_slice(&data);
                if !more {
                    self.finish_app_read(true);
                }
            }
            ToSession::ClipFailed { mime } if self.clip.app_read.as_ref().is_some_and(|r| r.mime == mime) => self.finish_app_read(false),
            _ => {}
        }
    }

    /// The app's data is all here (`ok`), or won't come: convert it on a helper thread
    /// (images take a moment) and answer the server as for a Wayland read.
    fn finish_app_read(&mut self, ok: bool) {
        let Some(r) = self.end_app_read() else { return };
        let current = self.clip.read.clone();
        let read = current.load(Ordering::Acquire);
        let Some(tx) = self.tx.clone().filter(|_| ok) else {
            return self.clip_event(ClipEvent::LocalData { read, data: None });
        };
        std::thread::spawn(move || {
            let mut data = (r.convert)(r.data);
            // (Files of a copy that is gone must not take the place of the next one's.)
            if let Some(f) = r.files.filter(|_| current.load(Ordering::Acquire) == read) {
                data = data.and_then(|uris| f.files_for_server(&uris));
            }
            let _ = tx.send(Event::Clip(ClipEvent::LocalData { read, data }));
        });
    }

    /// Forget the read of the app's clipboard in flight, if any (and its timer).
    fn end_app_read(&mut self) -> Option<AppRead> {
        let mut r = self.clip.app_read.take()?;
        if let Some(t) = r.timer.take() {
            self.loop_handle.remove(t);
        }
        Some(r)
    }

    /// The server pastes our local selection in our format `format`: read the kind it
    /// stands for on a helper thread, which converts it and posts it back as
    /// [`ClipEvent::LocalData`]. Only one read runs at a time and it gives up after
    /// [`Clip::read_timeout`], so a server spamming requests or a local app that never writes
    /// can't pile up threads. A request during a read waits for it (replies must keep the
    /// requests' order), and another local copy ends both ([`offer_local`](Self::offer_local)). Fails at once for formats we didn't offer.
    fn on_data_request(&mut self, format: u32) {
        debug(|| format!("server pastes format {format:#x}"));
        if self.clip.reading {
            let room = self.clip.queued.len() < MAX_QUEUED_REQUESTS;
            self.clip.queued.push_back(room.then_some(format));
            return;
        }
        let files = (format == clipformat::OUR_FILES).then(|| self.session.as_ref().and_then(|s| s.file_copy())).flatten();
        // From the app: ask it, and wait for its data (or give up).
        let from_app = clipformat::local_request(format).and_then(|(kind, convert)| {
            let (Local::App, kinds) = self.clip.local.as_ref()? else { return None };
            Some((kinds.iter().find(|(k, _)| *k == kind)?.1, convert))
        });
        let limit = self.clip.read_timeout();
        if let Some((mime, convert)) = from_app {
            self.clip.begin_read();
            let timer = self
                .loop_handle
                .insert_source(Timer::from_duration(limit), |_, _, app: &mut App| {
                    if let Some(r) = app.clip.app_read.as_mut() {
                        r.timer = None;
                    }
                    debug(|| "the app didn't give its clipboard in time".to_string());
                    app.finish_app_read(false);
                    TimeoutAction::Drop
                })
                .ok();
            self.clip.app_read = Some(AppRead { mime: mime.to_string(), data: Vec::new(), convert, files, timer });
            self.host_send(ToApp::ClipRequest { mime: mime.to_string() });
            return;
        }
        let read = clipformat::local_request(format).and_then(|(kind, convert)| {
            let (Local::Wayland(offer), kinds) = self.clip.local.as_ref()? else { return None };
            let mime = kinds.iter().find(|(k, _)| *k == kind)?.1;
            Some((offer.receive(mime.to_string()).ok()?, convert))
        });
        let (Some((mut pipe, convert)), Some(tx)) = (read, self.tx.clone()) else {
            if let Some(s) = &self.session {
                s.clipboard_respond(None);
            }
            return;
        };
        let read = self.clip.begin_read();
        let current = self.clip.read.clone();
        std::thread::spawn(move || {
            let ended = || current.load(Ordering::Acquire) != read;
            let mut data = pipe::read_all(&mut pipe, MAX_DATA, limit, ended).ok().and_then(convert);
            // A file list: the server's packed descriptors (FreeRDP then serves the contents).
            if let Some(f) = files.filter(|_| !ended()) {
                data = data.and_then(|uris| f.files_for_server(&uris));
            }
            let _ = tx.send(Event::Clip(ClipEvent::LocalData { read, data }));
        });
    }
}

/// With `--debug=clip`, say what the clipboard does (format lists, requests).
fn debug(msg: impl FnOnce() -> String) {
    if crate::flags::debug("clip") {
        eprintln!("clipboard: {}", crate::prompt::clean(&msg(), false));
    }
}

/// GNOME's file list, which [`for_mime`] builds from the remote data.
const GNOME_FILES: &str = "x-special/gnome-copied-files";

/// Whether clipboard data of `len` bytes goes to the app behind the `queued` ones it
/// hasn't read. Several large answers at once (pastes that waited for one fetch) don't
/// make it an app that has stopped reading ([`hostproto::MAX_QUEUED`]): the rest of the
/// room is for everything else that is sent.
fn queue_takes(queued: usize, len: usize) -> bool {
    queued + len <= hostproto::MAX_QUEUED - MAX_DATA
}

/// Cached remote data in the shape `mime` wants (GNOME's file list differs from a
/// uri-list): borrowed, unless it is that list.
fn for_mime<'a>(mime: &str, data: &'a [u8]) -> Cow<'a, [u8]> {
    if mime == GNOME_FILES {
        Cow::Owned(clipformat::gnome_copied_files(data))
    } else {
        Cow::Borrowed(data)
    }
}

/// How long the source app gets to hand over the local selection.
const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// The same where that is another session, which may have to ask its server first: as
/// long as it gives its server.
const REMOTE_READ_TIMEOUT: Duration = FETCH_TIMEOUT;
/// How long pastes wait for the server to answer a data request (large images take a
/// while); its data is still cached if it comes later.
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a reply the server owes keeps other requests from going out, from when its
/// request was sent; then it is taken to be lost.
const OWED_LIMIT: Duration = Duration::from_secs(300);
/// How long a failed fetch fails the pastes of its kind at once before it is asked again.
const FAILED_FOR: Duration = Duration::from_secs(5);
/// How long a pasting app gets to take the remote data.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Most paste writes in flight; further pastes get nothing until one finishes.
const MAX_WRITERS: usize = 8;

/// Paste writes currently running.
static WRITERS: AtomicUsize = AtomicUsize::new(0);

/// Write `data` to a paste target on a helper thread (it may read slowly), then close
/// it. Gives up after [`WRITE_TIMEOUT`]; beyond [`MAX_WRITERS`] the paste is dropped.
fn write_async(mut fd: WritePipe, data: Arc<Vec<u8>>) {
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

    /// The Wayland selection changed (or we gained focus): re-offer it to the server
    /// (unless the app shows us: its clipboard counts then).
    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        if !self.shown_by_app() {
            self.offer_local();
        }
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
        self.on_send_request(&mime, Target::Pipe(fd));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_owed_across_a_new_remote_clipboard_is_dropped() {
        let t0 = Instant::now();
        let mut c = Clip::default();
        c.sent(Kind::Image, t0);
        assert!(!c.owes_reply(t0), "a request in flight is waited for, not owed");
        // The remote clipboard changes before the reply: nothing else is asked until it comes.
        c.drop_request();
        assert_eq!(c.fetching, None);
        assert!(c.owes_reply(t0 + FETCH_TIMEOUT));
        assert_eq!(c.reply(), None, "the late reply isn't taken for a new request");
        assert!(!c.owes_reply(t0 + FETCH_TIMEOUT));
        c.sent(Kind::Text, t0);
        assert_eq!(c.reply(), Some(Kind::Text));
    }

    #[test]
    fn clipboard_data_alone_never_fills_the_apps_queue() {
        let mut queued = 0;
        let mut taken = 0;
        while queue_takes(queued, MAX_DATA) {
            queued += MAX_DATA;
            taken += 1;
        }
        assert!(taken >= 2, "a healthy app gets several at once");
        // With each chunk's own bytes, and the largest message there is after it.
        assert!(queued + queued / CLIP_CHUNK * 8192 + hostproto::MAX_MESSAGE < hostproto::MAX_QUEUED);
        assert!(queue_takes(0, MAX_DATA + 4096) && !queue_takes(queued, 1));
    }

    /// Another local copy ends the read of the last one: each request is answered once, and
    /// what the old read gives late is nobody's.
    #[test]
    fn another_local_copy_ends_the_read_under_way() {
        let mut c = Clip::default();
        assert_eq!(c.end_reads(), 0, "nothing asked, nothing owed");
        let old = c.begin_read();
        c.queued.extend([Some(13), None]);
        assert_eq!(c.end_reads(), 3);
        assert!(!c.reading && c.queued.is_empty());
        assert!(!c.end_read(old), "answered already");
        // The server asks for the new copy while the old one's data is on its way.
        let new = c.begin_read();
        assert!(!c.end_read(old));
        assert!(c.reading);
        assert!(c.end_read(new));
        assert!(!c.end_read(new), "one answer");
    }

    #[test]
    fn the_same_selection_told_again_is_no_other_copy() {
        let list = |l: &[&str]| l.iter().map(|m| m.to_string()).collect::<Vec<_>>();
        let (files, text) = (list(&["text/uri-list", "x-owner-a"]), list(&["text/plain"]));
        let mut c = Clip::default();
        assert!(c.sees(&files, false));
        assert!(!c.sees(&files, false), "the focus came back");
        assert!(c.sees(&text, false));
        assert!(c.sees(&text, true), "the app tells of copies alone");
    }

    /// A paste that waits for files being copied waits on when something else is copied;
    /// one that gave up doesn't, and the files aren't wanted once nobody waits.
    #[test]
    fn pastes_of_files_on_their_way_outlive_a_new_remote_clipboard() {
        let t0 = Instant::now();
        let fetch = |c: &mut Clip| {
            c.sent(Kind::Files, t0);
            assert_eq!(c.reply(), Some(Kind::Files));
            let wanted = Arc::new(AtomicBool::new(true));
            c.files = Some(Fetching { request: c.request, wanted: wanted.clone() });
            (c.request, wanted)
        };
        let wait = |c: &mut Clip, kind, paste| c.waiting.push((kind, "x".into(), Target::App(paste)));
        let mut c = Clip::default();
        c.keep_late();
        assert!(c.late.is_empty(), "nothing on its way");
        let (first, wanted) = fetch(&mut c);
        wait(&mut c, Kind::Files, 1);
        wait(&mut c, Kind::Text, 2);
        c.keep_late();
        c.drop_request();
        assert!(wanted.load(Ordering::Acquire));
        assert!(matches!(c.waiting[..], [(Kind::Text, _, Target::App(2))]), "another kind's paste gets nothing, as before");
        c.waiting.clear();
        // The next clipboard's files, and nobody who waits for them.
        let (second, wanted) = fetch(&mut c);
        assert_ne!(first, second);
        c.keep_late();
        c.drop_request();
        assert!(!wanted.load(Ordering::Acquire));
        // The first ones come.
        assert!(c.take_late(second).is_none());
        assert!(matches!(c.take_late(first).as_deref(), Some([(_, Target::App(1))])));
        assert!(c.take_late(first).is_none() && c.late.is_empty());
        // A program that stopped reading.
        let (_, wanted) = fetch(&mut c);
        let (reader, writer) = std::io::pipe().unwrap();
        c.waiting.push((Kind::Files, "x".into(), Target::Pipe(std::os::fd::OwnedFd::from(writer).into())));
        drop(reader);
        c.keep_late();
        assert!(!wanted.load(Ordering::Acquire) && c.late.is_empty() && c.waiting.is_empty());
    }

    /// Review 2026-12-20 #63: a failed fetch fails the pastes of its kind only briefly,
    /// then it is asked again; data stays until the remote clipboard changes.
    #[test]
    fn failures_are_kept_briefly_and_data_until_a_change() {
        let t0 = Instant::now();
        let mut c = Clip::default();
        assert_eq!(c.cached(Kind::Files, t0), None);
        c.store(Kind::Files, None, t0);
        assert_eq!(c.cached(Kind::Files, t0 + FAILED_FOR - Duration::from_millis(1)), Some(None));
        assert_eq!(c.cached(Kind::Text, t0), None, "only that kind failed");
        assert_eq!(c.cached(Kind::Files, t0 + FAILED_FOR), None, "asked again");
        assert_eq!(c.cached(Kind::Files, t0), None, "and forgotten until it fails again");
        let data = Arc::new(b"file:///x\r\n".to_vec());
        c.store(Kind::Files, Some(data.clone()), t0);
        assert_eq!(c.cached(Kind::Files, t0 + OWED_LIMIT), Some(Some(data)));
        // A success after a failure replaces it.
        c.store(Kind::Text, None, t0);
        c.store(Kind::Text, Some(Arc::new(b"x".to_vec())), t0);
        assert!(matches!(c.cached(Kind::Text, t0), Some(Some(_))));
    }

    #[test]
    fn a_given_up_request_keeps_its_late_reply() {
        let t0 = Instant::now();
        let mut c = Clip::default();
        c.sent(Kind::Image, t0);
        c.gave_up = true;
        assert!(c.owes_reply(t0 + FETCH_TIMEOUT));
        assert_eq!(c.reply(), Some(Kind::Image));
        assert!(!c.owes_reply(t0 + FETCH_TIMEOUT));
        // A change after the reply came (its data converting) owes nothing.
        c.drop_request();
        assert!(!c.owes_reply(t0 + FETCH_TIMEOUT));
    }

    /// Review 2026-12-24 R29: a second answer to one request, while the first converts
    /// (files being copied, say), isn't taken for that request's.
    #[test]
    fn a_reply_nothing_is_owed_for_is_dropped() {
        let t0 = Instant::now();
        let mut c = Clip::default();
        assert_eq!(c.reply(), None, "nothing was asked");
        c.sent(Kind::Files, t0);
        assert_eq!(c.reply(), Some(Kind::Files));
        assert_eq!(c.fetching, Some(Kind::Files), "its data converts now");
        assert_eq!(c.reply(), None);
        assert_eq!(c.fetching, Some(Kind::Files), "and is still waited for");
    }

    #[test]
    fn an_owed_reply_that_never_comes_stops_blocking() {
        let t0 = Instant::now();
        let mut c = Clip::default();
        c.sent(Kind::Image, t0);
        c.drop_request();
        let request = c.request;
        assert!(c.owes_reply(t0 + OWED_LIMIT - Duration::from_secs(1)));
        assert!(!c.owes_reply(t0 + OWED_LIMIT));
        assert!(c.request > request);
        assert_eq!((c.fetching, c.awaiting, c.gave_up), (None, None, false));
        // The same for a request given up on.
        c.sent(Kind::Html, t0);
        c.gave_up = true;
        assert!(!c.owes_reply(t0 + OWED_LIMIT));
        assert_eq!(c.fetching, None);
    }
}
