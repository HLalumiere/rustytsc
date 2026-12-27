use crate::ffi_util::cstr_static;
use crate::sys;

/// A FreeRDP error, from `freerdp_get_last_error` and `freerdp_error_info`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("{name} (0x{code:08X}): {message}")]
    FreeRdp {
        code: u32,
        name: String,
        message: String,
        /// Server-provided ERRINFO_* code, 0 if none.
        error_info: u32,
    },
    #[error("invalid setting {0}")]
    Setting(&'static str),
    #[error("could not parse .rdp data for FreeRDP")]
    RdpFile,
    #[error("FreeRDP context could not be created")]
    Context,
    #[error("session thread failed: {0}")]
    Thread(String),
    /// The handler stopped asking for credentials after too many rejected sign-ins.
    #[error("the sign-in was rejected too many times")]
    TooManyAttempts,
    /// One server sent the connection on to the next too many times.
    #[error("the remote computer kept redirecting the connection to another one")]
    TooManyRedirections,
    /// The server's desktop, or a surface it draws on, is of this size, past what the
    /// graphics pipeline takes.
    #[error("the remote computer's picture, {width}x{height}, is larger than rustytsc can show; use fewer monitors or a smaller size")]
    PictureTooLarge { width: u32, height: u32 },
    /// The graphics channel failed on what the server sent, and connecting again didn't
    /// help or isn't on: nothing more would show.
    #[error("the picture stopped: rustytsc couldn't follow the graphics the remote computer sent")]
    GraphicsFailed,
}

impl Error {
    /// Build from a `freerdp_get_last_error` code and the server's ERRINFO code (0 if none).
    /// Unknown codes still work; FreeRDP returns placeholder names for them.
    pub(crate) fn from_code(code: u32, error_info: u32) -> Self {
        unsafe {
            Error::FreeRdp {
                code,
                name: cstr_static(sys::freerdp_get_last_error_name(code)).to_string(),
                message: cstr_static(sys::freerdp_get_last_error_string(code)).to_string(),
                error_info,
            }
        }
    }

    /// The credentials were rejected (NLA/CredSSP or the server).
    pub fn is_auth_failure(&self) -> bool {
        matches!(self, Error::FreeRdp { name, .. } if name.contains("AUTHENTICATION_FAILED")
            || name.contains("LOGON_FAILURE") || name.contains("WRONG_PASSWORD"))
    }

    /// The user (or handler) cancelled the connection.
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Error::FreeRdp { name, .. } if name.contains("CANCELLED"))
    }
}
