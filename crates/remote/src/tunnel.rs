//! The way to a server through another computer.

/// A tunnel to a server's ports, made before the server is reached: each port is a socket
/// here that only this user can open.
pub trait Tunnel: Send + Sync + std::fmt::Debug {
    /// The socket that leads to the server's `port`. Waits for the tunnel, which is made
    /// first where there is none (or none any more), and may ask the user for a password.
    fn socket(&self, port: u16) -> Result<std::path::PathBuf, NoTunnel>;

    /// The same to any computer that the one at the tunnel's end can reach: where a server
    /// sends the session on to another, or a gateway comes first.
    fn socket_to(&self, host: &str, port: u16) -> Result<std::path::PathBuf, NoTunnel>;

    /// What the other computer said last of a stream it couldn't take to the server; once.
    /// `closed`: the stream closed with nothing on it, so that may be on its way.
    fn trouble(&self, closed: bool) -> Option<String>;

    /// A stream through it closed: whether that is the tunnel's own end, and not the server's.
    fn broke(&self) -> bool;
}

/// Why there is no tunnel, each a whole sentence part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoTunnel {
    /// The user gave up at one of its questions.
    Cancelled,
    /// Trying again won't help: the other computer doesn't let us in, or isn't the one it was.
    Refused(String),
    Failed(String),
}
