//! RemoteApp (MS-RDPERP) over FreeRDP's rail channel, and the window orders that
//! describe the remote windows (MS-RDPERP 2.2.1.3).
//!
//! This layer turns both into [`RailEvent`]s for the [`Handler`](crate::Handler) and
//! sends the client's messages ([`RailCommand`]). Showing the windows is the front end's
//! job. Once the server has hooked the desktop, the program from the settings
//! (`RemoteApplicationProgram`) is started, as FreeRDP's own clients do.
//!
//! **Threads:** window orders arrive on the session thread; rail messages on the
//! channel's thread. Client messages are sent from the session thread (queued through
//! `SessionHandle`).

use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::session::{guard, state};
use crate::settings::SettingsRef;
use crate::sys;

/// Most window ids a z-order may carry that we pass on.
const MAX_Z_ORDER: usize = 256;

/// A remote window's state, as one order describes it: fields the order doesn't carry
/// are `None` (they keep their earlier values).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RailWindow {
    pub id: u32,
    /// The window that owns it (dialogs and popups; 0 for none).
    pub owner: Option<u32>,
    /// Win32 `WS_*` and `WS_EX_*` styles.
    pub style: Option<(u32, u32)>,
    /// `SW_*`: 0 hidden, 2 minimized, 3 maximized, 5 shown.
    pub show: Option<u32>,
    pub title: Option<String>,
    /// The window's top-left on the remote desktop, and its size, borders included.
    pub offset: Option<(i32, i32)>,
    pub size: Option<(u32, u32)>,
    /// The client area: its top-left (remote desktop coordinates) and its size.
    pub client_offset: Option<(i32, i32)>,
    pub client_size: Option<(u32, u32)>,
    /// How many rectangles the window's shape has (they aren't used: only counted, for
    /// the `--debug=rail` log).
    pub window_rects: Option<u32>,
    /// What of it is visible: relative to `visible_offset`, and how many rectangles
    /// (counted only, as `window_rects`).
    pub visible_offset: Option<(i32, i32)>,
    pub visibility_rects: Option<u32>,
    /// Field flags of the order (`WINDOW_ORDER_FIELD_*`), for diagnostics.
    pub fields: u32,
}

/// What the server tells about RemoteApp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RailEvent {
    /// A window was created (`new`) or changed.
    Window { new: bool, window: RailWindow },
    /// A window is gone.
    WindowDeleted(u32),
    /// The server's window list: the active window, and the windows in z-order (top
    /// first), each when sent.
    Desktop { active: Option<u32>, z_order: Option<Vec<u32>> },
    /// The desktop is hooked and the program was asked to start.
    Started,
    /// The desktop is hooked again (after a monitor layout, or a reconnect). The program
    /// still runs if it is the same `session`; Windows may have started its work areas over.
    Rehooked { session: RailSession },
    /// The connection was made again (a reconnect, or a redirection) since the program was
    /// started. Comes before anything the server tells on the new one.
    Reconnected,
    /// After an auto-reconnect the server sends every window again: it began (`begin`)
    /// or finished (MS-RDPERP's ARC began and completed). A window it didn't send is
    /// gone, closed while the connection was down.
    Resync { begin: bool },
    /// Once the program was started: the session shows a screen RemoteApp can't
    /// (`false`: the lock screen, a permission prompt), or its windows again (`true`).
    Monitored(bool),
    /// The program could not be started (MS-RDPERP `RAIL_EXEC_E_*`), or started (0).
    ExecResult { code: u16, raw: u32, program: String },
    /// The user started moving or resizing a window from its remote frame (`start`), or
    /// finished. `kind` is `RAIL_WMSZ_*` (1-8 an edge or corner, 9 move, 10 keyboard
    /// size, 11 keyboard move); (`x`, `y`) the pointer, or the window's top-left at the
    /// end.
    MoveSize { id: u32, start: bool, kind: u16, x: i16, y: i16 },
    /// The window's size limits.
    MinMax { id: u32, min: (i16, i16), max: (i16, i16) },
    /// The window's icon: the small one (16×16 at 100 %), or the big one (`big`, 32×32,
    /// or up to 96×96 when the client says it takes large icons).
    Icon { id: u32, big: bool, icon: RailIcon },
    /// Windows hid the window from view (`cloaked`), or showed it again, keeping its
    /// show state: framed apps' host windows, windows on another virtual desktop.
    Cloak { id: u32, cloaked: bool },
    /// Which program the window is of, as asked with [`RailCommand::AskApplication`]. A
    /// server may not answer.
    Application { id: u32, application: RailApplication },
}

/// The program a window is of, in the server's words (untrusted).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RailApplication {
    /// Its Application User Model ID, or its file's path when it names none.
    pub id: String,
    /// Its process and that one's file, from a server that tells.
    pub process: Option<u32>,
    pub image: String,
}

/// Whether the remote session is the one the program was started in, by the computer's name
/// and the session's number there (from the server's logon notice, which may not come).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RailSession {
    Same,
    Another,
    Unknown,
}

/// A window icon from the server: straight-alpha pixels, B, G, R, A in memory (as
/// `wl_shm`'s ARGB8888 on little-endian machines, before premultiplying), rows top
/// first.
#[derive(Clone, PartialEq, Eq)]
pub struct RailIcon {
    pub width: u32,
    pub height: u32,
    pub bgra: std::sync::Arc<[u8]>,
}

impl std::fmt::Debug for RailIcon {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RailIcon({}x{})", self.width, self.height)
    }
}

/// Icons the server cached, by (cache id, entry): Windows sends each icon once, then
/// refers to it. The server keeps to the client's cache sizes (3 caches of 12 entries
/// by default); this bounds us in any case.
const MAX_CACHED_ICONS: usize = 256;

/// A client message for the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RailCommand {
    /// The window got (`true`) or lost focus locally.
    Activate { id: u32, active: bool },
    /// A window command: `SC_CLOSE`, `SC_MINIMIZE`, `SC_MAXIMIZE`, `SC_RESTORE`...
    SysCommand { id: u32, command: u16 },
    /// The window now covers this rectangle (left, top, right, bottom; remote desktop
    /// coordinates), after a local move or resize.
    Move { id: u32, left: i16, top: i16, right: i16, bottom: i16 },
    /// Show the window's system menu at this point.
    SystemMenu { id: u32, x: i16, y: i16 },
    /// The part of a monitor windows may use (left, top, right, bottom; window-order
    /// coordinates): Windows maximizes windows to it. The screen less the desktop's own
    /// bars (MS-RDPERP Client System Parameters Update, SPI_SETWORKAREA); Windows sets
    /// the work area of the monitor the rectangle is on.
    WorkArea { left: i16, top: i16, right: i16, bottom: i16 },
    /// The session is a new one, and what ran in the one before is started in it, by
    /// [`RailCommand::Execute`]: a reconnect from now on is to this one or another.
    Anew,
    /// Start a program in the session (MS-RDPERP Client Execute PDU). `in_folder`: in the
    /// working folder the settings give the program asked for at connection.
    /// ([`check_program`] says what a server takes; `logoff.exe` ends the session.)
    Execute { program: String, arguments: String, in_folder: bool },
    /// Ask which program a window is of ([`RailEvent::Application`]).
    AskApplication { id: u32 },
}

/// Whether a server can be asked to start this (MS-RDPERP 2.2.2.3.1): FreeRDP sends nothing
/// longer, and an answer would never come. The error says what is wrong with it.
pub fn check_program(program: &str, arguments: &str) -> Result<(), &'static str> {
    let units = |s: &str| s.encode_utf16().count();
    if program.is_empty() {
        Err("no program was named")
    } else if units(program) > 260 {
        Err("the program's name is too long")
    } else if units(arguments) > 8000 {
        Err("the program's arguments are too long")
    } else if program.contains('\0') || arguments.contains('\0') {
        Err("the program's name or arguments can't be sent")
    } else {
        Ok(())
    }
}

/// The rail channel, while connected.
pub(crate) struct Channel {
    ptr: AtomicPtr<sys::RailClientContext>,
    /// The program was started. Once: the server says the desktop is ready again (after a
    /// monitor layout, or a reconnect), with the program still running. Should that be
    /// another session, the front end starts it again ([`RailCommand::Anew`]).
    started: AtomicBool,
    /// The connection was made again, and the server hasn't had our state on it yet.
    fresh: AtomicBool,
    /// Which session the program was started in, and which this is.
    sessions: Mutex<Sessions>,
    /// The session shows a screen that isn't the program's desktop, and the handler was
    /// told ([`RailEvent::Monitored`]).
    unmonitored: AtomicBool,
    /// The server's cached icons (window orders only arrive on the session thread; the
    /// lock is for the type).
    icons: std::sync::Mutex<std::collections::HashMap<(u32, u32), RailIcon>>,
}

/// The remote sessions of one connection made again and again, each by the computer's name
/// and its number there.
#[derive(Default)]
struct Sessions {
    /// Where the program was started, once known.
    started_in: Option<(String, u32)>,
    /// This connection's, once the server told.
    now: Option<(String, u32)>,
    /// The program was started on this connection.
    here: bool,
}

impl Sessions {
    fn signed_in(&mut self, host: String, id: u32) {
        self.now = Some((host.to_ascii_lowercase(), id));
        // Told after the program was started.
        if self.here {
            self.started_in.clone_from(&self.now);
        }
    }

    fn start(&mut self) {
        self.here = true;
        self.started_in.clone_from(&self.now);
    }

    /// The connection is gone.
    fn left(&mut self) {
        self.here = false;
        self.now = None;
    }

    fn which(&self) -> RailSession {
        match (&self.started_in, &self.now) {
            _ if self.here => RailSession::Same,
            (Some(a), Some(b)) if a == b => RailSession::Same,
            (Some(_), Some(_)) => RailSession::Another,
            _ => RailSession::Unknown,
        }
    }
}

impl Channel {
    pub(crate) fn new() -> Self {
        Self { ptr: AtomicPtr::new(std::ptr::null_mut()), started: AtomicBool::new(false), fresh: AtomicBool::new(false), sessions: Default::default(), unmonitored: AtomicBool::new(false), icons: Default::default() }
    }

    fn sessions(&self) -> MutexGuard<'_, Sessions> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The server named the session signed in to: number `id` on `host`.
    pub(crate) fn signed_in(&self, host: String, id: u32) {
        self.sessions().signed_in(host, id);
    }

    /// The connection is gone, or goes elsewhere.
    pub(crate) fn left(&self) {
        self.sessions().left();
    }

    fn icons(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<(u32, u32), RailIcon>> {
        self.icons.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The channel came up: install our callbacks and the window-order callbacks.
///
/// # Safety
/// `ctx` is the live rdpContext whose state is set; `rail` the channel's interface.
pub(crate) unsafe fn connected(ctx: *mut sys::rdpContext, rail: *mut sys::RailClientContext) {
    let r = &mut *rail;
    r.custom = ctx.cast();
    r.ServerExecuteResult = Some(server_execute_result);
    r.ServerLocalMoveSize = Some(server_local_move_size);
    r.ServerMinMaxInfo = Some(server_min_max_info);
    // FreeRDP says the client takes the server's cloak state (its default client status
    // flags), so Windows leaves cloaked windows to it.
    r.ServerCloak = Some(server_cloak);
    r.ServerGetAppIdResponse = Some(server_get_app_id);
    r.ServerGetAppidResponseExtended = Some(server_get_app_id_extended);
    let window = &mut *(*(*ctx).update).window;
    window.WindowCreate = Some(window_create);
    window.WindowUpdate = Some(window_update);
    window.WindowDelete = Some(window_delete);
    window.WindowIcon = Some(window_icon);
    window.WindowCachedIcon = Some(window_cached_icon);
    window.MonitoredDesktop = Some(monitored_desktop);
    window.NonMonitoredDesktop = Some(non_monitored_desktop);
    let channel = &state(ctx).rail;
    if channel.started.load(Ordering::Acquire) {
        channel.fresh.store(true, Ordering::Release);
        emit(ctx, RailEvent::Reconnected);
    }
    // A new connection says anew what the session shows.
    monitored(ctx, true);
    channel.ptr.store(rail, Ordering::Release);
}

/// The channel is going away: forget it so no command uses it.
///
/// # Safety
/// As for [`connected`].
pub(crate) unsafe fn disconnected(ctx: *mut sys::rdpContext, rail: *mut sys::RailClientContext) {
    state(ctx).rail.left();
    let _ = state(ctx).rail.ptr.compare_exchange(rail, std::ptr::null_mut(), Ordering::AcqRel, Ordering::Acquire);
}

/// Start the program from the settings, as FreeRDP's clients do: our status, the system
/// parameters, then the program.
unsafe fn start(ctx: *mut sys::rdpContext, rail: *mut sys::RailClientContext) -> u32 {
    state(ctx).rail.sessions().start();
    sys::client_rail_server_start_cmd(rail)
}

/// What [`start`] sends besides the program, for a connection made again: a server that
/// takes it for a new client's goes by nothing said before. Not the whole desktop as the
/// work area: the front end sends the monitors' own again ([`RailEvent::Rehooked`]), and
/// what the session has until then is better.
unsafe fn send_state(ctx: *mut sys::rdpContext, rail: *mut sys::RailClientContext) -> u32 {
    use sys::TS_SPI_MASK as M;
    let settings = SettingsRef::from_raw((*ctx).settings);
    let mut flags = settings.get_u32(sys::FreeRDP_Settings_Keys_UInt32::FreeRDP_RemoteAppFeatureFlags) & !sys::RAIL_CLIENTSTATUS_AUTORECONNECT;
    if settings.get_bool(sys::FreeRDP_Settings_Keys_Bool::FreeRDP_AutoReconnectionEnabled) {
        flags |= sys::RAIL_CLIENTSTATUS_AUTORECONNECT;
    }
    let status = sys::RAIL_CLIENT_STATUS_ORDER { flags };
    let rc = (*rail).ClientInformation.map_or(0, |f| f(rail, &status));
    if rc != 0 {
        return rc;
    }
    let mut o: sys::RAIL_SYSPARAM_ORDER = std::mem::zeroed();
    o.params = M::SPI_MASK_SET_HIGH_CONTRAST | M::SPI_MASK_SET_MOUSE_BUTTON_SWAP | M::SPI_MASK_SET_KEYBOARD_PREF | M::SPI_MASK_SET_DRAG_FULL_WINDOWS | M::SPI_MASK_SET_KEYBOARD_CUES;
    // As `client_rail_server_start_cmd`: everything but "on".
    o.highContrast.flags = 0x7E;
    (*rail).ClientSystemParam.map_or(0, |f| f(rail, &o))
}

/// Send a client message, if the channel is up.
///
/// # Safety
/// `ctx` is the live context, on the session thread.
pub(crate) unsafe fn send(ctx: *mut sys::rdpContext, c: RailCommand) {
    let rail = state(ctx).rail.ptr.load(Ordering::Acquire);
    if rail.is_null() {
        return;
    }
    let r = &*rail;
    let rc = match c {
        RailCommand::Activate { id, active } => {
            let o = sys::RAIL_ACTIVATE_ORDER { windowId: id, enabled: active as sys::BOOL };
            r.ClientActivate.map(|f| f(rail, &o))
        }
        RailCommand::SysCommand { id, command } => {
            let o = sys::RAIL_SYSCOMMAND_ORDER { windowId: id, command };
            r.ClientSystemCommand.map(|f| f(rail, &o))
        }
        RailCommand::Move { id, left, top, right, bottom } => {
            let o = sys::RAIL_WINDOW_MOVE_ORDER { windowId: id, left, top, right, bottom };
            r.ClientWindowMove.map(|f| f(rail, &o))
        }
        RailCommand::WorkArea { left, top, right, bottom } => {
            let mut o: sys::RAIL_SYSPARAM_ORDER = std::mem::zeroed();
            o.params = sys::TS_SPI_MASK::SPI_MASK_SET_WORK_AREA;
            // Sent as 16-bit fields; Windows reads them signed (monitors left of or above
            // the primary have negative coordinates).
            o.workArea = sys::RECTANGLE_16 { left: left as u16, top: top as u16, right: right as u16, bottom: bottom as u16 };
            r.ClientSystemParam.map(|f| f(rail, &o))
        }
        RailCommand::SystemMenu { id, x, y } => {
            let o = sys::RAIL_SYSMENU_ORDER { windowId: id, left: x, top: y };
            r.ClientSystemMenu.map(|f| f(rail, &o))
        }
        RailCommand::Anew => {
            state(ctx).rail.sessions().start();
            Some(0)
        }
        RailCommand::AskApplication { id } => {
            let o = sys::RAIL_GET_APPID_REQ_ORDER { windowId: id };
            r.ClientGetAppIdRequest.map(|f| f(rail, &o))
        }
        RailCommand::Execute { program, arguments, in_folder } => {
            let (Ok(p), Ok(a)) = (std::ffi::CString::new(program), std::ffi::CString::new(arguments)) else {
                eprintln!("remoteapp: a program name holds a NUL");
                return;
            };
            let folder = in_folder.then_some(sys::FreeRDP_Settings_Keys_String::FreeRDP_ShellWorkingDirectory);
            let folder = folder.map_or(std::ptr::null(), |k| sys::freerdp_settings_get_string((*ctx).settings, k));
            let folder = if folder.is_null() { c"".as_ptr() } else { folder };
            let o = sys::RAIL_EXEC_ORDER { flags: 0, RemoteApplicationProgram: p.as_ptr(), RemoteApplicationWorkingDir: folder, RemoteApplicationArguments: a.as_ptr() };
            r.ClientExecute.map(|f| f(rail, &o))
        }
    };
    if let Some(code) = rc.filter(|&c| c != 0) {
        eprintln!("remoteapp: a message to the server failed (0x{code:x})");
    }
}

/// The session context we keep in the channel's `custom`.
unsafe fn ctx_of(rail: *mut sys::RailClientContext) -> Option<*mut sys::rdpContext> {
    let ctx = (*rail).custom as *mut sys::rdpContext;
    (!ctx.is_null()).then_some(ctx)
}

fn emit(ctx: *mut sys::rdpContext, ev: RailEvent) {
    // Safety: callers pass the live context.
    unsafe { state(ctx) }.handler().rail(ev);
}

/// A RAIL string (UTF-16LE, length in bytes).
unsafe fn text(s: &sys::RAIL_UNICODE_STRING) -> String {
    if s.string.is_null() || s.length == 0 {
        return String::new();
    }
    let units = std::slice::from_raw_parts(s.string as *const u16, s.length as usize / 2);
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

/// The order's fields as a [`RailWindow`].
unsafe fn window(info: &sys::WINDOW_ORDER_INFO, s: &sys::WINDOW_STATE_ORDER) -> RailWindow {
    let f = info.fieldFlags;
    let has = |flag: u32| f & flag != 0;
    RailWindow {
        id: info.windowId,
        owner: has(sys::WINDOW_ORDER_FIELD_OWNER).then_some(s.ownerWindowId),
        style: has(sys::WINDOW_ORDER_FIELD_STYLE).then_some((s.style, s.extendedStyle)),
        show: has(sys::WINDOW_ORDER_FIELD_SHOW).then_some(s.showState),
        title: has(sys::WINDOW_ORDER_FIELD_TITLE).then(|| text(&s.titleInfo)),
        offset: has(sys::WINDOW_ORDER_FIELD_WND_OFFSET).then_some((s.windowOffsetX, s.windowOffsetY)),
        size: has(sys::WINDOW_ORDER_FIELD_WND_SIZE).then_some((s.windowWidth, s.windowHeight)),
        client_offset: has(sys::WINDOW_ORDER_FIELD_CLIENT_AREA_OFFSET).then_some((s.clientOffsetX, s.clientOffsetY)),
        client_size: has(sys::WINDOW_ORDER_FIELD_CLIENT_AREA_SIZE).then_some((s.clientAreaWidth, s.clientAreaHeight)),
        window_rects: has(sys::WINDOW_ORDER_FIELD_WND_RECTS).then_some(s.numWindowRects),
        visible_offset: has(sys::WINDOW_ORDER_FIELD_VIS_OFFSET).then_some((s.visibleOffsetX, s.visibleOffsetY)),
        visibility_rects: has(sys::WINDOW_ORDER_FIELD_VISIBILITY).then_some(s.numVisibilityRects),
        fields: f,
    }
}

/// The largest icon side we take (MS-RDPERP's are 16, 32 or up to 96 pixels).
const MAX_ICON_SIDE: u32 = 256;

/// The icon in `info` as straight-alpha BGRA, or `None` if FreeRDP can't convert it
/// (1 and 4 bits per pixel, or sizes that don't add up).
unsafe fn icon(info: &sys::ICON_INFO) -> Option<RailIcon> {
    let (w, h) = (info.width, info.height);
    if w == 0 || h == 0 || w > MAX_ICON_SIDE || h > MAX_ICON_SIDE || info.bitsColor.is_null() {
        return None;
    }
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    let len16 = |n: u32| u16::try_from(n).ok();
    let ok = sys::freerdp_image_copy_from_icon_data(
        bgra.as_mut_ptr(),
        crate::session::PIXEL_FORMAT_BGRA32,
        w * 4,
        0,
        0,
        w as u16,
        h as u16,
        info.bitsColor,
        len16(info.cbBitsColor)?,
        info.bitsMask,
        if info.bitsMask.is_null() { 0 } else { len16(info.cbBitsMask)? },
        info.colorTable,
        if info.colorTable.is_null() { 0 } else { len16(info.cbColorTable)? },
        info.bpp,
    );
    if ok == 0 {
        return None;
    }
    let mask = (!info.bitsMask.is_null()).then(|| std::slice::from_raw_parts(info.bitsMask, info.cbBitsMask as usize));
    fix_alpha(&mut bgra, w, h, info.bpp, mask);
    Some(RailIcon { width: w, height: h, bgra: bgra.into() })
}

/// A 32-bit icon whose alpha is all zero is an old-style one: its transparency is in the
/// AND mask, which FreeRDP applies only to icons without an alpha channel. Apply it here
/// (a bit set: transparent), or make it opaque without a usable mask.
fn fix_alpha(bgra: &mut [u8], w: u32, h: u32, bpp: u32, mask: Option<&[u8]>) {
    if bpp != 32 || bgra.chunks(4).any(|p| p[3] != 0) {
        return;
    }
    let (w, h) = (w as usize, h as usize);
    // DIB rows are 4-byte aligned and stored bottom first.
    let stride = w.div_ceil(8).next_multiple_of(4);
    let mask = mask.filter(|m| m.len() >= stride * (h - 1) + w.div_ceil(8));
    for y in 0..h {
        for x in 0..w {
            let clear = mask.is_some_and(|m| m[stride * (h - 1 - y) + x / 8] & (0x80 >> (x % 8)) != 0);
            bgra[(y * w + x) * 4 + 3] = if clear { 0 } else { 0xff };
        }
    }
}

/// Keep `icon` in the cache slot the server gave it (cache id 0xFF: none). One that
/// couldn't be read empties the slot: the server means it, not the icon there before.
fn cache_icon(icons: &mut std::collections::HashMap<(u32, u32), RailIcon>, slot: (u32, u32), icon: Option<&RailIcon>) {
    if slot.0 == 0xff {
        return;
    }
    let Some(icon) = icon else {
        icons.remove(&slot);
        return;
    };
    if icons.len() < MAX_CACHED_ICONS || icons.contains_key(&slot) {
        icons.insert(slot, icon.clone());
    }
}

unsafe extern "C" fn window_icon(ctx: *mut sys::rdpContext, info: *const sys::WINDOW_ORDER_INFO, order: *const sys::WINDOW_ICON_ORDER) -> sys::BOOL {
    guard(1, || {
        let (info, ii) = (&*info, (*order).iconInfo);
        if ii.is_null() {
            return 1;
        }
        let ii = &*ii;
        let icon = icon(ii);
        cache_icon(&mut state(ctx).rail.icons(), (ii.cacheId, ii.cacheEntry), icon.as_ref());
        let Some(icon) = icon else {
            eprintln!("remoteapp: a window icon couldn't be read ({}x{}, {} bits)", ii.width, ii.height, ii.bpp);
            return 1;
        };
        emit(ctx, RailEvent::Icon { id: info.windowId, big: info.fieldFlags & sys::WINDOW_ORDER_FIELD_ICON_BIG != 0, icon });
        1
    })
}

unsafe extern "C" fn window_cached_icon(ctx: *mut sys::rdpContext, info: *const sys::WINDOW_ORDER_INFO, order: *const sys::WINDOW_CACHED_ICON_ORDER) -> sys::BOOL {
    guard(1, || {
        let (info, c) = (&*info, &(*order).cachedIcon);
        let icon = state(ctx).rail.icons().get(&(c.cacheId, c.cacheEntry)).cloned();
        match icon {
            Some(icon) => emit(ctx, RailEvent::Icon { id: info.windowId, big: info.fieldFlags & sys::WINDOW_ORDER_FIELD_ICON_BIG != 0, icon }),
            None => eprintln!("remoteapp: the server named an icon it never sent ({}:{})", c.cacheId, c.cacheEntry),
        }
        1
    })
}

unsafe extern "C" fn window_create(ctx: *mut sys::rdpContext, info: *const sys::WINDOW_ORDER_INFO, s: *const sys::WINDOW_STATE_ORDER) -> sys::BOOL {
    guard(1, || {
        emit(ctx, RailEvent::Window { new: true, window: window(&*info, &*s) });
        1
    })
}

unsafe extern "C" fn window_update(ctx: *mut sys::rdpContext, info: *const sys::WINDOW_ORDER_INFO, s: *const sys::WINDOW_STATE_ORDER) -> sys::BOOL {
    guard(1, || {
        emit(ctx, RailEvent::Window { new: false, window: window(&*info, &*s) });
        1
    })
}

unsafe extern "C" fn window_delete(ctx: *mut sys::rdpContext, info: *const sys::WINDOW_ORDER_INFO) -> sys::BOOL {
    guard(1, || {
        emit(ctx, RailEvent::WindowDeleted((*info).windowId));
        1
    })
}

/// The session shows a desktop whose windows the server doesn't tell of. Before the
/// program is started that is the sign-in, as always.
unsafe extern "C" fn non_monitored_desktop(ctx: *mut sys::rdpContext, _info: *const sys::WINDOW_ORDER_INFO) -> sys::BOOL {
    guard(1, || {
        if state(ctx).rail.started.load(Ordering::Acquire) {
            monitored(ctx, false);
        }
        1
    })
}

/// Tell the handler that the session shows the program's desktop (`on`) or another, if
/// that changed.
fn monitored(ctx: *mut sys::rdpContext, on: bool) {
    // Safety: callers pass the live context.
    if unsafe { state(ctx) }.rail.unmonitored.swap(!on, Ordering::AcqRel) == on {
        emit(ctx, RailEvent::Monitored(on));
    }
}

/// The server's window list. Its "desktop hooked" (ARC completed) flag says RemoteApp
/// is ready: then the program is started (client status, system parameters, execute).
unsafe extern "C" fn monitored_desktop(ctx: *mut sys::rdpContext, info: *const sys::WINDOW_ORDER_INFO, d: *const sys::MONITORED_DESKTOP_ORDER) -> sys::BOOL {
    guard(1, || {
        let f = (*info).fieldFlags;
        let d = &*d;
        let began = f & sys::WINDOW_ORDER_FIELD_DESKTOP_ARC_BEGAN != 0;
        let completed = f & sys::WINDOW_ORDER_FIELD_DESKTOP_ARC_COMPLETED != 0;
        monitored(ctx, true);
        // Both in one order: no window was sent in between, so none can be told gone.
        if began && !completed {
            emit(ctx, RailEvent::Resync { begin: true });
        }
        let active = (f & sys::WINDOW_ORDER_FIELD_DESKTOP_ACTIVE_WND != 0).then_some(d.activeWindowId);
        let z_order = (f & sys::WINDOW_ORDER_FIELD_DESKTOP_ZORDER != 0 && !d.windowIds.is_null())
            .then(|| std::slice::from_raw_parts(d.windowIds, (d.numWindowIds as usize).min(MAX_Z_ORDER)).to_vec());
        if active.is_some() || z_order.is_some() {
            emit(ctx, RailEvent::Desktop { active, z_order });
        }
        if completed && !began {
            emit(ctx, RailEvent::Resync { begin: false });
        }
        if completed {
            let channel = &state(ctx).rail;
            let rail = channel.ptr.load(Ordering::Acquire);
            if rail.is_null() {
                return 0;
            }
            if channel.started.swap(true, Ordering::AcqRel) {
                if channel.fresh.swap(false, Ordering::AcqRel) {
                    let rc = send_state(ctx, rail);
                    if rc != 0 {
                        eprintln!("remoteapp: telling the server our settings again failed (0x{rc:x})");
                    }
                }
                let session = channel.sessions().which();
                emit(ctx, RailEvent::Rehooked { session });
                return 1;
            }
            let rc = start(ctx, rail);
            if rc != 0 {
                eprintln!("remoteapp: starting the program failed (0x{rc:x})");
                return 0;
            }
            emit(ctx, RailEvent::Started);
        }
        1
    })
}

unsafe extern "C" fn server_execute_result(rail: *mut sys::RailClientContext, r: *const sys::RAIL_EXEC_RESULT_ORDER) -> u32 {
    guard(0, || {
        if let Some(ctx) = ctx_of(rail) {
            let r = &*r;
            emit(ctx, RailEvent::ExecResult { code: r.execResult, raw: r.rawResult, program: text(&r.exeOrFile) });
        }
        0
    })
}

unsafe extern "C" fn server_local_move_size(rail: *mut sys::RailClientContext, m: *const sys::RAIL_LOCALMOVESIZE_ORDER) -> u32 {
    guard(0, || {
        if let Some(ctx) = ctx_of(rail) {
            let m = &*m;
            emit(ctx, RailEvent::MoveSize { id: m.windowId, start: m.isMoveSizeStart != 0, kind: m.moveSizeType, x: m.posX, y: m.posY });
        }
        0
    })
}

unsafe extern "C" fn server_min_max_info(rail: *mut sys::RailClientContext, m: *const sys::RAIL_MINMAXINFO_ORDER) -> u32 {
    guard(0, || {
        if let Some(ctx) = ctx_of(rail) {
            let m = &*m;
            emit(ctx, RailEvent::MinMax { id: m.windowId, min: (m.minTrackWidth, m.minTrackHeight), max: (m.maxTrackWidth, m.maxTrackHeight) });
        }
        0
    })
}

/// A string field of fixed size, up to its NUL (FreeRDP has checked that there is one).
/// Copied out of its struct: MS-RDPERP's aren't aligned.
fn fixed(units: &[u16]) -> String {
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

unsafe extern "C" fn server_get_app_id(rail: *mut sys::RailClientContext, r: *const sys::RAIL_GET_APPID_RESP_ORDER) -> u32 {
    guard(0, || {
        if let Some(ctx) = ctx_of(rail) {
            let (window, id) = ((*r).windowId, (*r).applicationId);
            emit(ctx, RailEvent::Application { id: window, application: RailApplication { id: fixed(&id), process: None, image: String::new() } });
        }
        0
    })
}

unsafe extern "C" fn server_get_app_id_extended(rail: *mut sys::RailClientContext, r: *const sys::RAIL_GET_APPID_RESP_EX) -> u32 {
    guard(0, || {
        if let Some(ctx) = ctx_of(rail) {
            let (window, process, id, image) = ((*r).windowID, (*r).processId, (*r).applicationID, (*r).processImageName);
            emit(ctx, RailEvent::Application { id: window, application: RailApplication { id: fixed(&id), process: Some(process), image: fixed(&image) } });
        }
        0
    })
}

unsafe extern "C" fn server_cloak(rail: *mut sys::RailClientContext, c: *const sys::RAIL_CLOAK) -> u32 {
    guard(0, || {
        if let Some(ctx) = ctx_of(rail) {
            let c = &*c;
            emit(ctx, RailEvent::Cloak { id: c.windowId, cloaked: c.cloak != 0 });
        }
        0
    })
}

/// Why the server couldn't start the program (MS-RDPERP 2.2.2.8.1).
pub fn exec_error(code: u16) -> &'static str {
    match code {
        0 => "started",
        1 => "the server couldn't hook the shell",
        2 => "the server couldn't read the request",
        3 => "the program isn't on the server's RemoteApp allow list",
        5 => "the program wasn't found",
        6 => "the program couldn't start",
        7 => "the session is locked",
        _ => "unknown error",
    }
}

#[cfg(test)]
mod tests {
    use super::{cache_icon, fix_alpha, RailIcon, RailSession, Sessions, MAX_CACHED_ICONS};

    #[test]
    fn a_session_is_known_by_its_computer_and_number() {
        let mut s = Sessions::default();
        // Named before the program is started, and again after, in other letters.
        s.signed_in("Host1.example".into(), 3);
        s.start();
        assert_eq!(s.which(), RailSession::Same);
        // Cut off: nothing is known until the server says.
        s.left();
        assert_eq!(s.which(), RailSession::Unknown);
        s.signed_in("host1.example".into(), 3);
        assert_eq!(s.which(), RailSession::Same);
        // The same number on another computer, and another one on the same.
        for (host, id) in [("host2.example", 3), ("host1.example", 4)] {
            s.left();
            s.signed_in(host.into(), id);
            assert_eq!(s.which(), RailSession::Another);
        }
        // Started again there: that is its session now.
        s.start();
        assert_eq!(s.which(), RailSession::Same);
        s.left();
        s.signed_in("host1.example".into(), 4);
        assert_eq!(s.which(), RailSession::Same);
    }

    #[test]
    fn a_session_named_only_after_the_start_is_its_session() {
        let mut s = Sessions::default();
        s.start();
        s.signed_in("host".into(), 1);
        s.left();
        s.signed_in("host".into(), 2);
        assert_eq!(s.which(), RailSession::Another);
        // Never named: unknown, however often the connection is made again.
        let mut s = Sessions::default();
        s.start();
        s.left();
        s.signed_in("host".into(), 2);
        assert_eq!(s.which(), RailSession::Unknown);
    }

    #[test]
    fn an_icon_that_cant_be_read_empties_its_cache_slot() {
        let icon = |width| RailIcon { width, height: 1, bgra: vec![0; 4].into() };
        let mut icons = Default::default();
        cache_icon(&mut icons, (0, 3), Some(&icon(1)));
        cache_icon(&mut icons, (0xff, 3), Some(&icon(2)));
        cache_icon(&mut icons, (0xff, 3), None);
        assert_eq!((icons.len(), icons[&(0, 3)].width), (1, 1));
        cache_icon(&mut icons, (0, 3), None);
        assert!(icons.is_empty());
        // A full cache takes no new slot, but replaces one it has.
        (0..=MAX_CACHED_ICONS as u32).for_each(|k| cache_icon(&mut icons, (1, k), Some(&icon(1))));
        cache_icon(&mut icons, (1, 0), Some(&icon(5)));
        assert_eq!((icons.len(), icons[&(1, 0)].width), (MAX_CACHED_ICONS, 5));
    }

    #[test]
    fn old_style_icons_take_their_transparency_from_the_mask() {
        // 2×2, 32 bits, alpha all zero. Mask rows bottom first, 4 bytes each: the bottom
        // row clears its left pixel, the top row its right one.
        let mut px = vec![9u8; 16];
        px.iter_mut().skip(3).step_by(4).for_each(|a| *a = 0);
        let mask = [0x80, 0, 0, 0, 0x40, 0, 0, 0];
        fix_alpha(&mut px, 2, 2, 32, Some(&mask));
        let alpha: Vec<u8> = px.iter().skip(3).step_by(4).copied().collect();
        assert_eq!(alpha, [0xff, 0, 0, 0xff]);
    }

    #[test]
    fn icons_with_alpha_or_without_a_usable_mask() {
        let mut px = vec![0u8; 16];
        px[7] = 0x80;
        let before = px.clone();
        fix_alpha(&mut px, 2, 2, 32, Some(&[0xff; 8]));
        assert_eq!(px, before, "an icon with alpha keeps it");
        let mut px = vec![0u8; 16];
        fix_alpha(&mut px, 2, 2, 32, Some(&[0xff; 2]));
        assert!(px.iter().skip(3).step_by(4).all(|&a| a == 0xff), "a short mask: opaque");
        let mut px = vec![0u8; 12];
        fix_alpha(&mut px, 2, 2, 24, None);
        assert!(px.iter().all(|&b| b == 0), "only 32-bit icons");
    }
}
