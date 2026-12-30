//! What the remote computer said when it refused a sign-in by NLA, where FreeRDP tells it
//! in its log alone: it has one error for every answer it has no name for, among them that
//! the computer can't reach its domain to check the account.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::sys;

/// NLA's logger in FreeRDP.
const LOGGER: &std::ffi::CStr = c"com.freerdp.core.nla";
/// WLOG_APPENDER_CALLBACK (in an enum without a name, or a macro in older headers).
const APPENDER_CALLBACK: u32 = 3;
/// STATUS_NO_LOGON_SERVERS, as FreeRDP writes it.
const NO_LOGON_SERVERS: &[u8] = b"STATUS_NO_LOGON_SERVERS";

/// The last attempt was answered so. (A process has one connection at a time.)
static SEEN: AtomicBool = AtomicBool::new(false);

/// Whether the computer said since the last call that it can't reach its domain.
pub fn no_logon_servers() -> bool {
    SEEN.swap(false, Ordering::SeqCst)
}

/// Read NLA's log lines on their way out. Left alone where the user sends FreeRDP's log
/// elsewhere (`WLOG_APPENDER`): the answer is then an authentication failure as any other.
pub fn listen() {
    if std::env::var_os("WLOG_APPENDER").is_some() {
        return;
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let mut callbacks = sys::wLogCallbacks { data: None, image: None, message: Some(message), package: None };
        // SAFETY: a logger lives as long as the process, its appender with it; the callbacks
        // are copied.
        unsafe {
            let log = sys::WLog_Get(LOGGER.as_ptr());
            if log.is_null() || sys::WLog_SetLogAppenderType(log, APPENDER_CALLBACK) == 0 {
                return;
            }
            sys::WLog_ConfigureAppender(sys::WLog_GetLogAppender(log), c"callbacks".as_ptr(), std::ptr::from_mut(&mut callbacks).cast());
        }
    });
}

/// A line of NLA's: read, and written where FreeRDP's others go.
unsafe extern "C" fn message(m: *const sys::wLogMessage) -> sys::BOOL {
    if m.is_null() || (*m).TextString.is_null() {
        return 0;
    }
    let text = std::ffi::CStr::from_ptr((*m).TextString);
    if says_so(text.to_bytes()) {
        SEEN.store(true, Ordering::SeqCst);
    }
    let prefix = if (*m).PrefixString.is_null() { c"" } else { std::ffi::CStr::from_ptr((*m).PrefixString) };
    let line = format!("{}{}\n", prefix.to_string_lossy(), text.to_string_lossy());
    // (Not `eprint!`, which panics where nobody reads it any longer.)
    let _ = std::io::Write::write_all(&mut std::io::stderr(), line.as_bytes());
    1
}

fn says_so(line: &[u8]) -> bool {
    line.windows(NO_LOGON_SERVERS.len()).any(|w| w == NO_LOGON_SERVERS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_that_answer_counts() {
        assert!(says_so(b"SPNEGO failed with NTSTATUS: STATUS_NO_LOGON_SERVERS [0xC000005E]"));
        assert!(!says_so(b"SPNEGO failed with NTSTATUS: STATUS_LOGON_FAILURE [0xC000006D]") && !says_so(b""));
    }

    #[test]
    fn freerdps_line_is_heard_once() {
        listen();
        let heard = || {
            no_logon_servers();
            // SAFETY: a logger of FreeRDP's, and strings that outlive the call.
            unsafe {
                let log = sys::WLog_Get(LOGGER.as_ptr());
                sys::WLog_PrintMessage(log, 0, sys::wLogLevel::WLOG_ERROR as _, 1, c"f".as_ptr(), c"g".as_ptr(), c"%s".as_ptr(), c"SPNEGO failed with NTSTATUS: STATUS_NO_LOGON_SERVERS [0xC000005E]".as_ptr());
            }
            no_logon_servers()
        };
        // (A session of another test's, starting that very moment, takes the answer.)
        assert!((0..3).any(|_| heard()));
        assert!(!no_logon_servers());
    }
}
