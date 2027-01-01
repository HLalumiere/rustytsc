//! The session's questions as dialogs: credentials ("Windows Security"), an unverified
//! certificate or key, consent for an untrusted `.rdp` file, an RD Gateway's terms, and errors. Text from the session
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
    // Up to libadwaita 1.6 (Ubuntu 24.04), a question in a window of its own says nothing
    // when that is closed, by Escape too: what asked would wait for good.
    if (adw::major_version(), adw::minor_version()) < (1, 8) {
        closed_is_answered(d, parent);
    }
}

/// Closing the window that `d` has to itself (not `parent`) without an answer gives its
/// close response, unless libadwaita does.
fn closed_is_answered(d: &adw::AlertDialog, parent: Option<&gtk::Window>) {
    use gtk::glib;
    let Some(own) = d.root().and_downcast::<gtk::Window>().filter(|w| Some(w) != parent) else { return };
    let answered = std::rc::Rc::new(std::cell::Cell::new(false));
    let a = answered.clone();
    d.connect_response(None, move |_, _| a.set(true));
    let d = d.downgrade();
    own.connect_close_request(move |_| {
        if let Some(d) = d.upgrade() {
            // A button closes the window first and answers then.
            let a = answered.clone();
            glib::idle_add_local_once(move || {
                if !a.get() {
                    let r = d.close_response();
                    d.emit_by_name_with_details::<()>("response", glib::Quark::from_str(&r), &[&r]);
                }
            });
        }
        glib::Propagation::Proceed
    });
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

/// A line with the yellow security sign before it.
fn warning(text: &str) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let sign = gtk::Image::from_icon_name("dialog-warning-symbolic");
    sign.add_css_class("warning");
    sign.set_valign(gtk::Align::Start);
    row.append(&sign);
    let l = label(text);
    l.set_hexpand(true);
    row.append(&l);
    row
}

/// The credentials dialog's words: its title and its body. `also_for`: the remote
/// computer that gets the gateway's credentials too.
fn credentials_text(kind: AuthKind, host: &str, also_for: Option<&str>, retry: bool) -> (&'static str, String) {
    let target = match kind {
        AuthKind::Gateway => match also_for {
            Some(computer) => format!("the RD Gateway {host} and to the remote computer {computer}"),
            None => format!("the RD Gateway {host}"),
        },
        AuthKind::SmartcardPin => "your smart card".to_string(),
        AuthKind::FidoPin => "your security key".to_string(),
        AuthKind::Server | AuthKind::Password if host.is_empty() => "the remote computer".to_string(),
        AuthKind::Server | AuthKind::Password => host.to_string(),
    };
    let (title, body, refused) = match kind {
        k if k.is_pin() => ("Enter your PIN", format!("Enter the PIN for {target}."), "The PIN was not accepted."),
        AuthKind::Password => ("Enter the password", format!("This password will be used to connect to {target}."), "The password was not accepted."),
        _ => ("Enter your credentials", format!("These credentials will be used to connect to {target}."), "The credentials were not accepted."),
    };
    (title, if retry { format!("{refused} Try again.\n\n{body}") } else { body })
}

/// What the dialogs say of a session that won't be encrypted.
pub(crate) const NOT_ENCRYPTED: &str = "This connection is not encrypted. What you see and type can be read, and changed, by others on the network.";

/// And of one that is encrypted with a server nobody checked.
const NOT_CHECKED: &str = "This connection is encrypted, but the server doesn't show who it is. Someone on the network who takes its place can read, and change, what you see and type.";

/// The credentials dialog. `reply` gets the answer, or `None` for a cancel. `privacy`:
/// the session won't be encrypted, or will be with a server nobody checked, which is
/// said above the fields. `redirected`: they are for a computer a server redirected to,
/// which is said too. `also_for`: as [`credentials_text`] has it.
#[allow(clippy::too_many_arguments)]
pub fn credentials(
    id: u32,
    kind: AuthKind,
    host: &str,
    also_for: Option<&str>,
    user: &str,
    retry: bool,
    remember: bool,
    privacy: promptproto::Privacy,
    redirected: Option<&promptproto::Redirected>,
    reply: impl Fn(ToSession) + 'static,
) -> adw::AlertDialog {
    let (title, body) = credentials_text(kind, host, also_for, retry);
    let body = redirected.map_or_else(|| body.clone(), |r| format!("{body}\n\n{}", r.text()));
    let d = adw::AlertDialog::new(Some(title), Some(&body));
    d.set_body_use_markup(false);
    d.add_responses(&[("cancel", "_Cancel"), ("ok", "_OK")]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("ok"));
    d.set_close_response("cancel");

    let list = gtk::ListBox::new();
    list.add_css_class("boxed-list");
    list.set_selection_mode(gtk::SelectionMode::None);
    let user_row = adw::EntryRow::builder().title("User name").text(user).build();
    if kind.has_user() {
        list.append(&user_row);
    }
    let pass_row = adw::PasswordEntryRow::builder().title(if kind.is_pin() { "PIN" } else { "Password" }).build();
    list.append(&pass_row);
    let bx = gtk::Box::new(gtk::Orientation::Vertical, 12);
    match privacy {
        promptproto::Privacy::Plain => bx.append(&warning(NOT_ENCRYPTED)),
        promptproto::Privacy::Unchecked => bx.append(&warning(NOT_CHECKED)),
        promptproto::Privacy::Private => {}
    }
    bx.append(&list);
    let keep = gtk::CheckButton::with_label("Remember me");
    if remember {
        bx.append(&keep);
    }
    d.set_extra_child(Some(&bx));
    // Enter answers OK; focus starts in the password field when a user is known. With no
    // password there is nothing to answer (the session takes it for a cancel): OK waits
    // for one, and Enter in the user name goes on to it.
    pass_row.set_activates_default(true);
    user_row.set_activates_default(true);
    d.set_response_enabled("ok", false);
    {
        let d = d.downgrade();
        pass_row.connect_changed(move |p| {
            if let Some(d) = d.upgrade() {
                d.set_response_enabled("ok", with_text(p, |t| !t.is_empty()));
            }
        });
        let p = pass_row.downgrade();
        user_row.connect_entry_activated(move |_| {
            if let Some(p) = p.upgrade().filter(|p| with_text(p, str::is_empty)) {
                p.grab_focus();
            }
        });
    }
    if !kind.has_user() || !user.is_empty() {
        d.set_focus(Some(&pass_row));
    } else {
        d.set_focus(Some(&user_row));
    }
    d.connect_response(None, move |_, resp| {
        let answer = (resp == "ok").then(|| CredAnswer {
            user: if kind.has_user() { user_row.text().trim().to_string() } else { String::new() },
            password: Secret(secret_text(&pass_row)),
            remember: remember && keep.is_active(),
            always: false,
        });
        pass_row.set_text("");
        reply(ToSession::Credentials { id, answer });
    });
    d
}

/// A question of the SSH tunnel's through `jump`, in ssh's own words: a password, a
/// passphrase or a code to type, or (`choice`) whether to go on.
pub fn ssh(id: u32, jump: &str, text: &str, choice: bool, retry: bool, reply: impl Fn(ToSession) + 'static) -> adw::AlertDialog {
    let body = if retry { format!("That was not accepted. Try again.\n\n{text}") } else { text.to_string() };
    let d = adw::AlertDialog::new(Some(&format!("SSH tunnel through {jump}")), Some(&body));
    d.set_body_use_markup(false);
    d.add_responses(&[("cancel", "_Cancel"), ("ok", if choice { "C_onnect" } else { "_OK" })]);
    d.set_default_response(Some(if choice { "cancel" } else { "ok" }));
    d.set_close_response("cancel");
    if choice {
        d.connect_response(None, move |_, resp| reply(ToSession::Ssh { id, answer: (resp == "ok").then(|| Secret::new("yes".into())) }));
        return d;
    }
    one_answer(d, "Answer", move |answer| reply(ToSession::Ssh { id, answer }))
}

/// The code of the account's second factor at `host`; `text` says which codes are taken.
pub fn code(id: u32, host: &str, text: &str, retry: bool, reply: impl Fn(ToSession) + 'static) -> adw::AlertDialog {
    let body = if retry { format!("That was not accepted. Try again.\n\n{text}") } else { text.to_string() };
    let d = adw::AlertDialog::new(Some(&format!("Second factor for {host}")), Some(&body));
    d.set_body_use_markup(false);
    d.add_responses(&[("cancel", "_Cancel"), ("ok", "_OK")]);
    d.set_default_response(Some("ok"));
    d.set_close_response("cancel");
    one_answer(d, "Code", move |answer| reply(ToSession::Code { id, answer }))
}

/// `d` with a row named `title` for its one answer, which is hidden as a password is.
/// `None`: cancelled.
fn one_answer(d: adw::AlertDialog, title: &str, reply: impl Fn(Option<Secret>) + 'static) -> adw::AlertDialog {
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    let list = gtk::ListBox::new();
    list.add_css_class("boxed-list");
    list.set_selection_mode(gtk::SelectionMode::None);
    let row = adw::PasswordEntryRow::builder().title(title).activates_default(true).build();
    list.append(&row);
    d.set_extra_child(Some(&list));
    d.set_focus(Some(&row));
    // (Nothing typed is no answer.)
    d.set_response_enabled("ok", false);
    let dialog = d.downgrade();
    row.connect_changed(move |r| {
        if let Some(d) = dialog.upgrade() {
            d.set_response_enabled("ok", with_text(r, |t| !t.is_empty()));
        }
    });
    d.connect_response(None, move |_, resp| {
        let answer = (resp == "ok").then(|| Secret(secret_text(&row)));
        row.set_text("");
        reply(answer);
    });
    d
}

/// What the question before the directory's account is used says: its body, and its warning.
fn saved_account_text(kind: AuthKind, host: &str, privacy: promptproto::Privacy) -> (String, &'static str) {
    let target = match kind {
        AuthKind::Gateway => format!("the RD Gateway {host}"),
        _ if host.is_empty() => "the remote computer".to_string(),
        _ => host.to_string(),
    };
    let warning = if privacy == promptproto::Privacy::Plain { NOT_ENCRYPTED } else { NOT_CHECKED };
    (format!("The password saved in your connections directory will be used to connect to {target}."), warning)
}

/// The question before the directory's account is used where others on the network could
/// read the session, or take the server's place: what that means, and Cancel (the
/// default) or Sign In, with "Don't ask me again" when the answer may be remembered, as
/// in the session's own question ([`unprotected`]).
pub fn saved_account(kind: AuthKind, host: &str, privacy: promptproto::Privacy, allow_always: bool, answer: impl Fn(CertDecision) + 'static) -> adw::AlertDialog {
    let (body, text) = saved_account_text(kind, host, privacy);
    let d = adw::AlertDialog::new(Some("Sign in with the saved password?"), Some(&body));
    d.set_body_use_markup(false);
    d.add_responses(&[("cancel", "_Cancel"), ("ok", "_Sign In")]);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    let bx = gtk::Box::new(gtk::Orientation::Vertical, 12);
    bx.append(&warning(text));
    let keep = gtk::CheckButton::with_label(DONT_ASK_AGAIN);
    if allow_always {
        bx.append(&keep);
    }
    d.set_extra_child(Some(&bx));
    d.connect_response(None, move |_, resp| answer(decision(resp == "ok", allow_always && keep.is_active())));
    d
}

/// What the questions about a remote computer offer where the answer may be remembered.
const DONT_ASK_AGAIN: &str = "Don't ask me again for connections to this computer";

/// The answer to such a question: "don't ask again" counts only with a yes.
fn decision(yes: bool, keep: bool) -> CertDecision {
    match (yes, keep) {
        (false, _) => CertDecision::Reject,
        (true, true) => CertDecision::Always,
        (true, false) => CertDecision::Once,
    }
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
    let mut details = format!("Subject: {subject}\nIssuer: {issuer}");
    if !fingerprint.is_empty() {
        details.push_str(&format!("\nSHA-256: {fingerprint}"));
    }
    if changed && !previous.is_empty() {
        details.push_str(&format!("\nPrevious SHA-256: {previous}"));
    }
    identity(id, "Unverified certificate", &body, &details, changed, allow_always, reply)
}

/// What the key dialog says: its body, and the key's details.
fn key_text(host: &str, port: u16, bits: u32, sha1: &str, sha256: &str, previous: &str, changed: bool) -> (String, String) {
    let mut body = format!(
        "The identity of the remote computer {host}:{port} cannot be verified: nothing vouches for its key. Compare a fingerprint below with the one the remote computer shows. Do you want to connect anyway?"
    );
    if changed {
        body.push_str("\n\nWARNING: its key changed since the last connection. Someone may be pretending to be this computer.");
    }
    let mut details = format!("RSA key, {bits} bits\nSHA-1: {sha1}\nSHA-256: {sha256}");
    if changed && !previous.is_empty() {
        details.push_str(&format!("\nPrevious SHA-256: {previous}"));
    }
    (body, details)
}

/// The dialog for a remote computer's key that nothing vouches for: the certificate
/// dialog with the key's fingerprints, answered the same way.
#[allow(clippy::too_many_arguments)]
pub fn key(
    id: u32,
    host: &str,
    port: u16,
    bits: u32,
    sha1: &str,
    sha256: &str,
    previous: &str,
    changed: bool,
    allow_always: bool,
    reply: impl Fn(ToSession) + 'static,
) -> adw::AlertDialog {
    let (body, details) = key_text(host, port, bits, sha1, sha256, previous, changed);
    identity(id, "Unverified key", &body, &details, changed, allow_always, reply)
}

/// What the dialog says of a connection that isn't protected.
fn unprotected_text(host: &str, port: u16, privacy: promptproto::Privacy, before: bool, password: bool) -> String {
    let lacks = if privacy == promptproto::Privacy::Unchecked { NOT_CHECKED } else { NOT_ENCRYPTED };
    let mut body = format!("The connection to the remote computer {host}:{port} isn't protected. Do you want to connect anyway?\n\n{lacks}");
    if before {
        body.push_str("\n\nWARNING: connections to this computer were better protected before. Someone may be pretending to be this computer.");
    }
    if password {
        body.push_str("\n\nIf you go on, your password is sent without asking for it.");
    } else {
        body.push_str("\n\nIf you go on, a password saved for this computer may be sent without asking for it.");
    }
    body
}

/// The dialog for a connection that isn't protected, before it goes on: answered as the
/// certificate dialog is.
#[allow(clippy::too_many_arguments)]
pub fn unprotected(
    id: u32,
    host: &str,
    port: u16,
    privacy: promptproto::Privacy,
    before: bool,
    password: bool,
    allow_always: bool,
    reply: impl Fn(ToSession) + 'static,
) -> adw::AlertDialog {
    identity(id, "Connection not protected", &unprotected_text(host, port, privacy, before, password), "", before, allow_always, reply)
}

/// A question about a remote computer's identity: No (the default) or Yes, the details
/// to compare, and "Don't ask me again" when it may be remembered.
fn identity(id: u32, title: &str, body: &str, details: &str, changed: bool, allow_always: bool, reply: impl Fn(ToSession) + 'static) -> adw::AlertDialog {
    let d = adw::AlertDialog::new(Some(title), Some(body));
    d.set_body_use_markup(false);
    d.add_responses(&[("no", "_No"), ("yes", "_Yes")]);
    d.set_response_appearance("yes", if changed { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested });
    d.set_default_response(Some("no"));
    d.set_close_response("no");
    let bx = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let l = label(details);
    l.add_css_class("monospace");
    l.add_css_class("caption");
    if !details.is_empty() {
        bx.append(&l);
    }
    let keep = gtk::CheckButton::with_label(DONT_ASK_AGAIN);
    if allow_always {
        bx.append(&keep);
    }
    d.set_extra_child(Some(&bx));
    d.connect_response(None, move |_, resp| {
        let decision = decision(resp == "yes", allow_always && keep.is_active());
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
    let keep = gtk::CheckButton::with_label(DONT_ASK_AGAIN);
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
    d.connect_response(None, move |d, resp| {
        if let (Some(p), "log") = (&log, resp) {
            let uri = gtk::gio::File::for_path(p).uri();
            if let Err(e) = gtk::gio::AppInfo::launch_default_for_uri(&uri, crate::share::own_context(d).as_ref()) {
                eprintln!("rustytsc: couldn't open {}: {e}", p.display());
            }
        }
        done();
    });
    d
}

/// A remote computer restarts and its session waits for it: how far that is, and Cancel; or
/// whether to wait on. Dropped, its dialog closes, which answers nothing.
pub struct Waiting {
    dialog: adw::AlertDialog,
    /// Answered, or closed by us.
    over: std::rc::Rc<std::cell::Cell<bool>>,
    /// It asks whether to wait on.
    asks: bool,
}

impl Waiting {
    pub fn new(text: &str, cancel: impl Fn() + 'static) -> Self {
        let dialog = adw::AlertDialog::new(Some("Please wait"), Some(text));
        dialog.set_body_use_markup(false);
        let spinner = gtk::Spinner::builder().spinning(true).width_request(32).height_request(32).build();
        dialog.set_extra_child(Some(&spinner));
        dialog.add_response("cancel", "_Cancel");
        dialog.set_close_response("cancel");
        Self::with(dialog, false, move |_| cancel())
    }

    /// It isn't back in time: whether to wait on. (Closed if it comes back meanwhile.)
    pub fn ask(id: u32, host: &str, reply: impl Fn(ToSession) + 'static) -> Self {
        let d = adw::AlertDialog::new(Some("Keep waiting?"), Some(&format!("{host} isn't back after a minute. It may still be installing updates. You will be reconnected if it comes back while this is open.")));
        d.set_body_use_markup(false);
        d.add_responses(&[("close", "_Disconnect"), ("wait", "Keep _Waiting")]);
        d.set_response_appearance("wait", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("wait"));
        d.set_close_response("close");
        Self::with(d, true, move |resp| reply(ToSession::StillRestarting { id, wait: resp == "wait" }))
    }

    fn with(dialog: adw::AlertDialog, asks: bool, answered: impl Fn(&str) + 'static) -> Self {
        let over = std::rc::Rc::new(std::cell::Cell::new(false));
        let o = over.clone();
        dialog.connect_response(None, move |_, resp| {
            if !o.replace(true) {
                answered(resp);
            }
        });
        Waiting { dialog, over, asks }
    }

    pub fn asks(&self) -> bool {
        self.asks
    }

    pub fn dialog(&self) -> &adw::AlertDialog {
        &self.dialog
    }

    pub fn say(&self, text: &str) {
        self.dialog.set_body(text);
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        // (Not one closed already: see `Launcher::present_question`.)
        if !self.over.replace(true) && self.dialog.root().is_some() {
            self.dialog.force_close();
        }
    }
}

/// A computer that can't reach its domain: whether to give it the password without NLA.
pub fn without_nla(id: u32, host: &str, reply: impl Fn(ToSession) + 'static) -> adw::AlertDialog {
    let d = adw::AlertDialog::new(Some("Sign in without NLA?"), Some(&promptproto::without_nla(host)));
    d.set_body_use_markup(false);
    d.add_responses(&[("cancel", "_Cancel"), ("go", "Sign _In")]);
    d.set_response_appearance("go", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    d.connect_response(None, move |_, resp| reply(ToSession::WithoutNla { id, go: resp == "go" }));
    d
}

/// Whether to connect a second time to a computer that a RemoteApp session is open to,
/// `why` that is needed. Answered "connect", or anything else for no.
pub fn second_connection(why: &str) -> adw::AlertDialog {
    let d = adw::AlertDialog::new(Some("Open a second connection?"), Some(why));
    // Programs' names come from connection files, which may be anyone's.
    d.set_body_use_markup(false);
    d.add_responses(&[("cancel", "_Cancel"), ("connect", "C_onnect")]);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    d
}

/// Closing `win` may end rustytsc, and with it the changes to the connections directory
/// that couldn't be saved: ask first. `close` runs if they may go.
pub fn unsaved(win: &impl IsA<gtk::Widget>, close: impl Fn() + 'static) {
    let d = adw::AlertDialog::new(Some("Close without saving?"), Some("The directory has changes that couldn't be saved. They are lost when rustytsc closes."));
    d.add_responses(&[("cancel", "_Cancel"), ("close", "C_lose")]);
    d.set_response_appearance("close", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    d.connect_response(Some("close"), move |_, _| close());
    d.present(Some(win));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_credentials_dialog_says_what_is_asked_for() {
        assert_eq!(credentials_text(AuthKind::Server, "h", None, false), ("Enter your credentials", "These credentials will be used to connect to h.".into()));
        assert_eq!(credentials_text(AuthKind::Gateway, "gw", None, false).1, "These credentials will be used to connect to the RD Gateway gw.");
        assert_eq!(credentials_text(AuthKind::Gateway, "gw", Some("pc"), false).1, "These credentials will be used to connect to the RD Gateway gw and to the remote computer pc.");
        assert_eq!(credentials_text(AuthKind::FidoPin, "", None, true), ("Enter your PIN", "The PIN was not accepted. Try again.\n\nEnter the PIN for your security key.".into()));
        // A password alone: no account is spoken of.
        assert_eq!(credentials_text(AuthKind::Password, "h:5901", None, false), ("Enter the password", "This password will be used to connect to h:5901.".into()));
        assert_eq!(credentials_text(AuthKind::Password, "", None, true).1, "The password was not accepted. Try again.\n\nThis password will be used to connect to the remote computer.");
    }

    #[test]
    fn the_saved_password_is_used_only_after_saying_what_is_unsafe() {
        use promptproto::Privacy;
        assert_eq!(saved_account_text(AuthKind::Password, "h:5901", Privacy::Plain), ("The password saved in your connections directory will be used to connect to h:5901.".into(), NOT_ENCRYPTED));
        assert_eq!(saved_account_text(AuthKind::Server, "", Privacy::Unchecked), ("The password saved in your connections directory will be used to connect to the remote computer.".into(), NOT_CHECKED));
    }

    #[test]
    fn a_no_is_never_remembered() {
        assert_eq!([decision(false, true), decision(false, false), decision(true, false), decision(true, true)], [CertDecision::Reject, CertDecision::Reject, CertDecision::Once, CertDecision::Always]);
    }

    #[test]
    fn the_key_dialog_shows_what_to_compare() {
        let (body, details) = key_text("h", 5901, 2048, "aa:bb", "cc:dd", "", false);
        assert!(body.starts_with("The identity of the remote computer h:5901 cannot be verified: nothing vouches for its key.") && !body.contains("WARNING"));
        assert_eq!(details, "RSA key, 2048 bits\nSHA-1: aa:bb\nSHA-256: cc:dd");
        let (body, details) = key_text("h", 5901, 2048, "aa:bb", "cc:dd", "ee:ff", true);
        assert!(body.ends_with("WARNING: its key changed since the last connection. Someone may be pretending to be this computer."));
        assert!(details.ends_with("\nPrevious SHA-256: ee:ff"));
    }

    #[test]
    fn the_unprotected_dialog_says_what_is_missing_and_what_is_sent() {
        use promptproto::Privacy;
        let body = unprotected_text("h", 5901, Privacy::Plain, false, true);
        assert!(body.starts_with("The connection to the remote computer h:5901 isn't protected.") && body.contains(NOT_ENCRYPTED) && !body.contains("WARNING"));
        assert!(body.ends_with("your password is sent without asking for it."));
        let body = unprotected_text("h", 5901, Privacy::Unchecked, true, false);
        assert!(body.contains(NOT_CHECKED) && body.contains("Someone may be pretending to be this computer.") && body.ends_with("a password saved for this computer may be sent without asking for it."));
    }
}
