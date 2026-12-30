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
//! the host by itself, and nothing else, for each of the session's channels. The way there
//! ([`Way`]) may lead through an HTTP proxy, and name whose certificate is expected.
//!
//! **Several displays** make one desktop ([`displays`]): their pictures on one surface, and
//! the pointer's place given to the one it is on.
//!
//! **The machine's agent** (spice-vdagent, a program in the guest) takes a new size for the
//! desktop, or a layout of several displays, and shares the clipboard. It comes with the guest's system and goes with it:
//! [`Handler::capabilities`] says each time what the connection can do now.
//!
//! **Sound:** the machine's comes as [`Sound`], for the session to play; it says how long
//! until it is heard, and the library shows video that much later. The microphone is asked
//! for by [`Handler::record`] while a program in the machine records, and sent through the
//! [`Microphone`] given with it. Neither channel is opened unless [`Options`] say so.
//!
//! **Files** ([`paste`]) go to the machine's agent when the user pastes them there.
//!
//! **USB devices** ([`usb`]): the session says of each one plugged in whether the machine
//! is to have it ([`Handler::usb`]).
//!
//! **Folders** ([`folders`]) are served by the library to a program in the machine; that
//! channel too is opened only for a session that shares some.
//!
//! **Brought back** ([`Reconnect`]): a session whose connection broke, or gave no sign of
//! life ([`link`]), connects and signs in again, a few times over
//! ([`Handler::reconnecting`], [`Handler::reconnected`]). Not one the server closed: the
//! machine was shut down, or another viewer took it.
//!
//! **The server is not trusted:** each size and pointer the library passes on is checked
//! against the surface before memory is read by it.

mod clipboard;
mod damage;
mod displays;
mod folders;
mod input;
mod link;
mod pixels;
mod pointers;
mod reach;
mod session;
mod sound;
mod usb;
mod paste;

pub use tls::Certificate;

pub use reach::Way;
pub use session::{Codec, Compression, Handler, Microphone, Options, Reconnect, Session, SessionHandle, AHEAD, MAX_PIXELS, MAX_SIDE};
pub use sound::{Format, Sound};

/// Whether SPICE can be used here: spice-client-glib's version, or what to install.
pub fn available() -> Result<String, String> {
    match spice_sys::library() {
        Ok(library) => Ok(library.version()),
        Err(why) => Err(format!("SPICE needs the library spice-client-glib (Debian and Ubuntu: libspice-client-glib-2.0-8, Fedora: spice-glib, Arch: spice-gtk): {why}")),
    }
}
