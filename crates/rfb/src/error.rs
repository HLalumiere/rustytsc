//! Why a connection failed, in words for the user.

/// What ends an RFB connection. Every text is a whole sentence part for the session's
/// "the connection ended: …" line; none guesses at what the server meant.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The transport failed underneath (a reset, a timeout).
    #[error("the connection to the server broke ({0})")]
    Io(#[from] std::io::Error),
    /// The server closed the connection; `0` says what we were reading.
    #[error("the server closed the connection ({0})")]
    Closed(&'static str),
    /// The server sent what RFB doesn't allow, or what we never asked for. RFB messages
    /// carry no length, so nothing after it can be read: the session ends here.
    #[error("the server didn't follow the RFB protocol: {0}")]
    Protocol(String),
    /// The server refused the connection, in its own words (RFC 6143, 7.1.2 and 7.1.3).
    #[error("the server refused the connection: {0}")]
    Refused(String),
    /// The server and this client share no security type we may use. `offered` is what
    /// the server listed, `why` what stands in the way of each.
    #[error("no way to sign in that both sides accept: {why}")]
    NoSecurity { offered: Vec<u8>, why: String },
    /// The desktop is larger than we draw.
    #[error("the server's desktop is {width}×{height} pixels, more than rustytsc draws ({max_side} a side, {max_pixels} in all)")]
    TooLarge { width: u32, height: u32, max_side: u32, max_pixels: u64 },
}

pub type Result<T> = std::result::Result<T, Error>;

/// A protocol violation, with its text.
pub(crate) fn protocol<T>(text: impl Into<String>) -> Result<T> {
    Err(Error::Protocol(text.into()))
}
