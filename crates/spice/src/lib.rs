//! SPICE, the protocol of QEMU's virtual machines: the client's side.
//!
//! The protocol itself is spice-client-glib's ([`spice_sys`]), the library virt-viewer
//! and GNOME Boxes use. It runs on a GLib main loop, which gets a thread of its own here,
//! as FreeRDP's connection does. This crate is what lies between it and a session:
//!
//! * [`Session::connect`] starts a connection; the [`SessionHandle`] it gives is the
//!   session's [`remote::Backend`].
//! * [`Handler`] hears what happens, on the connection's thread: the password's question,
//!   the picture, the pointer, the end.
//!
//! **The picture:** the library draws into a surface in memory (its commands, images and
//! video, decoded). What it says has changed is copied out as [`remote::GfxOp::Upload`]s,
//! a frame at a time; while [`AHEAD`] frames wait to be shown nothing is copied, and what
//! changes meanwhile is one later frame.
//!
//! **TLS:** the server is reached once before the library connects ([`reach`]), to see
//! whether its port has TLS and to have a certificate that doesn't verify judged by the
//! handler. The library then takes that server's key, or a certificate that verifies for
//! the host by itself, and nothing else, for each of the session's channels.
//!
//! **The machine's agent** (spice-vdagent, a program in the guest) takes a new size for the
//! desktop and shares the clipboard. It comes with the guest's system and goes with it:
//! [`Handler::capabilities`] says each time what the connection can do now.
//!
//! **The server is not trusted:** each size and pointer the library passes on is checked
//! against the surface before memory is read by it.

mod clipboard;
mod damage;
mod input;
mod pixels;
mod reach;
mod session;

pub use tls::Certificate;

pub use session::{Handler, Options, Session, SessionHandle, AHEAD, MAX_PIXELS, MAX_SIDE};

/// Whether SPICE can be used here: spice-client-glib's version, or what to install.
pub fn available() -> Result<String, String> {
    match spice_sys::library() {
        Ok(library) => Ok(library.version()),
        Err(why) => Err(format!("SPICE needs the library spice-client-glib (Debian and Ubuntu: libspice-client-glib-2.0-8, Fedora: spice-glib, Arch: spice-gtk): {why}")),
    }
}
