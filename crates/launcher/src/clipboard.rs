//! The clipboard for the sessions the app shows (in tabs and its windows). They have no
//! keyboard focus, so no Wayland clipboard of their own: the app's stands in for it.
//!
//! * A local copy: every session is told what the clipboard offers
//!   ([`ToSession::ClipOffer`]); when its server pastes, it asks us for the data
//!   ([`ToApp::ClipRequest`](hostproto::ToApp::ClipRequest)), read here.
//! * A remote copy: the session's offer becomes the clipboard's content, a
//!   [`RemoteClip`] that asks that session for the data when something pastes. Other
//!   sessions are offered it too (without its [`OWNER_MIME`](hostproto::OWNER_MIME)
//!   mark, so they take it), and read it through us like any local copy.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use hostproto::{is_owner_mime, ToSession, CLIP_CHUNK};

use crate::viewport::{Viewport, WeakViewport};

/// How long the clipboard's owner gets to give data a session asked for.
const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a session gets to give its remote data for a paste: the 60 s it waits for
/// the server itself, and time to convert what came.
const PASTE_TIMEOUT: Duration = Duration::from_secs(75);
/// The most clipboard data taken either way (as the session's own limit).
pub const MAX_DATA: usize = 64 << 20;

thread_local! {
    /// The viewports alive, told of every local copy.
    static VIEWPORTS: RefCell<Vec<WeakViewport>> = const { RefCell::new(Vec::new()) };
    /// The clipboard's changes are watched.
    static WATCHING: Cell<bool> = const { Cell::new(false) };
}

fn clipboard() -> Option<gdk::Clipboard> {
    gdk::Display::default().map(|d| d.clipboard())
}

/// Tell `v`'s session of local copies from now on (and watch the clipboard, once).
pub fn watch(v: &Viewport) {
    VIEWPORTS.with(|vs| vs.borrow_mut().push(v.downgrade()));
    if WATCHING.with(|w| w.replace(true)) {
        return;
    }
    if let Some(c) = clipboard() {
        c.connect_changed(|_| offer_all());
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
/// loses its [`OWNER_MIME`](hostproto::OWNER_MIME) mark (so it is taken); `v`'s own
/// keeps it (so it isn't offered back). One from a session in a window of its own keeps
/// its mark, which names that session alone. One from a session that has ended offers
/// nothing.
fn offer_for(c: &gdk::Clipboard, v: &Viewport) -> Vec<String> {
    let mimes = c.formats().mime_types().into_iter().map(|m| m.to_string());
    match remote_owner(c) {
        Some(None) => Vec::new(),
        Some(Some(o)) if !o.same(v) => mimes.filter(|m| !is_owner_mime(m)).collect(),
        _ => mimes.collect(),
    }
}

/// Tell `v`'s session what the clipboard offers now.
pub fn offer_to(v: &Viewport) {
    if let Some(c) = clipboard() {
        v.send(&ToSession::ClipOffer { mimes: offer_for(&c, v) });
    }
}

/// The clipboard changed: tell every session.
fn offer_all() {
    let live: Vec<Viewport> = VIEWPORTS.with(|vs| {
        let mut vs = vs.borrow_mut();
        vs.retain(|w| w.upgrade().is_some_and(|v| !v.is_closed()));
        vs.iter().filter_map(WeakViewport::upgrade).collect()
    });
    for v in &live {
        offer_to(v);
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

/// `v`'s server pastes: read the clipboard as `mime` and send it (or say it failed).
pub fn read_for(v: &Viewport, mime: String) {
    let Some(c) = clipboard() else {
        v.send(&ToSession::ClipFailed { mime });
        return;
    };
    let v = v.downgrade();
    glib::MainContext::default().spawn_local(async move {
        let data = glib::future_with_timeout(READ_TIMEOUT, read_all(&c, &mime)).await.ok().flatten();
        let Some(v) = v.upgrade() else { return };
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

/// How long a paste as `mime` waits for the session, `None` for no limit. A file list
/// may be copied from the server first (where FreeRDP's FUSE mount can't be made), for
/// as long as the files take: the session always answers it (with the list, or a
/// failure when the copy fails, the server doesn't give the list in time or the
/// clipboard changes), and the paste fails at once if the session ends.
fn paste_timeout(mime: &str) -> Option<Duration> {
    (!matches!(mime, "text/uri-list" | "x-special/gnome-copied-files")).then_some(PASTE_TIMEOUT)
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

        /// Something pastes: ask the session, then write what it gives.
        fn write_mime_type_future(&self, mime_type: &str, stream: &gio::OutputStream, io_priority: glib::Priority) -> Pin<Box<dyn Future<Output = Result<(), glib::Error>> + 'static>> {
            let owner = self.owner.borrow().clone();
            let mime = mime_type.to_string();
            let stream = stream.clone();
            Box::pin(async move {
                let failed = || glib::Error::new(gio::IOErrorEnum::Failed, "the remote clipboard didn't give it");
                let v = owner.and_then(|o| o.upgrade()).ok_or_else(failed)?;
                let rx = v.request_clip(&mime);
                let answer = match paste_timeout(&mime) {
                    Some(t) => glib::future_with_timeout(t, rx.recv()).await.ok(),
                    None => Some(rx.recv().await),
                };
                let Some(Ok(Some(data))) = answer else { return Err(failed()) };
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

    /// Review 2026-12-20 #18: a paste waits at least as long as the session waits for
    /// the server, and a file list as long as its copy takes.
    #[test]
    fn pastes_wait_as_long_as_the_session() {
        assert!(paste_timeout("text/plain;charset=utf-8").is_some_and(|t| t > Duration::from_secs(60)));
        assert_eq!(paste_timeout("image/png"), Some(PASTE_TIMEOUT));
        assert_eq!(paste_timeout("text/uri-list"), None);
        assert_eq!(paste_timeout("x-special/gnome-copied-files"), None);
    }

    #[test]
    fn data_goes_in_chunks() {
        assert_eq!(chunks_of(0), [(0, false)]);
        assert_eq!(chunks_of(5), [(5, false)]);
        assert_eq!(chunks_of(CLIP_CHUNK), [(CLIP_CHUNK, false)]);
        assert_eq!(chunks_of(CLIP_CHUNK * 2 + 1), [(CLIP_CHUNK, true), (CLIP_CHUNK, true), (1, false)]);
    }
}
