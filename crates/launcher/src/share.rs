//! Share buttons for the footer: the project's page on X, Bluesky, Reddit, Hacker News
//! and Mastodon. The logos are Simple Icons' (CC0, `icons/`), drawn from their path in
//! the text's colour so they follow light and dark like the rest of the footer.

use std::cell::RefCell;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, graphene, gsk};

const URL: &str = env!("CARGO_PKG_REPOSITORY");
const TEXT: &str = "rustytsc: a Wayland-native RDP client for Linux, made to match (and exceed!) mstsc, with GPU rendering and a connection manager with an encrypted store";
/// A title for sites that limit it: Hacker News takes at most 80 characters.
const TITLE: &str = "rustytsc: Wayland-native RDP client for Linux, made to match (and exceed!) mstsc";

/// A network and how to share there.
struct Network {
    name: &'static str,
    svg: &'static str,
    /// The share page for `(text, url)`, both escaped; `None`: Mastodon, which needs the
    /// user's server.
    share: Option<fn(&str, &str) -> String>,
    /// Takes [`TITLE`] rather than [`TEXT`].
    short: bool,
}

const NETWORKS: [Network; 5] = [
    Network { name: "X", svg: include_str!("../icons/x.svg"), share: Some(|t, u| format!("https://x.com/intent/post?text={t}&url={u}")), short: false },
    Network { name: "Bluesky", svg: include_str!("../icons/bluesky.svg"), share: Some(|t, u| format!("https://bsky.app/intent/compose?text={t}%20{u}")), short: false },
    Network { name: "Reddit", svg: include_str!("../icons/reddit.svg"), share: Some(|t, u| format!("https://www.reddit.com/submit?url={u}&title={t}")), short: false },
    Network { name: "Hacker News", svg: include_str!("../icons/ycombinator.svg"), share: Some(|t, u| format!("https://news.ycombinator.com/submitlink?u={u}&t={t}")), short: true },
    Network { name: "Mastodon", svg: include_str!("../icons/mastodon.svg"), share: None, short: false },
];

/// `s` escaped for a URL's query.
fn escape(s: &str) -> String {
    glib::Uri::escape_string(s, None, false).to_string()
}

/// The `d` of an SVG's (only) path.
fn path_data(svg: &str) -> &str {
    svg.split(" d=\"").nth(1).and_then(|r| r.split('"').next()).unwrap_or_default()
}

/// A Mastodon server as typed (`mastodon.social`, `https://fosstodon.org/`): its host,
/// if it looks like one.
fn server_host(typed: &str) -> Option<String> {
    let t = typed.trim();
    let t = t.strip_prefix("https://").or_else(|| t.strip_prefix("http://")).unwrap_or(t);
    let t = t.trim_end_matches('/').trim_start_matches('@');
    // `user@server` as people write their handle: the server.
    let host = t.rsplit('@').next().unwrap_or(t);
    let ok = !host.is_empty() && host.contains('.') && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == ':');
    ok.then(|| host.to_ascii_lowercase())
}

fn mastodon_file() -> Option<std::path::PathBuf> {
    crate::store::config_dir().map(|d| d.join("mastodon-server"))
}

/// Open `uri` in the browser (on WSL, Windows' own: WSLg has none), for a click on
/// `from`. Windows' URL handler takes it as given; explorer.exe opened an Explorer window
/// for a link with a query. When nothing can open it, the log says why and a toast in
/// `from`'s window offers to copy the link (#24: the click did nothing, silently).
pub fn open_uri(uri: &str, from: &impl IsA<gtk::Widget>) {
    if promptproto::is_wsl() && (uri.starts_with("https://") || uri.starts_with("http://")) {
        if let Ok(mut child) = std::process::Command::new("rundll32.exe").arg("url.dll,FileProtocolHandler").arg(uri).spawn() {
            // Reaped on a thread: explorer.exe ends as soon as it hands the page over.
            std::thread::spawn(move || child.wait());
            return;
        }
    }
    let parent = from.root().and_downcast::<gtk::Window>();
    // Found now: a popover's button is still its parent before it closes.
    let toasts = from.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>();
    let link = uri.to_string();
    let done = {
        let link = link.clone();
        move |r: Result<(), glib::Error>| {
            if let Err(e) = r {
                not_opened(&link, &e, toasts.as_ref());
            }
        }
    };
    // GTK asks the desktop's portal, else GIO's default handler for the scheme.
    let gtks = move |link: &str, done| gtk::UriLauncher::new(link).launch(parent.as_ref(), gtk::gio::Cancellable::NONE, done);
    let Some(context) = own_context(from) else { return gtks(&link, done) };
    // From the AppImage: that handler would be started by us, with our variables, and GTK's
    // launcher takes no others. So it is only for the portal here (asked for as GTK does).
    let (name, path) = ("org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop");
    gtk::gio::DBusProxy::for_bus(gtk::gio::BusType::Session, gtk::gio::DBusProxyFlags::NONE, None, name, path, "org.freedesktop.portal.OpenURI", gtk::gio::Cancellable::NONE, move |portal| {
        if portal.is_ok_and(|p| p.name_owner().is_some()) {
            gtks(&link, done);
        } else {
            gtk::gio::AppInfo::launch_default_for_uri_async(&link, Some(&context), gtk::gio::Cancellable::NONE, done);
        }
    });
}

/// How to start another program when ours has variables set that aren't meant for it (the
/// AppImage's, crate `bundle`): with the values they had before.
pub fn own_context(from: &impl IsA<gtk::Widget>) -> Option<gtk::gdk::AppLaunchContext> {
    let changed = bundle::changed();
    if changed.is_empty() {
        return None;
    }
    let context = from.display().app_launch_context();
    for (name, before) in changed {
        match before {
            Some(v) => context.setenv(name, v),
            None => context.unsetenv(name),
        }
    }
    Some(context)
}

/// `uri` couldn't be opened: say so in the log, and unless the user closed the portal's
/// question themselves, offer the link in a toast to copy.
fn not_opened(uri: &str, e: &glib::Error, toasts: Option<&adw::ToastOverlay>) {
    eprintln!("share: couldn't open {uri}: {e}");
    if e.matches(gtk::DialogError::Dismissed) || e.matches(gtk::gio::IOErrorEnum::Cancelled) {
        return;
    }
    let Some(toasts) = toasts else { return };
    let t = crate::prompts::toast("The link couldn't be opened in a browser. Copy it to open it yourself.");
    t.set_button_label(Some("Copy Link"));
    t.set_timeout(10);
    let (clip, link) = (toasts.clipboard(), uri.to_string());
    t.connect_button_clicked(move |_| clip.set_text(&link));
    toasts.add_toast(t);
}

/// The share buttons, in a row.
pub fn buttons() -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    row.set_valign(gtk::Align::Center);
    for n in &NETWORKS {
        let glyph = Glyph::new(path_data(n.svg));
        let tip = format!("Share rustytsc on {}", n.name);
        let b = gtk::Button::builder().child(&glyph).tooltip_text(&tip).valign(gtk::Align::Center).build();
        b.add_css_class("flat");
        b.add_css_class("share-button");
        // A link's hand: these open a page.
        b.set_cursor_from_name(Some("pointer"));
        b.update_property(&[gtk::accessible::Property::Label(&tip)]);
        match n.share {
            Some(f) => {
                let uri = f(&escape(if n.short { TITLE } else { TEXT }), &escape(URL));
                b.connect_clicked(move |b| open_uri(&uri, b));
            }
            None => {
                b.connect_clicked(ask_mastodon);
            }
        }
        row.append(&b);
    }
    // Once per display, not once per footer.
    crate::window::style_once(&row.display(), "button.share-button { padding: 2px 4px; min-height: 0; min-width: 0; }");
    row
}

/// Mastodon has no one site: ask for the user's server (remembered), then share there.
fn ask_mastodon(b: &gtk::Button) {
    let pop = gtk::Popover::new();
    let bx = gtk::Box::new(gtk::Orientation::Vertical, 8);
    bx.set_margin_top(8);
    bx.set_margin_bottom(8);
    bx.set_margin_start(8);
    bx.set_margin_end(8);
    let label = gtk::Label::builder().label("Your Mastodon server").xalign(0.0).build();
    label.add_css_class("heading");
    let entry = gtk::Entry::builder().placeholder_text("mastodon.social").width_chars(24).activates_default(true).build();
    if let Some(saved) = mastodon_file().and_then(|p| std::fs::read_to_string(p).ok()) {
        entry.set_text(saved.trim());
    }
    let share = gtk::Button::with_label("Share");
    share.add_css_class("suggested-action");
    share.set_sensitive(server_host(&entry.text()).is_some());
    {
        let share = share.clone();
        entry.connect_changed(move |e| share.set_sensitive(server_host(&e.text()).is_some()));
    }
    let go = {
        // Weakly: the entry and the button in the popover keep this.
        let (entry, pop) = (entry.downgrade(), pop.downgrade());
        move || {
            let (Some(entry), Some(pop)) = (entry.upgrade(), pop.upgrade()) else { return };
            let Some(host) = server_host(&entry.text()) else { return };
            if let Some(p) = mastodon_file() {
                let _ = crate::store::write_setting(&p, host.as_bytes());
            }
            let uri = format!("https://{host}/share?text={}", escape(&format!("{TEXT} {URL}")));
            open_uri(&uri, &pop);
            pop.popdown();
        }
    };
    {
        let go = go.clone();
        share.connect_clicked(move |_| go());
    }
    entry.connect_activate(move |_| go());
    bx.append(&label);
    bx.append(&entry);
    bx.append(&share);
    pop.set_child(Some(&bx));
    pop.set_parent(b);
    pop.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    crate::surfaces::hook_popovers(pop.upcast_ref());
    pop.popup();
    entry.grab_focus();
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Glyph {
        pub path: RefCell<Option<gsk::Path>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Glyph {
        const NAME: &'static str = "RustytscGlyph";
        type Type = super::Glyph;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Glyph {}

    impl WidgetImpl for Glyph {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (14, 14, -1, -1)
        }

        fn snapshot(&self, s: &gtk::Snapshot) {
            let w = self.obj();
            let Some(path) = self.path.borrow().clone() else { return };
            // The logos are drawn on a 24-unit square.
            let size = w.width().min(w.height()) as f32;
            s.save();
            s.translate(&graphene::Point::new((w.width() as f32 - size) / 2.0, (w.height() as f32 - size) / 2.0));
            s.scale(size / 24.0, size / 24.0);
            s.append_fill(&path, gsk::FillRule::Winding, &w.color());
            s.restore();
        }
    }
}

glib::wrapper! {
    /// A logo drawn from an SVG path, in the text's colour.
    pub struct Glyph(ObjectSubclass<imp::Glyph>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Glyph {
    fn new(d: &str) -> Self {
        let g: Self = glib::Object::new();
        *g.imp().path.borrow_mut() = gsk::Path::parse(d).ok();
        g.add_css_class("dim-label");
        g
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_logo_has_a_path() {
        for n in &NETWORKS {
            let d = path_data(n.svg);
            assert!(d.len() > 20 && d.starts_with('M'), "{}: {d:.30}", n.name);
        }
    }

    #[test]
    fn share_links_carry_the_page_escaped() {
        let (t, u) = (escape(TEXT), escape(URL));
        assert!(!t.contains(' ') && !u.contains(':'));
        for n in NETWORKS.iter().filter_map(|n| n.share) {
            let link = n(&t, &u);
            assert!(link.starts_with("https://") && link.contains(&u), "{link}");
        }
    }

    #[test]
    fn the_titles_fit_where_they_go() {
        // Hacker News refuses titles over 80 characters; X counts 280 with the link.
        assert!(TITLE.chars().count() <= 80, "{}", TITLE.chars().count());
        assert!(TEXT.chars().count() + 24 <= 280);
        assert!(NETWORKS.iter().any(|n| n.short && n.name == "Hacker News"));
    }

    #[test]
    fn a_mastodon_server_is_taken_from_what_people_type() {
        assert_eq!(server_host("mastodon.social").as_deref(), Some("mastodon.social"));
        assert_eq!(server_host(" https://Fosstodon.org/ ").as_deref(), Some("fosstodon.org"));
        assert_eq!(server_host("@alice@hachyderm.io").as_deref(), Some("hachyderm.io"));
        assert_eq!(server_host("localhost"), None);
        assert_eq!(server_host("evil.com/path?x"), None);
        assert_eq!(server_host(""), None);
    }
}
