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

use std::sync::atomic::{AtomicPtr, Ordering};

use crate::handler::Rect;
use crate::session::{guard, state};
use crate::sys;

/// Most rectangles a window order may carry that we pass on (Windows sends a handful).
const MAX_RECTS: usize = 256;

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
    /// The window's shape (rectangles relative to the window); empty: none sent.
    pub window_rects: Option<Vec<Rect>>,
    /// What of it is visible, relative to `visible_offset`.
    pub visible_offset: Option<(i32, i32)>,
    pub visibility_rects: Option<Vec<Rect>>,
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
    /// The program could not be started (MS-RDPERP `RAIL_EXEC_E_*`), or started (0).
    ExecResult { code: u16, raw: u32, program: String },
    /// The user started moving or resizing a window from its remote frame (`start`), or
    /// finished. `kind` is `RAIL_WMSZ_*` (1-8 an edge or corner, 9 move, 10 keyboard
    /// size, 11 keyboard move); (`x`, `y`) the pointer, or the window's top-left at the
    /// end.
    MoveSize { id: u32, start: bool, kind: u16, x: i16, y: i16 },
    /// The window's size limits.
    MinMax { id: u32, min: (i16, i16), max: (i16, i16) },
}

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
    /// Start a program in the session (MS-RDPERP Client Execute PDU), as the program
    /// asked for at connection is started: `logoff.exe` ends the session.
    Execute { program: String, arguments: String },
}

/// The rail channel, while connected.
pub(crate) struct Channel {
    ptr: AtomicPtr<sys::RailClientContext>,
    /// The program was started. Once per session: the server says the desktop is ready
    /// again (after a monitor layout, or a reconnect), with the program still running.
    started: std::sync::atomic::AtomicBool,
}

impl Channel {
    pub(crate) const fn new() -> Self {
        Self { ptr: AtomicPtr::new(std::ptr::null_mut()), started: std::sync::atomic::AtomicBool::new(false) }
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
    let window = &mut *(*(*ctx).update).window;
    window.WindowCreate = Some(window_create);
    window.WindowUpdate = Some(window_update);
    window.WindowDelete = Some(window_delete);
    window.MonitoredDesktop = Some(monitored_desktop);
    state(ctx).rail.ptr.store(rail, Ordering::Release);
}

/// The channel is going away: forget it so no command uses it.
///
/// # Safety
/// As for [`connected`].
pub(crate) unsafe fn disconnected(ctx: *mut sys::rdpContext, rail: *mut sys::RailClientContext) {
    let _ = state(ctx).rail.ptr.compare_exchange(rail, std::ptr::null_mut(), Ordering::AcqRel, Ordering::Acquire);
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
        RailCommand::SystemMenu { id, x, y } => {
            let o = sys::RAIL_SYSMENU_ORDER { windowId: id, left: x, top: y };
            r.ClientSystemMenu.map(|f| f(rail, &o))
        }
        RailCommand::Execute { program, arguments } => {
            let (Ok(p), Ok(a)) = (std::ffi::CString::new(program), std::ffi::CString::new(arguments)) else {
                eprintln!("remoteapp: a program name holds a NUL");
                return;
            };
            let o = sys::RAIL_EXEC_ORDER { flags: 0, RemoteApplicationProgram: p.as_ptr(), RemoteApplicationWorkingDir: c"".as_ptr(), RemoteApplicationArguments: a.as_ptr() };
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

unsafe fn rects(p: *const sys::RECTANGLE_16, n: u32) -> Vec<Rect> {
    if p.is_null() {
        return Vec::new();
    }
    std::slice::from_raw_parts(p, (n as usize).min(MAX_RECTS))
        .iter()
        .map(|r| Rect { x: r.left as i32, y: r.top as i32, width: r.right.saturating_sub(r.left) as i32, height: r.bottom.saturating_sub(r.top) as i32 })
        .collect()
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
        window_rects: has(sys::WINDOW_ORDER_FIELD_WND_RECTS).then(|| rects(s.windowRects, s.numWindowRects)),
        visible_offset: has(sys::WINDOW_ORDER_FIELD_VIS_OFFSET).then_some((s.visibleOffsetX, s.visibleOffsetY)),
        visibility_rects: has(sys::WINDOW_ORDER_FIELD_VISIBILITY).then(|| rects(s.visibilityRects, s.numVisibilityRects)),
        fields: f,
    }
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

/// The server's window list. Its "desktop hooked" (ARC completed) flag says RemoteApp
/// is ready: then the program is started (client status, system parameters, execute).
unsafe extern "C" fn monitored_desktop(ctx: *mut sys::rdpContext, info: *const sys::WINDOW_ORDER_INFO, d: *const sys::MONITORED_DESKTOP_ORDER) -> sys::BOOL {
    guard(1, || {
        let f = (*info).fieldFlags;
        let d = &*d;
        let active = (f & sys::WINDOW_ORDER_FIELD_DESKTOP_ACTIVE_WND != 0).then_some(d.activeWindowId);
        let z_order = (f & sys::WINDOW_ORDER_FIELD_DESKTOP_ZORDER != 0 && !d.windowIds.is_null())
            .then(|| std::slice::from_raw_parts(d.windowIds, (d.numWindowIds as usize).min(MAX_RECTS)).to_vec());
        if active.is_some() || z_order.is_some() {
            emit(ctx, RailEvent::Desktop { active, z_order });
        }
        if f & sys::WINDOW_ORDER_FIELD_DESKTOP_ARC_COMPLETED != 0 {
            let channel = &state(ctx).rail;
            let rail = channel.ptr.load(Ordering::Acquire);
            if rail.is_null() {
                return 0;
            }
            if channel.started.swap(true, Ordering::AcqRel) {
                return 1;
            }
            let rc = sys::client_rail_server_start_cmd(rail);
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
