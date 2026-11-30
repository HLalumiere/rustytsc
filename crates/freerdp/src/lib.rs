//! Safe wrapper over FreeRDP 3.
//!
//! * [`Settings`]: typed access to `rdpSettings`, filled from an `.rdp` file
//!   ([`rdpfile::RdpFile`]) and a monitor layout ([`layout::Layout`]).
//! * [`Session`]: runs one connection on its own thread. It calls back into a
//!   [`Handler`] for credentials, certificates, frames and disconnects, and takes
//!   [`InputEvent`]s from any thread through [`SessionHandle`].
//!
//! Every FreeRDP call happens on the session thread. The handle only queues input and
//! signals events, which is thread-safe in WinPR.

mod clipboard;
mod display;
mod error;
mod ffi_util;
mod handler;
mod session;
mod pointer;
mod settings;
mod stats;
mod gfx;

pub use error::Error;
pub use handler::*;
pub use session::{InputEvent, MouseButton, Session, SessionHandle};
pub use clipboard::{CF_OEMTEXT, CF_TEXT, CF_UNICODETEXT};
pub use settings::{FileTrust, Settings, SettingsRef};
pub use stats::{codec_name, Stats};
pub use gfx::{GfxFrame, GfxOp};

pub use freerdp_sys as sys;

/// FreeRDP library version string, e.g. "3.33.1".
pub fn version() -> &'static str {
    unsafe { ffi_util::cstr_static(sys::freerdp_get_version_string()) }
}
