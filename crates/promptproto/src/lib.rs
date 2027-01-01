//! Messages between the `rustytsc` launcher and a `rustytsc-session` it started, one per
//! line over a Unix socket the launcher hands down as `--prompt-fd=N`.
//!
//! The session asks ([`ToLauncher`]: credentials, a certificate, consent for an untrusted
//! `.rdp` file, an RD Gateway's terms, where the monitors are, whether a RemoteApp session
//! that is open can start its program) and waits for the answer ([`ToSession`]), so its prompts show as GTK
//! dialogs while the session itself has no GTK dependency. It also reports how the
//! connection goes ([`Status`]), so the launcher can show mstsc's error dialogs. Without
//! `--prompt-fd` the session asks on the terminal, as before.
//!
//! A line is tab-separated fields; `\`, tab and newline inside a field are escaped as
//! `\\`, `\t` and `\n`. Lists inside a field are comma-separated. Lines that carry a
//! password are built and read in buffers that are wiped ([`LineReader`], [`Secret`]).
//!
//! Text in these messages comes from the server or from an untrusted file: the session
//! cleans control and bidi characters before sending, and the launcher shows it as plain
//! text, never markup.

use std::io::{self, Read};

use zeroize::{Zeroize, Zeroizing};

/// The session's option naming the socket.
pub const OPTION: &str = "--prompt-fd";

/// The longest line either side accepts.
pub const MAX_LINE: usize = 64 * 1024;

/// The protocol's version. The session's first line says it ([`hello`]); a launcher that
/// speaks another, or that reads a line it can't decode, closes the socket, so the
/// session's questions fail closed rather than wait for answers that never come.
pub const VERSION: u32 = 8;

/// The exit status of a session that ended because it couldn't ask its question: the
/// launcher was gone, or had closed the socket as it speaks another version. (Not part of
/// the lines, so a launcher of any version sees that it isn't 0.)
pub const UNASKED: u8 = 3;

/// The session's first line: the protocol version it speaks.
pub fn hello() -> Zeroizing<String> {
    line(&["hello", &VERSION.to_string()])
}

/// The version a [`hello`] line says; `None` if the line isn't one.
pub fn hello_version(l: &str) -> Option<u32> {
    let f = Fields::parse(l);
    (f.tag() == "hello" && f.len() == 2).then(|| f.num(1)).flatten()
}

/// What the launcher makes of a line from the session: a message, nothing (this
/// version's [`hello`]), or why it stops reading and closes the socket.
pub fn from_session(l: &str) -> Result<Option<ToLauncher>, String> {
    match (hello_version(l), ToLauncher::decode(l)) {
        (Some(VERSION), _) => Ok(None),
        (Some(v), _) => Err(format!("it speaks prompt protocol {v}, not {VERSION}")),
        (None, Some(m)) => Ok(Some(m)),
        (None, None) => Err("a line that isn't a message".into()),
    }
}

/// A password, wiped when dropped, never shown by `Debug`.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Secret(pub Zeroizing<String>);

impl Secret {
    pub fn new(s: String) -> Self {
        Self(Zeroizing::new(s))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// Who the credentials are for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthKind {
    Server,
    Gateway,
    /// A smart card PIN (no user name).
    SmartcardPin,
    /// A security key PIN (no user name).
    FidoPin,
    /// The remote computer's password alone (no user name): a sign-in that has no
    /// accounts.
    Password,
}

impl AuthKind {
    fn name(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Gateway => "gateway",
            Self::SmartcardPin => "smartcard-pin",
            Self::FidoPin => "fido-pin",
            Self::Password => "password",
        }
    }

    fn from_name(s: &str) -> Option<Self> {
        [Self::Server, Self::Gateway, Self::SmartcardPin, Self::FidoPin, Self::Password].into_iter().find(|k| k.name() == s)
    }

    /// An account's name is part of it (not a PIN, nor a password alone).
    pub fn has_user(self) -> bool {
        matches!(self, Self::Server | Self::Gateway)
    }

    /// Whether a saved account of this kind answers a question of kind `asked`: its own
    /// kind's, and for the remote computer's account, the question for its password
    /// alone too (a sign-in that has no accounts takes the password and leaves the name).
    pub fn answers(self, asked: AuthKind) -> bool {
        self == asked || (self == Self::Server && asked == Self::Password)
    }

    /// A PIN rather than an account and password.
    pub fn is_pin(self) -> bool {
        matches!(self, Self::SmartcardPin | Self::FidoPin)
    }
}

/// What the user decided about a certificate, a key, or a connection without either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertDecision {
    Reject,
    /// For this connection only.
    Once,
    /// Remember it (FreeRDP's known hosts). Only offered when the request allows it.
    Always,
}

impl CertDecision {
    fn name(self) -> &'static str {
        match self {
            Self::Reject => "reject",
            Self::Once => "once",
            Self::Always => "always",
        }
    }

    fn from_name(s: &str) -> Option<Self> {
        [Self::Reject, Self::Once, Self::Always].into_iter().find(|d| d.name() == s)
    }
}

/// What keeps a session from the network, which a password's question says before
/// anything is typed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Privacy {
    /// Encrypted, with a server that was checked: nothing to say.
    #[default]
    Private,
    /// Encrypted, with a server that shows nothing of who it is (TLS without a
    /// certificate): whoever takes its place can read and change everything.
    Unchecked,
    /// Not encrypted.
    Plain,
}

impl Privacy {
    fn name(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Unchecked => "unchecked",
            Self::Plain => "plain",
        }
    }

    fn from_name(s: &str) -> Option<Self> {
        [Self::Private, Self::Unchecked, Self::Plain].into_iter().find(|p| p.name() == s)
    }
}

/// A server sent the connection on to another remote computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redirected {
    /// The one the user chose.
    pub from: String,
    /// The one the server named (cleaned).
    pub to: String,
}

impl Redirected {
    /// What the question says of it.
    pub fn text(&self) -> String {
        format!("{} redirected this connection to {}.", self.from, self.to)
    }
}

/// What the user is asked before `host` gets the password without NLA.
pub fn without_nla(host: &str) -> String {
    format!(
        "{host} can't reach its domain to check your account. You may still get in through its own sign-in, if you have signed in on it before.\n\nThat sends it your password without Network Level Authentication (NLA), which would first make sure that it is the right computer. It holds until this connection ends, also when a break is mended. Go on only if you are sure that it is the right one."
    )
}

/// How far a remote computer's restart is, while the session waits for it. `left`: seconds
/// of waiting left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restart {
    /// It still answers.
    GoingDown { left: u32 },
    ComingBack { left: u32 },
    /// It is back: signing in.
    Connecting,
}

impl Restart {
    /// What the user is told of `host`.
    pub fn text(self, host: &str) -> String {
        let step = match self {
            Self::GoingDown { left } => format!("Waiting for it to shut down. It may be installing updates first. {left} s left."),
            Self::ComingBack { left } => format!("It's down. Waiting for it to start again. {left} s left."),
            Self::Connecting => "It's back. Connecting…".into(),
        };
        format!("{host} is restarting. You will be reconnected once it's back.\n\n{step}")
    }
}

/// How the connection goes, for the launcher (no answer expected).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Connecting to this host (cleaned).
    Connecting { host: String },
    /// Signed in; the window is up.
    Connected,
    /// The connection dropped; trying again.
    Reconnecting { attempt: u32, max: u32 },
    /// The remote computer restarts; told about once a second until it is back.
    Restarting(Restart),
    /// The user declined to connect (the file's consent or the gateway's terms): nothing
    /// to report.
    Cancelled,
    /// The session is ending. `message` is what mstsc would show in a dialog (empty for a
    /// normal end: closed, logged off, disconnected on purpose); `ok` is false for a
    /// failure.
    Ended { ok: bool, message: String },
}

/// A local monitor, for [`ToLauncher::Screens`]: its place and size in logical pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screen {
    /// As `selectedmonitors` counts them.
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    /// Its size in pixels, for the text.
    pub pixels: (i32, i32),
    /// Its connector (`DP-1`), and what the desktop calls it (may be empty).
    pub name: String,
    pub model: String,
}

/// A RemoteApp program about to be started, and the connection it would be started over:
/// what [`ToLauncher::Join`] asks with. Two of the same `computer`, `account` and `settings`
/// can share a session. A desktop asks too, naming no program: whether a session is to end
/// first.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Join {
    /// As the server is asked for it (a path, or `||alias`), and its arguments. Empty: a
    /// desktop.
    pub program: String,
    pub arguments: String,
    /// What the user calls it (cleaned).
    pub name: String,
    /// `host:port`, in lower case.
    pub computer: String,
    /// The account asked for, in lower case (`domain\user`, `user@realm`); empty: none
    /// named.
    pub account: String,
    /// The settings that aren't at their defaults, by name, each with a digest of its value:
    /// a value may be a secret (a gateway's token), and only whether two are the same counts.
    pub settings: Vec<(String, String)>,
    /// It asks for a connection of its own (`disableconnectionsharing:i:1`).
    pub alone: bool,
}

/// (Without the arguments, which may name documents, and the account.)
impl std::fmt::Debug for Join {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Join({}, {} settings{})", self.program, self.settings.len(), if self.alone { ", alone" } else { "" })
    }
}

/// An account as [`Join::account`] has it, from a user name (`DOMAIN\user` and `user@realm`
/// too) and a domain given apart, which one in the name goes before.
pub fn account_key(user: &str, domain: &str) -> String {
    let (user, domain) = (user.trim(), domain.trim());
    if user.is_empty() || domain.is_empty() || user.contains(['\\', '@']) {
        user.to_lowercase()
    } else {
        format!("{domain}\\{user}").to_lowercase()
    }
}

/// The most settings [`Join::settings`] names, and the longest name there.
pub const JOIN_SETTINGS: usize = 100;
pub const JOIN_NAME: usize = 64;

/// What to do about a [`Join`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JoinAnswer {
    /// Connect: no open session can take the program.
    Connect,
    /// The program was started in a session that was open: nothing is left to do.
    Joined,
    /// The user doesn't want a second connection to that computer.
    Cancelled,
    /// A session that was open was asked, and the program didn't start, for this reason.
    Failed(String),
}

/// What the session asks or tells the launcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToLauncher {
    /// The computer that restarts isn't back in time: whether to wait on. Moot once a
    /// [`Status::Restarting`] follows.
    StillRestarting { id: u32 },
    /// `host` can't reach its domain to check the account: whether to try its own sign-in,
    /// without NLA ([`without_nla`] says what that means).
    WithoutNla { id: u32, host: String },
    /// Sign-in: an account and password (or a PIN, or a password alone). `user` is the
    /// account to pre-fill (`DOMAIN\user` or `user@realm`, may be empty). `retry`: the
    /// last ones were rejected. `remember`: offer to save them in the keyring (mstsc's
    /// "Remember me"). `privacy`: the session won't be encrypted, or will be with a
    /// server nobody checked, which the question says. `redirected`: they sign in to a
    /// remote computer the user didn't choose, so no saved account may answer.
    /// `accepted`: the user goes on with what `privacy` says is missing for this server,
    /// so a saved account may answer unasked. `allow_always`: they don't yet, and a yes
    /// to it can be remembered ([`CredAnswer::always`]). `also_for`: the remote computer
    /// that is given the RD Gateway's credentials too, which the question says.
    Credentials { id: u32, kind: AuthKind, host: String, user: String, retry: bool, remember: bool, privacy: Privacy, redirected: Option<Redirected>, accepted: bool, allow_always: bool, also_for: Option<String> },
    /// A certificate that can't be verified. `fingerprint` is empty when FreeRDP gave a
    /// PEM; `previous` is the stored one's when `changed`. `allow_always`: offer to
    /// remember it (not with `/public`).
    Certificate {
        id: u32,
        host: String,
        port: u16,
        gateway: bool,
        subject: String,
        issuer: String,
        fingerprint: String,
        previous: String,
        changed: bool,
        mismatch: bool,
        allow_always: bool,
    },
    /// A remote computer's key that nothing vouches for (no certificate: the user
    /// compares a fingerprint with what the server shows), answered as a certificate
    /// is. `previous` is the remembered key's SHA-256 when `changed`. `allow_always`:
    /// offer to remember it.
    Key { id: u32, host: String, port: u16, bits: u32, sha1: String, sha256: String, previous: String, changed: bool, allow_always: bool },
    /// A remote computer whose connection isn't protected (`privacy` says what it lacks),
    /// before it goes on, answered as a certificate is. `before`: earlier connections
    /// were, or its certificate or key is remembered, so this may be someone else.
    /// `password`: one the user didn't type now is sent if it goes on. `allow_always`:
    /// offer to remember the answer.
    Unprotected { id: u32, host: String, port: u16, privacy: Privacy, before: bool, password: bool, allow_always: bool },
    /// An `.rdp` file that isn't trusted: the sentence above the summary, the summary,
    /// the host it connects to, the redirections it asks for and those already allowed
    /// (`--allow`), by [`rdpfile`'s names](https://docs.rs/rdpfile). `remember`: offer
    /// "Don't ask me again for connections to this computer".
    Consent { id: u32, heading: String, summary: String, host: String, requested: Vec<String>, preset: Vec<String>, remember: bool },
    /// A message from the RD Gateway: its terms of use (`consent`) or a service message.
    /// `ask`: the gateway needs the user to agree before it connects; otherwise the
    /// message is only shown, and no answer is sent.
    Gateway { id: u32, consent: bool, text: String, ask: bool },
    /// The desktop doesn't say how the monitors lie (`places`) or which is the primary
    /// one (`choose`): the user is asked. The screens' places and `primary` are what is
    /// used without an answer. `remember`: the answer is kept for these monitors.
    Screens { id: u32, places: bool, choose: bool, remember: bool, primary: u32, screens: Vec<Screen> },
    /// Before a RemoteApp session connects: can one that is open start the program? Asked
    /// once, after the file's consent and before anything is shown.
    Join { id: u32, join: Join },
    /// `ssh` asks something while it makes a tunnel through `jump` (`text`: its own words,
    /// cleaned): a password, a passphrase or a code, or `choice`, whether to go on (a
    /// computer it doesn't know). `retry`: it asks the same again.
    Ssh { id: u32, jump: String, text: String, choice: bool, retry: bool },
    /// The account at `host` has a second factor: a code to type (`text` says which).
    /// `retry`: the last one wasn't accepted.
    Code { id: u32, host: String, text: String, retry: bool },
    Status(Status),
}

/// The launcher's answers, each to the request with the same `id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToSession {
    /// `None`: cancelled.
    Credentials { id: u32, answer: Option<CredAnswer> },
    Certificate { id: u32, decision: CertDecision },
    /// `allowed: None`: don't connect.
    Consent { id: u32, allowed: Option<Vec<String>>, remember: bool },
    /// The answer to the gateway's message: `accepted` is false when its terms were declined.
    Gateway { id: u32, accepted: bool },
    /// The primary monitor and each monitor's place (id, x, y); `None`: not now.
    Screens { id: u32, answer: Option<ScreensAnswer> },
    Join { id: u32, answer: JoinAnswer },
    /// `None`: cancelled. (`yes` for a choice.)
    Ssh { id: u32, answer: Option<Secret> },
    /// `None`: cancelled.
    Code { id: u32, answer: Option<Secret> },
    /// Whether to wait on for a computer that restarts.
    StillRestarting { id: u32, wait: bool },
    WithoutNla { id: u32, go: bool },
}

/// How the monitors lie, as the user says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreensAnswer {
    pub primary: u32,
    pub places: Vec<(u32, i32, i32)>,
}

impl ToSession {
    /// The request this answers.
    pub fn id(&self) -> u32 {
        match self {
            Self::Credentials { id, .. } | Self::Certificate { id, .. } | Self::Consent { id, .. } | Self::Gateway { id, .. } | Self::Screens { id, .. } | Self::Join { id, .. } | Self::Ssh { id, .. } | Self::Code { id, .. } | Self::StillRestarting { id, .. } | Self::WithoutNla { id, .. } => *id,
        }
    }
}

/// Typed credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredAnswer {
    /// As typed: `DOMAIN\user`, `user` or `user@realm` (empty for a PIN).
    pub user: String,
    pub password: Secret,
    /// Save them in the keyring once they are accepted.
    pub remember: bool,
    /// Go on with what the question's `privacy` said is missing, and don't ask about it
    /// again for this server (counts only where `allow_always` offered it).
    pub always: bool,
}

/// One line: fields escaped and joined, newline included. Built in one buffer sized up
/// front, so a password in it leaves no copy behind; the caller wipes it ([`Zeroizing`]).
fn line(fields: &[&str]) -> Zeroizing<String> {
    let cap = fields.iter().map(|f| 2 * f.len() + 1).sum::<usize>() + 1;
    let mut out = Zeroizing::new(String::with_capacity(cap));
    for (i, f) in fields.iter().enumerate() {
        if i > 0 {
            out.push('\t');
        }
        for c in f.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '\t' => out.push_str("\\t"),
                '\n' => out.push_str("\\n"),
                '\r' => {}
                c => out.push(c),
            }
        }
    }
    out.push('\n');
    out
}

/// Marks a field [`line_within`] cut short.
const CUT: &str = "[...]";

/// The bytes `c` takes in a line once escaped.
fn escaped_len(c: char) -> usize {
    match c {
        '\\' | '\t' | '\n' => 2,
        '\r' => 0,
        c => c.len_utf8(),
    }
}

/// [`line`], its longest fields cut short (ending in [`CUT`]) until it fits in
/// [`MAX_LINE`]: the reader refuses a longer line, and the question in it would go
/// unanswered. The text comes from the server (a certificate's names can print to
/// tens of kilobytes) or from a file.
fn line_within(fields: &[&str]) -> Zeroizing<String> {
    let size = |f: &str| f.chars().map(escaped_len).sum::<usize>();
    let mut fields: Vec<std::borrow::Cow<str>> = fields.iter().map(|f| std::borrow::Cow::Borrowed(*f)).collect();
    loop {
        // The fields, a tab between each, and the newline.
        let total = fields.iter().map(|f| size(f)).sum::<usize>() + fields.len();
        if total <= MAX_LINE {
            break;
        }
        let Some((i, longest)) = fields.iter().enumerate().map(|(i, f)| (i, size(f))).max_by_key(|&(_, n)| n) else { break };
        // What the longest keeps, on a character boundary, with room for the mark.
        let mut room = longest.saturating_sub(total - MAX_LINE + CUT.len());
        let mut cut = String::new();
        for c in fields[i].chars() {
            let Some(left) = room.checked_sub(escaped_len(c)) else { break };
            room = left;
            cut.push(c);
        }
        cut.push_str(CUT);
        fields[i] = std::borrow::Cow::Owned(cut);
    }
    let refs: Vec<&str> = fields.iter().map(|f| f.as_ref()).collect();
    line(&refs)
}

/// Undo [`line`]'s escaping of one field (never longer than its input, so sized once).
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// The fields of one line, wiped when dropped.
struct Fields(Vec<String>);

impl Fields {
    fn parse(l: &str) -> Self {
        Self(l.trim_end_matches(['\r', '\n']).split('\t').map(unescape).collect())
    }

    fn tag(&self) -> &str {
        self.0.first().map_or("", String::as_str)
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    /// Field `i`, moved out (no copy).
    fn take(&mut self, i: usize) -> String {
        std::mem::take(&mut self.0[i])
    }

    fn flag(&self, i: usize) -> Option<bool> {
        match self.0[i].as_str() {
            "1" => Some(true),
            "0" => Some(false),
            _ => None,
        }
    }

    fn num<T: std::str::FromStr>(&self, i: usize) -> Option<T> {
        self.0[i].parse().ok()
    }

    fn list(&self, i: usize) -> Vec<String> {
        self.0[i].split(',').filter(|s| !s.is_empty()).map(str::to_string).collect()
    }
}

impl Drop for Fields {
    fn drop(&mut self) {
        for f in &mut self.0 {
            f.zeroize();
        }
    }
}

fn b(v: bool) -> &'static str {
    if v {
        "1"
    } else {
        "0"
    }
}

impl ToLauncher {
    /// One line, newline included.
    pub fn encode(&self) -> Zeroizing<String> {
        match self {
            Self::Credentials { id, kind, host, user, retry, remember, privacy, redirected, accepted, allow_always, also_for } => {
                let (from, to) = redirected.as_ref().map_or(("", ""), |r| (&r.from, &r.to));
                line_within(&["credentials", &id.to_string(), kind.name(), host, user, b(*retry), b(*remember), privacy.name(), b(redirected.is_some()), from, to, b(*accepted), b(*allow_always), also_for.as_deref().unwrap_or_default()])
            }
            Self::Key { id, host, port, bits, sha1, sha256, previous, changed, allow_always } => {
                line_within(&["key", &id.to_string(), host, &port.to_string(), &bits.to_string(), sha1, sha256, previous, b(*changed), b(*allow_always)])
            }
            Self::Unprotected { id, host, port, privacy, before, password, allow_always } => {
                line_within(&["unprotected", &id.to_string(), host, &port.to_string(), privacy.name(), b(*before), b(*password), b(*allow_always)])
            }
            Self::Certificate { id, host, port, gateway, subject, issuer, fingerprint, previous, changed, mismatch, allow_always } => line_within(&[
                "certificate",
                &id.to_string(),
                host,
                &port.to_string(),
                b(*gateway),
                subject,
                issuer,
                fingerprint,
                previous,
                b(*changed),
                b(*mismatch),
                b(*allow_always),
            ]),
            Self::Consent { id, heading, summary, host, requested, preset, remember } => {
                line_within(&["consent", &id.to_string(), heading, summary, host, &requested.join(","), &preset.join(","), b(*remember)])
            }
            Self::Ssh { id, jump, text, choice, retry } => line_within(&["ssh", &id.to_string(), jump, text, b(*choice), b(*retry)]),
            Self::Code { id, host, text, retry } => line_within(&["code", &id.to_string(), host, text, b(*retry)]),
            Self::Gateway { id, consent, text, ask } => line_within(&["gateway", &id.to_string(), b(*consent), text, b(*ask)]),
            Self::Screens { id, places, choose, remember, primary, screens } => {
                let head = ["screens".into(), id.to_string(), b(*places).into(), b(*choose).into(), b(*remember).into(), primary.to_string()];
                let each = screens.iter().flat_map(|s| {
                    let numbers = [s.x, s.y, s.width, s.height, s.pixels.0, s.pixels.1].map(|n| n.to_string()).join(",");
                    [format!("{},{numbers}", s.id), s.name.clone(), s.model.clone()]
                });
                let fields: Vec<String> = head.into_iter().chain(each).collect();
                line_within(&fields.iter().map(String::as_str).collect::<Vec<_>>())
            }
            Self::Join { id, join: j } => {
                let id = id.to_string();
                let mut fields = vec!["join", &id, b(j.alone), &j.program, &j.arguments, &j.name, &j.computer, &j.account];
                fields.extend(j.settings.iter().flat_map(|(k, v)| [k.as_str(), v.as_str()]));
                // Not cut short: a key cut could match another's.
                line(&fields)
            }
            Self::StillRestarting { id } => line(&["still-restarting", &id.to_string()]),
            Self::WithoutNla { id, host } => line_within(&["without-nla", &id.to_string(), host]),
            Self::Status(s) => match s {
                Status::Connecting { host } => line_within(&["connecting", host]),
                Status::Connected => line_within(&["connected"]),
                Status::Reconnecting { attempt, max } => line_within(&["reconnecting", &attempt.to_string(), &max.to_string()]),
                Status::Restarting(r) => {
                    let (step, left) = match r {
                        Restart::GoingDown { left } => ("down", *left),
                        Restart::ComingBack { left } => ("back", *left),
                        Restart::Connecting => ("connecting", 0),
                    };
                    line_within(&["restarting", step, &left.to_string()])
                }
                Status::Cancelled => line_within(&["cancelled"]),
                Status::Ended { ok, message } => line_within(&["ended", b(*ok), message]),
            },
        }
    }

    /// Parse one line; `None` if it isn't a message.
    pub fn decode(l: &str) -> Option<Self> {
        let mut f = Fields::parse(l);
        Some(match (f.tag(), f.len()) {
            ("credentials", 14) => Self::Credentials {
                id: f.num(1)?,
                kind: AuthKind::from_name(&f.0[2])?,
                retry: f.flag(5)?,
                remember: f.flag(6)?,
                privacy: Privacy::from_name(&f.0[7])?,
                redirected: f.flag(8)?.then(|| Redirected { from: f.take(9), to: f.take(10) }),
                accepted: f.flag(11)?,
                allow_always: f.flag(12)?,
                also_for: Some(f.take(13)).filter(|c| !c.is_empty()),
                host: f.take(3),
                user: f.take(4),
            },
            ("key", 10) => Self::Key {
                id: f.num(1)?,
                port: f.num(3)?,
                bits: f.num(4)?,
                changed: f.flag(8)?,
                allow_always: f.flag(9)?,
                host: f.take(2),
                sha1: f.take(5),
                sha256: f.take(6),
                previous: f.take(7),
            },
            ("unprotected", 8) => Self::Unprotected {
                id: f.num(1)?,
                port: f.num(3)?,
                privacy: Privacy::from_name(&f.0[4])?,
                before: f.flag(5)?,
                password: f.flag(6)?,
                allow_always: f.flag(7)?,
                host: f.take(2),
            },
            ("certificate", 12) => Self::Certificate {
                id: f.num(1)?,
                port: f.num(3)?,
                gateway: f.flag(4)?,
                changed: f.flag(9)?,
                mismatch: f.flag(10)?,
                allow_always: f.flag(11)?,
                host: f.take(2),
                subject: f.take(5),
                issuer: f.take(6),
                fingerprint: f.take(7),
                previous: f.take(8),
            },
            ("consent", 8) => Self::Consent {
                id: f.num(1)?,
                requested: f.list(5),
                preset: f.list(6),
                remember: f.flag(7)?,
                heading: f.take(2),
                summary: f.take(3),
                host: f.take(4),
            },
            ("code", 5) => Self::Code { id: f.num(1)?, retry: f.flag(4)?, host: f.take(2), text: f.take(3) },
            ("ssh", 6) => Self::Ssh { id: f.num(1)?, choice: f.flag(4)?, retry: f.flag(5)?, jump: f.take(2), text: f.take(3) },
            ("gateway", 5) => Self::Gateway { id: f.num(1)?, consent: f.flag(2)?, ask: f.flag(4)?, text: f.take(3) },
            ("screens", n) if n > 6 && n % 3 == 0 => Self::Screens {
                id: f.num(1)?,
                places: f.flag(2)?,
                choose: f.flag(3)?,
                remember: f.flag(4)?,
                primary: f.num(5)?,
                screens: (6..n)
                    .step_by(3)
                    .map(|i| {
                        let (id, rest) = f.0[i].split_once(',')?;
                        let v: Vec<i32> = rest.split(',').map(|v| v.parse().ok()).collect::<Option<_>>()?;
                        let (id, &[x, y, width, height, pw, ph]) = (id.parse().ok()?, v.as_slice()) else { return None };
                        Some(Screen { id, x, y, width, height, pixels: (pw, ph), name: f.take(i + 1), model: f.take(i + 2) })
                    })
                    .collect::<Option<_>>()?,
            },
            ("join", n) if n >= 8 && n % 2 == 0 && (n - 8) / 2 <= JOIN_SETTINGS => Self::Join {
                id: f.num(1)?,
                join: Join {
                    alone: f.flag(2)?,
                    program: f.take(3),
                    arguments: f.take(4),
                    name: f.take(5),
                    computer: f.take(6),
                    account: f.take(7),
                    settings: (8..n).step_by(2).map(|i| (f.take(i), f.take(i + 1))).collect(),
                },
            },
            ("connecting", 2) => Self::Status(Status::Connecting { host: f.take(1) }),
            ("connected", 1) => Self::Status(Status::Connected),
            ("reconnecting", 3) => Self::Status(Status::Reconnecting { attempt: f.num(1)?, max: f.num(2)? }),
            ("restarting", 3) => {
                let left = f.num(2)?;
                Self::Status(Status::Restarting(match f.0[1].as_str() {
                    "down" => Restart::GoingDown { left },
                    "back" => Restart::ComingBack { left },
                    "connecting" => Restart::Connecting,
                    _ => return None,
                }))
            }
            ("still-restarting", 2) => Self::StillRestarting { id: f.num(1)? },
            ("without-nla", 3) => Self::WithoutNla { id: f.num(1)?, host: f.take(2) },
            ("cancelled", 1) => Self::Status(Status::Cancelled),
            ("ended", 3) => Self::Status(Status::Ended { ok: f.flag(1)?, message: f.take(2) }),
            _ => return None,
        })
    }
}

impl ToSession {
    /// One line, newline included (it may hold a password: wiped when dropped).
    pub fn encode(&self) -> Zeroizing<String> {
        match self {
            Self::Credentials { id, answer: None } => line(&["credentials", &id.to_string(), "0"]),
            Self::Credentials { id, answer: Some(a) } => {
                line(&["credentials", &id.to_string(), "1", &a.user, a.password.as_str(), b(a.remember), b(a.always)])
            }
            Self::Certificate { id, decision } => line(&["certificate", &id.to_string(), decision.name()]),
            Self::Consent { id, allowed: None, remember } => line(&["consent", &id.to_string(), "0", "", b(*remember)]),
            Self::Consent { id, allowed: Some(v), remember } => line(&["consent", &id.to_string(), "1", &v.join(","), b(*remember)]),
            Self::Ssh { id, answer: None } => line(&["ssh", &id.to_string(), "0"]),
            Self::Ssh { id, answer: Some(a) } => line(&["ssh", &id.to_string(), "1", a.as_str()]),
            Self::Code { id, answer: None } => line(&["code", &id.to_string(), "0"]),
            Self::Code { id, answer: Some(a) } => line(&["code", &id.to_string(), "1", a.as_str()]),
            Self::StillRestarting { id, wait } => line(&["still-restarting", &id.to_string(), b(*wait)]),
            Self::WithoutNla { id, go } => line(&["without-nla", &id.to_string(), b(*go)]),
            Self::Gateway { id, accepted } => line(&["gateway", &id.to_string(), b(*accepted)]),
            Self::Screens { id, answer: None } => line(&["screens", &id.to_string(), "0"]),
            Self::Join { id, answer } => {
                let (what, why) = match answer {
                    JoinAnswer::Connect => ("connect", ""),
                    JoinAnswer::Joined => ("joined", ""),
                    JoinAnswer::Cancelled => ("cancelled", ""),
                    JoinAnswer::Failed(why) => ("failed", why.as_str()),
                };
                line_within(&["join", &id.to_string(), what, why])
            }
            Self::Screens { id, answer: Some(a) } => {
                let places = a.places.iter().map(|(id, x, y)| format!("{id},{x},{y}")).collect::<Vec<_>>().join(";");
                line(&["screens", &id.to_string(), "1", &a.primary.to_string(), &places])
            }
        }
    }

    /// Parse one line; `None` if it isn't a message.
    pub fn decode(l: &str) -> Option<Self> {
        let mut f = Fields::parse(l);
        Some(match (f.tag(), f.len()) {
            ("credentials", 3) if !f.flag(2)? => Self::Credentials { id: f.num(1)?, answer: None },
            ("credentials", 7) if f.flag(2)? => Self::Credentials {
                id: f.num(1)?,
                answer: Some(CredAnswer { remember: f.flag(5)?, always: f.flag(6)?, user: f.take(3), password: Secret::new(f.take(4)) }),
            },
            ("certificate", 3) => Self::Certificate { id: f.num(1)?, decision: CertDecision::from_name(&f.0[2])? },
            ("consent", 5) => Self::Consent { id: f.num(1)?, allowed: f.flag(2)?.then(|| f.list(3)), remember: f.flag(4)? },
            ("code", 3) if !f.flag(2)? => Self::Code { id: f.num(1)?, answer: None },
            ("code", 4) if f.flag(2)? => Self::Code { id: f.num(1)?, answer: Some(Secret::new(f.take(3))) },
            ("ssh", 3) if !f.flag(2)? => Self::Ssh { id: f.num(1)?, answer: None },
            ("ssh", 4) if f.flag(2)? => Self::Ssh { id: f.num(1)?, answer: Some(Secret::new(f.take(3))) },
            ("still-restarting", 3) => Self::StillRestarting { id: f.num(1)?, wait: f.flag(2)? },
            ("without-nla", 3) => Self::WithoutNla { id: f.num(1)?, go: f.flag(2)? },
            ("gateway", 3) => Self::Gateway { id: f.num(1)?, accepted: f.flag(2)? },
            ("join", 4) => Self::Join {
                id: f.num(1)?,
                answer: match f.0[2].as_str() {
                    "connect" => JoinAnswer::Connect,
                    "joined" => JoinAnswer::Joined,
                    "cancelled" => JoinAnswer::Cancelled,
                    "failed" => JoinAnswer::Failed(f.take(3)),
                    _ => return None,
                },
            },
            ("screens", 3) if !f.flag(2)? => Self::Screens { id: f.num(1)?, answer: None },
            ("screens", 5) if f.flag(2)? => {
                let place = |p: &str| {
                    let mut n = p.split(',');
                    let place = (n.next()?.parse().ok()?, n.next()?.parse().ok()?, n.next()?.parse().ok()?);
                    n.next().is_none().then_some(place)
                };
                let places = f.0[4].split(';').map(place).collect::<Option<_>>()?;
                Self::Screens { id: f.num(1)?, answer: Some(ScreensAnswer { primary: f.num(3)?, places }) }
            }
            _ => return None,
        })
    }
}

/// Reads lines from a stream into a fixed buffer that is wiped as it is used and when
/// dropped (no `BufReader`, whose buffer would keep a password after it is freed).
pub struct LineReader<R> {
    inner: R,
    buf: Box<[u8]>,
    len: usize,
}

impl<R: Read> LineReader<R> {
    pub fn new(inner: R) -> Self {
        Self { inner, buf: vec![0u8; MAX_LINE].into_boxed_slice(), len: 0 }
    }

    /// The next line without its newline; `None` at end of input (a partial last line is
    /// dropped). A line longer than [`MAX_LINE`] or not UTF-8 is an `InvalidData` error.
    pub fn read_line(&mut self) -> io::Result<Option<Zeroizing<String>>> {
        loop {
            if let Some(pos) = self.buf[..self.len].iter().position(|&c| c == b'\n') {
                let mut bytes = Vec::with_capacity(pos);
                bytes.extend_from_slice(&self.buf[..pos]);
                let rest = self.len - (pos + 1);
                self.buf.copy_within(pos + 1..self.len, 0);
                self.buf[rest..self.len].zeroize();
                self.len = rest;
                return match String::from_utf8(bytes) {
                    Ok(s) => Ok(Some(Zeroizing::new(s))),
                    Err(e) => {
                        e.into_bytes().zeroize();
                        Err(io::Error::new(io::ErrorKind::InvalidData, "a line that isn't UTF-8"))
                    }
                };
            }
            if self.len == self.buf.len() {
                self.buf.zeroize();
                self.len = 0;
                return Err(io::Error::new(io::ErrorKind::InvalidData, "a line too long"));
            }
            match self.inner.read(&mut self.buf[self.len..]) {
                Ok(0) => {
                    self.buf[..self.len].zeroize();
                    self.len = 0;
                    return Ok(None);
                }
                Ok(n) => self.len += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
}

impl<R> LineReader<R> {
    /// Whether [`read_line`](Self::read_line) has a line without reading more.
    pub fn has_line(&self) -> bool {
        self.buf[..self.len].contains(&b'\n')
    }

    /// The stream read from (to shut it down when reading stops).
    pub fn get_ref(&self) -> &R {
        &self.inner
    }
}

impl<R> Drop for LineReader<R> {
    fn drop(&mut self) {
        self.buf.zeroize();
    }
}

/// Whether we run under WSL, where Windows' own programs can be run (its browser, its
/// registry). Says nothing about the compositor: see [`is_wslg`].
pub fn is_wsl() -> bool {
    static WSL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *WSL.get_or_init(|| {
        std::env::var_os("WSL_DISTRO_NAME").is_some()
            || std::fs::read_to_string("/proc/sys/kernel/osrelease").is_ok_and(|r| r.to_ascii_lowercase().contains("microsoft"))
    })
}

/// Whether the Wayland compositor is WSLg's (its quirks are worked around only then):
/// its socket lies under `/mnt/wslg`. WSL can run without it (another compositor, or
/// none), so neither [`is_wsl`] nor [`has_dxg`] tells.
pub fn is_wslg() -> bool {
    static WSLG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *WSLG.get_or_init(|| {
        let display = std::env::var_os("WAYLAND_DISPLAY").unwrap_or_else(|| "wayland-0".into());
        let path = if std::path::Path::new(&display).is_absolute() {
            std::path::PathBuf::from(&display)
        } else {
            let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") else { return false };
            std::path::Path::new(&dir).join(&display)
        };
        socket_is_wslg(&path)
    })
}

/// Whether the Wayland socket at `path` is WSLg's (it resolves under `/mnt/wslg`).
fn socket_is_wslg(path: &std::path::Path) -> bool {
    std::fs::canonicalize(path).is_ok_and(|p| p.starts_with("/mnt/wslg"))
}

/// Whether WSL's GPU device is here, so Mesa's `d3d12` driver can use the GPU.
pub fn has_dxg() -> bool {
    std::path::Path::new("/dev/dxg").exists()
}

/// The app_id rustytsc's windows carry, which desktops match to the desktop entry for the
/// icon: the entry's name (`data/io.github.hlalumiere.rustytsc.desktop`). WSLg keys each
/// entry by the last dot-separated part of its file name only and compares the app_id to
/// that as it is, so there the app_id is that part.
pub fn app_id() -> &'static str {
    if is_wslg() {
        "rustytsc"
    } else {
        APP_ID
    }
}

/// The application's id: the desktop entry's name, the D-Bus name, the icon name.
pub const APP_ID: &str = "io.github.hlalumiere.rustytsc";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screens_and_their_answer_come_through() {
        let one = Screen { id: 0, x: -1920, y: 40, width: 1920, height: 1080, pixels: (2880, 1620), name: "DP-1".into(), model: "A\tmodel, 27\"".into() };
        let two = Screen { id: 1, x: 0, y: 0, name: String::new(), model: String::new(), ..one.clone() };
        let ask = ToLauncher::Screens { id: 7, places: true, choose: false, remember: true, primary: 1, screens: vec![one, two] };
        assert_eq!(ToLauncher::decode(&ask.encode()), Some(ask));
        for answer in [None, Some(ScreensAnswer { primary: 1, places: vec![(0, -1920, 40), (1, 0, 0)] })] {
            let m = ToSession::Screens { id: 7, answer };
            assert_eq!(ToSession::decode(&m.encode()), Some(m));
        }
        for bad in ["screens\t7\t1\t1\t1\t0", "screens\t7\t1\t1\t1\t0\t0,1,2\tDP-1\t", "screens\t7\t1\t1\t1\t0\tx\tDP-1\t"] {
            assert_eq!(ToLauncher::decode(bad), None, "{bad}");
        }
        for bad in ["screens\t7\t1\t0\t", "screens\t7\t1\t0\t0,1", "screens\t7\t1\t0\t0,1,2,3"] {
            assert_eq!(ToSession::decode(bad), None, "{bad}");
        }
    }

    #[test]
    fn wslg_is_told_by_its_socket() {
        let dir = std::env::temp_dir().join(format!("rustytsc-wslg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("wayland-0");
        std::fs::write(&sock, b"").unwrap();
        assert!(!socket_is_wslg(&sock));
        assert!(!socket_is_wslg(&dir.join("missing")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn requests_round_trip() {
        let all = [
            ToLauncher::Credentials { id: 1, kind: AuthKind::Gateway, host: "gw.example".into(), user: "CORP\\al\tice".into(), retry: true, remember: false, privacy: Privacy::Private, redirected: Some(Redirected { from: "farm".into(), to: "host\t7".into() }), accepted: false, allow_always: false, also_for: Some("host\t7".into()) },
            ToLauncher::Credentials { id: 2, kind: AuthKind::FidoPin, host: String::new(), user: String::new(), retry: false, remember: true, privacy: Privacy::Private, redirected: None, accepted: false, allow_always: false, also_for: None },
            ToLauncher::Credentials { id: 6, kind: AuthKind::Password, host: "h:5901".into(), user: String::new(), retry: false, remember: true, privacy: Privacy::Plain, redirected: None, accepted: true, allow_always: false, also_for: None },
            ToLauncher::Credentials { id: 8, kind: AuthKind::Password, host: "h:5901".into(), user: String::new(), retry: true, remember: true, privacy: Privacy::Unchecked, redirected: None, accepted: false, allow_always: true, also_for: None },
            ToLauncher::Key { id: 7, host: "h".into(), port: 5901, bits: 2048, sha1: "aa:bb".into(), sha256: "cc:dd".into(), previous: "ee:ff".into(), changed: true, allow_always: false },
            ToLauncher::Unprotected { id: 9, host: "h".into(), port: 5901, privacy: Privacy::Plain, before: true, password: false, allow_always: true },
            ToLauncher::Unprotected { id: 10, host: "h".into(), port: 5901, privacy: Privacy::Unchecked, before: false, password: true, allow_always: false },
            ToLauncher::Certificate {
                id: 3,
                host: "h".into(),
                port: 3389,
                gateway: false,
                subject: "CN=h\nO=x".into(),
                issuer: "CN=ca\\".into(),
                fingerprint: "aa:bb".into(),
                previous: String::new(),
                changed: false,
                mismatch: true,
                allow_always: true,
            },
            ToLauncher::Consent {
                id: 4,
                heading: "The publisher can't be identified.".into(),
                summary: "Remote computer: h\nRequests access to: Drives".into(),
                host: "h".into(),
                requested: vec!["drives".into(), "clipboard".into()],
                preset: vec![],
                remember: true,
            },
            ToLauncher::Ssh { id: 11, jump: "ada@lab".into(), text: "Are you sure\n(yes/no)? ".into(), choice: true, retry: false },
            ToLauncher::Code { id: 12, host: "pve.example:8006".into(), text: "Type the\tcode.".into(), retry: true },
            ToLauncher::Gateway { id: 5, consent: true, text: "Terms:\n\tbe nice \\o/".into(), ask: true },
            ToLauncher::Gateway { id: 0, consent: false, text: "Maintenance at 6".into(), ask: false },
            ToLauncher::Status(Status::Connecting { host: "h".into() }),
            ToLauncher::Status(Status::Connected),
            ToLauncher::Status(Status::Reconnecting { attempt: 2, max: 20 }),
            ToLauncher::Status(Status::Restarting(Restart::GoingDown { left: 60 })),
            ToLauncher::Status(Status::Restarting(Restart::ComingBack { left: 7 })),
            ToLauncher::Status(Status::Restarting(Restart::Connecting)),
            ToLauncher::StillRestarting { id: 9 },
            ToLauncher::WithoutNla { id: 12, host: "pc.example".into() },
            ToLauncher::Status(Status::Cancelled),
            ToLauncher::Status(Status::Ended { ok: false, message: "Connection failed: refused".into() }),
            ToLauncher::Status(Status::Ended { ok: true, message: String::new() }),
        ];
        for m in all {
            let l = m.encode();
            assert!(l.ends_with('\n') && l.matches('\n').count() == 1, "{l:?}");
            assert_eq!(ToLauncher::decode(&l), Some(m));
        }
    }

    fn join(settings: usize) -> Join {
        Join {
            program: "||word".into(),
            arguments: "/n \"C:\\a\tb.docx\"".into(),
            name: "Word".into(),
            computer: "h.example:3389".into(),
            account: "corp\\alice".into(),
            settings: (0..settings).map(|i| (format!("setting {i}"), format!("{i:032x}"))).collect(),
            alone: settings == 0,
        }
    }

    /// Every bit of what is compared, or nothing: a line cut short, or with more settings
    /// than a session names, is no question.
    #[test]
    fn a_program_to_join_comes_through_whole() {
        for n in [0, 1, JOIN_SETTINGS] {
            let m = ToLauncher::Join { id: 3, join: join(n) };
            assert_eq!(ToLauncher::decode(&m.encode()), Some(m));
        }
        let desktop = ToLauncher::Join { id: 4, join: Join { program: String::new(), arguments: String::new(), name: String::new(), ..join(0) } };
        assert_eq!(ToLauncher::decode(&desktop.encode()), Some(desktop));
        assert_eq!(ToLauncher::decode(&ToLauncher::Join { id: 3, join: join(JOIN_SETTINGS + 1) }.encode()), None);
        let l = ToLauncher::Join { id: 3, join: join(2) }.encode();
        let cut = l.trim_end().rsplit_once('\t').unwrap().0;
        assert_eq!(ToLauncher::decode(cut), None);
        assert_eq!(ToLauncher::decode("join\t1\t0\tp\ta\tn\tc"), None);
        assert_eq!(ToSession::decode("join\t1\tmaybe\t"), None);
        // The longest a server takes fits in a line, whatever it is made of.
        let longest = Join { program: "\\".repeat(260), arguments: "\u{20ac}".repeat(8000), ..join(JOIN_SETTINGS) };
        assert!(ToLauncher::Join { id: u32::MAX, join: longest }.encode().len() <= MAX_LINE);
        // Neither the document nor the account in a log.
        let shown = format!("{:?}", ToLauncher::Join { id: 1, join: join(1) });
        assert!(!shown.contains("docx") && !shown.contains("alice"), "{shown}");
    }

    #[test]
    fn an_account_is_the_same_however_it_is_written() {
        assert_eq!(account_key("Alice", "CORP"), "corp\\alice");
        assert_eq!(account_key("CORP\\alice", "other"), "corp\\alice");
        assert_eq!(account_key("alice@Corp.example", "corp"), "alice@corp.example");
        assert_eq!((account_key(" alice ", "").as_str(), account_key("", "corp").as_str()), ("alice", ""));
    }

    #[test]
    fn a_redirection_names_both_computers() {
        assert_eq!(Redirected { from: "farm".into(), to: "host7".into() }.text(), "farm redirected this connection to host7.");
    }

    #[test]
    fn answers_round_trip() {
        let all = [
            ToSession::Credentials { id: 1, answer: None },
            ToSession::Credentials { id: 2, answer: Some(CredAnswer { user: "CORP\\alice".into(), password: Secret::new("p\tw\\x\n".into()), remember: true, always: false }) },
            ToSession::Credentials { id: 9, answer: Some(CredAnswer { user: String::new(), password: Secret::new("p".into()), remember: false, always: true }) },
            ToSession::Certificate { id: 3, decision: CertDecision::Always },
            ToSession::Consent { id: 4, allowed: None, remember: false },
            ToSession::Consent { id: 5, allowed: Some(vec![]), remember: true },
            ToSession::Consent { id: 6, allowed: Some(vec!["clipboard".into(), "drives".into()]), remember: false },
            ToSession::Gateway { id: 7, accepted: true },
            ToSession::Gateway { id: 8, accepted: false },
            ToSession::StillRestarting { id: 9, wait: true },
            ToSession::Code { id: 14, answer: None },
            ToSession::Code { id: 15, answer: Some(Secret::new("123 456".into())) },
            ToSession::WithoutNla { id: 12, go: true },
            ToSession::WithoutNla { id: 13, go: false },
            ToSession::Join { id: 10, answer: JoinAnswer::Connect },
            ToSession::Join { id: 11, answer: JoinAnswer::Joined },
            ToSession::Join { id: 12, answer: JoinAnswer::Cancelled },
            ToSession::Join { id: 13, answer: JoinAnswer::Failed("no\tsuch\nprogram".into()) },
        ];
        for m in all {
            let l = m.encode();
            assert_eq!(ToSession::decode(&l).as_ref(), Some(&m), "{l:?}");
            assert_eq!(ToSession::decode(&l).unwrap().id(), m.id());
        }
    }

    #[test]
    fn junk_is_not_a_message() {
        for l in ["", "credentials", "credentials\tx\t0", "certificate\t1\tmaybe", "consent\t1\t2\t\t0", "gateway\t1\tyes", "hello\n"] {
            assert_eq!(ToSession::decode(l), None, "{l:?}");
        }
        for l in ["", "credentials\t1\tnobody\th\tu\t0\t0", "ended\t1", "certificate\t1", "unprotected\t1\th\t5901\topen\t0\t0\t0"] {
            assert_eq!(ToLauncher::decode(l), None, "{l:?}");
        }
    }

    #[test]
    fn a_password_alone_has_no_user() {
        assert!(AuthKind::Server.has_user() && AuthKind::Gateway.has_user());
        assert!(!AuthKind::Password.has_user() && !AuthKind::SmartcardPin.has_user() && !AuthKind::FidoPin.has_user());
        assert!(!AuthKind::Password.is_pin());
        // A session of the version before (no word on who else gets them) isn't read as one
        // of ours, nor is a word we don't know.
        assert_eq!(ToLauncher::decode("credentials\t1\tserver\th\t\t0\t0\tprivate\t0\t\t\t0\t0\n"), None);
        assert_eq!(ToLauncher::decode("credentials\t1\tserver\th\t\t0\t0\tsecret\t0\t\t\t0\t0\t\n"), None);
        assert!(ToLauncher::decode("credentials\t1\tserver\th\t\t0\t0\tprivate\t0\t\t\t0\t0\t\n").is_some());
    }

    #[test]
    fn the_first_line_says_the_version() {
        assert_eq!(hello().as_str(), format!("hello\t{VERSION}\n"));
        assert_eq!(hello_version(&hello()), Some(VERSION));
        assert_eq!(hello_version("hello\t7\n"), Some(7));
        for l in ["hello", "hello\t", "hello\tx", "hello\t1\t2", "connected"] {
            assert_eq!(hello_version(l), None, "{l:?}");
        }
        // Not a message either side handles: launchers from before it skip it.
        assert_eq!(ToLauncher::decode(&hello()), None);
    }

    #[test]
    fn the_launcher_stops_at_another_version_or_a_line_it_cant_read() {
        assert_eq!(from_session(&hello()), Ok(None));
        let m = ToLauncher::Status(Status::Connected);
        assert_eq!(from_session(&m.encode()), Ok(Some(m)));
        assert_eq!(from_session("hello\t99\n"), Err(format!("it speaks prompt protocol 99, not {VERSION}")));
        assert!(from_session("certificate\t1\n").is_err());
    }

    #[test]
    fn debug_hides_the_password() {
        let a = CredAnswer { user: "u".into(), password: Secret::new("hunter2".into()), remember: false, always: false };
        assert!(!format!("{a:?}").contains("hunter2"));
    }

    #[test]
    fn requests_too_long_for_a_line_are_cut_to_fit() {
        // A certificate whose names print to more than a line holds.
        let subject = format!("CN={}", "s".repeat(40 * 1024));
        let issuer = format!("O={}", "i\\".repeat(20 * 1024));
        let m = ToLauncher::Certificate {
            id: 3,
            host: "pc.example".into(),
            port: 3389,
            gateway: false,
            subject: subject.clone(),
            issuer: issuer.clone(),
            fingerprint: "ab:cd".into(),
            previous: String::new(),
            changed: false,
            mismatch: true,
            allow_always: true,
        };
        let line = m.encode();
        assert!(line.len() <= MAX_LINE, "{}", line.len());
        let read = LineReader::new(line.as_bytes()).read_line().unwrap().unwrap();
        let Some(ToLauncher::Certificate { host, subject: s, issuer: i, fingerprint, mismatch, .. }) = ToLauncher::decode(&read) else { panic!("not a certificate") };
        assert_eq!((host.as_str(), fingerprint.as_str(), mismatch), ("pc.example", "ab:cd", true));
        // The longest (the issuer, its backslashes escaped) is cut, the other kept whole.
        assert_eq!(s, subject);
        assert!(i.ends_with(CUT) && issuer.starts_with(&i[..i.len() - CUT.len()]), "{}", i.len());
        // Cut no more than needed: the line is nearly full.
        assert!(line.len() > MAX_LINE - 16, "{}", line.len());
        // Multi-byte characters are cut on a boundary.
        let m = ToLauncher::Gateway { id: 1, consent: true, text: "é".repeat(MAX_LINE), ask: true };
        let line = m.encode();
        assert!(line.len() <= MAX_LINE);
        assert!(matches!(ToLauncher::decode(&line), Some(ToLauncher::Gateway { text, .. }) if text.ends_with(CUT)));
        // A line that fits is left alone.
        let m = ToLauncher::Gateway { id: 1, consent: true, text: "terms".into(), ask: true };
        assert_eq!(m.encode().as_str(), "gateway\t1\t1\tterms\t1\n");
    }

    #[test]
    fn reader_splits_lines_and_stops_at_eof() {
        let data = b"one\ntwo\nthree";
        let mut r = LineReader::new(&data[..]);
        assert_eq!(r.read_line().unwrap().as_deref().map(String::as_str), Some("one"));
        assert_eq!(r.read_line().unwrap().as_deref().map(String::as_str), Some("two"));
        assert!(r.read_line().unwrap().is_none()); // "three" has no newline
    }

    #[test]
    fn reader_refuses_huge_and_invalid_lines() {
        let big = vec![b'x'; MAX_LINE + 10];
        assert_eq!(LineReader::new(&big[..]).read_line().unwrap_err().kind(), io::ErrorKind::InvalidData);
        let bad = b"\xff\xfe\n";
        assert_eq!(LineReader::new(&bad[..]).read_line().unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn reader_takes_lines_split_across_reads() {
        struct Drip(Vec<u8>);
        impl Read for Drip {
            fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
                if self.0.is_empty() {
                    return Ok(0);
                }
                out[0] = self.0.remove(0);
                Ok(1)
            }
        }
        let mut r = LineReader::new(Drip(b"ab\ncd\n".to_vec()));
        assert_eq!(r.read_line().unwrap().unwrap().as_str(), "ab");
        assert_eq!(r.read_line().unwrap().unwrap().as_str(), "cd");
        assert!(r.read_line().unwrap().is_none());
    }
}
