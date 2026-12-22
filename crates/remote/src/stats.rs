//! A connection's statistics, for the statistics overlay.

/// A copy of a connection's counters at one moment, as the statistics overlay shows
/// them whatever the protocol. The counts only ever grow, so readers compute rates over
/// whatever window they like. What a module doesn't measure stays 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    /// Bytes received on the connection so far.
    pub bytes_in: u64,
    /// Graphics updates decoded so far (RDP: graphics pipeline surface commands).
    pub gfx_commands: u64,
    /// Encoded bytes in those updates.
    pub gfx_bytes: u64,
    /// What the picture comes as now, in the module's words: the overlay's "Codec" line.
    pub codec: &'static str,
    /// Average round-trip time measured, in ms (0 if not measured).
    pub rtt_ms: u32,
    /// Bandwidth measured, in kbit/s (0 if not measured).
    pub bandwidth_kbps: u32,
    /// What carries the connection, in the module's words: the overlay's "Transport" line.
    pub transport: &'static str,
}

impl Default for Stats {
    /// No connection: nothing counted, nothing to name.
    fn default() -> Self {
        Self { bytes_in: 0, gfx_commands: 0, gfx_bytes: 0, codec: "-", rtt_ms: 0, bandwidth_kbps: 0, transport: "-" }
    }
}
