//! The session's questions as dialogs: credentials ("Windows Security"), an unverified
//! certificate, consent for an untrusted `.rdp` file, an RD Gateway's terms, and errors. Text from the session
//! is shown as plain text (never markup): it came from a server or an untrusted file.
//!
//! Each dialog calls `reply` once with the answer (a cancel when it is closed).

use adw::prelude::*;
use promptproto::{AuthKind, CertDecision, CredAnswer, Secret, ToSession};
use rdpfile::trust::Redirection;

/// Present `d` over `parent` when it shows, else in a window of its own.
pub fn present(d: &adw::AlertDialog, parent: Option<&gtk::Window>) {
    match parent.filter(|w| w.is_visible()) {
        Some(w) => d.present(Some(w)),
        None => d.present(None::<&gtk::Widget>),
    }
}

/// A toast showing `text` as plain text. AdwToast reads its title as markup by default,
/// and toasts name entries, groups, files and paths, which can hold `&` or `<`.
pub fn toast(text: &str) -> adw::Toast {
    let t = adw::Toast::new(text);
    t.set_use_markup(false);
    t
}

/// `f` of the text of `e`, borrowed from the field itself: `EditableExt::text` copies
/// it into a string that is freed without being wiped, which matters for a password.
fn with_text<R>(e: &impl IsA<gtk::Editable>, f: impl FnOnce(&str) -> R) -> R {
    use gtk::glib::translate::ToGlibPtr;
    // SAFETY: gtk_editable_get_text returns the field's own buffer (never NULL), valid
    // until its text changes; it is only read here, before GTK runs again.
    let bytes = unsafe { std::ffi::CStr::from_ptr(gtk::ffi::gtk_editable_get_text(e.as_ref().to_glib_none().0)) }.to_bytes();
    // GTK keeps its text as UTF-8.
    f(std::str::from_utf8(bytes).unwrap_or(""))
}

/// The text of a password field `e`, copied once into memory that is wiped when it goes.
pub fn secret_text(e: &impl IsA<gtk::Editable>) -> zeroize::Zeroizing<String> {
    with_text(e, |t| {
        let mut s = zeroize::Zeroizing::new(String::with_capacity(t.len()));
        s.push_str(t);
        s
    })
}

/// A plain-text label that wraps and can be selected.
fn label(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_use_markup(false);
    l.set_wrap(true);
    l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    l.set_xalign(0.0);
    l.set_selectable(true);
    l
}

/// The credentials dialog. `reply` gets the answer, or `None` for a cancel.
pub fn credentials(
    id: u32,
    kind: AuthKind,
    host: &str,
    user: &str,
    retry: bool,
    remember: bool,
    reply: impl Fn(ToSession) + 'static,
) -> adw::AlertDialog {
    let target = match kind {
        AuthKind::Gateway => format!("the RD Gateway {host}"),
        AuthKind::SmartcardPin => "your smart card".to_string(),
        AuthKind::FidoPin => "your security key".to_string(),
        AuthKind::Server if host.is_empty() => "the remote computer".to_string(),
        AuthKind::Server => host.to_string(),
    };
    let mut body = if kind.is_pin() { format!("Enter the PIN for {target}.") } else { format!("These credentials will be used to connect to {target}.") };
    if retry {
        body = format!("The credentials were not accepted. Try again.\n\n{body}");
    }
    let d = adw::AlertDialog::new(Some(if kind.is_pin() { "Enter your PIN" } else { "Enter your credentials" }), Some(&body));
    d.set_body_use_markup(false);
    d.add_responses(&[("cancel", "_Cancel"), ("ok", "_OK")]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("ok"));
    d.set_close_response("cancel");

    let list = gtk::ListBox::new();
    list.add_css_class("boxed-list");
    list.set_selection_mode(gtk::SelectionMode::None);
    let user_row = adw::EntryRow::builder().title("User name").text(user).build();
    if !kind.is_pin() {
        list.append(&user_row);
    }
    let pass_row = adw::PasswordEntryRow::builder().title(if kind.is_pin() { "PIN" } else { "Password" }).build();
    list.append(&pass_row);
    let bx = gtk::Box::new(gtk::Orientation::Vertical, 12);
    bx.append(&list);
    let keep = gtk::CheckButton::with_label("Remember me");
    if remember {
        bx.append(&keep);
    }
    d.set_extra_child(Some(&bx));
    // Enter answers OK; focus starts in the password field when a user is known.
    pass_row.set_activates_default(true);
    user_row.set_activates_default(true);
    if kind.is_pin() || !user.is_empty() {
        d.set_focus(Some(&pass_row));
    } else {
        d.set_focus(Some(&user_row));
    }
    d.connect_response(None, move |_, resp| {
        let answer = (resp == "ok").then(|| CredAnswer {
            user: if kind.is_pin() { String::new() } else { user_row.text().trim().to_string() },
            password: Secret(secret_text(&pass_row)),
            remember: remember && keep.is_active(),
        });
        pass_row.set_text("");
        reply(ToSession::Credentials { id, answer });
    });
    d
}

/// The certificate dialog, as mstsc's: what is wrong, the certificate, and "Don't ask me
/// again for connections to this computer" when it may be remembered.
#[allow(clippy::too_many_arguments)]
pub fn certificate(
    id: u32,
    host: &str,
    port: u16,
    gateway: bool,
    subject: &str,
    issuer: &str,
    fingerprint: &str,
    previous: &str,
    changed: bool,
    mismatch: bool,
    allow_always: bool,
    reply: impl Fn(ToSession) + 'static,
) -> adw::AlertDialog {
    let what = if gateway { "RD Gateway" } else { "remote computer" };
    let mut body = format!("The identity of the {what} {host}:{port} cannot be verified. Do you want to connect anyway?");
    if changed {
        body.push_str("\n\nWARNING: its certificate changed since the last connection. Someone may be pretending to be this computer.");
    }
    if mismatch {
        body.push_str("\n\nThe certificate's name does not match the computer's name.");
    }
    let d = adw::AlertDialog::new(Some("Unverified certificate"), Some(&body));
    d.set_body_use_markup(false);
    d.add_responses(&[("no", "_No"), ("yes", "_Yes")]);
    d.set_response_appearance("yes", if changed { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested });
    d.set_default_response(Some("no"));
    d.set_close_response("no");
    let mut details = format!("Subject: {subject}\nIssuer: {issuer}");
    if !fingerprint.is_empty() {
        details.push_str(&format!("\nSHA-256: {fingerprint}"));
    }
    if changed && !previous.is_empty() {
        details.push_str(&format!("\nPrevious SHA-256: {previous}"));
    }
    let bx = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let l = label(&details);
    l.add_css_class("monospace");
    l.add_css_class("caption");
    bx.append(&l);
    let keep = gtk::CheckButton::with_label("Don't ask me again for connections to this computer");
    if allow_always {
        bx.append(&keep);
    }
    d.set_extra_child(Some(&bx));
    d.connect_response(None, move |_, resp| {
        let decision = match resp {
            "yes" if allow_always && keep.is_active() => CertDecision::Always,
            "yes" => CertDecision::Once,
            _ => CertDecision::Reject,
        };
        reply(ToSession::Certificate { id, decision });
    });
    d
}

/// The consent dialog for an untrusted file: what the session says about it, a switch
/// per redirection it asks for (off unless `--allow`ed), and mstsc's "Don't ask me again
/// for connections to this computer".
#[allow(clippy::too_many_arguments)]
pub fn consent(
    id: u32,
    heading: &str,
    summary: &str,
    host: &str,
    requested: &[String],
    preset: &[String],
    remember: bool,
    reply: impl Fn(ToSession) + 'static,
) -> adw::AlertDialog {
    let title = if host.is_empty() { "Connect with this file?".to_string() } else { format!("Connect to {host}?") };
    let d = adw::AlertDialog::new(Some(&title), Some(heading));
    d.set_body_use_markup(false);
    d.add_responses(&[("cancel", "_Cancel"), ("connect", "C_onnect")]);
    d.set_response_appearance("connect", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    let bx = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let s = label(summary);
    s.add_css_class("caption");
    bx.append(&s);
    let mut switches = Vec::new();
    if !requested.is_empty() {
        let group = adw::PreferencesGroup::builder()
            .title("Allow the remote computer to access")
            .description("These stay off unless you switch them on.")
            .build();
        for name in requested {
            let shown = Redirection::from_name(name).map_or_else(|| name.clone(), |r| r.label().to_string());
            let row = adw::SwitchRow::builder().title(shown.as_str()).active(preset.contains(name)).build();
            row.set_title_selectable(false);
            group.add(&row);
            switches.push((name.clone(), row));
        }
        bx.append(&group);
    }
    let keep = gtk::CheckButton::with_label("Don't ask me again for connections to this computer");
    if remember {
        bx.append(&keep);
    }
    d.set_extra_child(Some(&bx));
    d.connect_response(None, move |_, resp| {
        let allowed = (resp == "connect").then(|| switches.iter().filter(|(_, r)| r.is_active()).map(|(n, _)| n.clone()).collect());
        reply(ToSession::Consent { id, allowed, remember: remember && keep.is_active() && resp == "connect" });
    });
    d
}

/// An RD Gateway's terms of use or service message. With `ask` the user agrees or
/// declines (`reply` gets the answer); otherwise it is only shown, and nothing is sent.
pub fn gateway(id: u32, consent: bool, text: &str, ask: bool, reply: impl Fn(ToSession) + 'static) -> adw::AlertDialog {
    let (heading, body) = match (consent, ask) {
        (_, true) => ("RD Gateway terms of use", "The RD Gateway asks you to agree to these terms before it connects."),
        (true, false) => ("RD Gateway terms of use", "The RD Gateway shows these terms."),
        (false, false) => ("RD Gateway message", "The RD Gateway sends this message."),
    };
    let d = adw::AlertDialog::new(Some(heading), Some(body));
    d.set_body_use_markup(false);
    if ask {
        d.add_responses(&[("decline", "_Decline"), ("accept", "I _Agree")]);
        d.set_response_appearance("accept", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("decline"));
        d.set_close_response("decline");
    } else {
        d.add_response("ok", "_OK");
        d.set_default_response(Some("ok"));
        d.set_close_response("ok");
    }
    let l = label(text);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(360)
        .child(&l)
        .build();
    d.set_extra_child(Some(&scroll));
    d.connect_response(None, move |_, resp| {
        if ask {
            reply(ToSession::Gateway { id, accepted: resp == "accept" });
        }
    });
    d
}

/// An error, as mstsc shows when a connection fails. `log`: offer to open the session's
/// log. `done` runs once it is closed.
pub fn error(message: &str, log: Option<std::path::PathBuf>, done: impl Fn() + 'static) -> adw::AlertDialog {
    let d = adw::AlertDialog::new(Some("Remote Desktop Connection"), Some(message));
    d.set_body_use_markup(false);
    if log.is_some() {
        d.add_response("log", "Show _Log");
    }
    d.add_response("ok", "_OK");
    d.set_default_response(Some("ok"));
    d.set_close_response("ok");
    d.connect_response(None, move |_, resp| {
        if let (Some(p), "log") = (&log, resp) {
            let uri = gtk::gio::File::for_path(p).uri();
            if let Err(e) = gtk::gio::AppInfo::launch_default_for_uri(&uri, None::<&gtk::gio::AppLaunchContext>) {
                eprintln!("rustytsc: couldn't open {}: {e}", p.display());
            }
        }
        done();
    });
    d
}

/// Ask for the connections directory's password. `answer` gets it, or `None` for a
/// cancel.
pub fn directory_password(wrong: bool, locked: bool, answer: impl FnOnce(Option<zeroize::Zeroizing<String>>) + 'static) -> adw::AlertDialog {
    let body = if wrong {
        "That password is wrong. Try again."
    } else if locked {
        "Your connections directory was locked. Type its password to open it again."
    } else {
        "The desktop keyring doesn't open your connections directory, so it needs its password."
    };
    let d = adw::AlertDialog::new(Some("Connections directory password"), Some(body));
    d.set_body_use_markup(false);
    d.add_responses(&[("cancel", "_Cancel"), ("ok", "_Open")]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("ok"));
    d.set_close_response("cancel");
    let list = gtk::ListBox::new();
    list.add_css_class("boxed-list");
    list.set_selection_mode(gtk::SelectionMode::None);
    let pass_row = adw::PasswordEntryRow::builder().title("Password").build();
    pass_row.set_activates_default(true);
    list.append(&pass_row);
    d.set_extra_child(Some(&list));
    d.set_focus(Some(&pass_row));
    let answer = std::cell::RefCell::new(Some(answer));
    d.connect_response(None, move |_, resp| {
        let pw = (resp == "ok").then(|| secret_text(&pass_row));
        pass_row.set_text("");
        if let Some(a) = answer.borrow_mut().take() {
            a(pw);
        }
    });
    d
}

/// Ask for a new directory password (typed twice) when the keyring can't hold its key.
/// `answer` gets it, or `None` for a cancel.
pub fn new_directory_password(why: &str, answer: impl FnOnce(Option<zeroize::Zeroizing<String>>) + 'static) -> adw::AlertDialog {
    new_password(
        "A password for your connections",
        &format!("The desktop keyring can't keep the key to your connections directory ({why}), so it needs a password. You will type it each time rustytsc opens the directory."),
        "_Create",
        answer,
    )
}

/// The password of an exported directory file (`name`): `wrong` after a failed try. The
/// dialog (its "ok" response imports) and its entry, to read once answered and clear.
pub fn file_password(name: &str, wrong: bool) -> (adw::AlertDialog, adw::PasswordEntryRow) {
    let body = if wrong { format!("That password doesn't open {name}. Try again.") } else { format!("{name} is protected by a password: the one chosen when it was exported.") };
    let d = adw::AlertDialog::new(Some("Password of the exported connections"), Some(&body));
    d.set_body_use_markup(false);
    d.add_responses(&[("cancel", "_Skip"), ("ok", "_Import")]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("ok"));
    d.set_close_response("cancel");
    let list = gtk::ListBox::new();
    list.add_css_class("boxed-list");
    list.set_selection_mode(gtk::SelectionMode::None);
    let pass_row = adw::PasswordEntryRow::builder().title("Password").build();
    pass_row.set_activates_default(true);
    list.append(&pass_row);
    d.set_extra_child(Some(&list));
    d.set_focus(Some(&pass_row));
    (d, pass_row)
}

/// Whether `a` and `b` hold the same password, not empty.
fn same_password(a: &impl IsA<gtk::Editable>, b: &impl IsA<gtk::Editable>) -> bool {
    with_text(a, |a| with_text(b, |b| !a.is_empty() && a == b))
}

/// Ask for a new password, typed twice (`heading`, `body`, the OK button's label).
/// `answer` gets it, or `None` for a cancel.
pub fn new_password(heading: &str, body: &str, ok: &str, answer: impl FnOnce(Option<zeroize::Zeroizing<String>>) + 'static) -> adw::AlertDialog {
    let d = adw::AlertDialog::new(Some(heading), Some(body));
    d.set_body_use_markup(false);
    d.add_responses(&[("cancel", "_Cancel"), ("ok", ok)]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("ok"));
    d.set_close_response("cancel");
    d.set_response_enabled("ok", false);
    let list = gtk::ListBox::new();
    list.add_css_class("boxed-list");
    list.set_selection_mode(gtk::SelectionMode::None);
    let a = adw::PasswordEntryRow::builder().title("Password").build();
    let b = adw::PasswordEntryRow::builder().title("Again").build();
    b.set_activates_default(true);
    list.append(&a);
    list.append(&b);
    d.set_extra_child(Some(&list));
    d.set_focus(Some(&a));
    {
        // Held weakly: the rows are inside the dialog, so strong references here would
        // keep the dialog and its rows alive after it closes.
        let (d2, a2, b2) = (d.downgrade(), a.downgrade(), b.downgrade());
        // Compared where GTK keeps them, without copies.
        let check = move || {
            if let (Some(d), Some(a), Some(b)) = (d2.upgrade(), a2.upgrade(), b2.upgrade()) {
                d.set_response_enabled("ok", same_password(&a, &b));
            }
        };
        let c2 = check.clone();
        a.connect_changed(move |_| check());
        b.connect_changed(move |_| c2());
    }
    let answer = std::cell::RefCell::new(Some(answer));
    d.connect_response(None, move |_, resp| {
        let pw = (resp == "ok" && same_password(&a, &b)).then(|| secret_text(&a));
        a.set_text("");
        b.set_text("");
        if let Some(f) = answer.borrow_mut().take() {
            f(pw);
        }
    });
    d
}
