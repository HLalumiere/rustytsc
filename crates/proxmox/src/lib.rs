//! The consoles of Proxmox VE's virtual machines and containers, as its web page opens
//! them: a sign-in to its API (HTTPS, port 8006), a request for the machine's console, and
//! VNC inside a WebSocket on the same port.
//!
//! [`Client::console`] gives a socket of this computer's that speaks plain VNC, and the
//! one-time password Proxmox made for it: a VNC client uses it as any server's. A thread
//! carries what passes between the two ([`relay`]).
//!
//! What was followed: Proxmox VE's API as its viewer shows it (`/access/ticket`,
//! `/cluster/resources`, `…/status/current`, `…/vncproxy`, `…/vncwebsocket`), and RFC 6455
//! for the WebSocket. Tried with Proxmox VE 9.3.1.
//!
//! What the server sends is untrusted: every length is checked before memory follows it,
//! and what it says is for the caller to clean before it is shown.

mod api;
mod http;
pub mod relay;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
#[cfg(test)]
mod tests;
pub mod websocket;

pub use api::{with_realm, AskCode, Client, Console, Factor, SignedIn};

/// The port of Proxmox's web page and API.
pub const PORT: u16 = 8006;

/// How the caller reaches the server, and judges it.
pub trait Way {
    /// Why there is no way there, in the caller's own terms.
    type Lost;
    /// A new stream to the API's port. (More than one may be needed: the server closes one
    /// that is quiet for a few seconds, as while a password is typed.)
    fn dial(&mut self) -> Result<std::net::TcpStream, Self::Lost>;
    /// The server's certificate doesn't verify: whether to go on. Asked for each stream;
    /// nothing was sent over it yet.
    fn certificate(&mut self, certificate: &tls::Certificate) -> bool;
}

/// Why there is no console.
#[derive(Debug, thiserror::Error)]
pub enum Error<L> {
    /// The caller's own way there failed.
    #[error("there is no way to the server")]
    Way(L),
    /// The server's certificate wasn't accepted.
    #[error("the server's certificate wasn't accepted")]
    Certificate,
    /// The sign-in has run out, or was never good.
    #[error("the sign-in isn't valid any more")]
    SignedOut,
    /// Trying again would say the same: no such machine, no right to it, not running.
    #[error("{0}")]
    Refused(String),
    /// What may pass: no answer, a node that is away, a stream that broke.
    #[error("{0}")]
    Failed(String),
}
