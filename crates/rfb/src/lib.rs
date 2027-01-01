//! The RFB protocol, which VNC speaks: the client's side.
//!
//! **The texts followed:** RFC 6143 for the core, and the community specification
//! (rfbproto) for each extension. Each piece names its section. Three rules, from
//! `docs/PROTOCOLS-PLAN.md` ("Strict compliance"):
//!
//! * **Only what is written down, and only what the server confirmed.** We ask for the
//!   encodings we decode and no others, and send no extension's message before the
//!   server has confirmed that extension as its text defines.
//! * **No guessing on bad input.** RFB's messages carry no length: one we don't know, an
//!   encoding we never asked for or a rectangle outside the desktop can't be skipped, and
//!   ends the session with [`Error::Protocol`] and its reason. The server's bytes are
//!   untrusted: every length it gives is checked before memory follows it.
//! * **Tested against a strict peer:** [`testserver`], in this crate's tests, fails the
//!   test on anything the client sends that the texts don't allow.
//!
//! No Wayland and no desktop in here: a [`Connection`] reads and writes any
//! `Read + Write` (TCP, TLS, a pipe), and the picture comes out as `remote::GfxOp`s on
//! one surface, a FramebufferUpdate a `remote::GfxFrame`, for the compositor RDP's
//! graphics pipeline already feeds.
//!
//! ```text
//! let mut c = Connection::open(stream, &Options { host, ..Options::default() }, &mut prompts)?;
//! show(c.desktop());              // the surface, at the desktop's size
//! c.request_update(false)?;       // all of it, once
//! loop {
//!     match c.read()? {
//!         Event::Frame(f) => { let whole = f.frame_id.is_some(); show(f); if whole { c.request_update(true)? } }
//!         …
//!     }
//! }
//! ```
pub mod audio;
mod client;
pub mod clipboard;
mod connection;
mod decode;
mod error;
pub mod follow;
pub mod repair;
mod handshake;
mod pixel;
mod pseudo;
#[cfg(any(test, feature = "testserver"))]
pub mod replay;
pub mod security;
pub mod session;
mod stream;
#[cfg(any(test, feature = "testserver"))]
pub mod testserver;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod session_tests;
#[cfg(test)]
mod replay_tests;
mod transport;
pub mod video;
mod wire;

pub use audio::Audio;
pub use client::{encoding, fence, latin1};
pub use connection::{Connection, Event, ENCODINGS, MAX_CUT_TEXT, MAX_OUR_CUT_TEXT, MAX_PIXELS, MAX_SIDE, SURFACE};
pub use error::{Error, Result};
pub use handshake::{Options, Require, Version};
pub use security::ra2::ServerKey;
pub use security::Ask;
pub use session::{dial, watch, Handler, Keepalive, Patience, Reconnect, Session, SessionHandle};
pub use transport::Transport;
pub use ::tls::Certificate;
pub use pixel::PixelFormat;
pub use pseudo::{Cause, Confirmed, Cursor, Layout, Leds, Outcome, Screen, MAX_CURSOR_SIDE, PSEUDO};
