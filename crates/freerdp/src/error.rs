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
    /// It has a domain account to check, and no way to its domain; without NLA it takes no
    /// connection, or the settings allow none.
    #[error("the remote computer can't reach its domain to check your account. Try again once it is on its network or VPN, or after signing in on the computer itself")]
    NoLogonServers,
    /// The tunnel to the remote computer couldn't be made, or leads nowhere: why, in words.
    #[error("{0}")]
    NoTunnel(String),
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

    /// "Access denied" on connecting: the RD Gateway rejected the credentials, or the remote
    /// computer took them but doesn't let the account sign in. (The whole name: a gateway's
    /// own codes have names like it.)
    pub(crate) fn is_access_denied(&self) -> bool {
        matches!(self, Error::FreeRdp { name, .. } if name == "ERRCONNECT_ACCESS_DENIED")
    }

    /// The account or its password won't do, whatever FreeRDP names it: trying the same again
    /// changes nothing, and could lock the account.
    pub(crate) fn is_refused_for_good(&self) -> bool {
        const NAMES: &[&str] = &[
            "ACCOUNT_DISABLED", "ACCOUNT_RESTRICTION", "ACCOUNT_LOCKED_OUT", "ACCOUNT_EXPIRED", "PASSWORD_EXPIRED", "PASSWORD_CERTAINLY_EXPIRED",
            "PASSWORD_MUST_CHANGE", "LOGON_TYPE_NOT_GRANTED", "CLIENT_REVOKED", "NO_OR_MISSING_CREDENTIALS", "INSUFFICIENT_PRIVILEGES", "NTLM_BLOCKED",
        ];
        self.is_auth_failure() || self.is_access_denied() || matches!(self, Error::FreeRdp { name, .. } if NAMES.iter().any(|n| name.strip_prefix("ERRCONNECT_") == Some(*n)))
    }

    /// The user (or handler) cancelled the connection.
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Error::FreeRdp { name, .. } if name.contains("CANCELLED"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_that_wont_do_is_told_from_a_computer_not_ready() {
        let of = |code: u32| Error::from_code(0x0002_0000 | code, 0);
        // Locked out, disabled, expired password, one to change, a wrong one, denied.
        for code in [0x18, 0x12, 0x0E, 0x13, 0x15, 0x16] {
            assert!(of(code).is_refused_for_good(), "{}", of(code));
        }
        // No connection, none at the TLS or transport step, no way to the KDC.
        for code in [0x06, 0x08, 0x0D, 0x11] {
            assert!(!of(code).is_refused_for_good(), "{}", of(code));
        }
    }

    /// A gateway that knows the user but doesn't let them through has codes of its own,
    /// which FreeRDP passes on as they come: no password would help.
    #[test]
    fn a_gateways_policy_is_no_rejected_sign_in() {
        const CONNECT_ACCESS_DENIED: u32 = 0x0002_0016;
        const E_PROXY_NAP_ACCESSDENIED: u32 = 0x8007_59DB;
        const E_PROXY_RAP_ACCESSDENIED: u32 = 0x8007_59DA;
        const ERROR_ACCESS_DENIED: u32 = 5;
        let denied = |code| Error::from_code(code, 0).is_access_denied();
        assert!(denied(CONNECT_ACCESS_DENIED));
        for code in [E_PROXY_NAP_ACCESSDENIED, E_PROXY_RAP_ACCESSDENIED, ERROR_ACCESS_DENIED] {
            let e = Error::from_code(code, 0);
            assert!(!e.is_access_denied() && !e.is_auth_failure(), "{e}");
        }
    }
}
