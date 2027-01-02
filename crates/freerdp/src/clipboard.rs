//! Clipboard redirection (MS-RDPECLIP) over FreeRDP's cliprdr channel.
//!
//! This layer only does the protocol: capabilities on start-up, acknowledging format
//! lists, and moving format lists and data between the server and the
//! [`Handler`](crate::Handler). Format conversion is the front end's job.
//!
//! **Threads:** the server-side callbacks run on cliprdr's own channel thread. Client
//! messages are sent from the session thread (queued through `SessionHandle`).

use std::ffi::{c_char, CString};
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};
use std::sync::Mutex;

use crate::ffi_util::cstr_opt;
use crate::handler::{ClipFormat, ClipboardEvent};
use crate::session::{guard, state};
use crate::sys;

pub use remote::{CF_OEMTEXT, CF_TEXT, CF_UNICODETEXT};

/// Largest format list or name we accept from the server; MS-RDPECLIP has no limit, but
/// real lists are a few dozen entries.
const MAX_FORMATS: usize = 1024;

/// A client message for the server, queued from any thread.
pub(crate) enum ClipCommand {
    /// The local clipboard now offers these formats.
    Offer(Vec<ClipFormat>),
    /// Ask the server for its clipboard data in this format.
    Request(u32),
    /// Answer the server's last data request (`None` fails it).
    Respond(Option<Vec<u8>>),
}

/// The live cliprdr context, set while the channel is connected.
pub(crate) struct Channel {
    ptr: AtomicPtr<sys::CliprdrClientContext>,
    /// The format of our outstanding data request (responses don't name it).
    requested: AtomicU32,
}

impl Channel {
    /// No channel yet.
    pub(crate) const fn new() -> Self {
        Self { ptr: AtomicPtr::new(std::ptr::null_mut()), requested: AtomicU32::new(0) }
    }
}

/// The channel came up: install our callbacks and remember it.
///
/// # Safety
/// `ctx` is the live rdpContext whose state is set; `cliprdr` the channel's interface.
pub(crate) unsafe fn connected(ctx: *mut sys::rdpContext, cliprdr: *mut sys::CliprdrClientContext) {
    register(cliprdr, Some(ctx));
    let c = &mut *cliprdr;
    c.MonitorReady = Some(monitor_ready);
    c.ServerCapabilities = Some(server_capabilities);
    c.ServerFormatList = Some(server_format_list);
    c.ServerFormatListResponse = Some(server_format_list_response);
    c.ServerFormatDataRequest = Some(server_format_data_request);
    c.ServerFormatDataResponse = Some(server_format_data_response);
    c.ServerLockClipboardData = Some(server_lock);
    c.ServerUnlockClipboardData = Some(server_unlock);
    c.ServerFileContentsRequest = Some(server_file_contents_request);
    c.ServerFileContentsResponse = Some(server_file_contents_response);
    if !state(ctx).files.attach(cliprdr) {
        eprintln!("clipboard: file copy unavailable");
    }
    state(ctx).cliprdr.ptr.store(cliprdr, Ordering::Release);
}

/// The channel is going away: forget it so no command uses it.
///
/// # Safety
/// As for [`connected`].
pub(crate) unsafe fn disconnected(ctx: *mut sys::rdpContext, cliprdr: *mut sys::CliprdrClientContext) {
    let _ = state(ctx).cliprdr.ptr.compare_exchange(cliprdr, std::ptr::null_mut(), Ordering::AcqRel, Ordering::Acquire);
    state(ctx).files.detach();
    register(cliprdr, None);
}

/// Send a queued command. Does nothing if the channel isn't up; send errors are ignored
/// (a broken channel shows up as a broken connection).
///
/// # Safety
/// `ctx` must be the live context, on the session thread.
pub(crate) unsafe fn send(ctx: *mut sys::rdpContext, cmd: ClipCommand) {
    let c = state(ctx).cliprdr.ptr.load(Ordering::Acquire);
    if c.is_null() {
        return;
    }
    match cmd {
        ClipCommand::Offer(formats) => {
            let files = formats.iter().find(|f| f.name.as_deref() == Some(remote::FILE_LIST_FORMAT)).map(|f| f.id);
            state(ctx).files.client_list_changed(files);
            let _ = send_format_list(c, &formats);
        }
        ClipCommand::Request(format) => {
            let mut req: sys::CLIPRDR_FORMAT_DATA_REQUEST = std::mem::zeroed();
            req.requestedFormatId = format;
            state(ctx).cliprdr.requested.store(format, Ordering::Release);
            if let Some(f) = (*c).ClientFormatDataRequest {
                f(c, &req);
            }
        }
        ClipCommand::Respond(data) => {
            let mut resp: sys::CLIPRDR_FORMAT_DATA_RESPONSE = std::mem::zeroed();
            match &data {
                Some(d) => {
                    resp.common.msgFlags = sys::CB_RESPONSE_OK as u16;
                    resp.common.dataLen = d.len() as u32;
                    resp.requestedFormatData = d.as_ptr();
                }
                None => resp.common.msgFlags = sys::CB_RESPONSE_FAIL as u16,
            }
            if let Some(f) = (*c).ClientFormatDataResponse {
                f(c, &resp);
            }
        }
    }
}

/// Send a Format List PDU. Names with interior NULs are sent unnamed.
unsafe fn send_format_list(c: *mut sys::CliprdrClientContext, formats: &[ClipFormat]) -> u32 {
    let names: Vec<Option<CString>> =
        formats.iter().map(|f| f.name.as_deref().and_then(|n| CString::new(n).ok())).collect();
    let mut list: Vec<sys::CLIPRDR_FORMAT> = formats
        .iter()
        .zip(&names)
        .map(|(f, n)| sys::CLIPRDR_FORMAT {
            formatId: f.id,
            formatName: n.as_ref().map_or(std::ptr::null_mut(), |n| n.as_ptr() as *mut c_char),
        })
        .collect();
    let mut pdu: sys::CLIPRDR_FORMAT_LIST = std::mem::zeroed();
    pdu.common.msgType = sys::CliprdrMsgType::CB_FORMAT_LIST as u16;
    pdu.numFormats = list.len() as u32;
    pdu.formats = list.as_mut_ptr();
    match (*c).ClientFormatList {
        Some(f) => f(c, &pdu),
        None => sys::CHANNEL_RC_NOT_INITIALIZED,
    }
}

/// Connected channels and their contexts, looked up here: a callback that comes late finds
/// none.
static CHANNELS: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

/// Remember (`Some`) or forget (`None`) the context of channel `c`.
fn register(c: *mut sys::CliprdrClientContext, ctx: Option<*mut sys::rdpContext>) {
    let mut list = CHANNELS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    list.retain(|(k, _)| *k != c as usize);
    if let Some(ctx) = ctx {
        list.push((c as usize, ctx as usize));
    }
}

/// The context of a connected channel, or `None` once it is detached.
unsafe fn ctx_of(c: *mut sys::CliprdrClientContext) -> Option<*mut sys::rdpContext> {
    let list = CHANNELS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    list.iter().find(|(k, _)| *k == c as usize).map(|(_, ctx)| *ctx as *mut sys::rdpContext)
}

/// Server says the channel is ready: send our capabilities (long format names) and an
/// empty format list, then let the handler offer the real local formats.
unsafe extern "C" fn monitor_ready(c: *mut sys::CliprdrClientContext, _: *const sys::CLIPRDR_MONITOR_READY) -> u32 {
    guard(sys::ERROR_INTERNAL_ERROR, || {
        let Some(ctx) = ctx_of(c) else { return sys::CHANNEL_RC_OK };
        let mut general: sys::CLIPRDR_GENERAL_CAPABILITY_SET = std::mem::zeroed();
        general.capabilitySetType = sys::CB_CAPSTYPE_GENERAL as u16;
        general.capabilitySetLength = sys::CB_CAPSTYPE_GENERAL_LEN as u16;
        general.version = sys::CB_CAPS_VERSION_2;
        general.generalFlags = sys::CB_USE_LONG_FORMAT_NAMES | state(ctx).files.announces();
        let mut caps: sys::CLIPRDR_CAPABILITIES = std::mem::zeroed();
        caps.cCapabilitiesSets = 1;
        caps.capabilitySets = &mut general as *mut _ as *mut sys::CLIPRDR_CAPABILITY_SET;
        if let Some(f) = (*c).ClientCapabilities {
            let rc = f(c, &caps);
            if rc != sys::CHANNEL_RC_OK {
                return rc;
            }
        }
        let rc = send_format_list(c, &[]);
        if rc != sys::CHANNEL_RC_OK {
            return rc;
        }
        state(ctx).handler().clipboard(ClipboardEvent::Ready);
        sys::CHANNEL_RC_OK
    })
}

/// Server capabilities: the file helper needs the server's general flags (file
/// streaming, locking, huge files).
unsafe extern "C" fn server_capabilities(c: *mut sys::CliprdrClientContext, caps: *const sys::CLIPRDR_CAPABILITIES) -> u32 {
    guard(sys::ERROR_INTERNAL_ERROR, || {
        let (Some(ctx), Some(caps)) = (ctx_of(c), caps.as_ref()) else { return sys::CHANNEL_RC_OK };
        // cliprdr reads the PDU itself and calls us once per general set, with a single
        // set it built (a CLIPRDR_GENERAL_CAPABILITY_SET). Only that one is read: stepping
        // to a next set by its length would walk past what cliprdr allocated.
        let mut flags = 0;
        let set = caps.capabilitySets as *const sys::CLIPRDR_GENERAL_CAPABILITY_SET;
        if caps.cCapabilitiesSets >= 1 && !set.is_null() && u32::from((*set).capabilitySetType) == sys::CB_CAPSTYPE_GENERAL {
            flags = (*set).generalFlags;
        }
        state(ctx).files.set_remote_flags(flags);
        sys::CHANNEL_RC_OK
    })
}

/// The remote clipboard changed: acknowledge and pass the formats on.
unsafe extern "C" fn server_format_list(c: *mut sys::CliprdrClientContext, list: *const sys::CLIPRDR_FORMAT_LIST) -> u32 {
    guard(sys::ERROR_INTERNAL_ERROR, || {
        let Some(ctx) = ctx_of(c) else { return sys::CHANNEL_RC_OK };
        let l = &*list;
        let n = (l.numFormats as usize).min(MAX_FORMATS);
        let formats: Vec<ClipFormat> = if l.formats.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(l.formats, n)
                .iter()
                .map(|f| ClipFormat { id: f.formatId, name: cstr_opt(f.formatName).filter(|s| !s.is_empty()) })
                .collect()
        };
        let mut resp: sys::CLIPRDR_FORMAT_LIST_RESPONSE = std::mem::zeroed();
        resp.common.msgType = sys::CliprdrMsgType::CB_FORMAT_LIST_RESPONSE as u16;
        resp.common.msgFlags = sys::CB_RESPONSE_OK as u16;
        if let Some(f) = (*c).ClientFormatListResponse {
            f(c, &resp);
        }
        let files = formats.iter().any(|f| f.name.as_deref() == Some(remote::FILE_LIST_FORMAT));
        state(ctx).files.server_list_changed(files);
        state(ctx).handler().clipboard(ClipboardEvent::RemoteFormats(&formats));
        sys::CHANNEL_RC_OK
    })
}

/// The server acknowledged our format list.
unsafe extern "C" fn server_format_list_response(
    _: *mut sys::CliprdrClientContext,
    _: *const sys::CLIPRDR_FORMAT_LIST_RESPONSE,
) -> u32 {
    sys::CHANNEL_RC_OK
}

/// The server pastes our data: ask the handler, which answers through the handle.
unsafe extern "C" fn server_format_data_request(
    c: *mut sys::CliprdrClientContext,
    req: *const sys::CLIPRDR_FORMAT_DATA_REQUEST,
) -> u32 {
    guard(sys::ERROR_INTERNAL_ERROR, || {
        let Some(ctx) = ctx_of(c) else { return sys::CHANNEL_RC_OK };
        state(ctx).files.server_asks((*req).requestedFormatId);
        state(ctx).handler().clipboard(ClipboardEvent::DataRequest { format: (*req).requestedFormatId });
        sys::CHANNEL_RC_OK
    })
}

/// Data we asked for. Responses don't name the format, so it is the last one requested.
unsafe extern "C" fn server_format_data_response(
    c: *mut sys::CliprdrClientContext,
    resp: *const sys::CLIPRDR_FORMAT_DATA_RESPONSE,
) -> u32 {
    guard(sys::ERROR_INTERNAL_ERROR, || {
        let Some(ctx) = ctx_of(c) else { return sys::CHANNEL_RC_OK };
        let r = &*resp;
        let ok = r.common.msgFlags as u32 & sys::CB_RESPONSE_OK != 0 && !r.requestedFormatData.is_null();
        let data = ok.then(|| std::slice::from_raw_parts(r.requestedFormatData, r.common.dataLen as usize));
        let format = state(ctx).cliprdr.requested.load(Ordering::Acquire);
        // Format lists come on this thread, in order, so this is the list the data is of.
        let list = state(ctx).files.list();
        state(ctx).handler().clipboard(ClipboardEvent::RemoteData { format, data, list });
        sys::CHANNEL_RC_OK
    })
}

/// The server locks the files on our clipboard (it is about to paste them, or may).
unsafe extern "C" fn server_lock(c: *mut sys::CliprdrClientContext, l: *const sys::CLIPRDR_LOCK_CLIPBOARD_DATA) -> u32 {
    guard(sys::ERROR_INTERNAL_ERROR, || {
        if let Some(ctx) = ctx_of(c) {
            state(ctx).files.server_locks((*l).clipDataId, true);
        }
        sys::CHANNEL_RC_OK
    })
}

/// The server is done with files it locked.
unsafe extern "C" fn server_unlock(c: *mut sys::CliprdrClientContext, l: *const sys::CLIPRDR_UNLOCK_CLIPBOARD_DATA) -> u32 {
    guard(sys::ERROR_INTERNAL_ERROR, || {
        if let Some(ctx) = ctx_of(c) {
            state(ctx).files.server_locks((*l).clipDataId, false);
        }
        sys::CHANNEL_RC_OK
    })
}

/// The server reads one of our files.
unsafe extern "C" fn server_file_contents_request(c: *mut sys::CliprdrClientContext, r: *const sys::CLIPRDR_FILE_CONTENTS_REQUEST) -> u32 {
    guard(sys::ERROR_INTERNAL_ERROR, || match ctx_of(c) {
        Some(ctx) => state(ctx).files.server_reads(c, &*r),
        None => sys::CHANNEL_RC_OK,
    })
}

/// The server answers a read of one of its files.
unsafe extern "C" fn server_file_contents_response(c: *mut sys::CliprdrClientContext, r: *const sys::CLIPRDR_FILE_CONTENTS_RESPONSE) -> u32 {
    guard(sys::ERROR_INTERNAL_ERROR, || match ctx_of(c) {
        Some(ctx) => state(ctx).files.server_answers(&*r),
        None => sys::CHANNEL_RC_OK,
    })
}
