//! RDP's glue: its start ([`prepare`], FreeRDP's settings from the file and the
//! switches) and the FreeRDP [`Handler`]. The handler runs on FreeRDP's threads, answers
//! prompts on the terminal, copies paints into the shared
//! [`Desktop`](crate::desktop::Desktop) and tells the Wayland thread what happened in the
//! session's own terms ([`crate::events`]).

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use freerdp::sys::{
    FreeRDP_Settings_Keys_Bool as B, FreeRDP_Settings_Keys_String as S, FreeRDP_Settings_Keys_UInt32 as U,
};
use freerdp::{AuthReason, AuthRequest, DisconnectReason, FileTrust, Frame, GatewayMessage, Handler, LogonError, Settings};
use rdpfile::{RdpConfig, RdpFile};
use remote::{CertificateDecision, CertificateInfo, ClipboardEvent, Credentials, EndReason, PointerUpdate};
use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::cli;
use crate::events::{ClipEvent, Event, Shared};
use crate::kerberos::Kerberos;
use crate::keyring::{self, Found, Kind, Target};
use crate::prompt;
use crate::tunnel::{self, Jump};

/// What only RDP tells the Wayland thread ([`Event::Rdp`]): the session's shared code
/// hands it to RDP's own (RemoteApp's windows are `app/rail.rs`).
pub enum RdpEvent {
    /// RemoteApp: a window or channel event.
    Rail(freerdp::RailEvent),
}

/// What only RDP is told from the Wayland thread ([`command`] sends it).
#[derive(Debug)]
pub enum RdpCommand {
    /// RemoteApp: a command for a window or the channel.
    Rail(freerdp::RailCommand),
}

/// Send `c` to `session` when it is RDP's; no other protocol's session has a use for
/// it. False if it wasn't sent (not RDP's, or the session has ended).
pub fn command(session: &dyn remote::Backend, c: RdpCommand) -> bool {
    let Some(s) = session.as_any().downcast_ref::<freerdp::SessionHandle>() else { return false };
    match c {
        RdpCommand::Rail(c) => s.rail(c),
    }
}

/// An RDP connection ready to start ([`crate::module::Module`]): FreeRDP's settings, and
/// what the handler takes from the switches.
pub struct Start {
    settings: Settings,
    /// Nothing is kept on this machine (`/public`): no certificate stored, no keyring.
    public: bool,
    pinned: bool,
    keyring: KeyringState,
    /// Our own player's jitter buffer target, in ms; `None`: FreeRDP's PulseAudio
    /// backend (`--audio-backend=freerdp`, to compare).
    native_audio: Option<u32>,
    audio_quality: u16,
    location: Option<freerdp::Position>,
    /// The SSH tunnel that every connection of the session's goes through.
    tunnel: Option<Arc<tunnel::Ssh>>,
    /// Kerberos through it.
    kerberos: Option<Arc<Kerberos>>,
}

/// RDP's connection from `file` (as applied) and the switches, with a desktop of
/// `width`×`height`.
pub fn prepare(opts: &cli::Options, file: Option<&RdpFile>, cfg: &RdpConfig, width: u32, height: u32) -> Result<Start, String> {
    let mut settings = build_settings(opts, file, cfg, width, height).map_err(|e| format!("settings: {e}"))?;
    let jump = file.map_or(Ok(None), Jump::of)?;
    let tunnel = match &jump {
        Some(jump) => {
            settings.through_a_tunnel(&jump.folder()).map_err(|e| format!("settings: {e}"))?;
            // (No computer: the shared start says so.)
            settings.first_stop().map(|(host, port)| tunnel::Ssh::new(jump.clone(), &host, vec![port]).map(tunnel::Ssh::and_further)).transpose()?.map(Arc::new)
        }
        None => None,
    };
    let kerberos = match (&tunnel, file) {
        (Some(tunnel), Some(file)) => {
            let kerberos = Kerberos::new(tunnel.clone(), file)?;
            // (As the switches and the file have it: FreeRDP doesn't always ask.)
            if let Some(k) = &kerberos {
                k.account(settings.get_string(S::FreeRDP_Username).as_deref(), settings.get_string(S::FreeRDP_Domain).as_deref(), settings.server_hostname().as_deref());
            }
            kerberos
        }
        _ => None,
    };
    Ok(Start {
        settings,
        tunnel,
        kerberos,
        public: opts.public,
        pinned: !opts.cert_fingerprints.is_empty(),
        keyring: KeyringState {
            allowed: !opts.public,
            always_prompt: opts.prompt || cfg.security.prompt_for_credentials,
            from_elsewhere: opts.file_from_elsewhere(),
            through: jump,
            ..Default::default()
        },
        native_audio: (opts.audio_backend == cli::AudioBackend::Native).then(|| opts.audio_latency.unwrap_or(audio::DEFAULT_TARGET_MS)),
        // mstsc's default is to let the server adjust to the connection.
        audio_quality: file.and_then(|f| f.get_int("audioqualitymode")).filter(|q| (0..=2).contains(q)).unwrap_or(0) as u16,
        location: opts.location.map(|(latitude, longitude, altitude)| freerdp::Position { latitude, longitude, altitude }),
    })
}

impl crate::module::Module for Start {
    fn host(&self) -> String {
        self.settings.server_hostname().unwrap_or_default()
    }

    fn port(&self) -> u16 {
        u16::try_from(self.settings.get_u32(U::FreeRDP_ServerPort)).unwrap_or(rdpfile::DEFAULT_PORT)
    }

    fn set_layout(&mut self, layout: &layout::Layout) -> Result<(), String> {
        self.settings.set_layout(layout).map_err(|e| format!("monitor layout: {e}"))
    }

    fn set_scale(&mut self, desktop: u32, device: u32) -> Result<(), String> {
        self.settings.set_scale(desktop, device).map_err(|e| format!("scale: {e}"))
    }

    fn start(self: Box<Self>, shared: Arc<Shared>, tx: Sender<Event>) -> Result<Box<dyn remote::Backend>, String> {
        // Never around the tunnel that was asked for.
        if self.keyring.through.is_some() && self.tunnel.is_none() {
            return Err("the SSH tunnel leads nowhere: no computer to connect to was given".into());
        }
        let bridge = Bridge {
            audio: self.native_audio.map(|ms| (ms, shared.audio.clone())),
            shared,
            tx,
            allow_store: !self.public,
            pinned: self.pinned,
            authentication_level: self.settings.get_u32(U::FreeRDP_AuthenticationLevel),
            attempts: Default::default(),
            keyring: self.keyring,
            cursors: Default::default(),
            audio_quality: self.audio_quality,
            location: self.location,
            gateway: Default::default(),
            kerberos: self.kerberos,
        };
        let tunnel = self.tunnel.map(|t| t as Arc<dyn remote::Tunnel>);
        let session = freerdp::Session::start_through(self.settings, tunnel, bridge).map_err(|e| format!("session: {e}"))?;
        Ok(Box::new(session))
    }
}

/// The port of an RD Gateway whose address names none (HTTPS).
pub(crate) const GATEWAY_PORT: u16 = 443;

/// FreeRDP settings from the file (see `applied_file` in main.rs) and the switches, which win over
/// the file. One window for now: multi-monitor settings are turned off.
pub(crate) fn build_settings(opts: &cli::Options, file: Option<&RdpFile>, cfg: &RdpConfig, width: u32, height: u32) -> Result<Settings, freerdp::Error> {
    let mut s = Settings::new()?;
    s.apply_client_defaults()?;
    if let Some(f) = file {
        s.apply_rdp_file(f, FileTrust::Trusted)?;
    }
    if let Some(v) = &opts.server {
        let a = rdpfile::Address::of_rdp(v).ok_or(freerdp::Error::Setting("/v: address"))?;
        s.set_server(&a.host, a.port)?;
    }
    if let Some(g) = &opts.gateway {
        let a = rdpfile::Address::parse(g, GATEWAY_PORT).ok_or(freerdp::Error::Setting("/g: address"))?;
        s.set_string(S::FreeRDP_GatewayHostname, Some(&a.host))?;
        s.set_u32(U::FreeRDP_GatewayPort, a.port.into())?;
        s.set_bool(B::FreeRDP_GatewayEnabled, true)?;
    }
    if opts.admin {
        s.set_bool(B::FreeRDP_ConsoleSession, true)?;
    }
    if opts.restricted_admin {
        s.set_bool(B::FreeRDP_RestrictedAdminModeRequired, true)?;
    }
    if opts.remote_guard {
        s.set_bool(B::FreeRDP_RemoteCredentialGuard, true)?;
    }
    if opts.prompt {
        s.set_string(S::FreeRDP_Password, None)?;
    }
    if let Some(u) = &opts.user {
        // DOMAIN\user and user@domain as mstsc takes them, unless --domain says otherwise.
        let (domain, user) = match u.split_once('\\') {
            Some((d, u)) => (Some(d), u),
            None => (None, u.as_str()),
        };
        s.set_string(S::FreeRDP_Username, Some(user))?;
        if let Some(d) = domain.filter(|_| opts.domain.is_none()) {
            s.set_string(S::FreeRDP_Domain, Some(d))?;
        }
    }
    if let Some(d) = &opts.domain {
        s.set_string(S::FreeRDP_Domain, Some(d))?;
    }
    if !opts.cert_fingerprints.is_empty() {
        s.set_string(S::FreeRDP_CertificateAcceptedFingerprints, Some(&opts.cert_fingerprints.join(",")))?;
    }
    if opts.tcp_only {
        s.decline_udp()?;
        eprintln!("transport: TCP only (--tcp-only), a UDP tunnel will be declined");
    }
    // Auto-reconnect is on unless the file turns it off, as in mstsc (FreeRDP's default
    // is off, and its file parser only sets it when the key is there).
    s.set_bool(B::FreeRDP_AutoReconnectionEnabled, cfg.auto_reconnect)?;
    s.set_u32(U::FreeRDP_AutoReconnectMaxRetries, cfg.auto_reconnect_max_retries.clamp(1, 1000))?;
    for k in [B::FreeRDP_UseMultimon, B::FreeRDP_ForceMultimon, B::FreeRDP_SpanMonitors, B::FreeRDP_SmartSizing] {
        s.set_bool(k, false)?;
    }
    s.set_u32(U::FreeRDP_DesktopWidth, width)?;
    s.set_u32(U::FreeRDP_DesktopHeight, height)?;
    if s.classic_on_lan()? {
        eprintln!("connection speed: LAN, since auto-detect makes the server send few updates without the graphics pipeline");
    }
    Ok(s)
}

/// The handler behind the session: state for prompts, cursors and the shared desktop.
pub struct Bridge {
    pub shared: Arc<Shared>,
    pub tx: Sender<Event>,
    /// Offer "always trust" for certificates (false in `/public` mode).
    pub allow_store: bool,
    /// `--cert-fingerprint` was given: FreeRDP accepts those certificates itself, and any
    /// other that would need a question is refused without one.
    pub pinned: bool,
    /// FreeRDP's AuthenticationLevel as the connection uses it (the file's `authentication
    /// level`, after `restrict` and `--set`): 1, "Do not connect", refuses a certificate
    /// that can't be verified without asking.
    pub authentication_level: u32,
    /// Authentication requests answered so far, by kind.
    pub attempts: Attempts,
    /// Saved credentials: what may be used and what waits to be saved.
    pub keyring: KeyringState,
    /// Server pointer shapes by FreeRDP id, ready to show.
    pub cursors: crate::cursor::Shapes,
    /// Play remote audio through our player: its jitter buffer target and the
    /// statistics it fills (`None`: FreeRDP's own PulseAudio backend).
    pub audio: Option<(u32, Arc<audio::Stats>)>,
    /// The file's `audioqualitymode` (0 adjust to the connection, 1 medium, 2 high).
    pub audio_quality: u16,
    /// `--location`: the position sent when the remote asks, instead of the system's.
    pub location: Option<freerdp::Position>,
    /// The RD Gateway's messages answered so far.
    pub gateway: crate::gateway::Seen,
    /// Kerberos through the SSH tunnel, which is told who signs in, and where.
    pub kerberos: Option<Arc<Kerberos>>,
}

/// Credentials requests answered so far, counted apart for the RD Gateway and the remote
/// computer: the gateway may ask once in every sign-in attempt, and that mustn't use up
/// the computer's tries. FreeRDP's retries (three attempts) bound the computer's
/// requests; this only stops a loop.
#[derive(Debug, Default)]
pub struct Attempts {
    server: u32,
    gateway: u32,
    /// A request was refused for being one too many.
    pub gave_up: bool,
}

impl Attempts {
    /// Requests of one kind answered before giving up.
    const MAX: u32 = 3;

    /// Count a request (`gateway`: for the RD Gateway). False, and given up, once it is
    /// one more than [`Self::MAX`] of its kind.
    fn admit(&mut self, gateway: bool) -> bool {
        let n = if gateway { &mut self.gateway } else { &mut self.server };
        *n += 1;
        if *n > Self::MAX {
            self.gave_up = true;
        }
        !self.gave_up
    }
}

/// The session's use of the keyring (see [`crate::keyring`]).
#[derive(Default)]
pub struct KeyringState {
    /// Use and offer the keyring at all (not with `/public`).
    pub allowed: bool,
    /// Ask even when credentials are saved (`/prompt`); saving is still offered.
    pub always_prompt: bool,
    /// The file that names the computer isn't the user's own: a saved gateway password
    /// that the computer would get too isn't given unasked ([`credentials_for`]).
    pub from_elsewhere: bool,
    /// The SSH computer the way goes through: what is saved is kept apart by it.
    pub through: Option<Jump>,
    /// Hosts whose saved credentials were offered once; a second request for one means
    /// they were rejected, so it prompts.
    pub tried: std::collections::HashSet<Target>,
    /// Typed credentials to save once the server says that they are good (which some
    /// never do: see [`drop_unconfirmed`]), and when they were typed.
    pub to_save: ToSave,
    /// What each sign-in under way was given, if it wasn't the keyring's saved ones: to
    /// be held in the keyring once the connection is up. A smart card's PIN beside a
    /// password ([`Asked`]): neither is given where the other is asked for.
    pub to_hold: Vec<(Asked, keyring::Saved)>,
    /// What signed the session in, held in the keyring until it ends ([`keyring::Held`]:
    /// in the keyring's memory, never on disk). A reconnect signs in with it: neither
    /// the session nor FreeRDP's settings keep a password once the connection is up.
    pub held: Vec<(Asked, keyring::Held)>,
    /// The connection broke, and FreeRDP is making it again.
    pub back: bool,
    /// The "not available" note was shown.
    pub said_unavailable: bool,
}

type ToSave = Arc<Mutex<Vec<(Target, keyring::Saved, Instant)>>>;

/// How long a server that let the connection in has to say that the sign-in was good. It
/// may be the user's turn meanwhile, at the remote computer's own sign-in screen.
const CONFIRMED_WITHIN: Duration = Duration::from_secs(120);

/// Drop the credentials to save that were typed `limit` ago or longer: the session keeps
/// no password while it waits for a word that may never come.
fn drop_unconfirmed(to_save: &Mutex<Vec<(Target, keyring::Saved, Instant)>>, limit: Duration) {
    to_save.lock().unwrap_or_else(PoisonError::into_inner).retain(|(t, _, typed)| {
        let keep = typed.elapsed() < limit;
        if !keep {
            eprintln!("keyring: the credentials for {} weren't saved: the remote computer didn't say whether they were right", t.describe());
        }
        keep
    });
}

/// What a sign-in asked for: the computer's or the gateway's credentials, or (`true`) a
/// smart card's PIN for it.
type Asked = (Target, bool);

/// A sign-in's answer: the runner's credentials, else those held for this session (on a
/// reconnect, and for the gateway of a session that was redirected), else the keyring's
/// saved ones (once per host and connection), else a prompt that offers to remember what
/// was typed; given up after two rejected attempts.
/// For a computer a server redirected to, only what was typed for it in this session
/// answers without a prompt: the server chose it, so it mustn't choose which saved
/// password is sent where. That holds for what asks here. A redirection while a
/// connection is being made doesn't: FreeRDP passes on what the first computer was given
/// (farms need it), and forgets it once the connection is up.
/// The same for a computer named by a file from elsewhere, where it is given what the
/// gateway is: the file mustn't choose who gets the gateway's saved password. It is given
/// unasked only when the same account and password are saved for that computer too, which
/// "remember" does, asked about both.
fn credentials_for(attempts: &mut Attempts, keyring: &mut KeyringState, req: &AuthRequest) -> Option<Credentials> {
    // A security key's PIN is asked for by a program on the remote computer, whenever
    // it uses the key: no part of the sign-in, so not counted with its requests (the
    // third, counted, ended the session as too many failed attempts) and kept nowhere.
    if req.reason == AuthReason::FidoPin {
        return prompt::credentials(&prompt_request(req), None).map(|a| a.credentials);
    }
    if !attempts.admit(req.reason == AuthReason::Gateway) {
        eprintln!("Too many failed attempts.");
        return None;
    }
    let kind = if req.reason == AuthReason::Gateway { Kind::Gateway } else { Kind::Server };
    let target = req.host.as_deref().and_then(|h| Target::through(kind, h, keyring.through.as_ref())).filter(|_| keyring.allowed);
    let asked = target.clone().map(|t| (t, req.reason == AuthReason::SmartcardPin));
    // Signed in here before in this session: what the keyring holds for it, unless it was
    // turned down. The gateway is the user's own choice, wherever a server redirects to,
    // but not where what it is given goes to that computer too.
    let known = keyring.back || (req.reason == AuthReason::Gateway && req.redirected.is_none());
    if let (true, false, Some(asked)) = (known, req.has_password || req.retry, &asked) {
        if let Some(held) = keyring.held.iter().find(|(held, _)| held == asked).and_then(|(_, held)| held.read()) {
            let what = if asked.1 { "PIN" } else { "credentials" };
            eprintln!("keyring: signing in again to {} with the {what} held for this session", asked.0.describe());
            let (domain, username) = prompt::split_account(&held.user);
            return Some(Credentials { username, domain, password: Some(held.password.clone()) });
        }
    }
    if req.reason == AuthReason::SmartcardPin {
        let c = prompt::credentials(&prompt_request(req), None)?.credentials;
        keyring.given(asked, &c);
        return Some(c);
    }
    if req.redirected.is_some() {
        // Not remembered either: it wouldn't be given next time.
        let c = prompt::credentials(&prompt_request(req), None)?.credentials;
        keyring.given(asked, &c);
        return Some(c);
    }
    if let Some(c) = prompt::from_runner() {
        keyring.given(asked, &c);
        return Some(c);
    }
    let mut can_save = false;
    let shared = shared_with(req).filter(|_| keyring.from_elsewhere);
    let computer = shared.and_then(|h| Target::through(Kind::Server, h, keyring.through.as_ref()));
    if !keyring.allowed && !keyring.said_unavailable {
        keyring.said_unavailable = true;
        eprintln!("keyring: not used (/public)");
    }
    if let Some(t) = &target {
        // A request again for the same host means what was given was rejected.
        keyring.unsaved().retain(|(s, ..)| s != t && Some(s) != computer.as_ref());
        let first = keyring.tried.insert(t.clone());
        let user = prompt::account(req.domain.as_deref(), req.username.as_deref());
        match keyring::lookup(t, user.as_deref()) {
            Found::Yes(saved) if first && !keyring.always_prompt && shared.is_some() && !computer.as_ref().is_some_and(|c| saved_too(c, &saved)) => {
                eprintln!("keyring: asking before the credentials saved for {} are used: the file isn't your own, and {} would get them too", t.describe(), prompt::clean(shared.unwrap_or_default(), false));
                can_save = true;
            }
            Found::Yes(saved) if first && !keyring.always_prompt => {
                eprintln!("keyring: signing in to {} as {} with the saved credentials", t.describe(), prompt::clean(&saved.user, false));
                let (domain, username) = prompt::split_account(&saved.user);
                return Some(Credentials { username, domain, password: Some(saved.password.clone()) });
            }
            Found::Yes(_) | Found::No => can_save = true,
            Found::Unavailable(why) if !keyring.said_unavailable => {
                keyring.said_unavailable = true;
                eprintln!("keyring: not available, so credentials can't be saved ({})", prompt::clean(&why, false));
            }
            Found::Unavailable(_) => {}
        }
    }
    if keyring.back && !(req.has_password || req.retry) {
        eprintln!("sign-in: asking for the credentials, to sign in again: the session keeps none, and none are held for it in the keyring");
    }
    let offer = target.as_ref().filter(|_| can_save).map(|t| match &computer {
        Some(c) => format!("{} and {}", t.describe(), c.describe()),
        None => t.describe(),
    });
    let prompt::Answer { credentials: c, remember, .. } = prompt::credentials(&prompt_request(req), offer.as_deref())?;
    keyring.given(asked, &c);
    if let (true, Some(t), Some(password)) = (remember, target, &c.password) {
        let user = prompt::account(c.domain.as_deref(), c.username.as_deref()).unwrap_or_default();
        // Saved once they are accepted (see `logged_on`).
        if let Some(c) = computer {
            keyring.save_later(c, keyring::Saved { user: user.clone(), password: password.clone() });
        }
        keyring.save_later(t, keyring::Saved { user, password: password.clone() });
    }
    Some(c)
}

/// The remote computer that gets the gateway's credentials too, unless it is the gateway.
fn shared_with(req: &AuthRequest) -> Option<&str> {
    req.also_for.as_deref().filter(|c| !req.host.as_deref().is_some_and(|gateway| gateway.eq_ignore_ascii_case(c)))
}

/// Whether the keyring holds the same account and password for `computer`: it would be
/// given them unasked anyway.
fn saved_too(computer: &Target, saved: &keyring::Saved) -> bool {
    matches!(keyring::lookup(computer, Some(&saved.user)), Found::Yes(its) if its.user.eq_ignore_ascii_case(&saved.user) && its.password == saved.password)
}

impl KeyringState {
    /// The credentials waiting to be saved.
    fn unsaved(&self) -> std::sync::MutexGuard<'_, Vec<(Target, keyring::Saved, Instant)>> {
        self.to_save.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn save_later(&self, target: Target, saved: keyring::Saved) {
        self.unsaved().push((target, saved, Instant::now()));
    }

    /// The connection is up: what is to be saved and wasn't yet waits for the server's
    /// word, but not for ever.
    fn await_word(&self) {
        if self.unsaved().is_empty() {
            return;
        }
        let to_save = Arc::downgrade(&self.to_save);
        std::thread::spawn(move || {
            std::thread::sleep(CONFIRMED_WITHIN);
            if let Some(to_save) = to_save.upgrade() {
                drop_unconfirmed(&to_save, CONFIRMED_WITHIN);
            }
        });
    }

    /// The connection broke and FreeRDP makes it again: each attempt is a sign-in of
    /// its own, with the saved credentials offered again.
    fn again(&mut self) {
        self.back = true;
        self.tried.clear();
    }

    /// A sign-in was given `c` for what it `asked`: held once the connection is up.
    fn given(&mut self, asked: Option<Asked>, c: &Credentials) {
        let (Some(asked), Some(password)) = (asked, &c.password) else { return };
        self.to_hold.retain(|(held, _)| *held != asked);
        let user = prompt::account(c.domain.as_deref(), c.username.as_deref()).unwrap_or_default();
        self.to_hold.push((asked, keyring::Saved { user, password: password.clone() }));
    }

    /// The connection is up: its sign-in is over, and the next one (a redirection's, a
    /// reconnect's) is offered the saved credentials again. What was typed is held, and
    /// what is to be saved waits for the server's word.
    fn up(&mut self) {
        self.back = false;
        self.tried.clear();
        self.hold();
        self.await_word();
    }

    /// The connection is up: what it was signed in with is held in the keyring, in
    /// place of what was held for the same computer or gateway before.
    fn hold(&mut self) {
        for (asked, given) in std::mem::take(&mut self.to_hold) {
            self.held.retain(|(held, _)| *held != asked);
            match keyring::hold(&asked.0, &given.user, &given.password) {
                Ok(held) => self.held.push((asked, held)),
                Err(why) => eprintln!("keyring: the credentials for {} can't be held for this session ({}): they are asked for again if the connection breaks", asked.0.describe(), prompt::clean(&why, false)),
            }
        }
    }

    /// The session has ended: nothing of it stays in the keyring.
    fn ended(&mut self) {
        self.to_hold.clear();
        self.held.clear();
        drop_unconfirmed(&self.to_save, Duration::ZERO);
    }
}

/// Why RemoteApp program `program` (as the server names it) didn't start.
pub fn not_started(program: &str, code: u16, raw: u32) -> String {
    format!("{} didn't start: {} (code {code}, 0x{raw:x})", prompt::clean(program, false), freerdp::exec_error(code))
}

impl Handler for Bridge {
    /// Graphics as GPU ops when the client draws with EGL.
    fn location(&mut self, tell: freerdp::TellPosition) -> Option<Box<dyn Send>> {
        match self.location {
            Some(p) => {
                tell(p);
                Some(Box::new(()))
            }
            None => crate::whereabouts::follow(tell),
        }
    }

    fn gpu_pipeline(&self) -> bool {
        self.shared.gpu_pipeline.load(Ordering::Acquire)
    }

    fn audio_target_ms(&self) -> Option<u32> {
        self.audio.as_ref().map(|(ms, _)| *ms)
    }

    fn audio_quality(&self) -> u16 {
        self.audio_quality
    }

    fn audio_output(&mut self) -> Option<Box<dyn freerdp::AudioOutput>> {
        let (ms, stats) = self.audio.as_ref()?;
        Some(Box::new(crate::sound::Output::new(*ms, stats.clone())))
    }

    /// Hand the frame to the Wayland thread ([`Shared::queue_frame`]).
    fn gfx_frame(&mut self, frame: remote::GfxFrame) {
        self.shared.queue_frame(&self.tx, frame);
    }

    fn authenticate(&mut self, req: &AuthRequest) -> Option<Credentials> {
        let given = credentials_for(&mut self.attempts, &mut self.keyring, req);
        if let (Some(kerberos), Some(c)) = (&self.kerberos, &given) {
            kerberos.account(c.username.as_deref(), c.domain.as_deref(), req.host.as_deref());
        }
        given
    }

    /// A `None` from `authenticate` was too many attempts, not the user cancelling.
    fn gave_up(&self) -> bool {
        self.attempts.gave_up
    }

    /// Prompt on the terminal; rejects without one. FreeRDP calls this only for a
    /// certificate it couldn't verify and that no accepted fingerprint names.
    fn verify_certificate(&mut self, cert: &CertificateInfo) -> CertificateDecision {
        if let Some(why) = refuse_without_asking(self.pinned, self.authentication_level) {
            let fp = if cert.fingerprint_is_pem { "(PEM)".into() } else { prompt::clean(&cert.fingerprint, false) };
            eprintln!("certificate refused: {}'s certificate (sha256 {fp}) {why}", prompt::clean(&cert.host, false));
            return CertificateDecision::Reject;
        }
        prompt::certificate(cert, self.allow_store)
    }

    /// Show the RD Gateway's terms or message and pass on the answer (once per session
    /// for the same text). Terms not agreed to end the connection, which counts as the
    /// user's choice, not a failure.
    fn gateway_message(&mut self, msg: &GatewayMessage) -> bool {
        let ok = self.gateway.answer(msg, crate::gateway::show);
        if !ok {
            eprintln!("gateway: its terms of use were not accepted; not connecting");
            crate::launcher::status(promptproto::Status::Cancelled);
        }
        ok
    }

    /// Report what matters about the RemoteApp (the program not starting), log the
    /// rest with `--debug=rail`, and pass it on.
    fn rail(&mut self, ev: freerdp::RailEvent) {
        use freerdp::RailEvent as R;
        match &ev {
            R::ExecResult { code, raw, program } if *code != 0 => {
                eprintln!("remoteapp: {}", not_started(program, *code, *raw));
            }
            R::Started => eprintln!("remoteapp: the server is ready; starting the program"),
            _ => {}
        }
        if crate::flags::debug("rail") {
            rail_log!("{}", prompt::clean(&format!("{ev:?}"), false));
        }
        let _ = self.tx.send(Event::Rdp(RdpEvent::Rail(ev)));
    }

    /// Pass the signed-in user on (the bar shows it).
    fn signed_in(&mut self, username: &str) {
        let _ = self.tx.send(Event::SignedIn(username.to_string()));
    }

    /// Tell the Wayland thread to create the window. (The credentials to remember wait
    /// for `logged_on`: without NLA they aren't checked yet.)
    fn connected(&mut self, width: u32, height: u32) {
        // FreeRDP's settings forget the passwords now: the keyring holds them for the
        // session's length, for a reconnect to sign in with.
        self.keyring.up();
        self.attempts = Attempts::default();
        crate::launcher::status(promptproto::Status::Connected);
        let _ = self.tx.send(Event::Connected(width, height));
    }

    /// Save the credentials the user asked to remember, now that they are known to be
    /// good (on a thread: the keyring may ask to be unlocked).
    fn logged_on(&mut self) {
        for (t, s, _) in std::mem::take(&mut *self.keyring.unsaved()) {
            keyring::saving(format!("the credentials for {}", t.describe()), move || match keyring::save(&t, &s.user, &s.password) {
                Ok(()) => eprintln!("keyring: saved the credentials for {}", t.describe()),
                Err(e) => eprintln!("keyring: couldn't save the credentials for {}: {}", t.describe(), prompt::clean(&e, false)),
            });
        }
    }

    /// Copy the damage into the shared desktop and queue one `Paint` if none is pending.
    fn frame(&mut self, frame: &Frame<'_>) {
        self.shared.frames.fetch_add(1, Ordering::Relaxed);
        let t = &self.shared.times;
        if let Some(d) = frame.decode {
            t.decode.add(d);
        }
        let asked = std::time::Instant::now();
        let mut desk = self.shared.desktop();
        let got = std::time::Instant::now();
        t.lock_wait.add(got - asked);
        let changed = desk.update(frame);
        drop(desk);
        t.copy.add(got.elapsed());
        if changed {
            t.paint_since.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert(got);
            if !self.shared.paint_queued.swap(true, Ordering::AcqRel) {
                let _ = self.tx.send(Event::Paint);
            }
        }
    }

    /// Cache new shapes and forward the one to show ([`crate::cursor::Shapes`]).
    fn pointer(&mut self, update: PointerUpdate<'_>) {
        if let Some(shape) = self.cursors.update(update) {
            let _ = self.tx.send(Event::Cursor(shape));
        }
    }

    /// Copy clipboard traffic out of FreeRDP's buffers and forward it.
    fn clipboard(&mut self, ev: ClipboardEvent<'_>) {
        let _ = self.tx.send(Event::Clip(ClipEvent::of(ev)));
    }

    /// Server logon notices are informational; print them.
    fn logon_error(&mut self, err: &LogonError) {
        eprintln!("server: {} / {}", prompt::clean(&err.kind_name, false), prompt::clean(&err.data_name, false));
        // The password typed may be the wrong one: it isn't saved.
        if logon_failed(err) && !std::mem::take(&mut *self.keyring.unsaved()).is_empty() {
            eprintln!("keyring: not saving the credentials: the server reported a logon problem");
        }
    }

    fn no_unicode_input(&mut self) {
        let _ = self.tx.send(Event::NoUnicode);
    }

    /// Tell the Wayland thread, which shows it over the desktop.
    fn reconnecting(&mut self, attempt: u32, max: u32) {
        // Each attempt is a sign-in of its own: asked as a first one is, with the saved
        // credentials offered again and the requests counted from none.
        self.keyring.again();
        self.attempts = Attempts::default();
        crate::launcher::status(promptproto::Status::Reconnecting { attempt, max });
        let _ = self.tx.send(Event::Reconnecting(attempt, max));
    }

    /// Shown by the launcher in a window of its own, with Cancel; else over the desktop.
    fn restarting(&mut self, step: freerdp::Restarting) {
        use promptproto::Restart;
        let step = match step {
            freerdp::Restarting::GoingDown { left } => Restart::GoingDown { left },
            freerdp::Restarting::ComingBack { left } => Restart::ComingBack { left },
            freerdp::Restarting::Connecting => {
                // A sign-in of its own, as a reconnect's attempts are.
                self.keyring.again();
                self.attempts = Attempts::default();
                Restart::Connecting
            }
        };
        crate::launcher::status(promptproto::Status::Restarting(step));
        let _ = self.tx.send(Event::Restarting(step));
    }

    /// (Moot once the computer is back: the launcher closes the question on the next word of
    /// the restart.)
    fn still_restarting(&mut self, back: &mut dyn FnMut() -> bool) -> Option<bool> {
        if !crate::launcher::present() {
            return None;
        }
        let answer = crate::launcher::ask_unless(|id| promptproto::ToLauncher::StillRestarting { id }, back);
        Some(matches!(answer, Some(promptproto::ToSession::StillRestarting { wait: true, .. })))
    }

    /// Declined, that is the user's choice and no failure.
    fn without_nla(&mut self, host: &str) -> bool {
        let ok = prompt::without_nla(host);
        if !ok {
            eprintln!("sign-in: not without NLA; not connecting");
            crate::launcher::status(promptproto::Status::Cancelled);
        }
        ok
    }

    fn reconnected(&mut self) {
        // (Held: what was typed for this connection, if what was held didn't do.)
        self.keyring.up();
        self.attempts = Attempts::default();
        crate::launcher::status(promptproto::Status::Connected);
        let _ = self.tx.send(Event::Reconnected);
    }

    /// Signed in to another computer: what was typed for it goes to the keyring, as when
    /// the session began. The window drops what belongs to the old connection, as after a
    /// reconnect.
    fn redirected(&mut self) {
        self.keyring.up();
        self.attempts = Attempts::default();
        let _ = self.tx.send(Event::Reconnected);
    }

    /// Forward the reason, in the session's terms; the Wayland loop exits on it.
    fn disconnected(&mut self, reason: DisconnectReason) {
        // Before the window hears of it: the process may end on that word.
        self.keyring.ended();
        let _ = self.tx.send(Event::Ended(end_reason(reason)));
    }
}

/// RDP's reason for a session's end in the session's terms: what the server's ERRINFO
/// code says in words, and whether someone ended the session on purpose (a logoff, a
/// disconnect by the user or an administrator), which needs no message.
fn end_reason(reason: DisconnectReason) -> EndReason {
    match reason {
        DisconnectReason::Local => EndReason::Local,
        DisconnectReason::Server { error_info } => {
            let (note, unexpected) = if freerdp::logged_off(error_info) {
                (Some("The remote session was logged off.".to_string()), false)
            } else if freerdp::ended_on_purpose(error_info) {
                (Some("The remote session was disconnected.".to_string()), false)
            } else if freerdp::taken_over(error_info) {
                // On purpose too, but maybe someone else's: told.
                (Some("The session was opened from another connection.".to_string()), true)
            } else if freerdp::restarting(error_info) {
                (Some("The remote computer is restarting. Connect again in a few minutes.".to_string()), true)
            } else if freerdp::shutting_down(error_info) {
                (Some("The remote computer is shutting down.".to_string()), true)
            } else if error_info != 0 {
                (Some(format!("The remote session ended (error info {error_info:#x}).")), true)
            } else {
                (None, false)
            };
            EndReason::Server { note, unexpected }
        }
        DisconnectReason::Error(e) => EndReason::Error(e.to_string()),
    }
}

/// RDP's request for credentials as the session's prompt asks it: who they are for, in
/// promptproto's terms. A password already set means what was given was rejected.
fn prompt_request(req: &AuthRequest) -> prompt::Request {
    let kind = match req.reason {
        AuthReason::Gateway => promptproto::AuthKind::Gateway,
        AuthReason::SmartcardPin => promptproto::AuthKind::SmartcardPin,
        AuthReason::FidoPin => promptproto::AuthKind::FidoPin,
        _ => promptproto::AuthKind::Server,
    };
    let redirected = req.redirected.as_ref().map(|r| promptproto::Redirected { from: prompt::clean(&r.from, false), to: prompt::clean(&r.to, false) });
    prompt::Request { kind, host: req.host.clone(), username: req.username.clone(), domain: req.domain.clone(), retry: req.has_password || req.retry, privacy: promptproto::Privacy::Private, redirected, accepted: false, allow_always: false, also_for: shared_with(req).map(str::to_string) }
}

/// Why a certificate FreeRDP couldn't verify is refused without a question, if it is:
/// `--cert-fingerprint` names the only ones to accept, and `authentication level:i:1`
/// ("Do not connect") means not connecting to a computer whose identity doesn't check
/// out, as in mstsc.
fn refuse_without_asking(pinned: bool, authentication_level: u32) -> Option<&'static str> {
    if pinned {
        Some("isn't one --cert-fingerprint names")
    } else if authentication_level == 1 {
        Some("can't be verified, and the connection's authentication level says not to connect then")
    } else {
        None
    }
}

/// Whether a server's logon notice says the credentials may be wrong: anything but a
/// warning, or a session going on (MS-RDPBCGR 2.2.10.1.1.4.1, Logon Errors Info).
fn logon_failed(err: &LogonError) -> bool {
    const LOGON_MSG_SESSION_CONTINUE: u32 = 0xFFFF_FFFE;
    const LOGON_WARNING: u32 = 3;
    err.kind != LOGON_MSG_SESSION_CONTINUE && err.data != LOGON_WARNING
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tunnel_that_was_named_is_there_whatever_else_is_not() {
        let tunnelled = |text: &str| {
            let file = RdpFile::parse_str(text);
            prepare(&cli::parse(["f.rdp".to_string()]).unwrap(), Some(&file), &file.config(), 1024, 768).unwrap().tunnel.is_some()
        };
        let to = "full address:s:pc\nrustytsc ssh tunnel:s:me@gate\n";
        assert!(!tunnelled("full address:s:pc\n") && tunnelled(to));
        // (A gateway or proxy with no name is passed over by FreeRDP.)
        for more in ["gatewayusagemethod:i:1\n", "gatewayusagemethod:i:2\ngatewayhostname:s:\n", "rustytsc proxy type:i:1\n", "gatewayhostname:s:gw\ngatewayusagemethod:i:1\n"] {
            assert!(tunnelled(&format!("{to}{more}")), "{more}");
        }
    }

    #[test]
    fn rdps_sign_ins_in_the_prompts_terms() {
        use promptproto::AuthKind as K;
        let req = |reason| AuthRequest { reason, host: Some("h".into()), username: Some("u".into()), domain: Some("D".into()), has_password: false, retry: false, redirected: None, also_for: None };
        for (reason, kind) in [
            (AuthReason::Nla, K::Server),
            (AuthReason::Tls, K::Server),
            (AuthReason::Rdp, K::Server),
            (AuthReason::Rdstls, K::Server),
            (AuthReason::Other(9), K::Server),
            (AuthReason::Gateway, K::Gateway),
            (AuthReason::SmartcardPin, K::SmartcardPin),
            (AuthReason::FidoPin, K::FidoPin),
        ] {
            let r = prompt_request(&req(reason));
            assert_eq!(r, prompt::Request { kind, host: Some("h".into()), username: Some("u".into()), domain: Some("D".into()), retry: false, privacy: promptproto::Privacy::Private, redirected: None, accepted: false, allow_always: false, also_for: None });
        }
        // A password already set, or the server's rejection, is a retry.
        assert!(prompt_request(&AuthRequest { has_password: true, ..req(AuthReason::Nla) }).retry);
        assert!(prompt_request(&AuthRequest { retry: true, ..req(AuthReason::Nla) }).retry);
        // Review 2026-12-26 #19: the computer that gets the gateway's credentials too is
        // said, unless it is the gateway itself.
        let shared = |pc: &str| prompt_request(&AuthRequest { also_for: Some(pc.into()), ..req(AuthReason::Gateway) }).also_for;
        assert_eq!((shared("pc"), shared("H")), (Some("pc".into()), None));
    }

    #[test]
    fn a_reconnect_signs_in_with_what_the_keyring_holds_and_nothing_stays_after() {
        use crate::launcher::tests::{alone, detach, fake_launcher};
        use promptproto::{CredAnswer, Secret, ToLauncher, ToSession};
        let _g = alone();
        let launcher = fake_launcher(|m| match m {
            ToLauncher::Credentials { id, retry, kind, .. } => {
                let pin = matches!(kind, promptproto::AuthKind::SmartcardPin | promptproto::AuthKind::FidoPin);
                let password = Secret::new(if pin { "1234".into() } else if *retry { "typed again".into() } else { "typed".into() });
                Some(ToSession::Credentials { id: *id, answer: Some(CredAnswer { user: "CORP\\ada".into(), password, remember: false, always: false }) })
            }
            _ => None,
        });
        let req = |reason, host: &str| AuthRequest { reason, host: Some(host.into()), username: None, domain: None, has_password: false, retry: false, redirected: None, also_for: None };
        let (gw, pc) = ("gw.held.example", "pc.held.example");
        let held = || (keyring::held_for(gw), keyring::held_for(pc));
        let parts = |c: &Credentials| (c.domain.clone(), c.username.clone(), c.password.clone());
        let typed = (Some("CORP".to_string()), Some("ada".to_string()), Some("typed".to_string()));
        let (mut attempts, mut k) = (Attempts::default(), KeyringState { allowed: true, said_unavailable: true, ..KeyringState::default() });
        // The gateway and the computer each ask: typed, and held only once the
        // connection is up.
        assert_eq!(parts(&credentials_for(&mut attempts, &mut k, &req(AuthReason::Gateway, gw)).unwrap()), typed);
        assert_eq!(parts(&credentials_for(&mut attempts, &mut k, &req(AuthReason::Nla, pc)).unwrap()), typed);
        assert_eq!(held(), (0, 0));
        k.hold();
        assert_eq!(held(), (1, 1));
        assert!(k.to_hold.is_empty());
        // The connection breaks, more often than one sign-in may ask: each reconnect
        // signs in with what is held, and nobody is asked.
        for _ in 0..4 {
            k.again();
            attempts = Attempts::default();
            assert_eq!(parts(&credentials_for(&mut attempts, &mut k, &req(AuthReason::Gateway, gw)).unwrap()), typed);
            assert_eq!(parts(&credentials_for(&mut attempts, &mut k, &req(AuthReason::Nla, pc)).unwrap()), typed);
            k.back = false;
            k.hold();
            assert_eq!(held(), (1, 1));
        }
        // A request that says its password was turned down isn't answered with what is
        // held: the user is asked, and what signs in then is held in its place.
        k.again();
        let again = credentials_for(&mut attempts, &mut k, &AuthRequest { has_password: true, ..req(AuthReason::Nla, pc) }).unwrap();
        assert_eq!(again.password.as_deref(), Some("typed again"));
        k.hold();
        assert_eq!(held(), (1, 1));
        k.again();
        assert_eq!(credentials_for(&mut attempts, &mut k, &req(AuthReason::Nla, pc)).unwrap().password.as_deref(), Some("typed again"));
        // A smart card's PIN is held beside the password, each given only where it is
        // asked for. A security key's is asked for every time, and never held.
        attempts = Attempts::default();
        let pin = credentials_for(&mut attempts, &mut k, &req(AuthReason::SmartcardPin, pc)).unwrap();
        assert_eq!(pin.password.as_deref(), Some("1234"));
        credentials_for(&mut attempts, &mut k, &req(AuthReason::FidoPin, pc)).unwrap();
        k.back = false;
        k.hold();
        assert_eq!(held(), (1, 2));
        for _ in 0..2 {
            k.again();
            attempts = Attempts::default();
            assert_eq!(credentials_for(&mut attempts, &mut k, &req(AuthReason::SmartcardPin, pc)).unwrap().password.as_deref(), Some("1234"));
            assert_eq!(credentials_for(&mut attempts, &mut k, &req(AuthReason::Nla, pc)).unwrap().password.as_deref(), Some("typed again"));
            // (More often than a sign-in may ask: these aren't its requests.)
            for _ in 0..3 {
                assert_eq!(credentials_for(&mut attempts, &mut k, &req(AuthReason::FidoPin, pc)).unwrap().password.as_deref(), Some("1234"));
            }
        }
        // The session ends: nothing of it stays in the keyring.
        k.ended();
        assert_eq!(held(), (0, 0));
        // With /public nothing is held, and a reconnect asks again.
        let mut public = KeyringState { said_unavailable: true, ..KeyringState::default() };
        let mut attempts = Attempts::default();
        credentials_for(&mut attempts, &mut public, &req(AuthReason::Nla, pc)).unwrap();
        public.hold();
        assert!(public.held.is_empty() && held() == (0, 0));
        public.again();
        credentials_for(&mut attempts, &mut public, &req(AuthReason::Nla, pc)).unwrap();
        detach();
        // Asked: the gateway's and the computer's, the computer's again, the card's PIN,
        // the key's seven times, and twice with /public.
        assert_eq!(launcher.join().unwrap().len(), 13);
    }

    /// A server that redirects doesn't choose which password goes where: the user is
    /// asked, and told of both computers.
    #[test]
    fn a_computer_a_server_redirected_to_gets_no_saved_credentials_unasked() {
        use crate::launcher::tests::{detach, fake_launcher, LOCK};
        use promptproto::{CredAnswer, Redirected, Secret, ToLauncher, ToSession};
        let _g = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let launcher = fake_launcher(|m| match m {
            ToLauncher::Credentials { id, host, .. } => {
                Some(ToSession::Credentials { id: *id, answer: Some(CredAnswer { user: "ada".into(), password: Secret::new(format!("typed for {host}")), remember: true, always: false }) })
            }
            _ => None,
        });
        let (farm, pc) = ("farm.redirect.example", "pc7.redirect.example");
        let req = |host: &str| AuthRequest { reason: AuthReason::Nla, host: Some(host.into()), username: Some("ada".into()), domain: None, has_password: false, retry: false, redirected: None, also_for: None };
        let sent_on = || AuthRequest { redirected: Some(freerdp::Redirection { from: farm.into(), to: format!("{pc}\u{1b}") }), ..req(pc) };
        let password = |c: Option<Credentials>| c.unwrap().password.clone().unwrap();
        let (mut attempts, mut k) = (Attempts::default(), KeyringState { allowed: true, said_unavailable: true, ..KeyringState::default() });
        assert_eq!(password(credentials_for(&mut attempts, &mut k, &req(farm))), format!("typed for {farm}"));
        k.hold();
        // Redirected in the running session: asked, without a look in the keyring, and
        // nothing is saved for next time.
        let looked = |k: &KeyringState| k.tried.iter().map(Target::describe).collect::<Vec<_>>();
        let before = looked(&k);
        assert_eq!(password(credentials_for(&mut attempts, &mut k, &sent_on())), format!("typed for {pc}"));
        assert_eq!(looked(&k), before);
        assert!(k.to_save.lock().unwrap().is_empty());
        k.hold();
        // The connection to it breaks: what was typed for it signs in again.
        k.again();
        assert_eq!(password(credentials_for(&mut Attempts::default(), &mut k, &sent_on())), format!("typed for {pc}"));
        k.ended();
        detach();
        let asked: Vec<_> = launcher.join().unwrap().into_iter().filter_map(|m| if let ToLauncher::Credentials { host, remember, redirected, .. } = m { Some((host, remember, redirected)) } else { None }).collect();
        assert_eq!(asked, [(farm.to_string(), false, None), (pc.to_string(), false, Some(Redirected { from: farm.into(), to: format!("{pc}?") }))]);
    }

    /// Review 2026-12-26 #6: what the switches say of the file reaches the sign-in.
    #[test]
    fn the_sign_in_knows_whose_file_it_is() {
        let file = RdpFile::parse_str("full address:s:pc.example\ngatewayhostname:s:gw.example\n");
        for (args, elsewhere) in [("a.rdp", true), ("a.rdp --trust-file", false), ("a.rdp --trust-file --from-elsewhere", true)] {
            let opts = cli::parse(args.split(' ').map(str::to_string)).unwrap();
            let k = prepare(&opts, Some(&file), &RdpConfig::from_file(&file), 800, 600).unwrap().keyring;
            assert_eq!((k.from_elsewhere, k.allowed, k.always_prompt), (elsewhere, true, false), "{args}");
        }
    }

    /// Review 2026-12-26 #6, #19: a file from elsewhere doesn't choose who gets the
    /// gateway's saved password, and the question names both computers.
    #[test]
    fn a_file_from_elsewhere_doesnt_share_the_gateways_saved_password() {
        use crate::launcher::tests::{alone, detach, fake_launcher};
        use promptproto::{CredAnswer, Secret, ToLauncher, ToSession};
        let _g = alone();
        let launcher = fake_launcher(|m| match m {
            ToLauncher::Credentials { id, .. } => Some(ToSession::Credentials { id: *id, answer: Some(CredAnswer { user: "CORP\\ada".into(), password: Secret::new("typed".into()), remember: true, always: false }) }),
            _ => None,
        });
        let (gw, pc) = ("gw.shared.example", "pc.shared.example");
        let (gateway, computer) = (Target::new(Kind::Gateway, gw).unwrap(), Target::new(Kind::Server, pc).unwrap());
        let state = |from_elsewhere| KeyringState { allowed: true, said_unavailable: true, from_elsewhere, ..KeyringState::default() };
        let req = |also_for: Option<&str>| AuthRequest { reason: AuthReason::Gateway, host: Some(gw.into()), username: None, domain: None, has_password: false, retry: false, redirected: None, also_for: also_for.map(str::to_string) };
        let ask = |k: &mut KeyringState, req: &AuthRequest| credentials_for(&mut Attempts::default(), k, req).unwrap().password.clone().unwrap();
        let waiting = |k: &KeyringState| k.to_save.lock().unwrap().iter().map(|(t, s, _)| (t.clone(), s.user.clone(), s.password.clone())).collect::<Vec<_>>();
        keyring::save_in_tests(&gateway, "CORP\\ada", "saved");
        keyring::save_in_tests(&computer, "CORP\\ada", "another");
        // The user's own file, credentials that aren't shared, and a computer that is the
        // gateway itself: given as saved.
        assert_eq!(ask(&mut state(false), &req(Some(pc))), "saved");
        assert_eq!(ask(&mut state(true), &req(None)), "saved");
        assert_eq!(ask(&mut state(true), &req(Some("GW.shared.example"))), "saved");
        // A computer the file chose, for which another password is saved: asked, and
        // "remember" is for both.
        let mut k = state(true);
        assert_eq!(ask(&mut k, &req(Some(pc))), "typed");
        let both = |password: &str| [computer.clone(), gateway.clone()].map(|t| (t, "CORP\\ada".to_string(), password.to_string()));
        assert_eq!(waiting(&k), both("typed"));
        // Turned down: asked again, and only what is typed then is saved.
        assert_eq!(ask(&mut k, &AuthRequest { retry: true, ..req(Some(pc)) }), "typed");
        assert_eq!(waiting(&k), both("typed"));
        // The connection breaks: what was typed, knowing both, signs in again.
        k.hold();
        k.again();
        assert_eq!(ask(&mut k, &req(Some(pc))), "typed");
        k.ended();
        // Another account of the same password isn't the same.
        keyring::save_in_tests(&computer, "bob", "saved");
        assert_eq!(ask(&mut state(true), &req(Some(pc))), "typed");
        // Saved for both: given unasked, to this computer and no other.
        keyring::save_in_tests(&computer, "corp\\ada", "saved");
        assert_eq!(ask(&mut state(true), &req(Some(pc))), "saved");
        keyring::save_in_tests(&Target::new(Kind::Server, "evil.shared.example").unwrap(), "x", "x");
        assert_eq!(ask(&mut state(true), &req(Some("evil.shared.example"))), "typed");
        // /prompt asks for the user's own file too, and says the same; it saves the
        // gateway's alone, as before.
        let mut k = KeyringState { always_prompt: true, ..state(false) };
        assert_eq!(ask(&mut k, &req(Some(pc))), "typed");
        assert_eq!(waiting(&k), both("typed")[1..]);
        // /public: nothing is looked up or saved.
        let mut k = KeyringState { allowed: false, ..state(true) };
        assert_eq!(ask(&mut k, &req(Some(pc))), "typed");
        assert!(waiting(&k).is_empty());
        detach();
        let asked: Vec<_> = launcher.join().unwrap().into_iter().filter_map(|m| if let ToLauncher::Credentials { host, also_for, retry, remember, .. } = m { Some((host, also_for.unwrap(), retry, remember)) } else { None }).collect();
        let of = |computer: &str, retry, remember| (gw.to_string(), computer.to_string(), retry, remember);
        assert_eq!(asked, [of(pc, false, true), of(pc, true, true), of(pc, false, true), of("evil.shared.example", false, true), of(pc, false, true), of(pc, false, false)]);
    }

    #[test]
    fn rdps_end_reasons_in_the_sessions_terms() {
        let server = |error_info| end_reason(DisconnectReason::Server { error_info });
        let on_purpose = |note: &str| EndReason::Server { note: Some(note.into()), unexpected: false };
        assert_eq!(end_reason(DisconnectReason::Local), EndReason::Local);
        // A logoff (by an administrator's tool, by the user) and a disconnect on purpose:
        // a line for the log, nothing to tell the user.
        for logoff in [0x2, 0xC] {
            assert_eq!(server(logoff), on_purpose("The remote session was logged off."));
        }
        for disconnect in [0x1, 0xB] {
            assert_eq!(server(disconnect), on_purpose("The remote session was disconnected."));
        }
        // No code at all: an ordinary end, with nothing to say.
        assert_eq!(server(0), EndReason::Server { note: None, unexpected: false });
        // The same user signed in again elsewhere, or someone else did in their name: told, in
        // words.
        assert_eq!(server(0x5), EndReason::Server { note: Some("The session was opened from another connection.".into()), unexpected: true });
        // Any other code is shown, as mstsc shows it.
        assert_eq!(server(0x1A), EndReason::Server { note: Some("The remote computer is restarting. Connect again in a few minutes.".into()), unexpected: true });
        assert_eq!(server(0x19), EndReason::Server { note: Some("The remote computer is shutting down.".into()), unexpected: true });
        assert_eq!(server(0x3), EndReason::Server { note: Some("The remote session ended (error info 0x3).".into()), unexpected: true });
        // A failure keeps FreeRDP's words.
        assert_eq!(end_reason(DisconnectReason::Error(freerdp::Error::TooManyAttempts)), EndReason::Error("the sign-in was rejected too many times".into()));
    }

    /// Review 2026-12-20 #8, #19: the gateway's requests don't use up the remote
    /// computer's tries; one too many of either gives up.
    #[test]
    fn gateway_and_server_requests_are_counted_apart() {
        let mut a = Attempts::default();
        // Three attempts that each ask the gateway and then the computer.
        for _ in 0..3 {
            assert!(a.admit(true) && a.admit(false));
        }
        assert!(!a.gave_up);
        assert!(!a.admit(false));
        assert!(a.gave_up);
        let mut a = Attempts::default();
        for _ in 0..3 {
            assert!(a.admit(true));
        }
        assert!(!a.admit(true) && a.gave_up);
    }

    /// Review 2026-12-20 #3: "Do not connect" refuses without asking; the other levels ask.
    #[test]
    fn authentication_level_1_refuses_without_asking() {
        assert!(refuse_without_asking(false, 1).is_some());
        assert!(refuse_without_asking(true, 2).is_some());
        for level in [0, 2, 3] {
            assert_eq!(refuse_without_asking(false, level), None, "level {level}");
        }
    }

    #[test]
    fn a_bad_password_notice_stops_the_save() {
        let err = |kind, data| LogonError { kind, data, kind_name: String::new(), data_name: String::new() };
        // LOGON_FAILED_BAD_PASSWORD, LOGON_FAILED_UPDATE_PASSWORD, LOGON_FAILED_OTHER.
        assert!(logon_failed(&err(0xFFFF_FFFF, 0)));
        assert!(logon_failed(&err(0xFFFF_FFFF, 1)));
        assert!(logon_failed(&err(0xFFFF_FFFA, 2)));
        // A warning, or the session going on (its data is the session id), is no failure.
        assert!(!logon_failed(&err(0xFFFF_FFFF, 3)));
        assert!(!logon_failed(&err(0xFFFF_FFFE, 0)));
    }

    #[test]
    fn the_gateways_port_is_its_own_setting() {
        let built = |args: &[&str], file: Option<&RdpFile>| build_settings(&cli::parse(args.iter().map(|a| a.to_string())).unwrap(), file, &RdpConfig::default(), 1600, 900).unwrap();
        let gateway = |s: &Settings| (s.get_string(S::FreeRDP_GatewayHostname).unwrap_or_default(), s.get_u32(U::FreeRDP_GatewayPort), s.get_bool(B::FreeRDP_GatewayEnabled));
        assert_eq!(gateway(&built(&["/v:h", "/g:gw.example"], None)), ("gw.example".into(), 443, true));
        assert_eq!(gateway(&built(&["/v:h", "/g:gw.example:8443"], None)), ("gw.example".into(), 8443, true));
        assert_eq!(gateway(&built(&["/v:h", "/g:[fd00::5]:8443"], None)), ("fd00::5".into(), 8443, true));
        // As the file's is read; the switch replaces all of it.
        let f = RdpFile::parse_str("full address:s:h\ngatewayhostname:s:file.example:8443\ngatewayusagemethod:i:1\n");
        assert_eq!(gateway(&built(&["/v:h"], Some(&f))), ("file.example".into(), 8443, true));
        assert_eq!(gateway(&built(&["/v:h", "/g:gw.example"], Some(&f))), ("gw.example".into(), 443, true));
        assert!(cli::parse(["/v:h", "/g:gw.example:x"].map(String::from)).is_err());
    }

    /// A redirection of the running session is a sign-in of its own, however many tries
    /// the one before took: the gateway gets what it got, the computer's is asked for.
    #[test]
    fn a_running_session_redirected_signs_in_afresh() {
        use crate::launcher::tests::{alone, detach, fake_launcher};
        use promptproto::{CredAnswer, Secret, ToLauncher, ToSession};
        let _g = alone();
        let launcher = fake_launcher(|m| match m {
            ToLauncher::Credentials { id, host, .. } => Some(ToSession::Credentials { id: *id, answer: Some(CredAnswer { user: "ada".into(), password: Secret::new(format!("typed for {host}")), remember: false, always: false }) }),
            _ => None,
        });
        let (gw, saved_gw, farm, pc) = ("gw.sent.example", "gw.saved.example", "farm.sent.example", "pc.sent.example");
        keyring::save_in_tests(&Target::new(Kind::Gateway, saved_gw).unwrap(), "ada", "saved");
        let req = |reason, host: &str| AuthRequest { reason, host: Some(host.into()), username: None, domain: None, has_password: false, retry: false, redirected: None, also_for: None };
        let sent_on = |reason, host: &str| AuthRequest { redirected: Some(freerdp::Redirection { from: farm.into(), to: pc.into() }), ..req(reason, host) };
        let password = |c: Option<Credentials>| c.expect("given up").password.clone().unwrap();
        for (gateway, its) in [(gw, format!("typed for {gw}")), (saved_gw, "saved".to_string())] {
            let (tx, _rx) = smithay_client_toolkit::reexports::calloop::channel::channel();
            let mut b = Bridge {
                shared: Shared::for_tests(),
                tx,
                allow_store: false,
                pinned: false,
                authentication_level: 0,
                attempts: Default::default(),
                keyring: KeyringState { allowed: true, said_unavailable: true, ..Default::default() },
                cursors: Default::default(),
                audio: None,
                audio_quality: 0,
                location: None,
                gateway: Default::default(),
                kerberos: None,
            };
            // As many tries as there may be, the last one right.
            assert_eq!(password(b.authenticate(&req(AuthReason::Gateway, gateway))), its);
            for has_password in [false, true, true] {
                password(b.authenticate(&AuthRequest { has_password, ..req(AuthReason::Nla, farm) }));
            }
            b.connected(800, 600);
            for _ in 0..2 {
                assert_eq!(password(b.authenticate(&req(AuthReason::Gateway, gateway))), its);
                for has_password in [false, true, true] {
                    assert_eq!(password(b.authenticate(&AuthRequest { has_password, ..sent_on(AuthReason::Nla, pc) })), format!("typed for {pc}"));
                }
                b.redirected();
            }
            // The same after a reconnect. A gateway given what the computer gets is asked
            // about as the computer is.
            b.reconnecting(1, 20);
            password(b.authenticate(&AuthRequest { has_password: true, ..req(AuthReason::Nla, farm) }));
            b.reconnected();
            assert_eq!(password(b.authenticate(&req(AuthReason::Gateway, gateway))), its);
            assert_eq!(password(b.authenticate(&sent_on(AuthReason::Gateway, gateway))), format!("typed for {gateway}"));
            b.keyring.ended();
        }
        detach();
        let asked: Vec<_> = launcher.join().unwrap().into_iter().filter_map(|m| if let ToLauncher::Credentials { host, .. } = m { Some(host) } else { None }).collect();
        let of = |host: &str| asked.iter().filter(|h| *h == host).count();
        assert_eq!((of(gw), of(saved_gw), of(farm), of(pc)), (2, 1, 8, 12));
    }

    #[test]
    fn credentials_nobody_confirmed_arent_kept() {
        let place = Target::new(Kind::Server, "pc.example").unwrap();
        let waiting = |k: &KeyringState| k.to_save.lock().unwrap().len();
        let ask = |k: &KeyringState| k.save_later(place.clone(), keyring::Saved { user: "ada".into(), password: "x".into() });
        let k = KeyringState { allowed: true, ..KeyringState::default() };
        // The server has a while to say that they were good; then they go.
        ask(&k);
        drop_unconfirmed(&k.to_save, std::time::Duration::from_secs(3600));
        assert_eq!(waiting(&k), 1);
        drop_unconfirmed(&k.to_save, std::time::Duration::ZERO);
        assert_eq!(waiting(&k), 0);
        // Nor do they outlive the session.
        let mut k = k;
        ask(&k);
        k.ended();
        assert_eq!(waiting(&k), 0);
    }

    // Live case A6's switch half (its server half is scripts/rt-server-smoke.sh): /admin
    // and the file's "administrative session" reach FreeRDP's ConsoleSession, and A7/A8's
    // switches theirs; none is on by default.
    #[test]
    fn sign_in_switches_reach_freerdp() {
        let cfg = RdpConfig::default();
        let built = |args: &[&str], file: Option<&RdpFile>| {
            build_settings(&cli::parse(args.iter().map(|a| a.to_string())).unwrap(), file, &cfg, 1600, 900).unwrap()
        };
        let s = built(&["/v:h"], None);
        assert!(!s.get_bool(B::FreeRDP_ConsoleSession));
        assert!(!s.get_bool(B::FreeRDP_RestrictedAdminModeRequired));
        assert!(!s.get_bool(B::FreeRDP_RemoteCredentialGuard));
        let s = built(&["/v:h", "/admin"], None);
        assert!(s.get_bool(B::FreeRDP_ConsoleSession));
        assert!(!s.get_bool(B::FreeRDP_RestrictedAdminModeRequired) && !s.get_bool(B::FreeRDP_RemoteCredentialGuard));
        let s = built(&["/v:h", "/restrictedAdmin", "/remoteGuard"], None);
        assert!(s.get_bool(B::FreeRDP_RestrictedAdminModeRequired) && s.get_bool(B::FreeRDP_RemoteCredentialGuard));
        assert!(!s.get_bool(B::FreeRDP_ConsoleSession));
        let f = RdpFile::parse_str("full address:s:h\nadministrative session:i:1\n");
        assert!(built(&["/v:h"], Some(&f)).get_bool(B::FreeRDP_ConsoleSession));
        let f = RdpFile::parse_str("full address:s:h\nadministrative session:i:0\n");
        assert!(!built(&["/v:h"], Some(&f)).get_bool(B::FreeRDP_ConsoleSession));
    }
}
