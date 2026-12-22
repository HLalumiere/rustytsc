//! The FreeRDP [`Handler`]: runs on FreeRDP's threads, answers prompts on the terminal,
//! copies paints into the shared [`Desktop`] and wakes the Wayland thread.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use freerdp::{AuthReason, AuthRequest, DisconnectReason, Frame, GatewayMessage, Handler, LogonError};
use remote::{CertificateDecision, CertificateInfo, ClipFormat, ClipboardEvent, Credentials, EndReason, PointerUpdate};
use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::clipformat::MAX_DATA;
use crate::cursor::{CursorImage, CursorShape};
use crate::desktop::Desktop;
use crate::keyring::{self, Found, Kind, Target};
use crate::prompt;

/// What the session tells the Wayland thread.
pub enum Event {
    /// Signed in as this user (as typed at logon, untrusted until cleaned).
    SignedIn(String),
    /// Connected with this desktop size.
    Connected(u32, u32),
    /// New pixels in the shared desktop.
    Paint,
    /// One frame of graphics-pipeline ops for the GPU.
    Gfx(remote::GfxFrame),
    /// The server changed the pointer shape.
    Cursor(CursorShape),
    Clip(ClipEvent),
    /// The connection broke; auto-reconnect tries again (attempt, of at most).
    Reconnecting(u32, u32),
    /// Auto-reconnect brought the session back.
    Reconnected,
    /// RemoteApp: a window or channel event.
    Rail(freerdp::RailEvent),
    /// The session is over; the process should exit.
    Ended(EndReason),
    /// A message from the live test runner, for the test panel.
    Test(panelproto::ToSession),
}

/// Clipboard messages for the Wayland thread (owned copies of the channel's data).
pub enum ClipEvent {
    /// The clipboard channel is up.
    Ready,
    /// The remote clipboard now offers these formats.
    Formats(Vec<ClipFormat>),
    /// Remote data we asked for (`None`: the server failed the request), and the server's
    /// format list it belongs to (see `remote::ClipboardEvent::RemoteData`).
    Data { format: u32, data: Option<Vec<u8>>, list: u64 },
    /// The server pastes our clipboard in this format.
    Request(u32),
    /// A helper thread finished reading the local selection for a `Request` that came
    /// on the channel's start number `channel`.
    LocalData { channel: u64, data: Option<Vec<u8>> },
    /// A helper thread converted remote data of this kind, fetched by request number
    /// `request` (`None`: it didn't convert).
    Converted { kind: crate::clipformat::Kind, request: u64, data: Option<Vec<u8>> },
}

/// State shared by the handler and the Wayland thread.
pub struct Shared {
    pub desktop: Mutex<Desktop>,
    /// A `Paint` is queued and not yet handled, so further paints needn't send another.
    pub paint_queued: AtomicBool,
    /// Server frames received so far (for the statistics overlay).
    pub frames: AtomicU64,
    /// Graphics-pipeline frames sent to the Wayland thread and not yet run.
    pub gfx_queued: std::sync::atomic::AtomicUsize,
    /// Pixel bytes in those frames.
    pub gfx_bytes: std::sync::atomic::AtomicUsize,
    /// The Wayland thread no longer runs frames (it is shutting down): queuing one must
    /// not wait for room, or the channel thread (and so the session's teardown) would
    /// wait forever.
    pub closing: AtomicBool,
    /// Remote audio playback, for the statistics overlay.
    pub audio: Arc<audio::Stats>,
    /// How long drawing's stages take, for `--debug=stats`.
    pub times: DrawTimes,
    /// Ask for the graphics pipeline as GPU ops (the client draws with the GPU; off
    /// once it falls back to shm).
    pub gpu_pipeline: AtomicBool,
}

/// Drawing's stages without the graphics pipeline (classic bitmaps), timed.
#[derive(Default)]
pub struct DrawTimes {
    /// FreeRDP decoding a paint batch (session thread).
    pub decode: freerdp::Timing,
    /// The session thread waiting for the desktop lock to copy a batch in.
    pub lock_wait: freerdp::Timing,
    /// Copying a batch's damage into the desktop.
    pub copy: freerdp::Timing,
    /// From the first paint not yet drawn to the Wayland thread drawing it.
    pub to_draw: freerdp::Timing,
    /// Uploading damage to the GPU (desktop lock held).
    pub upload: freerdp::Timing,
    /// The main window's draw and swap.
    pub swap: freerdp::Timing,
    /// When the first paint not yet drawn came.
    pub paint_since: std::sync::Mutex<Option<std::time::Instant>>,
}

impl Shared {
    /// Lock the desktop. A panic while it was held (caught at the FFI boundary) leaves
    /// at worst a partly copied frame, so a poisoned lock is used anyway rather than
    /// turning that panic into a crash of the Wayland thread.
    pub fn desktop(&self) -> MutexGuard<'_, Desktop> {
        self.desktop.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Most server cursor shapes kept. FreeRDP's pointer cache already bounds them; this
/// only guards against a server that never frees.
const MAX_CURSORS: usize = 512;

/// Graphics frames that may wait for the Wayland thread before the channel thread waits
/// too (each holds the pixels of its updates).
pub const MAX_QUEUED_FRAMES: usize = 32;

/// Pixel bytes that may wait in queued frames before the channel thread waits too (a
/// frame may be big: see [`remote::MAX_BATCH_BYTES`]).
pub const MAX_QUEUED_BYTES: usize = 256 << 20;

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
    pub gateway: prompt::GatewaySeen,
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
            return prompt::credentials(req, None).map(|(c, _)| c);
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
        let (c, remember) = prompt::credentials(req, offer.as_deref())?;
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
        let ok = self.gateway.answer(msg, prompt::gateway_message);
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
        let _ = self.tx.send(Event::Rail(ev));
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
}
