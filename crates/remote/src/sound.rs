//! Remote sound: where a module's decoded audio goes.

/// Where decoded remote audio goes: the session's player, which a module's sound
/// thread feeds (RDP: rdpsnd's).
pub trait AudioOutput: Send {
    /// Start (or restart) playback of 16-bit PCM at `rate` with `channels`.
    fn open(&mut self, rate: u32, channels: u16) -> bool;
    /// Queue interleaved samples; returns milliseconds until they are heard.
    fn play(&mut self, samples: &[i16]) -> u32;
    /// The server's volume, 0..=0xFFFF per side.
    fn set_volume(&mut self, left: u16, right: u16);
    /// The server stopped playing (RDP: its Close, noted ahead of the blocks before it,
    /// which may still come, or rdpsnd closing the device to open it again).
    fn close(&mut self);
}
