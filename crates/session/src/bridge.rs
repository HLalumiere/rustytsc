//! RDP's glue: its start ([`prepare`], FreeRDP's settings from the file and the
//! switches) and the FreeRDP [`Handler`]. The handler runs on FreeRDP's threads, answers
//! prompts on the terminal, copies paints into the shared
//! [`Desktop`](crate::desktop::Desktop) and tells the Wayland thread what happened in the
//! session's own terms ([`crate::events`]).

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use freerdp::sys::{
    FreeRDP_Settings_Keys_Bool as B, FreeRDP_Settings_Keys_String as S, FreeRDP_Settings_Keys_UInt32 as U,
};
use freerdp::{AuthReason, AuthRequest, DisconnectReason, FileTrust, Frame, GatewayMessage, Handler, LogonError, Settings};
use rdpfile::{RdpConfig, RdpFile};
use remote::{CertificateDecision, CertificateInfo, ClipboardEvent, Credentials, EndReason, PointerUpdate};
use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::cli;
use crate::clipformat::MAX_DATA;
use crate::cursor::{CursorImage, CursorShape};
use crate::events::{ClipEvent, Event, Shared, MAX_QUEUED_BYTES, MAX_QUEUED_FRAMES};
use crate::keyring::{self, Found, Kind, Target};
use crate::prompt;

/// Most server cursor shapes kept. FreeRDP's pointer cache already bounds them; this
/// only guards against a server that never frees.
const MAX_CURSORS: usize = 512;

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
    always_prompt: bool,
    /// Our own player's jitter buffer target, in ms; `None`: FreeRDP's PulseAudio
    /// backend (`--audio-backend=freerdp`, to compare).
    native_audio: Option<u32>,
    audio_quality: u16,
    location: Option<freerdp::Position>,
}

/// RDP's connection from `file` (as applied) and the switches, with a desktop of
/// `width`×`height`.
pub fn prepare(opts: &cli::Options, file: Option<&RdpFile>, cfg: &RdpConfig, width: u32, height: u32) -> Result<Start, String> {
    Ok(Start {
        settings: build_settings(opts, file, cfg, width, height).map_err(|e| format!("settings: {e}"))?,
        public: opts.public,
        pinned: !opts.cert_fingerprints.is_empty(),
        always_prompt: opts.prompt || cfg.security.prompt_for_credentials,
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

    fn start(self: Box<Self>, shared: Arc<Shared>, tx: Sender<Event>) -> Result<Box<dyn remote::Backend>, String> {
        let bridge = Bridge {
            audio: self.native_audio.map(|ms| (ms, shared.audio.clone())),
            shared,
            tx,
            allow_store: !self.public,
            pinned: self.pinned,
            authentication_level: self.settings.get_u32(U::FreeRDP_AuthenticationLevel),
            attempts: Default::default(),
            keyring: KeyringState { allowed: !self.public, always_prompt: self.always_prompt, ..Default::default() },
            cursors: Default::default(),
            audio_quality: self.audio_quality,
            location: self.location,
            gateway: Default::default(),
        };
        let session = freerdp::Session::start(self.settings, bridge).map_err(|e| format!("session: {e}"))?;
        Ok(Box::new(session))
    }
}

/// FreeRDP settings from the file (see `applied_file` in main.rs) and the switches, which win over
/// the file. One window for now: multi-monitor settings are turned off.
pub(crate) fn build_settings(opts: &cli::Options, file: Option<&RdpFile>, cfg: &RdpConfig, width: u32, height: u32) -> Result<Settings, freerdp::Error> {
    let mut s = Settings::new()?;
    s.apply_client_defaults()?;
    if let Some(f) = file {
        s.apply_rdp_file(f, FileTrust::Trusted)?;
    }
    if let Some(v) = &opts.server {
        let a = rdpfile::Address::parse(v, 3389).ok_or(freerdp::Error::Setting("/v: address"))?;
        s.set_server(&a.host, a.port)?;
    }
    if let Some(g) = &opts.gateway {
        s.set_string(S::FreeRDP_GatewayHostname, Some(g))?;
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
    pub cursors: HashMap<u64, Arc<CursorImage>>,
    /// Play remote audio through our player: its jitter buffer target and the
    /// statistics it fills (`None`: FreeRDP's own PulseAudio backend).
    pub audio: Option<(u32, Arc<audio::Stats>)>,
    /// The file's `audioqualitymode` (0 adjust to the connection, 1 medium, 2 high).
    pub audio_quality: u16,
    /// `--location`: the position sent when the remote asks.
    pub location: Option<freerdp::Position>,
    /// The RD Gateway's messages answered so far.
    pub gateway: crate::gateway::Seen,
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
    /// Hosts whose saved credentials were offered once; a second request for one means
    /// they were rejected, so it prompts.
    pub tried: std::collections::HashSet<Target>,
    /// Typed credentials to save once the connection is up.
    pub to_save: Vec<(Target, keyring::Saved)>,
    /// The "not available" note was shown.
    pub said_unavailable: bool,
}

impl Handler for Bridge {
    /// Graphics as GPU ops when the client draws with EGL.
    fn location(&mut self) -> Option<freerdp::Position> {
        self.location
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

    /// Hand the frame to the Wayland thread.
    /// Frames are acknowledged once shown, which paces a well-behaved server; one that
    /// sends regardless is held back here, so the queue (frames carry pixels) can't grow
    /// without bound: past [`MAX_QUEUED_FRAMES`] or [`MAX_QUEUED_BYTES`] the channel
    /// thread waits. Once the Wayland thread is closing, frames are dropped instead.
    fn gfx_frame(&mut self, frame: remote::GfxFrame) {
        let s = &self.shared;
        s.frames.fetch_add(1, Ordering::Relaxed); // a desktop update, for the overlay
        loop {
            if s.closing.load(Ordering::Acquire) {
                return;
            }
            let queued = s.gfx_queued.load(Ordering::Acquire);
            if queued < MAX_QUEUED_FRAMES && (queued == 0 || s.gfx_bytes.load(Ordering::Acquire) < MAX_QUEUED_BYTES) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let bytes = frame.bytes();
        s.gfx_queued.fetch_add(1, Ordering::AcqRel);
        s.gfx_bytes.fetch_add(bytes, Ordering::AcqRel);
        if self.tx.send(Event::Gfx(frame)).is_err() {
            s.gfx_queued.fetch_sub(1, Ordering::AcqRel);
            s.gfx_bytes.fetch_sub(bytes, Ordering::AcqRel);
        }
    }

    /// The runner's credentials, else the keyring's (once per host), else a prompt that
    /// offers to remember what was typed; give up after two rejected attempts.
    fn authenticate(&mut self, req: &AuthRequest) -> Option<Credentials> {
        if !self.attempts.admit(req.reason == AuthReason::Gateway) {
            eprintln!("Too many failed attempts.");
            return None;
        }
        if matches!(req.reason, AuthReason::SmartcardPin | AuthReason::FidoPin) {
            return prompt::credentials(&prompt_request(req), None).map(|(c, _)| c);
        }
        if let Some(c) = prompt::from_runner() {
            return Some(c);
        }
        let kind = if req.reason == AuthReason::Gateway { Kind::Gateway } else { Kind::Server };
        let target = req.host.as_deref().and_then(|h| Target::new(kind, h)).filter(|_| self.keyring.allowed);
        let mut can_save = false;
        if !self.keyring.allowed && !self.keyring.said_unavailable {
            self.keyring.said_unavailable = true;
            eprintln!("keyring: not used (/public)");
        }
        if let Some(t) = &target {
            // A request again for the same host means what was given was rejected.
            self.keyring.to_save.retain(|(s, _)| s != t);
            let first = self.keyring.tried.insert(t.clone());
            let user = prompt::account(req.domain.as_deref(), req.username.as_deref());
            match keyring::lookup(t, user.as_deref()) {
                Found::Yes(saved) if first && !self.keyring.always_prompt => {
                    eprintln!("keyring: signing in to {} as {} with the saved credentials", t.describe(), prompt::clean(&saved.user, false));
                    let (domain, username) = prompt::split_account(&saved.user);
                    return Some(Credentials { username, domain, password: Some(saved.password.clone()) });
                }
                Found::Yes(_) | Found::No => can_save = true,
                Found::Unavailable(why) if !self.keyring.said_unavailable => {
                    self.keyring.said_unavailable = true;
                    eprintln!("keyring: not available, so credentials can't be saved ({})", prompt::clean(&why, false));
                }
                Found::Unavailable(_) => {}
            }
        }
        let offer = target.as_ref().filter(|_| can_save).map(Target::describe);
        let (c, remember) = prompt::credentials(&prompt_request(req), offer.as_deref())?;
        if let (true, Some(t), Some(password)) = (remember, target, &c.password) {
            let user = prompt::account(c.domain.as_deref(), c.username.as_deref()).unwrap_or_default();
            // Saved once they are accepted (see `connected`).
            self.keyring.to_save.push((t, keyring::Saved { user, password: password.clone() }));
        }
        Some(c)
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
                eprintln!("remoteapp: {} didn't start: {} (code {code}, 0x{raw:x})", prompt::clean(program, false), freerdp::exec_error(*code));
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
        crate::launcher::status(promptproto::Status::Connected);
        let _ = self.tx.send(Event::Connected(width, height));
    }

    /// Save the credentials the user asked to remember, now that they are known to be
    /// good (on a thread: the keyring may ask to be unlocked).
    fn logged_on(&mut self) {
        let to_save = std::mem::take(&mut self.keyring.to_save);
        if !to_save.is_empty() {
            std::thread::spawn(move || {
                for (t, s) in to_save {
                    match keyring::save(&t, &s.user, &s.password) {
                        Ok(()) => eprintln!("keyring: saved the credentials for {}", t.describe()),
                        Err(e) => eprintln!("keyring: couldn't save the credentials for {}: {}", t.describe(), prompt::clean(&e, false)),
                    }
                }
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

    /// Cache new shapes and forward the one to show. A shape that failed to decode shows
    /// the default arrow rather than nothing. Server-side moves are ignored: Wayland
    /// clients can't warp the pointer.
    fn pointer(&mut self, update: PointerUpdate<'_>) {
        let shape = match update {
            PointerUpdate::New { id, image } => {
                let room = self.cursors.len() < MAX_CURSORS;
                let decoded = CursorImage::from_pointer(&image);
                if crate::flags::debug("cursor") {
                    let s = image.source;
                    let what = match &decoded {
                        Some(c) => c.describe(),
                        None => "not decoded: the default arrow shows for it".to_string(),
                    };
                    eprintln!("cursor: {:.1} s: new {id}: sent {}x{}, {} bpp, masks {} + {} bytes{}; {what}", crate::flags::elapsed(), s.width, s.height, s.xor_bpp, s.xor_len, s.and_len, if room { "" } else { ", no room left (default arrow)" });
                }
                if let Some(c) = decoded.filter(|_| room) {
                    self.cursors.insert(id, Arc::new(c));
                }
                return;
            }
            PointerUpdate::Free { id } => {
                self.cursors.remove(&id);
                return;
            }
            PointerUpdate::Set { id } => {
                let shape = match self.cursors.get(&id) {
                    Some(c) if c.is_invisible() => CursorShape::Hidden,
                    Some(c) => CursorShape::Image(c.clone()),
                    None => CursorShape::Default,
                };
                if crate::flags::debug("cursor") {
                    let what = match &shape {
                        CursorShape::Hidden => "fully transparent: hidden",
                        CursorShape::Image(_) => "shown",
                        CursorShape::Default => "not cached: the default arrow",
                    };
                    eprintln!("cursor: {:.1} s: show {id}, {what}", crate::flags::elapsed());
                }
                shape
            }
            PointerUpdate::Hidden => {
                if crate::flags::debug("cursor") {
                    eprintln!("cursor: {:.1} s: the server hides the pointer", crate::flags::elapsed());
                }
                CursorShape::Hidden
            }
            PointerUpdate::Default => {
                if crate::flags::debug("cursor") {
                    eprintln!("cursor: {:.1} s: the server's default pointer (the local arrow)", crate::flags::elapsed());
                }
                CursorShape::Default
            }
            PointerUpdate::Position { .. } => return,
        };
        let _ = self.tx.send(Event::Cursor(shape));
    }

    /// Copy clipboard traffic out of FreeRDP's buffers and forward it. Remote data over
    /// the size limit is treated as a failed request.
    fn clipboard(&mut self, ev: ClipboardEvent<'_>) {
        let ev = match ev {
            ClipboardEvent::Ready => ClipEvent::Ready,
            ClipboardEvent::RemoteFormats(f) => ClipEvent::Formats(f.to_vec()),
            ClipboardEvent::RemoteData { format, data, list } => ClipEvent::Data {
                format,
                data: data.filter(|d| d.len() <= MAX_DATA).map(<[u8]>::to_vec),
                list,
            },
            ClipboardEvent::DataRequest { format } => ClipEvent::Request(format),
        };
        let _ = self.tx.send(Event::Clip(ev));
    }

    /// Server logon notices are informational; print them.
    fn logon_error(&mut self, err: &LogonError) {
        eprintln!("server: {} / {}", prompt::clean(&err.kind_name, false), prompt::clean(&err.data_name, false));
        // The password typed may be the wrong one: it isn't saved.
        if logon_failed(err) && !self.keyring.to_save.is_empty() {
            self.keyring.to_save.clear();
            eprintln!("keyring: not saving the credentials: the server reported a logon problem");
        }
    }

    /// Tell the Wayland thread, which shows it over the desktop.
    fn reconnecting(&mut self, attempt: u32, max: u32) {
        crate::launcher::status(promptproto::Status::Reconnecting { attempt, max });
        let _ = self.tx.send(Event::Reconnecting(attempt, max));
    }

    fn reconnected(&mut self) {
        crate::launcher::status(promptproto::Status::Connected);
        let _ = self.tx.send(Event::Reconnected);
    }

    /// Forward the reason, in the session's terms; the Wayland loop exits on it.
    fn disconnected(&mut self, reason: DisconnectReason) {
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
    prompt::Request { kind, host: req.host.clone(), username: req.username.clone(), domain: req.domain.clone(), retry: req.has_password || req.retry }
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
    fn rdps_sign_ins_in_the_prompts_terms() {
        use promptproto::AuthKind as K;
        let req = |reason| AuthRequest { reason, host: Some("h".into()), username: Some("u".into()), domain: Some("D".into()), has_password: false, retry: false };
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
            assert_eq!(r, prompt::Request { kind, host: Some("h".into()), username: Some("u".into()), domain: Some("D".into()), retry: false });
        }
        // A password already set, or the server's rejection, is a retry.
        assert!(prompt_request(&AuthRequest { has_password: true, ..req(AuthReason::Nla) }).retry);
        assert!(prompt_request(&AuthRequest { retry: true, ..req(AuthReason::Nla) }).retry);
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
        // Any other code is shown, as mstsc shows it.
        assert_eq!(server(0x5), EndReason::Server { note: Some("The remote session ended (error info 0x5).".into()), unexpected: true });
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
