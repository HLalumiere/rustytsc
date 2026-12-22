//! Why a session ended.

/// Why a session ended, in the session's terms whatever the protocol: a module's glue
/// makes it from its protocol's own reason (RDP: FreeRDP's error and the server's
/// ERRINFO code).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndReason {
    /// The local side asked to disconnect.
    Local,
    /// The server ended the session.
    Server {
        /// How, in words, if the server said: a line for the log.
        note: Option<String>,
        /// Nobody ended it on purpose (a logoff, a disconnect by the user or an
        /// administrator): the user is told, with `note`.
        unexpected: bool,
    },
    /// The connection failed or broke: the error, in words.
    Error(String),
}
