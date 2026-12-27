//! The clipboard for the sessions the app shows (in tabs and its windows). They have no
//! keyboard focus, so no Wayland clipboard of their own: the app's stands in for it.
//!
//! * A local copy: the sessions on screen are told what the clipboard offers
//!   ([`ToSession::ClipOffer`]), those in tabs behind others once their tab shows; when
//!   a session's server pastes, it asks us for the data
//!   ([`ToApp::ClipRequest`](hostproto::ToApp::ClipRequest)), read here. A session is
//!   given only a copy it was told of, so a server behind another tab can't fetch what
//!   is copied meanwhile.
//! * A remote copy: the session's offer becomes the clipboard's content, a
//!   [`RemoteClip`] that asks that session for the data when something pastes. Other
//!   sessions are offered it the same way (its mark made the plain
//!   [`OWNER_MIME`], so they take it), and read it through us like any local copy.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use hostproto::{is_owner_mime, ToSession, CLIP_CHUNK, OWNER_MIME};

use crate::viewport::{Viewport, WeakViewport};

/// How long the clipboard's owner gets to give data a session asked for.
const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// The same for another session's remote copy, which that session fetches from its
/// server first (as long as it gives its server, and the asking session gives us).
const REMOTE_READ_TIMEOUT: Duration = Duration::from_secs(60);
/// The most clipboard data taken either way (as the session's own limit).
pub const MAX_DATA: usize = 64 << 20;
/// The most types a session is offered: their names, each as long as may be, still go in
/// one message. (No program offers near as many.)
const MAX_OFFERED: usize = 512;

thread_local! {
    /// The viewports alive, each with the clipboard change its session was last told of.
    static VIEWPORTS: RefCell<Vec<(WeakViewport, Option<u64>)>> = const { RefCell::new(Vec::new()) };
    /// Counts the clipboard's changes.
    static CHANGE: Cell<u64> = const { Cell::new(0) };
    /// The clipboard's changes are watched.
    static WATCHING: Cell<bool> = const { Cell::new(false) };
}

fn clipboard() -> Option<gdk::Clipboard> {
    gdk::Display::default().map(|d| d.clipboard())
}

/// Tell `v`'s session of local copies from now on (and watch the clipboard, once).
pub fn watch(v: &Viewport) {
    VIEWPORTS.with(|vs| vs.borrow_mut().push((v.downgrade(), None)));
    let weak = v.downgrade();
    v.widget().connect_map(move |_| {
        if let Some(v) = weak.upgrade() {
            offer_new(&v);
        }
    });
    if WATCHING.with(|w| w.replace(true)) {
        return;
    }
    if let Some(c) = clipboard() {
        c.connect_changed(|_| {
            CHANGE.with(|n| n.update(|n| n + 1));
            offer_all();
        });
    }
}

/// The session whose remote copy the clipboard holds: `None` if it holds none, `Some(None)`
/// if that session has ended (its copy can't be pasted any more).
fn remote_owner(c: &gdk::Clipboard) -> Option<Option<Viewport>> {
    let r = c.content().and_then(|p| p.downcast::<RemoteClip>().ok())?;
    let owner = r.imp().owner.borrow().as_ref().and_then(WeakViewport::upgrade).filter(|o| !o.is_closed());
    Some(owner)
}

/// What the clipboard offers, for `v`'s session: a remote copy of another session's
/// has the plain [`OWNER_MIME`] for its mark (so it is taken, and known to take a while);
/// `v`'s own keeps it (so it isn't offered back). One from a session in a window of its
/// own keeps its mark, which names that session alone. One from a session that has ended
/// offers nothing.
fn offer_for(c: &gdk::Clipboard, v: &Viewport) -> Vec<String> {
    let mimes = offered(c.formats().mime_types().into_iter().map(|m| m.to_string()));
    match remote_owner(c) {
        Some(None) => Vec::new(),
        Some(Some(o)) if !o.same(v) => mimes.map(|m| if is_owner_mime(&m) { OWNER_MIME.to_string() } else { m }).collect(),
        _ => mimes.collect(),
    }
}

/// Those of a copy's types a session can be told of: another program's clipboard may name
/// more, or longer ones, than the host protocol takes, which would end the session's tab.
fn offered(mimes: impl Iterator<Item = String>) -> impl Iterator<Item = String> {
    mimes.filter(|m| m.len() <= hostproto::MAX_STRING).take(MAX_OFFERED)
}

/// `v`'s session listens from now on (what it was told before may be lost): tell it what
/// the clipboard offers, now or once it shows.
pub fn offer_to(v: &Viewport) {
    set_told(v, None);
    offer_new(v);
}

/// The clipboard change `v`'s session was last told of.
fn told(v: &Viewport) -> Option<u64> {
    VIEWPORTS.with(|vs| vs.borrow().iter().find(|(w, _)| w.upgrade().is_some_and(|o| o.same(v))).and_then(|(_, told)| *told))
}

fn set_told(v: &Viewport, change: Option<u64>) {
    VIEWPORTS.with(|vs| {
        if let Some((_, told)) = vs.borrow_mut().iter_mut().find(|(w, _)| w.upgrade().is_some_and(|o| o.same(v))) {
            *told = change;
        }
    });
}

/// Whether a session last told of change `told` is told of change `now`: once, and only
/// on screen.
fn tells(shown: bool, told: Option<u64>, now: u64) -> bool {
    shown && told != Some(now)
}

/// Tell `v`'s session what the clipboard offers now, if it is on screen and doesn't know.
fn offer_new(v: &Viewport) {
    let now = CHANGE.with(Cell::get);
    let Some(c) = clipboard().filter(|_| tells(v.widget().is_mapped(), told(v), now)) else { return };
    set_told(v, Some(now));
    v.send(&ToSession::ClipOffer { mimes: offer_for(&c, v) });
}

/// The clipboard changed: tell the sessions on screen.
fn offer_all() {
    let live: Vec<Viewport> = VIEWPORTS.with(|vs| {
        let mut vs = vs.borrow_mut();
        vs.retain(|(w, _)| w.upgrade().is_some_and(|v| !v.is_closed()));
        vs.iter().filter_map(|(w, _)| w.upgrade()).collect()
    });
    for v in &live {
        offer_new(v);
    }
}

/// Something was copied in `v`'s session (`mimes` empty: its clipboard emptied).
pub fn remote_offer(v: &Viewport, mimes: Vec<String>) {
    let Some(c) = clipboard() else { return };
    if mimes.is_empty() {
        // Let go of it, if it is still that session's.
        let ours = c.content().and_then(|p| p.downcast::<RemoteClip>().ok()).is_some_and(|r| r.imp().owner.borrow().as_ref().and_then(WeakViewport::upgrade).is_some_and(|o| o.same(v)));
        if ours {
            clear(&c);
        }
        return;
    }
    let provider = RemoteClip::new(v, mimes);
    if let Err(e) = c.set_content(Some(provider.upcast_ref::<gdk::ContentProvider>())) {
        eprintln!("clipboard: {e}");
    }
}

/// `v`'s session has ended: the clipboard lets go of its remote copy (or of one whose
/// session is gone), which can't be pasted any more; the change tells the other sessions.
pub fn session_closed(v: &Viewport) {
    let Some(c) = clipboard() else { return };
    if remote_owner(&c).is_some_and(|o| o.is_none_or(|o| o.same(v))) {
        clear(&c);
    }
}

/// Empty the clipboard (we own it).
fn clear(c: &gdk::Clipboard) {
    if let Err(e) = c.set_content(None::<&gdk::ContentProvider>) {
        eprintln!("clipboard: {e}");
    }
}

/// `v`'s server pastes: read the clipboard as `mime` and send it (or say it failed, as for
/// a copy made since `v`'s session was last told of one). A session told of another copy
/// meanwhile has ended this read and gets nothing: it would take it for the new copy's.
pub fn read_for(v: &Viewport, mime: String) {
    let change = Some(CHANGE.with(Cell::get));
    let Some(c) = clipboard().filter(|_| told(v) == change) else {
        v.send(&ToSession::ClipFailed { mime });
        return;
    };
    let v = v.downgrade();
    glib::MainContext::default().spawn_local(async move {
        let remote = c.formats().mime_types().iter().any(|m| is_owner_mime(m));
        let limit = if remote { REMOTE_READ_TIMEOUT } else { READ_TIMEOUT };
        let data = glib::future_with_timeout(limit, read_all(&c, &mime)).await.ok().flatten();
        let Some(v) = v.upgrade().filter(|v| told(v) == change) else { return };
        match data {
            Some(d) => send_chunks(&d, |data, more| v.send(&ToSession::clip_chunk(&mime, data, more))),
            None => v.send(&ToSession::ClipFailed { mime }),
        }
    });
}

/// `data` in chunks of at most [`CLIP_CHUNK`] (one empty chunk if there is none), each
/// with whether more follow.
pub fn send_chunks(data: &[u8], mut send: impl FnMut(&[u8], bool)) {
    if data.is_empty() {
        return send(&[], false);
    }
    let mut chunks = data.chunks(CLIP_CHUNK).peekable();
    while let Some(c) = chunks.next() {
        send(c, chunks.peek().is_some());
    }
}

/// All of the clipboard as `mime`, up to [`MAX_DATA`].
async fn read_all(c: &gdk::Clipboard, mime: &str) -> Option<Vec<u8>> {
    let (stream, _) = c.read_future(&[mime], glib::Priority::DEFAULT).await.ok()?;
    let mut out = Vec::new();
    loop {
        let b = stream.read_bytes_future(64 * 1024, glib::Priority::DEFAULT).await.ok()?;
        if b.is_empty() {
            break;
        }
        if out.len() + b.len() > MAX_DATA {
            return None;
        }
        out.extend_from_slice(&b);
    }
    Some(out)
}

mod imp {
    use super::*;

    /// What a session's remote clipboard offers, and the session to ask for it.
    #[derive(Default)]
    pub struct RemoteClip {
        pub owner: RefCell<Option<WeakViewport>>,
        pub mimes: RefCell<Vec<String>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RemoteClip {
        const NAME: &'static str = "RustytscRemoteClip";
        type Type = super::RemoteClip;
        type ParentType = gdk::ContentProvider;
    }

    impl ObjectImpl for RemoteClip {}

    impl ContentProviderImpl for RemoteClip {
        fn formats(&self) -> gdk::ContentFormats {
            let mimes = self.mimes.borrow();
            gdk::ContentFormats::new(&mimes.iter().map(String::as_str).collect::<Vec<_>>())
        }

        /// Something pastes: ask the session, then write what it gives. The paste waits as
        /// long as the session does, as one into a session's own window does: no limit
        /// here. The session's own time limit only starts when the server is asked, which
        /// may be after another paste's fetch, or after a file copy that takes as long as
        /// the files do; the session always answers (with the data, or a failure when the
        /// server doesn't give it in time, the copy fails or the remote clipboard
        /// changes), and the paste fails at once if the session ends.
        fn write_mime_type_future(&self, mime_type: &str, stream: &gio::OutputStream, io_priority: glib::Priority) -> Pin<Box<dyn Future<Output = Result<(), glib::Error>> + 'static>> {
            let owner = self.owner.borrow().clone();
            let mime = mime_type.to_string();
            let stream = stream.clone();
            Box::pin(async move {
                let failed = || glib::Error::new(gio::IOErrorEnum::Failed, "the remote clipboard didn't give it");
                let v = owner.and_then(|o| o.upgrade()).ok_or_else(failed)?;
                let Ok(Some(data)) = v.request_clip(&mime).recv().await else { return Err(failed()) };
                stream.write_all_future(data, io_priority).await.map_err(|(_, e)| e)?;
                stream.close_future(io_priority).await
            })
        }
    }
}

glib::wrapper! {
    /// The clipboard's content while it holds a session's remote copy.
    pub struct RemoteClip(ObjectSubclass<imp::RemoteClip>) @extends gdk::ContentProvider;
}

impl RemoteClip {
    fn new(v: &Viewport, mimes: Vec<String>) -> Self {
        let r: Self = glib::Object::new();
        r.imp().owner.replace(Some(v.downgrade()));
        r.imp().mimes.replace(mimes);
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunks_of(n: usize) -> Vec<(usize, bool)> {
        let mut out = Vec::new();
        send_chunks(&vec![0u8; n], |d, more| out.push((d.len(), more)));
        out
    }

    /// Review 2026-12-24 R30: a session behind another tab hears of a copy once it shows.
    #[test]
    fn a_copy_is_told_once_and_only_on_screen() {
        assert!(tells(true, None, 0));
        assert!(!tells(false, None, 0));
        assert!(tells(true, Some(3), 4));
        assert!(!tells(true, Some(4), 4), "shown again, nothing copied since");
        assert!(!tells(false, Some(3), 4));
    }

    /// What another program copied can't end a session's tab: the offer fits a message and
    /// the session takes each name (review 2026-12-26 #2).
    #[test]
    fn an_offer_is_one_the_session_takes() {
        let long = |n: usize| "x".repeat(n);
        let kept: Vec<String> = offered(["text/plain".to_string(), long(hostproto::MAX_STRING + 1), long(hostproto::MAX_STRING)].into_iter()).collect();
        assert_eq!(kept, ["text/plain".to_string(), long(hostproto::MAX_STRING)]);
        let most: Vec<String> = offered((0..5000).map(|_| long(hostproto::MAX_STRING))).collect();
        let (bytes, _) = hostproto::frame(&ToSession::ClipOffer { mimes: most }).unwrap();
        assert!(<ToSession as hostproto::Message>::decode(bytes[4], &bytes[6..], Vec::new()).is_ok());
    }

    #[test]
    fn data_goes_in_chunks() {
        assert_eq!(chunks_of(0), [(0, false)]);
        assert_eq!(chunks_of(5), [(5, false)]);
        assert_eq!(chunks_of(CLIP_CHUNK), [(CLIP_CHUNK, false)]);
        assert_eq!(chunks_of(CLIP_CHUNK * 2 + 1), [(CLIP_CHUNK, true), (CLIP_CHUNK, true), (1, false)]);
    }
}
