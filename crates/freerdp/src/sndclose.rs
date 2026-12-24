//! The server's Close of a sound stream (SNDC_CLOSE), noted on its way in.
//!
//! FreeRDP's rdpsnd client only logs the Close: its rdpsnd_recv_close_pdu calls no device
//! callback (FreeRDP 3.35.0). So our device would never hear that a sound ended, and the
//! player would take the silence after it for an underrun when the next sound comes soon
//! (issue #26). The session watches the channel data as it arrives (the instance's
//! `ReceiveChannelData`, ahead of FreeRDP's own handling) and counts the Close PDUs of
//! rdpsnd's static channel and of its dynamic ones carried by drdynvc; our device ends
//! the stream at its next block ([`crate::audio`]).
//!
//! What it can't see: dynamic channel data the server compresses, and channels moved to
//! a UDP tunnel. A Close there goes unnoticed, and running dry after it is counted as
//! before.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// rdpsnd's message types (MS-RDPEA 2.2.1).
const SNDC_CLOSE: u8 = 0x01;
const SNDC_WAVE: u8 = 0x02;
/// drdynvc's commands (MS-RDPEDYC 2.2).
const DYNVC_CREATE: u8 = 0x01;
const DYNVC_DATA_FIRST: u8 = 0x02;
const DYNVC_DATA: u8 = 0x03;
const DYNVC_CLOSE: u8 = 0x04;
const DYNVC_DATA_FIRST_COMPRESSED: u8 = 0x06;
const DYNVC_DATA_COMPRESSED: u8 = 0x07;
/// The static channels' chunk flags (MS-RDPBCGR 2.2.6.1.1).
const CHANNEL_FLAG_FIRST: u32 = 0x01;
const CHANNEL_FLAG_SUSPEND: u32 = 0x20;
const CHANNEL_FLAG_RESUME: u32 = 0x40;

/// The Close PDUs seen so far, and what reading them takes.
#[derive(Default)]
pub(crate) struct Watch {
    closes: Arc<AtomicU64>,
    parse: Mutex<Parse>,
}

#[derive(Default)]
struct Parse {
    /// rdpsnd's static channel.
    svc: Messages,
    /// rdpsnd's dynamic channels, by channel id.
    dvc: HashMap<u32, Dvc>,
}

/// Where one channel's rdpsnd messages are: a Wave PDU follows each WaveInfo PDU with
/// no header of its own (its first bytes are padding), so it must not be read as one.
#[derive(Default)]
struct Messages {
    expecting_wave: bool,
}

#[derive(Default)]
struct Dvc {
    messages: Messages,
    /// Bytes of a message begun by a DataFirst PDU still to come in Data PDUs.
    left: u64,
}

impl Messages {
    /// A message of `len` bytes begins with `start`: whether it is a Close.
    fn begins(&mut self, start: &[u8], len: u64) -> bool {
        if std::mem::take(&mut self.expecting_wave) {
            return false;
        }
        match start.first() {
            Some(&SNDC_WAVE) => {
                self.expecting_wave = true;
                false
            }
            // msgType, bPad, BodySize 0: the whole PDU.
            Some(&SNDC_CLOSE) => len == 4 && start.get(2..4) == Some(&[0, 0]),
            _ => false,
        }
    }
}

impl Watch {
    /// The count of Close PDUs, shared with the sound devices.
    pub(crate) fn closes(&self) -> Arc<AtomicU64> {
        self.closes.clone()
    }

    /// A new connection: its channels are new.
    pub(crate) fn reset(&self) {
        *self.parse.lock().unwrap_or_else(PoisonError::into_inner) = Parse::default();
    }

    /// A chunk of static channel `channel`'s data (`ReceiveChannelData`): `data`, its
    /// chunk `flags` and the message's `total` length.
    pub(crate) fn chunk(&self, channel: &[u8], data: &[u8], flags: u32, total: usize) {
        // Each message (a drdynvc PDU on drdynvc) begins in a chunk of its own; only its
        // beginning is read.
        if flags & CHANNEL_FLAG_FIRST == 0 || flags & (CHANNEL_FLAG_SUSPEND | CHANNEL_FLAG_RESUME) != 0 {
            return;
        }
        let mut p = self.parse.lock().unwrap_or_else(PoisonError::into_inner);
        let closed = match channel {
            b"rdpsnd" => p.svc.begins(data, total as u64),
            b"drdynvc" => p.dynamic(data, total as u64),
            _ => false,
        };
        if closed {
            self.closes.fetch_add(1, Ordering::AcqRel);
        }
    }
}

/// A drdynvc variable-length field of `cb` (0: 1 byte, 1: 2, else 4) at `at`.
fn var_uint(pdu: &[u8], at: usize, cb: u8) -> Option<(u64, usize)> {
    let n = match cb {
        0 => 1,
        1 => 2,
        _ => 4,
    };
    let b = pdu.get(at..at + n)?;
    Some((b.iter().rev().fold(0u64, |v, &x| v << 8 | u64::from(x)), at + n))
}

impl Parse {
    /// The beginning of a drdynvc PDU of `total` bytes: whether it holds an rdpsnd Close.
    fn dynamic(&mut self, pdu: &[u8], total: u64) -> bool {
        let Some(&h) = pdu.first() else { return false };
        let (cmd, sp, cb) = (h >> 4, (h >> 2) & 3, h & 3);
        let Some((id, at)) = var_uint(pdu, 1, cb) else { return false };
        let id = id as u32;
        match cmd {
            DYNVC_CREATE => {
                let name = pdu[at..].split(|&b| b == 0).next().unwrap_or_default();
                if name == b"AUDIO_PLAYBACK_DVC" || name == b"AUDIO_PLAYBACK_LOSSY_DVC" {
                    self.dvc.insert(id, Dvc::default());
                }
                false
            }
            DYNVC_CLOSE => {
                self.dvc.remove(&id);
                false
            }
            DYNVC_DATA_FIRST => {
                let Some(c) = self.dvc.get_mut(&id) else { return false };
                let Some((len, at)) = var_uint(pdu, at, sp) else { return false };
                let here = total.saturating_sub(at as u64);
                c.left = len.saturating_sub(here);
                c.messages.begins(&pdu[at..], len)
            }
            DYNVC_DATA => {
                let Some(c) = self.dvc.get_mut(&id) else { return false };
                let here = total.saturating_sub(at as u64);
                if c.left > 0 {
                    // The rest of a message begun by DataFirst.
                    c.left = c.left.saturating_sub(here);
                    false
                } else {
                    c.messages.begins(&pdu[at..], here)
                }
            }
            DYNVC_DATA_FIRST_COMPRESSED | DYNVC_DATA_COMPRESSED => {
                // Unreadable here: where its messages are is no longer known.
                if let Some(c) = self.dvc.get_mut(&id) {
                    *c = Dvc::default();
                }
                false
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST_LAST: u32 = 0x03;

    fn count(w: &Watch) -> u64 {
        w.closes.load(Ordering::Acquire)
    }

    fn svc(w: &Watch, msg: &[u8]) {
        w.chunk(b"rdpsnd", msg, FIRST_LAST, msg.len());
    }

    #[test]
    fn a_close_on_the_static_channel_is_counted() {
        let w = Watch::default();
        svc(&w, &[SNDC_CLOSE, 0, 0, 0]);
        assert_eq!(count(&w), 1);
        // Training, volume, a Wave2: no Close.
        svc(&w, &[0x06, 0, 4, 0, 1, 0, 0, 0]);
        svc(&w, &[0x03, 0, 4, 0, 0xff, 0xff, 0xff, 0xff]);
        svc(&w, &[0x0d, 0, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]);
        assert_eq!(count(&w), 1);
        // Another channel, or a chunk that isn't a message's first, says nothing.
        w.chunk(b"cliprdr", &[SNDC_CLOSE, 0, 0, 0], FIRST_LAST, 4);
        w.chunk(b"rdpsnd", &[SNDC_CLOSE, 0, 0, 0], 0x02, 1604);
        // A longer message that starts like one isn't one.
        svc(&w, &[SNDC_CLOSE, 0, 0, 0, 0]);
        assert_eq!(count(&w), 1);
    }

    #[test]
    fn a_wave_after_its_wave_info_is_never_a_close() {
        let w = Watch::default();
        // WaveInfo (its first four samples inside), then the Wave: four bytes of padding
        // first, here as a Close would begin.
        svc(&w, &[SNDC_WAVE, 0, 12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4]);
        svc(&w, &[SNDC_CLOSE, 0, 0, 0]);
        assert_eq!(count(&w), 0);
        // The next message is read again.
        svc(&w, &[SNDC_CLOSE, 0, 0, 0]);
        assert_eq!(count(&w), 1);
    }

    /// A drdynvc PDU: command, ids of one byte (or `cb`), then `rest`.
    fn dvc(w: &Watch, cmd: u8, sp: u8, id: u8, rest: &[u8]) {
        let mut pdu = vec![cmd << 4 | sp << 2, id];
        pdu.extend_from_slice(rest);
        w.chunk(b"drdynvc", &pdu, FIRST_LAST, pdu.len());
    }

    #[test]
    fn a_close_on_a_dynamic_channel_is_counted() {
        let w = Watch::default();
        // Before the channel is known, and on another channel: nothing.
        dvc(&w, DYNVC_DATA, 0, 7, &[SNDC_CLOSE, 0, 0, 0]);
        dvc(&w, DYNVC_CREATE, 0, 5, b"Microsoft::Windows::RDS::Graphics\0");
        dvc(&w, DYNVC_DATA, 0, 5, &[SNDC_CLOSE, 0, 0, 0]);
        assert_eq!(count(&w), 0);
        dvc(&w, DYNVC_CREATE, 0, 7, b"AUDIO_PLAYBACK_DVC\0");
        dvc(&w, DYNVC_DATA, 0, 7, &[SNDC_CLOSE, 0, 0, 0]);
        assert_eq!(count(&w), 1);
        // Ids of two bytes, and the lossy channel.
        let mut pdu = vec![DYNVC_CREATE << 4 | 1, 0x34, 0x12];
        pdu.extend_from_slice(b"AUDIO_PLAYBACK_LOSSY_DVC\0");
        w.chunk(b"drdynvc", &pdu, FIRST_LAST, pdu.len());
        let pdu = [DYNVC_DATA << 4 | 1, 0x34, 0x12, SNDC_CLOSE, 0, 0, 0];
        w.chunk(b"drdynvc", &pdu, FIRST_LAST, pdu.len());
        assert_eq!(count(&w), 2);
        // Closed: forgotten.
        dvc(&w, DYNVC_CLOSE, 0, 7, &[]);
        dvc(&w, DYNVC_DATA, 0, 7, &[SNDC_CLOSE, 0, 0, 0]);
        assert_eq!(count(&w), 2);
    }

    #[test]
    fn the_rest_of_a_long_message_is_never_a_close() {
        let w = Watch::default();
        dvc(&w, DYNVC_CREATE, 0, 7, b"AUDIO_PLAYBACK_DVC\0");
        // A Wave2 of 12 bytes in two: DataFirst (length 12, one byte) with 8, Data with 4
        // that happen to look like a Close.
        dvc(&w, DYNVC_DATA_FIRST, 0, 7, &[12, 0x0d, 0, 8, 0, 0, 0, 0, 0]);
        dvc(&w, DYNVC_DATA, 0, 7, &[SNDC_CLOSE, 0, 0, 0]);
        assert_eq!(count(&w), 0);
        dvc(&w, DYNVC_DATA, 0, 7, &[SNDC_CLOSE, 0, 0, 0]);
        assert_eq!(count(&w), 1);
        // Compressed data can't be read: the channel's messages are read afresh after it
        // (here a Wave begun before it is forgotten).
        dvc(&w, DYNVC_DATA_FIRST, 0, 7, &[12, SNDC_WAVE, 0, 8, 0, 0, 0, 0, 0]);
        dvc(&w, DYNVC_DATA_COMPRESSED, 0, 7, &[0xe0, 0x24, 1, 2, 3]);
        dvc(&w, DYNVC_DATA, 0, 7, &[SNDC_CLOSE, 0, 0, 0]);
        assert_eq!(count(&w), 2);
    }

    #[test]
    fn a_new_connection_starts_afresh() {
        let w = Watch::default();
        dvc(&w, DYNVC_CREATE, 0, 7, b"AUDIO_PLAYBACK_DVC\0");
        svc(&w, &[SNDC_WAVE, 0, 12, 0]);
        w.reset();
        dvc(&w, DYNVC_DATA, 0, 7, &[SNDC_CLOSE, 0, 0, 0]);
        svc(&w, &[SNDC_CLOSE, 0, 0, 0]);
        assert_eq!(count(&w), 1);
        // Too short to read: nothing.
        w.chunk(b"drdynvc", &[DYNVC_DATA << 4 | 2, 7], FIRST_LAST, 2);
        w.chunk(b"drdynvc", &[], FIRST_LAST, 0);
        svc(&w, &[]);
        assert_eq!(count(&w), 1);
    }
}
