//! mstsc's connection dialog: the computer and user name, Connect, and Show Options
//! for the tabs (General, Display, Local Resources, Experience, Advanced), built from
//! [`crate::model::TABS`]. Settings are edited straight into the `.rdp` file, which
//! Save and Save As write back with everything the dialog doesn't show.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gio, glib};
use rdpfile::RdpFile;

use crate::app::Launcher;
use crate::model::{self, Field, Kind, Value};
use crate::spawn::Launch;
use crate::store::{self, Recent};

/// The settings being edited.
struct Doc {
    file: RdpFile,
    /// The file they came from (`None`: Default.rdp, or nothing yet).
    path: Option<PathBuf>,
    /// Applied as written when connecting: Default.rdp or a file rustytsc saved, and
    /// nobody changed since. Otherwise the session asks first, as for any file.
    trusted: bool,
}

/// A settings row and how to set it without echoing the change back.
enum Row {
    Switch(adw::SwitchRow),
    Combo(adw::ComboRow),
    Entry(adw::EntryRow),
}

/// The dialog.
pub struct Dialog {
    win: adw::ApplicationWindow,
    doc: RefCell<Doc>,
    rows: RefCell<Vec<(Field, Row)>>,
    computer: adw::EntryRow,
    user: adw::EntryRow,
    file_row: adw::ActionRow,
    recent_list: gtk::ListBox,
    recent: RefCell<Recent>,
    /// Set while rows are filled from the file, so their change handlers stay quiet.
    loading: Cell<bool>,
    /// The user typed a user name (so picking a computer doesn't replace it).
    user_typed: Cell<bool>,
    /// Switches from the command line, for every connection made here.
    switches: Vec<String>,
    launcher: Weak<Launcher>,
    toasts: adw::ToastOverlay,
    next_temp: Cell<u32>,
}

/// The `.rdp` filter for file dialogs.
fn rdp_filters() -> (gio::ListStore, gtk::FileFilter) {
    let f = gtk::FileFilter::new();
    f.set_name(Some("Remote Desktop files (*.rdp)"));
    f.add_pattern("*.rdp");
    f.add_pattern("*.RDP");
    f.add_mime_type("application/x-rdp");
    let all = gtk::FileFilter::new();
    all.set_name(Some("All files"));
    all.add_pattern("*");
    let store = gio::ListStore::new::<gtk::FileFilter>();
    store.append(&f);
    store.append(&all);
    (store, f)
}

/// On WSL, WSLg matches a window to its desktop entry by the entry's last name part only
/// (see `promptproto::app_id`), so the window says `rustytsc` there.
pub fn fix_app_id(win: &gtk::Window) {
    if !promptproto::is_wsl() {
        return;
    }
    win.connect_realize(|w| {
        if let Some(t) = w.surface().and_then(|s| s.downcast::<gdk_wayland::WaylandToplevel>().ok()) {
            t.set_application_id(promptproto::app_id());
        }
    });
}

impl Dialog {
    /// Build the dialog for `file` (else Default.rdp).
    pub fn new(launcher: &Rc<Launcher>, file: Option<PathBuf>, switches: Vec<String>) -> Rc<Self> {
        let win = adw::ApplicationWindow::builder().application(&launcher.app).title("Remote Desktop Connection").default_width(560).resizable(true).build();
        fix_app_id(win.upcast_ref());
        let toasts = adw::ToastOverlay::new();
        let computer = adw::EntryRow::builder().title("Computer").build();
        computer.set_activates_default(true);
        let user = adw::EntryRow::builder().title("User name").build();
        user.set_activates_default(true);
        let recent_list = gtk::ListBox::new();
        recent_list.set_selection_mode(gtk::SelectionMode::None);
        recent_list.add_css_class("navigation-sidebar");
        let file_row = adw::ActionRow::builder().title("Connection settings").build();
        let d = Rc::new(Self {
            win,
            doc: RefCell::new(Doc { file: RdpFile::new(), path: None, trusted: true }),
            rows: RefCell::new(Vec::new()),
            computer,
            user,
            file_row,
            recent_list,
            recent: RefCell::new(Recent::load()),
            loading: Cell::new(false),
            user_typed: Cell::new(false),
            switches,
            launcher: Rc::downgrade(launcher),
            toasts,
            next_temp: Cell::new(1),
        });
        d.build();
        match file {
            Some(p) => d.open(&p),
            None => d.load_default(),
        }
        d
    }

    pub fn window(&self) -> gtk::Window {
        self.win.clone().upcast()
    }

    fn toast(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::new(text));
    }

    fn build(self: &Rc<Self>) {
        let header = adw::HeaderBar::new();
        // The menu: Open, Save, Save As.
        let menu = gio::Menu::new();
        menu.append(Some("_Open…"), Some("win.open"));
        menu.append(Some("_Save"), Some("win.save"));
        menu.append(Some("Save _As…"), Some("win.save-as"));
        let menu_button = gtk::MenuButton::builder().icon_name("open-menu-symbolic").menu_model(&menu).tooltip_text("Connection settings").build();
        header.pack_end(&menu_button);
        for (name, f) in [("open", Self::ask_open as fn(&Rc<Self>)), ("save", Self::save), ("save-as", Self::ask_save_as)] {
            let a = gio::SimpleAction::new(name, None);
            let me = Rc::downgrade(self);
            a.connect_activate(move |_, _| {
                if let Some(d) = me.upgrade() {
                    f(&d);
                }
            });
            self.win.add_action(&a);
        }

        // The compact part: computer (with the recent ones) and user name.
        let recent_button = gtk::MenuButton::builder().icon_name("document-open-recent-symbolic").tooltip_text("Recent computers").valign(gtk::Align::Center).build();
        recent_button.add_css_class("flat");
        let pop = gtk::Popover::new();
        pop.set_child(Some(&self.recent_list));
        recent_button.set_popover(Some(&pop));
        self.computer.add_suffix(&recent_button);
        {
            let me = Rc::downgrade(self);
            let pop = pop.clone();
            self.recent_list.connect_row_activated(move |_, row| {
                if let (Some(d), Some(host)) = (me.upgrade(), row.widget_name().strip_prefix("recent:")) {
                    d.computer.set_text(host);
                    pop.popdown();
                }
            });
        }
        let compact = adw::PreferencesGroup::new();
        compact.add(&self.computer);
        compact.add(&self.user);
        {
            let me = Rc::downgrade(self);
            self.computer.connect_changed(move |e| {
                let Some(d) = me.upgrade() else { return };
                if d.loading.get() {
                    return;
                }
                d.edit(|f| model::COMPUTER.kind.set(f, &Value::Text(e.text().to_string())));
                // mstsc's username hint: the user last used for this computer.
                if !d.user_typed.get() {
                    if let Some(u) = d.recent.borrow().user_for(&e.text()).map(str::to_string) {
                        d.loading.set(true);
                        d.user.set_text(&u);
                        d.loading.set(false);
                        d.edit(|f| model::USER.kind.set(f, &Value::Text(u.clone())));
                    }
                }
            });
        }
        {
            let me = Rc::downgrade(self);
            self.user.connect_changed(move |e| {
                let Some(d) = me.upgrade() else { return };
                if d.loading.get() {
                    return;
                }
                d.user_typed.set(true);
                d.edit(|f| model::USER.kind.set(f, &Value::Text(e.text().to_string())));
            });
        }

        // The tabs.
        let stack = adw::ViewStack::new();
        stack.set_vhomogeneous(true);
        for tab in model::TABS {
            let page = adw::PreferencesPage::new();
            for g in tab.groups {
                let fields: Vec<&Field> = g.fields.iter().filter(|f| f.id != model::COMPUTER.id && f.id != model::USER.id).collect();
                if fields.is_empty() {
                    continue;
                }
                let group = adw::PreferencesGroup::builder().title(g.title).build();
                for f in fields {
                    group.add(&self.row(f));
                }
                page.add(&group);
            }
            if tab.id == "general" {
                let group = adw::PreferencesGroup::builder().title("Connection settings").build();
                let bx = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                bx.set_valign(gtk::Align::Center);
                for (label, action) in [("_Save", "win.save"), ("Save _As…", "win.save-as"), ("_Open…", "win.open")] {
                    let b = gtk::Button::with_mnemonic(label);
                    b.set_action_name(Some(action));
                    bx.append(&b);
                }
                self.file_row.add_suffix(&bx);
                group.add(&self.file_row);
                page.add(&group);
            }
            stack.add_titled_with_icon(&page, Some(tab.id), tab.title, tab.icon);
        }
        let switcher = adw::ViewSwitcher::builder().stack(&stack).policy(adw::ViewSwitcherPolicy::Wide).build();
        let options = gtk::Box::new(gtk::Orientation::Vertical, 6);
        options.append(&switcher);
        stack.set_size_request(-1, 380);
        options.append(&stack);
        let revealer = gtk::Revealer::builder().child(&options).reveal_child(false).transition_type(gtk::RevealerTransitionType::SlideDown).build();

        // The buttons: Show Options, Connect.
        let show = gtk::ToggleButton::with_mnemonic("Show _Options");
        show.add_css_class("flat");
        {
            let revealer = revealer.clone();
            let win = self.win.clone();
            show.connect_toggled(move |b| {
                revealer.set_reveal_child(b.is_active());
                b.set_label(if b.is_active() { "Hide _Options" } else { "Show _Options" });
                if !b.is_active() {
                    // Shrink back to the compact size.
                    win.set_default_size(560, -1);
                }
            });
        }
        let connect = gtk::Button::with_mnemonic("Co_nnect");
        connect.add_css_class("suggested-action");
        connect.add_css_class("pill");
        {
            let me = Rc::downgrade(self);
            connect.connect_clicked(move |_| {
                if let Some(d) = me.upgrade() {
                    d.connect();
                }
            });
        }
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        buttons.append(&show);
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        buttons.append(&spacer);
        buttons.append(&connect);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
        content.set_margin_top(12);
        content.set_margin_bottom(18);
        content.set_margin_start(18);
        content.set_margin_end(18);
        content.append(&compact);
        content.append(&revealer);
        content.append(&buttons);
        self.toasts.set_child(Some(&content));
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&self.toasts));
        self.win.set_content(Some(&view));
        self.win.set_default_widget(Some(&connect));
    }

    /// The row for one setting, wired to the file.
    fn row(self: &Rc<Self>, f: &Field) -> gtk::Widget {
        let field = *f;
        let me = Rc::downgrade(self);
        let changed = move |v: Value| {
            let Some(d) = me.upgrade() else { return };
            if d.loading.get() {
                return;
            }
            d.edit(|file| field.kind.set(file, &v));
            // A speed preset sets other switches; a size may add a choice.
            if matches!(field.kind, Kind::Speed | Kind::Size) {
                d.refresh();
            }
        };
        let (row, widget): (Row, gtk::Widget) = match f.kind {
            Kind::Flag { .. } | Kind::Devices { .. } => {
                let r = adw::SwitchRow::builder().title(f.label).build();
                r.connect_active_notify(move |r| changed(Value::Bool(r.is_active())));
                (Row::Switch(r.clone()), r.upcast())
            }
            Kind::Choice { .. } | Kind::Size | Kind::Speed => {
                let r = adw::ComboRow::builder().title(f.label).build();
                r.connect_selected_notify(move |r| changed(Value::Index(r.selected() as usize)));
                (Row::Combo(r.clone()), r.upcast())
            }
            Kind::Text { .. } => {
                let r = adw::EntryRow::builder().title(f.label).build();
                r.connect_changed(move |r| changed(Value::Text(r.text().to_string())));
                (Row::Entry(r.clone()), r.upcast())
            }
        };
        if !f.subtitle.is_empty() {
            if let Some(r) = widget.downcast_ref::<adw::ActionRow>() {
                r.set_subtitle(f.subtitle);
            }
        }
        self.rows.borrow_mut().push((*f, row));
        widget
    }

    /// Change the file through `f`. A signed file loses its signature once edited.
    fn edit(&self, f: impl FnOnce(&mut RdpFile)) {
        let mut doc = self.doc.borrow_mut();
        let before = doc.file.to_text();
        f(&mut doc.file);
        if doc.file.to_text() != before && doc.file.get("signature").is_some() {
            model::unsign(&mut doc.file);
        }
    }

    /// Fill every row from the file.
    fn refresh(&self) {
        self.loading.set(true);
        let doc = self.doc.borrow();
        let f = &doc.file;
        for (field, row) in self.rows.borrow().iter() {
            match (row, field.kind.get(f)) {
                (Row::Switch(r), Value::Bool(b)) => r.set_active(b),
                (Row::Combo(r), Value::Index(i)) => {
                    let opts = field.kind.options(f);
                    let refs: Vec<&str> = opts.iter().map(String::as_str).collect();
                    r.set_model(Some(&gtk::StringList::new(&refs)));
                    r.set_selected(i as u32);
                }
                (Row::Entry(r), Value::Text(t)) if r.text() != t => r.set_text(&t),
                _ => {}
            }
        }
        for (row, field) in [(&self.computer, model::COMPUTER), (&self.user, model::USER)] {
            if let Value::Text(t) = field.kind.get(f) {
                if row.text() != t {
                    row.set_text(&t);
                }
            }
        }
        let shown = match &doc.path {
            Some(p) => p.display().to_string(),
            None => "Default.rdp".into(),
        };
        self.file_row.set_subtitle(&glib::markup_escape_text(&shown));
        drop(doc);
        self.fill_recent();
        self.loading.set(false);
    }

    fn fill_recent(&self) {
        while let Some(c) = self.recent_list.first_child() {
            self.recent_list.remove(&c);
        }
        for (host, user) in &self.recent.borrow().0 {
            let l = gtk::Label::new(Some(&if user.is_empty() { host.clone() } else { format!("{host}  ({user})") }));
            l.set_xalign(0.0);
            let row = gtk::ListBoxRow::new();
            row.set_child(Some(&l));
            row.set_widget_name(&format!("recent:{host}"));
            self.recent_list.append(&row);
        }
        if self.recent.borrow().0.is_empty() {
            let l = gtk::Label::new(Some("No recent computers"));
            l.add_css_class("dim-label");
            self.recent_list.append(&l);
        }
    }

    /// Start with Default.rdp (mstsc's last settings), or mstsc's defaults.
    fn load_default(&self) {
        let path = store::default_rdp();
        let doc = match path.as_ref().filter(|p| p.exists()) {
            Some(p) => match RdpFile::read(p) {
                Ok(file) => Doc { file, path: None, trusted: store::is_trusted(p) },
                Err(e) => {
                    eprintln!("rustytsc: {}: {e}; starting from mstsc's defaults", p.display());
                    Doc { file: RdpFile::new(), path: None, trusted: true }
                }
            },
            None => Doc { file: RdpFile::new(), path: None, trusted: true },
        };
        *self.doc.borrow_mut() = doc;
        self.user_typed.set(false);
        self.refresh();
    }

    /// Open a file into the dialog.
    pub fn open(&self, path: &std::path::Path) {
        let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        match RdpFile::read(&abs) {
            Ok(file) => {
                let trusted = store::is_trusted(&abs);
                *self.doc.borrow_mut() = Doc { file, path: Some(abs), trusted };
                self.user_typed.set(true);
                self.refresh();
            }
            Err(e) => self.toast(&format!("Couldn't open {}: {e}", path.display())),
        }
    }

    fn ask_open(self: &Rc<Self>) {
        let (filters, rdp) = rdp_filters();
        let fd = gtk::FileDialog::builder().title("Open").modal(true).filters(&filters).default_filter(&rdp).build();
        let me = Rc::downgrade(self);
        fd.open(Some(&self.win), gio::Cancellable::NONE, move |res| {
            if let (Some(d), Ok(f)) = (me.upgrade(), res) {
                if let Some(p) = f.path() {
                    d.open(&p);
                }
            }
        });
    }

    /// Write the settings to `path` and remember it as one rustytsc saved.
    fn save_to(&self, path: PathBuf) {
        let bytes = self.doc.borrow().file.to_bytes();
        match store::save_rdp(&path, &bytes) {
            Ok(()) => {
                let abs = std::fs::canonicalize(&path).unwrap_or(path);
                let mut doc = self.doc.borrow_mut();
                doc.trusted = true;
                self.toast(&format!("Saved {}", abs.display()));
                doc.path = Some(abs);
                drop(doc);
                self.refresh();
            }
            Err(e) => self.toast(&format!("Couldn't save: {e}")),
        }
    }

    fn save(self: &Rc<Self>) {
        let path = self.doc.borrow().path.clone();
        match path {
            Some(p) => self.save_to(p),
            None => self.ask_save_as(),
        }
    }

    fn ask_save_as(self: &Rc<Self>) {
        let (filters, rdp) = rdp_filters();
        let name = model::computer(&self.doc.borrow().file).map_or_else(|| "Connection.rdp".to_string(), |h| format!("{}.rdp", h.replace([':', '/', '\\'], "_")));
        let fd = gtk::FileDialog::builder().title("Save As").modal(true).filters(&filters).default_filter(&rdp).initial_name(name).build();
        let me = Rc::downgrade(self);
        fd.save(Some(&self.win), gio::Cancellable::NONE, move |res| {
            if let (Some(d), Ok(f)) = (me.upgrade(), res) {
                if let Some(p) = f.path() {
                    d.save_to(p);
                }
            }
        });
    }

    /// Connect with the settings as they are: save them as Default.rdp (when that's where
    /// they came from), add the computer to the recent ones, start a session on a copy,
    /// and step aside.
    fn connect(self: &Rc<Self>) {
        let Some(launcher) = self.launcher.upgrade() else { return };
        let (host, bytes, trusted, from_default) = {
            let doc = self.doc.borrow();
            (model::computer(&doc.file), doc.file.to_bytes(), doc.trusted, doc.path.is_none())
        };
        let Some(host) = host else {
            self.toast("Enter the name of the remote computer.");
            self.computer.grab_focus();
            return;
        };
        if from_default {
            if let Some(p) = store::default_rdp() {
                match store::save_rdp(&p, &bytes) {
                    Ok(()) => self.doc.borrow_mut().trusted = trusted,
                    Err(e) => eprintln!("rustytsc: couldn't save Default.rdp: {e}"),
                }
            }
        }
        {
            let mut r = self.recent.borrow_mut();
            r.push(&host, &self.user.text());
            if let Err(e) = r.save() {
                eprintln!("rustytsc: couldn't save the recent computers: {e}");
            }
        }
        let n = self.next_temp.get();
        self.next_temp.set(n + 1);
        let Some(temp) = store::runtime_dir().map(|d| d.join(format!("connect-{}-{n}.rdp", std::process::id()))) else {
            self.toast("No folder to write the connection file to.");
            return;
        };
        if let Err(e) = store::write_private(&temp, &bytes) {
            self.toast(&format!("Couldn't write the connection file: {e}"));
            return;
        }
        let launch = Launch { file: Some(temp.clone()), trusted, switches: self.switches.clone() };
        if launcher.start(launch, &host, Some(temp), true) {
            self.win.set_visible(false);
        }
        self.fill_recent();
    }
}
