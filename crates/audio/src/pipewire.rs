//! Native PipeWire output: a `pw_stream` whose process callback pulls straight from the
//! jitter buffer, with no PulseAudio layer in between (pipewire-pulse adds 50 to 120 ms
//! on its own; measured 2026-12-19 on a VMware VM).
//!
//! libpipewire is loaded when first needed, not linked, so the session still starts
//! where there is none (WSLg); [`Stream::open`] then fails and the player uses
//! PulseAudio. The structures and constants below are PipeWire 1.x's (checked against
//! its headers: the format test holds the bytes `spa_format_audio_raw_build` gives).

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::atomic::{AtomicI32, AtomicPtr, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use crate::{DelayFilter, Feed, Shared};

#[repr(C)]
struct SpaChunk {
    offset: u32,
    size: u32,
    stride: i32,
    flags: i32,
}

#[repr(C)]
struct SpaData {
    kind: u32,
    flags: u32,
    fd: i64,
    mapoffset: u32,
    maxsize: u32,
    data: *mut c_void,
    chunk: *mut SpaChunk,
}

#[repr(C)]
struct SpaBuffer {
    n_metas: u32,
    n_datas: u32,
    metas: *mut c_void,
    datas: *mut SpaData,
}

#[repr(C)]
struct PwBuffer {
    buffer: *mut SpaBuffer,
    user_data: *mut c_void,
    size: u64,
    requested: u64,
    time: u64,
}

#[repr(C)]
#[derive(Default)]
struct PwTime {
    now: i64,
    rate_num: u32,
    rate_denom: u32,
    ticks: u64,
    delay: i64,
    queued: u64,
    buffered: u64,
    queued_buffers: u32,
    avail_buffers: u32,
    size: u64,
}

type Cb = Option<unsafe extern "C" fn()>;

#[repr(C)]
struct StreamEvents {
    version: u32,
    destroy: Cb,
    state_changed: Option<unsafe extern "C" fn(*mut c_void, c_int, c_int, *const c_char)>,
    control_info: Cb,
    io_changed: Cb,
    param_changed: Cb,
    add_buffer: Cb,
    remove_buffer: Cb,
    process: Option<unsafe extern "C" fn(*mut c_void)>,
    drained: Cb,
    command: Cb,
    trigger_done: Cb,
}

static EVENTS: StreamEvents = StreamEvents {
    version: 2,
    destroy: None,
    state_changed: Some(on_state_changed),
    control_info: None,
    io_changed: None,
    param_changed: None,
    add_buffer: None,
    remove_buffer: None,
    process: Some(on_process),
    drained: None,
    command: None,
    trigger_done: None,
};

const STATE_ERROR: i32 = -1;
const STATE_UNCONNECTED: i32 = 0;
const STATE_CONNECTING: i32 = 1;
const STATE_PAUSED: i32 = 2;
const STATE_STREAMING: i32 = 3;
const DIRECTION_OUTPUT: c_int = 1;
const ID_ANY: u32 = u32::MAX;
/// AUTOCONNECT | MAP_BUFFERS | RT_PROCESS.
const FLAGS: u32 = 1 | 4 | 16;

/// The libpipewire functions used, loaded once.
struct Api {
    _lib: libloading::Library,
    thread_loop_new: unsafe extern "C" fn(*const c_char, *const c_void) -> *mut c_void,
    thread_loop_get_loop: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    thread_loop_start: unsafe extern "C" fn(*mut c_void) -> c_int,
    thread_loop_stop: unsafe extern "C" fn(*mut c_void),
    thread_loop_destroy: unsafe extern "C" fn(*mut c_void),
    thread_loop_lock: unsafe extern "C" fn(*mut c_void),
    thread_loop_unlock: unsafe extern "C" fn(*mut c_void),
    properties_new_string: unsafe extern "C" fn(*const c_char) -> *mut c_void,
    stream_new_simple: unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void, *const StreamEvents, *mut c_void) -> *mut c_void,
    stream_connect: unsafe extern "C" fn(*mut c_void, c_int, u32, u32, *const *const u8, u32) -> c_int,
    stream_destroy: unsafe extern "C" fn(*mut c_void),
    stream_dequeue_buffer: unsafe extern "C" fn(*mut c_void) -> *mut PwBuffer,
    stream_queue_buffer: unsafe extern "C" fn(*mut c_void, *mut PwBuffer) -> c_int,
    stream_get_time_n: unsafe extern "C" fn(*mut c_void, *mut PwTime, usize) -> c_int,
}

fn api() -> Result<&'static Api, String> {
    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    API.get_or_init(|| unsafe { load() }).as_ref().map_err(Clone::clone)
}

unsafe fn load() -> Result<Api, String> {
    let lib = libloading::Library::new("libpipewire-0.3.so.0").map_err(|e| format!("no libpipewire ({e})"))?;
    macro_rules! f {
        ($name:literal) => {
            *lib.get(concat!($name, "\0").as_bytes()).map_err(|e| format!("libpipewire: {e}"))?
        };
    }
    let init: unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char) = f!("pw_init");
    init(std::ptr::null_mut(), std::ptr::null_mut());
    Ok(Api {
        thread_loop_new: f!("pw_thread_loop_new"),
        thread_loop_get_loop: f!("pw_thread_loop_get_loop"),
        thread_loop_start: f!("pw_thread_loop_start"),
        thread_loop_stop: f!("pw_thread_loop_stop"),
        thread_loop_destroy: f!("pw_thread_loop_destroy"),
        thread_loop_lock: f!("pw_thread_loop_lock"),
        thread_loop_unlock: f!("pw_thread_loop_unlock"),
        properties_new_string: f!("pw_properties_new_string"),
        stream_new_simple: f!("pw_stream_new_simple"),
        stream_connect: f!("pw_stream_connect"),
        stream_destroy: f!("pw_stream_destroy"),
        stream_dequeue_buffer: f!("pw_stream_dequeue_buffer"),
        stream_queue_buffer: f!("pw_stream_queue_buffer"),
        stream_get_time_n: f!("pw_stream_get_time_n"),
        _lib: lib,
    })
}

/// What the callbacks reach, through the stream's user data. Lives until the stream is
/// destroyed (see [`Stream`]'s `Drop`).
struct Ctx {
    api: &'static Api,
    stream: AtomicPtr<c_void>,
    state: AtomicI32,
    error: Mutex<Option<String>>,
    shared: Arc<Shared>,
    rate: u32,
    channels: usize,
    /// Only the processing thread locks these while the stream runs, so it never waits
    /// for them (the feed's jitter buffer is its own: see [`Feed`]).
    feed: Mutex<Feed>,
    delay: Mutex<DelayFilter>,
}

unsafe extern "C" fn on_state_changed(data: *mut c_void, _old: c_int, state: c_int, error: *const c_char) {
    let _ = std::panic::catch_unwind(|| {
        let ctx = &*(data as *const Ctx);
        if !error.is_null() {
            let e = CStr::from_ptr(error).to_string_lossy().into_owned();
            *ctx.error.lock().unwrap_or_else(PoisonError::into_inner) = Some(e);
        }
        ctx.state.store(state, Ordering::Release);
        // The sound server went away (a null stream: ours is being destroyed).
        if is_dead(state) && !ctx.stream.load(Ordering::Acquire).is_null() {
            ctx.shared.stats.open.store(false, Ordering::Relaxed);
        }
    });
}

/// The stream failed or lost the server: it will never play again.
fn is_dead(state: i32) -> bool {
    state == STATE_ERROR || state == STATE_UNCONNECTED
}

/// Where [`Stream::open`]'s wait stands.
#[derive(Debug, PartialEq, Eq)]
enum Wait {
    On,
    Streaming,
    /// PipeWire took the stream, but nothing links it to a sink (no audio device, or no
    /// session manager for audio): what plays into it is never heard.
    Unlinked,
    Failed,
    NoAnswer,
}

/// What a stream in `state` means for [`Stream::open`], once the wait is over or before.
fn wait(state: i32, timed_out: bool) -> Wait {
    match state {
        STATE_STREAMING => Wait::Streaming,
        _ if is_dead(state) => Wait::Failed,
        _ if !timed_out => Wait::On,
        STATE_PAUSED => Wait::Unlinked,
        _ => Wait::NoAnswer,
    }
}

/// PipeWire wants sound: fill a buffer from the jitter buffer.
unsafe extern "C" fn on_process(data: *mut c_void) {
    let _ = std::panic::catch_unwind(|| {
        let ctx = &*(data as *const Ctx);
        let stream = ctx.stream.load(Ordering::Acquire);
        if stream.is_null() {
            return;
        }
        let b = (ctx.api.stream_dequeue_buffer)(stream);
        if b.is_null() {
            return;
        }
        let sb = (*b).buffer;
        if sb.is_null() || (*sb).n_datas == 0 || (*(*sb).datas).data.is_null() {
            (ctx.api.stream_queue_buffer)(stream, b);
            return;
        }
        let d = &mut *(*sb).datas;
        let stride = ctx.channels * 2;
        // What the graph asks for; without a figure, 20 ms rather than the whole buffer
        // (which would queue its size of sound ahead of the card).
        let asked = match (*b).requested {
            0 => ctx.rate as usize / 50,
            n => n as usize,
        };
        let frames = (d.maxsize as usize / stride).min(asked);
        let out = std::slice::from_raw_parts_mut(d.data as *mut i16, frames * ctx.channels);
        ctx.feed.lock().unwrap_or_else(PoisonError::into_inner).fill(&ctx.shared, out);
        let chunk = &mut *d.chunk;
        chunk.offset = 0;
        chunk.stride = stride as i32;
        chunk.size = (frames * stride) as u32;
        // PipeWire sums the size of the buffers still queued into pw_time.queued; for
        // audio its stream.h advises frames.
        (*b).size = frames as u64;
        (ctx.api.stream_queue_buffer)(stream, b);
        // How long until a sample queued now is heard: the graph and the card's delay,
        // plus what waits in the stream and its resampler.
        let mut t = PwTime::default();
        if (ctx.api.stream_get_time_n)(stream, &mut t, std::mem::size_of::<PwTime>()) == 0 {
            let ms = delay_ms(&t, ctx.rate);
            let reported = ctx.delay.lock().unwrap_or_else(PoisonError::into_inner).update(ms, step_us(frames, ctx.rate));
            ctx.shared.stats.device_ms.store(reported, Ordering::Relaxed);
        }
    });
}

/// How long `frames` play at `rate`, in microseconds. Not milliseconds: the graph may
/// ask for as few as 32 frames a cycle (under 1 ms at 48 kHz), and whole milliseconds
/// would round every step to 0, so the delay filter would never take another reading.
fn step_us(frames: usize, rate: u32) -> u32 {
    (frames as u64 * 1_000_000 / u64::from(rate.max(1))).min(u64::from(u32::MAX)) as u32
}

/// Milliseconds until a sample queued now is heard, from `pw_stream_get_time_n`: the
/// graph's delay (in its rate's ticks) plus what is queued and buffered at ours, both in
/// frames (`queued` is the sum of the queued buffers' `size`, which we set to frames).
fn delay_ms(t: &PwTime, rate: u32) -> u32 {
    let graph = if t.rate_denom > 0 { t.delay.max(0) as f64 * f64::from(t.rate_num) / f64::from(t.rate_denom) * 1000.0 } else { 0.0 };
    let ours = (t.queued as f64 + t.buffered as f64) * 1000.0 / f64::from(rate);
    (graph + ours).round() as u32
}

/// The stream's format, as `spa_format_audio_raw_build` writes it: an EnumFormat object
/// for interleaved signed 16-bit samples at `rate` with `channels`, each at its speaker
/// ([`crate::speakers`]): PipeWire can only mix channels down whose places it knows.
fn format_pod(rate: u32, channels: u32) -> Vec<u8> {
    const OBJECT: u32 = 15;
    const ID: u32 = 3;
    const INT: u32 = 4;
    const ARRAY: u32 = 13;
    const FORMAT: u32 = 0x40003;
    const ENUM_FORMAT: u32 = 3;
    let mut w: Vec<u32> = vec![0, OBJECT, FORMAT, ENUM_FORMAT];
    let mut prop = |key: u32, kind: u32, value: u32| w.extend([key, 0, 4, kind, value, 0]);
    prop(1, ID, 1); // mediaType: audio
    prop(2, ID, 1); // mediaSubtype: raw
    prop(0x10001, ID, 0x103); // format: S16 (little-endian)
    prop(0x10003, INT, rate);
    prop(0x10004, INT, channels);
    let speakers = crate::speakers(channels);
    if !speakers.is_empty() {
        w.extend([0x10005, 0, 8 + 4 * speakers.len() as u32, ARRAY, 4, ID]);
        w.extend(speakers.iter().map(|s| s.spa));
        if speakers.len() % 2 == 1 {
            w.push(0); // pods are padded to 8 bytes
        }
    }
    w[0] = (w.len() as u32 - 2) * 4;
    w.iter().flat_map(|v| v.to_ne_bytes()).collect()
}

/// A stream [`Stream::open`] made.
pub enum Opened {
    /// Linked to a sink and playing.
    Playing(Stream),
    /// Taken by PipeWire but linked to nothing within the wait: probably never heard
    /// (see [`Wait::Unlinked`]), though a sink may still come.
    Unlinked(Stream),
}

/// One playback stream; dropping it stops playback.
pub struct Stream {
    api: &'static Api,
    thread_loop: *mut c_void,
    stream: *mut c_void,
    ctx: *mut Ctx,
}

// The pointers are PipeWire's and ours, used under the thread loop's lock.
unsafe impl Send for Stream {}

impl Stream {
    /// Open and connect a stream for `rate`/`channels`, fed from `shared` by `feed`.
    /// Fails without libpipewire, or if the stream doesn't reach PipeWire within 2 s,
    /// giving back the feed; [`Opened::Unlinked`] if PipeWire took it but nothing plays it
    /// by then.
    pub fn open(shared: Arc<Shared>, feed: Feed, rate: u32, channels: u16) -> Result<Opened, (String, Box<Feed>)> {
        let api = match api() {
            Ok(api) => api,
            Err(e) => return Err((e, Box::new(feed))),
        };
        let ctx = Box::into_raw(Box::new(Ctx {
            api,
            stream: AtomicPtr::new(std::ptr::null_mut()),
            state: AtomicI32::new(STATE_CONNECTING),
            error: Mutex::new(None),
            shared,
            rate,
            channels: usize::from(channels),
            feed: Mutex::new(feed),
            delay: Mutex::new(DelayFilter::default()),
        }));
        unsafe {
            let thread_loop = (api.thread_loop_new)(c"rustytsc-audio".as_ptr(), std::ptr::null());
            if thread_loop.is_null() {
                let feed = Box::from_raw(ctx).feed.into_inner().unwrap_or_else(PoisonError::into_inner);
                return Err(("PipeWire: no thread loop".into(), Box::new(feed)));
            }
            // A 10 ms cycle asked for; the graph may run a longer one (1024 frames on a VM).
            let props = CString::new(format!(
                "media.type=Audio media.category=Playback media.role=Movie application.name=rustytsc node.name=rustytsc media.name=\"Remote audio\" node.latency={}/{rate}",
                (rate / 100).max(1)
            ))
            .expect("no NUL");
            let mut s = Self { api, thread_loop, stream: std::ptr::null_mut(), ctx };
            (api.thread_loop_lock)(thread_loop);
            let stream = (api.stream_new_simple)(
                (api.thread_loop_get_loop)(thread_loop),
                c"Remote audio".as_ptr(),
                (api.properties_new_string)(props.as_ptr()),
                &EVENTS,
                ctx.cast(),
            );
            if stream.is_null() {
                (api.thread_loop_unlock)(thread_loop);
                return Err(("PipeWire: no stream".into(), Box::new(s.into_feed())));
            }
            s.stream = stream;
            (*ctx).stream.store(stream, Ordering::Release);
            let pod = format_pod(rate, u32::from(channels));
            let params = [pod.as_ptr()];
            let rc = (api.stream_connect)(stream, DIRECTION_OUTPUT, ID_ANY, FLAGS, params.as_ptr(), 1);
            let started = rc >= 0 && (api.thread_loop_start)(thread_loop) >= 0;
            (api.thread_loop_unlock)(thread_loop);
            if !started {
                return Err((format!("PipeWire: connect failed ({rc})"), Box::new(s.into_feed())));
            }
            // Paused is only PipeWire having the stream; streaming is a sink playing it.
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                match wait((*ctx).state.load(Ordering::Acquire), Instant::now() > deadline) {
                    Wait::On => std::thread::sleep(Duration::from_millis(5)),
                    Wait::Streaming => return Ok(Opened::Playing(s)),
                    Wait::Unlinked => return Ok(Opened::Unlinked(s)),
                    Wait::Failed => {
                        let e = (*ctx).error.lock().unwrap_or_else(PoisonError::into_inner).take();
                        return Err((format!("PipeWire: {}", e.unwrap_or_else(|| "stream error".into())), Box::new(s.into_feed())));
                    }
                    Wait::NoAnswer => return Err(("PipeWire: no answer within 2 s".into(), Box::new(s.into_feed()))),
                }
            }
        }
    }
}

impl Stream {
    /// False once the stream failed or the server went away.
    pub fn is_alive(&self) -> bool {
        // The context lives as long as the stream.
        !is_dead(unsafe { (*self.ctx).state.load(Ordering::Acquire) })
    }

    /// True once a sink plays the stream.
    pub fn is_streaming(&self) -> bool {
        unsafe { (*self.ctx).state.load(Ordering::Acquire) == STATE_STREAMING }
    }
}

impl Stream {
    /// Stop the stream and give back its feed (with what is queued and buffered), for
    /// another output: nothing reads from it here any more.
    pub fn into_feed(mut self) -> Feed {
        self.shut().expect("a stream holds its feed until it is shut")
    }

    /// Destroy the stream and its loop, then free the context, returning its feed (once).
    fn shut(&mut self) -> Option<Feed> {
        if self.ctx.is_null() {
            return None;
        }
        unsafe {
            (self.api.thread_loop_lock)(self.thread_loop);
            if !self.stream.is_null() {
                (*self.ctx).stream.store(std::ptr::null_mut(), Ordering::Release);
                (self.api.stream_destroy)(self.stream);
            }
            (self.api.thread_loop_unlock)(self.thread_loop);
            (self.api.thread_loop_stop)(self.thread_loop);
            (self.api.thread_loop_destroy)(self.thread_loop);
            let ctx = Box::from_raw(std::mem::replace(&mut self.ctx, std::ptr::null_mut()));
            Some(ctx.feed.into_inner().unwrap_or_else(PoisonError::into_inner))
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.shut();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_format_is_what_spa_builds() {
        // spa_format_audio_raw_build for S16, 44100 Hz, FL+FR (PipeWire 1.6.2's headers).
        let want: [u32; 42] = [
            160, 15, 262147, 3, 1, 0, 4, 3, 1, 0, 2, 0, 4, 3, 1, 0, 65537, 0, 4, 3, 259, 0, 65539, 0, 4, 4, 44100, 0, 65540, 0, 4, 4, 2, 0, 65541, 0, 16, 13,
            4, 3, 3, 4,
        ];
        let got: Vec<u32> = format_pod(44100, 2).chunks(4).map(|c| u32::from_ne_bytes(c.try_into().unwrap())).collect();
        assert_eq!(got, want);
        // Mono: one position, padded to 8 bytes; the object's size counts the padding.
        let mono = format_pod(48000, 1);
        assert_eq!(mono.len() % 8, 0);
        assert_eq!(u32::from_ne_bytes(mono[..4].try_into().unwrap()) as usize, mono.len() - 8);
        // 5.1: FL, FR, FC, LFE, RL, RR, in the order Windows sends them; and every count
        // of channels a player takes has as many places.
        let surround: Vec<u32> = format_pod(48000, 6).chunks(4).map(|c| u32::from_ne_bytes(c.try_into().unwrap())).collect();
        assert_eq!(surround[34..], [65541, 0, 32, 13, 4, 3, 3, 4, 5, 6, 12, 13]);
        for channels in 1..=8 {
            assert_eq!(crate::speakers(channels).len(), channels as usize);
        }
    }

    #[test]
    fn only_a_linked_stream_counts_as_playing() {
        assert_eq!(wait(STATE_CONNECTING, false), Wait::On);
        // Paused: PipeWire has it, but no sink may ever link it; wait for one.
        assert_eq!(wait(STATE_PAUSED, false), Wait::On);
        assert_eq!(wait(STATE_STREAMING, false), Wait::Streaming);
        assert_eq!(wait(STATE_PAUSED, true), Wait::Unlinked);
        assert_eq!(wait(STATE_CONNECTING, true), Wait::NoAnswer);
        assert_eq!(wait(STATE_ERROR, false), Wait::Failed);
        assert_eq!(wait(STATE_UNCONNECTED, true), Wait::Failed);
        assert!(is_dead(STATE_ERROR) && is_dead(STATE_UNCONNECTED));
        assert!(!is_dead(STATE_PAUSED) && !is_dead(STATE_STREAMING));
    }

    #[test]
    fn the_delay_adds_the_graph_and_what_waits_at_our_rate() {
        // 9216 ticks at 48 kHz (192 ms), 1102 frames queued (25 ms at 44.1 kHz: what
        // on_process sets as the buffers' size) and 441 frames in the resampler (10 ms).
        let t = PwTime { rate_num: 1, rate_denom: 48_000, delay: 9216, queued: 1102, buffered: 441, ..PwTime::default() };
        assert_eq!(delay_ms(&t, 44_100), 227);
        // One 1024-frame quantum queued at 48 kHz counts 21 ms.
        let quantum = PwTime { queued: 1024, ..PwTime::default() };
        assert_eq!(delay_ms(&quantum, 48_000), 21);
        let none = PwTime::default();
        assert_eq!(delay_ms(&none, 44_100), 0);
    }

    #[test]
    fn small_quanta_still_advance_the_delay_filter() {
        assert_eq!(step_us(32, 48_000), 666);
        assert_eq!(step_us(64, 48_000), 1333);
        assert_eq!(step_us(441, 44_100), 10_000);
        assert_eq!(step_us(32, 0), 32_000_000);
        // 32 frames a cycle at 48 kHz: a lasting change shows within the filter's half
        // window, measured in the time those cycles play (not frozen at the first reading).
        let mut f = DelayFilter::default();
        assert_eq!(f.update(40, step_us(32, 48_000)), 40);
        let cycles_per_s = 48_000 / 32;
        let mut last = 0;
        for _ in 0..6 * cycles_per_s {
            last = f.update(90, step_us(32, 48_000));
        }
        assert_eq!(last, 90);
    }
}
