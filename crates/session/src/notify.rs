//! Desktop notifications (org.freedesktop.Notifications): how a paste of files copied on
//! the remote is going, where they are copied before the paste goes ahead (see
//! `remote::FileCopy::uris_from_server`). The local app shows nothing while it waits,
//! so a copy that takes more than a moment says so here, and the notice goes when the
//! paste does. And what a RemoteApp session has no window to say in: why it ended, or that
//! the remote computer shows another screen.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use remote::Copying;
use gio::glib::{self, prelude::ToVariant};

/// The launcher's desktop file, so the notice carries its name and icon.
const DESKTOP_ENTRY: &str = "io.github.hlalumiere.rustytsc";
/// A copy shorter than this shows nothing.
const QUIET: Duration = Duration::from_secs(1);
/// The notice is updated at most this often.
const EVERY: Duration = Duration::from_secs(2);
/// Not before its banner has gone, though: GNOME pops a notice updated while its banner
/// shows (about 4 s) up again.
const BANNER: Duration = Duration::from_secs(6);

/// The session bus, once (`None` without one).
fn bus() -> Option<&'static gio::DBusConnection> {
    static BUS: OnceLock<Option<gio::DBusConnection>> = OnceLock::new();
    BUS.get_or_init(|| gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()).as_ref()
}

/// Show a notice, replacing `replaces` (0: a new one); its id, `None` if it couldn't.
/// `percent` is a progress hint some desktops draw as a bar. With `banner` it is of
/// normal urgency (it pops up), else low (GNOME shows it only in its list).
fn show(replaces: u32, banner: bool, summary: &str, body: &str, percent: Option<i32>) -> Option<u32> {
    let bus = bus()?;
    let (summary, body) = (crate::prompt::clean(summary, false), body_text(body, markup(bus)));
    let args = notify_args(replaces, banner, &summary, &body, percent);
    let reply = bus.call_sync(
        Some("org.freedesktop.Notifications"),
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
        "Notify",
        Some(&args),
        Some(glib::VariantTy::new("(u)").expect("a valid type")),
        gio::DBusCallFlags::NONE,
        2000,
        gio::Cancellable::NONE,
    );
    match reply {
        Ok(r) => r.child_value(0).get::<u32>().filter(|id| *id != 0),
        Err(e) => {
            eprintln!("notify: {e}");
            None
        }
    }
}

/// Whether the notification server reads the body as markup (its "body-markup"
/// capability), asked once.
fn markup(bus: &gio::DBusConnection) -> bool {
    static MARKUP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *MARKUP.get_or_init(|| {
        bus.call_sync(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "GetCapabilities",
            None,
            Some(glib::VariantTy::new("(as)").expect("a valid type")),
            gio::DBusCallFlags::NONE,
            2000,
            gio::Cancellable::NONE,
        )
        .ok()
        .and_then(|r| r.child_value(0).get::<Vec<String>>())
        .is_some_and(|caps| caps.iter().any(|c| c == "body-markup"))
    })
}

/// A notice's body as plain text: names in it come from the server, so control and
/// direction-changing characters go, and where the server reads markup, `&`, `<` and
/// `>` are escaped (a file name can't make a link, or break the text).
fn body_text(body: &str, markup: bool) -> String {
    let clean = crate::prompt::clean(body, false);
    if markup {
        // These three only: quotes need none in text, and `&apos;` isn't HTML, which
        // some servers' markup is.
        clean.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
    } else {
        clean
    }
}

/// Notify's arguments.
fn notify_args(replaces: u32, banner: bool, summary: &str, body: &str, percent: Option<i32>) -> glib::Variant {
    let hints = glib::VariantDict::new(None);
    hints.insert_value("desktop-entry", &DESKTOP_ENTRY.to_variant());
    hints.insert_value("urgency", &u8::from(banner).to_variant());
    if let Some(p) = percent {
        hints.insert_value("value", &p.to_variant());
    }
    // Child by child: a tuple's `to_variant` would box the hints (`v`, not `a{sv}`).
    glib::Variant::tuple_from_iter([
        "rustytsc".to_variant(),
        replaces.to_variant(),
        DESKTOP_ENTRY.to_variant(),
        summary.to_variant(),
        body.to_variant(),
        Vec::<String>::new().to_variant(),
        hints.end(),
        (-1i32).to_variant(),
    ])
}

/// Take notice `id` away.
fn close(id: u32) {
    let Some(bus) = bus() else { return };
    let _ = bus.call_sync(
        Some("org.freedesktop.Notifications"),
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
        "CloseNotification",
        Some(&(id,).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        2000,
        gio::Cancellable::NONE,
    );
}

/// The notice for one paste that copies files.
#[derive(Default)]
pub struct Paste {
    /// The files go to the remote computer, not from it.
    sends: bool,
    started: Option<Instant>,
    files: usize,
    bytes: u64,
    first: String,
    /// The notice shown, 0 for none yet.
    id: u32,
    /// It is the quiet one, which updates show in (see [`Paste::update`]).
    quiet: bool,
    /// When it was first shown, and last updated.
    first_at: Option<Instant>,
    shown_at: Option<Instant>,
    /// It couldn't be shown: how the copy goes isn't tried again. (Each try can take two
    /// seconds of the copy's thread, and none is likely to do better.)
    failed: bool,
}

impl Paste {
    /// The notice for files sent to the remote computer, on a thread of its own (showing it
    /// can take a moment): it hears how they go, until its end or the sender's.
    pub fn sending() -> Sender<Copying> {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut notice = Paste { sends: true, ..Paste::default() };
            for how in rx {
                notice.update(how);
            }
        });
        tx
    }

    /// How the copy is going (from the copy's thread).
    pub fn update(&mut self, c: Copying) {
        match &c {
            Copying::Started { files, bytes, first } => {
                (self.files, self.bytes, self.first) = (*files, *bytes, first.clone());
                self.started = Some(Instant::now());
            }
            &Copying::Progress { done } => {
                let now = Instant::now();
                if self.wanted(now) {
                    let (summary, body, percent) = progress_text(self.sends, self.files, &self.first, done, self.bytes);
                    // A banner first. GNOME pops a notice up again at its first update
                    // even when that makes it low urgency, so updates go to a quiet
                    // notice of their own, which takes the banner's place.
                    if self.id != 0 && !self.quiet {
                        close(self.id);
                        self.id = 0;
                        self.quiet = true;
                    }
                    let shown = show(self.id, !self.quiet, &summary, &body, percent);
                    self.shown(shown, Instant::now());
                }
            }
            Copying::Done | Copying::Stopped => {
                if self.id != 0 {
                    close(self.id);
                    self.id = 0;
                }
                // (Where they are isn't where the user pasted: that is said.)
                if self.sends && c == Copying::Done {
                    self.quiet = false;
                    let (summary, body) = sent_text(self.files, &self.first);
                    show(0, true, summary, &body, None);
                }
            }
            Copying::Failed(why) => {
                // A new notice, so it pops up (an update wouldn't).
                if self.id != 0 {
                    close(self.id);
                }
                self.quiet = false;
                let summary = if self.sends { "The files weren't pasted into the remote computer" } else { "Files from the remote computer weren't pasted" };
                self.id = show(0, true, summary, &format!("Copying them failed: {why}"), None).unwrap_or(0);
            }
        }
    }

    /// Whether to show how the copy goes, `now`.
    fn wanted(&self, now: Instant) -> bool {
        !self.failed && self.started.is_some_and(|t| now - t >= QUIET) && due(now, self.first_at, self.shown_at)
    }

    /// How the copy goes was shown as the notice `id`, or couldn't be.
    fn shown(&mut self, id: Option<u32>, now: Instant) {
        self.id = id.unwrap_or(0);
        self.failed = id.is_none();
        self.first_at.get_or_insert(now);
        self.shown_at = Some(now);
    }
}

/// The notice when a RemoteApp program hid its last window (to the notification area,
/// say) and the session was disconnected for it: its summary and body.
pub const PROGRAM_HIDDEN: (&str, &str) = (
    "The remote program went to the background",
    "Its last window was hidden rather than closed, so the session was disconnected instead of logged off. Connect again to get back to the program, if the remote computer keeps disconnected sessions.",
);

/// Show [`PROGRAM_HIDDEN`] (a banner: there is no window left to say it in).
pub fn program_hidden() {
    let (summary, body) = PROGRAM_HIDDEN;
    show(0, true, summary, body, None);
}

/// The notice when the connection came back to a new session and the connection's settings
/// left no program to start in it: its summary and body.
pub const NOTHING_REOPENED: (&str, &str) = (
    "The remote programs weren't opened again",
    "The connection came back to a new session, without the programs that were open, and this connection's settings left none to reopen. Start them again to go on.",
);

/// Show [`NOTHING_REOPENED`] (a banner, as [`program_hidden`]'s).
pub fn nothing_reopened() {
    let (summary, body) = NOTHING_REOPENED;
    show(0, true, summary, body, None);
}

/// What the AppImage's user is told where there is no FFmpeg it can use: its summary and body.
#[cfg(feature = "system-ffmpeg")]
const WITHOUT_H264: (&str, &str) = (
    "Install FFmpeg for smoother video",
    "rustytsc decodes H.264 video with your distribution's FFmpeg, and found none it can use. Everything works without it, but remote computers send their picture in other ways, which can take more bandwidth. The package is usually called ffmpeg.",
);

/// Look for the system's FFmpeg, on a thread of its own, and say if there is none: once,
/// for good (a file in the state folder remembers it). The statistics overlay always says.
#[cfg(feature = "system-ffmpeg")]
pub fn without_h264() {
    let look = || {
        if media::available().is_ok() {
            return;
        }
        let Some(folder) = rdpfile::folders::xdg("XDG_STATE_HOME", ".local/state").map(|p| p.join("rustytsc")) else { return };
        let told = folder.join("told-of-ffmpeg");
        if told.exists() {
            return;
        }
        let (summary, body) = WITHOUT_H264;
        if show(0, true, summary, body, None).is_some() {
            if let Err(e) = std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&told, "")) {
                eprintln!("notify: {}: {e}", told.display());
            }
        }
    };
    let _ = std::thread::Builder::new().name("ffmpeg".into()).spawn(look);
}

/// A notice shown until this is dropped, by a thread of its own: a notification server
/// that doesn't answer holds up nothing else.
pub struct Notice {
    /// Dropped to take the notice away.
    shown: Option<Sender<()>>,
    /// Ends when it was.
    gone: Receiver<()>,
}

impl Notice {
    /// Show a notice (a banner). `None` if its thread didn't start.
    pub fn show(summary: &'static str, body: &'static str) -> Option<Self> {
        let (shown, taken) = channel::<()>();
        let (going, gone) = channel::<()>();
        let run = move || {
            let id = show(0, true, summary, body, None);
            let _ = taken.recv();
            if let Some(id) = id {
                close(id);
            }
            drop(going);
        };
        std::thread::Builder::new().name("notice".into()).spawn(run).ok()?;
        Some(Self { shown: Some(shown), gone })
    }
}

impl Drop for Notice {
    fn drop(&mut self) {
        self.shown = None;
        // A moment for it to go: the session may be ending, and its threads with it.
        let _ = self.gone.recv_timeout(Duration::from_millis(500));
    }
}

/// The notice while the remote session shows a screen that isn't the program's (locked,
/// or asking for permission), which RemoteApp has no window for: its summary and body.
pub const OTHER_SCREEN: (&str, &str) = (
    "The remote computer shows a screen that can't be seen here",
    "It may be locked, or asking for permission or a password. The program's windows don't react until that is over.",
);

/// Whether the notice may be shown or updated `now`, first shown at `first` and last at `last`.
fn due(now: Instant, first: Option<Instant>, last: Option<Instant>) -> bool {
    match (first, last) {
        (Some(f), Some(l)) => now - f >= BANNER && now - l >= EVERY,
        _ => true,
    }
}

fn named(files: usize, first: &str) -> String {
    if files == 1 { first.to_string() } else { format!("{files} files, starting with {first}") }
}

/// The notice once files are there: its summary and body.
fn sent_text(files: usize, first: &str) -> (&'static str, String) {
    ("Copied to the remote computer", format!("{}: in its Downloads folder, or on its desktop", named(files, first)))
}

/// The notice's summary, body and percentage for `done` of `bytes` copied.
pub fn progress_text(sends: bool, files: usize, first: &str, done: u64, bytes: u64) -> (String, String, Option<i32>) {
    let what = named(files, first);
    let summary = if sends { "Copying to the remote computer" } else { "Copying from the remote computer to paste" }.to_string();
    if bytes == 0 {
        return (summary, format!("{what}: {} copied", mb(done)), None);
    }
    // In u128: the sizes are the server's, any u64.
    let percent = (u128::from(done.min(bytes)) * 100 / u128::from(bytes)) as i32;
    (summary, format!("{what}: {} of {} ({percent}%)", mb(done), mb(bytes)), Some(percent))
}

/// Bytes as megabytes (gigabytes from 10 GB), for people.
fn mb(b: u64) -> String {
    if b >= 10_000_000_000 {
        format!("{:.1} GB", b as f64 / 1e9)
    } else {
        format!("{} MB", (b as f64 / 1e6).round() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notice_that_cant_be_shown_isnt_tried_again() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut p = Paste { started: Some(start), ..Paste::default() };
        assert!(!p.wanted(start) && p.wanted(at(2)));
        // Shown: updated once its banner has gone, and not at every step.
        p.shown(Some(7), at(2));
        assert!(p.id == 7 && !p.wanted(at(3)) && p.wanted(at(9)));
        p.shown(Some(7), at(9));
        assert!(!p.wanted(at(10)) && p.wanted(at(11)));
        // No answer: that was the last try, however long the copy takes.
        p.shown(None, at(11));
        assert!(p.id == 0 && !p.wanted(at(600)));
    }

    #[test]
    fn progress_reads_well() {
        let (s, b, p) = progress_text(false, 1, "big.iso", 780_000_000, 1_726_800_000);
        assert_eq!(s, "Copying from the remote computer to paste");
        assert_eq!(b, "big.iso: 780 MB of 1727 MB (45%)");
        assert_eq!(p, Some(45));
        let (_, b, p) = progress_text(false, 3, "dir", 20_000_000_000, 40_000_000_000);
        assert_eq!(b, "3 files, starting with dir: 20.0 GB of 40.0 GB (50%)");
        assert_eq!(p, Some(50));
        let (s, b, _) = progress_text(true, 2, "a", 0, 0);
        assert_eq!((s.as_str(), b.as_str()), ("Copying to the remote computer", "2 files, starting with a: 0 MB copied"));
        assert_eq!(sent_text(1, "a").1, "a: in its Downloads folder, or on its desktop");
        // The server's sizes can be anything: no overflow.
        let (_, _, p) = progress_text(false, 1, "a", u64::MAX / 2, u64::MAX);
        assert_eq!(p, Some(49));
        let (_, b, p) = progress_text(false, 2, "a", 5_000_000, 0);
        assert_eq!((b.as_str(), p), ("2 files, starting with a: 5 MB copied", None));
    }

    #[test]
    fn a_servers_file_name_is_plain_text_in_the_notice() {
        let body = "Copying them failed: <a href='https://x'>Q&A</a>\x1b[2J\u{202E}.docx";
        assert_eq!(body_text(body, true), "Copying them failed: &lt;a href='https://x'&gt;Q&amp;A&lt;/a&gt;?[2J?.docx");
        assert_eq!(body_text(body, false), "Copying them failed: <a href='https://x'>Q&A</a>?[2J?.docx");
    }

    #[test]
    fn the_call_has_the_types_notify_takes() {
        let args = notify_args(3, false, "s", "b", Some(5));
        assert_eq!(args.type_().as_str(), "(susssasa{sv}i)");
        // Normal urgency for a banner, low for none.
        let urgency = |a: glib::Variant| glib::VariantDict::new(Some(&a.child_value(6))).lookup::<u8>("urgency").ok().flatten();
        assert_eq!(urgency(notify_args(0, true, "s", "b", None)), Some(1));
        assert_eq!(urgency(args), Some(0));
    }

    #[test]
    fn updates_wait_for_the_banner_to_go() {
        let t = Instant::now();
        let s = |n| t + Duration::from_secs(n);
        assert!(due(t, None, None));
        // Shown at 0: nothing until 6 s, then every 2 s.
        assert!(!due(s(2), Some(t), Some(t)));
        assert!(!due(s(5), Some(t), Some(t)));
        assert!(due(s(6), Some(t), Some(t)));
        assert!(!due(s(7), Some(t), Some(s(6))));
        assert!(due(s(8), Some(t), Some(s(6))));
    }

    #[test]
    fn a_quick_copy_shows_nothing() {
        let mut p = Paste::default();
        p.update(Copying::Started { files: 1, bytes: 10, first: "f".into() });
        p.update(Copying::Progress { done: 10 });
        p.update(Copying::Done);
        assert_eq!((p.id, p.shown_at), (0, None));
    }
}
