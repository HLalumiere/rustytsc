//! Why a connection failed, in words for the user.

/// What ends an RFB connection. Every text is a whole sentence part for the session's
/// "the connection ended: …" line; none guesses at what the server meant.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The transport failed underneath (a reset, a timeout).
    #[error("the connection to the server broke ({0})")]
    Io(#[from] std::io::Error),
    /// The server's name has no address we could find, in the resolver's words.
    #[error("the name {host} couldn't be looked up ({why})")]
    Lookup { host: String, why: String },
    /// None of the server's addresses took the connection; `why` is the last one's.
    #[error("no connection to {host}, port {port}: {why}")]
    Unreachable { host: String, port: u16, why: String },
    /// The caller's way to the server isn't there, in the caller's words. `passing`: it may
    /// be the next time.
    #[error("{why}")]
    NoWay { why: String, passing: bool },
    /// Nothing came from the server for this long, nor when it was asked for a sign of
    /// life (a session with [`crate::session::Keepalive`]).
    #[error("nothing came from the server for {} seconds, nor when it was asked: the connection is taken as dead", .0.as_secs().max(1))]
    Silent(std::time::Duration),
    /// A server took the connection and sent nothing for this long (RFB's server
    /// speaks first).
    #[error("the server took the connection and then sent nothing for {} seconds", .0.as_secs().max(1))]
    NoGreeting(std::time::Duration),
    /// A server that had begun the handshake said nothing for this long in its middle.
    #[error("the server stopped answering during the sign-in: nothing came from it for {} seconds", .0.as_secs().max(1))]
    Stalled(std::time::Duration),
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
    /// the server listed (VeNCrypt's own list, when it was the type), `why` what stands in
    /// the way of each.
    #[error("no way to sign in that both sides accept: {why}")]
    NoSecurity { offered: Vec<u32>, why: String },
    /// TLS couldn't be set up, in OpenSSL's words.
    #[error("the encrypted connection couldn't be set up ({0})")]
    Tls(String),
    /// The server's certificate didn't verify and the user didn't accept it.
    #[error("the server's certificate wasn't accepted")]
    Untrusted,
    /// The server's RSA key wasn't accepted.
    #[error("the server's key wasn't accepted")]
    KeyUntrusted,
    /// The name or the password doesn't fit the sign-in's message.
    #[error("the name or the password is too long: {0}")]
    Credentials(String),
    /// The server turned the sign-in down (a wrong password, mostly), in its own words.
    /// RFB has no second try: a new connection is one.
    #[error("the server didn't accept the sign-in: {0}")]
    SignIn(String),
    /// The user gave up at a question of the sign-in.
    #[error("the sign-in was cancelled")]
    Cancelled,
    /// A message of an extension, where the server hasn't shown it has the extension:
    /// nothing was sent. The caller's to avoid (`Connection::confirmed`).
    #[error("the server hasn't said it takes {0}")]
    NotConfirmed(&'static str),
    /// What we were asked to send isn't something RFB has: nothing was sent.
    #[error("rustytsc would have sent what the RFB protocol doesn't allow: {0}")]
    Ours(String),
    /// The desktop is larger than we draw.
    #[error("the server's desktop is {width}×{height} pixels, more than rustytsc draws ({max_side} a side, {max_pixels} in all)")]
    TooLarge { width: u32, height: u32, max_side: u32, max_pixels: u64 },
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// A running session ended with this because its link broke or went silent, not
    /// because the server ended it: what a session is brought back after. (A server
    /// that closes the connection has ended the session, whatever its reason: it has
    /// no way to say one.)
    pub fn broke(&self) -> bool {
        matches!(self, Self::Io(_) | Self::Silent(_))
    }

    /// An attempt to reach the server again failed with this, and the next may not: the
    /// way there is still down, or the server isn't up yet. Anything the server said
    /// in so many words (a refusal, a sign-in turned down) or the user (a certificate
    /// not accepted) is final.
    pub fn passing(&self) -> bool {
        matches!(self, Self::Io(_) | Self::Silent(_) | Self::NoGreeting(_) | Self::Stalled(_) | Self::Lookup { .. } | Self::Unreachable { .. } | Self::Closed(_) | Self::NoWay { passing: true, .. })
    }
}

/// A protocol violation, with its text.
pub(crate) fn protocol<T>(text: impl Into<String>) -> Result<T> {
    Err(Error::Protocol(text.into()))
}
