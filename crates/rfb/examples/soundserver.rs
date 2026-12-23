//! A server with sound: the strict test server, playing a tone as QEMU's display sends
//! a virtual machine's sound ("QEMU Audio", pseudo-encoding -259) to each client that
//! connects and asks for it. For checking a whole session's sound, from the wire to the
//! sink (`scripts/sound-smoke.sh`), and the session's own conduct: the server stops at
//! the first thing the texts don't allow.
//!
//! ```text
//! cargo run -p rfb --features testserver --example soundserver -- PORT PASSWORD SECONDS [--tone]
//!   soundserver 5951 secret 12 --tone
//! ```
//! As QEMU does, it says that it has sound to a client whose SetEncodings names the
//! pseudo-encoding, each time it does, and plays once the client has named a format
//! and asked: a stream's start, SECONDS of 440 Hz in blocks of 20 ms (48 kHz stereo),
//! each when its time has come, and the stream's end.
//! Without `--tone` the samples are all zero: for a machine where the client's sound
//! goes to somebody's loudspeakers.
//!
//! It listens on 127.0.0.1 alone and says "listening" once it does; for each
//! connection, how it ended: "played" with every block sent and nothing wrong, what was
//! wrong, or that the client left first, and then whether it had asked for the sound.
//!
//! (Not "tone": `crates/audio` has an example of that name, which plays one aloud, and
//! the examples of a workspace are built into one folder.)
use rfb::testserver::{Message, Server, Sound, Step};
use std::net::TcpListener;
use std::time::Duration;

/// A block's length: 20 ms, as QEMU's are near enough.
const BLOCK_MS: u64 = 20;
/// The tone: 440 Hz at a quarter of full scale (-12 dBFS).
const HZ: f64 = 440.0;
const LEVEL: f64 = 8192.0;

/// `block` blocks into the stream: 20 ms of the tone (or of nothing) for `channels`
/// channels at `rate` samples a second. The tone goes on where the block before left it.
fn block(number: u64, rate: u32, channels: u8, tone: bool) -> Vec<i16> {
    let frames = u64::from(rate) * BLOCK_MS / 1000;
    let mut samples = Vec::with_capacity(frames as usize * usize::from(channels));
    for frame in number * frames..(number + 1) * frames {
        let value = if tone { ((frame as f64 * HZ * std::f64::consts::TAU / f64::from(rate)).sin() * LEVEL) as i16 } else { 0 };
        samples.extend(std::iter::repeat_n(value, usize::from(channels)));
    }
    samples
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    const USAGE: &str = "usage: soundserver PORT PASSWORD SECONDS [--tone] (soundserver 5951 secret 12 --tone)";
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (port, password, seconds, tone) = match &args[..] {
        [port, password, seconds] => (port, password, seconds, false),
        [port, password, seconds, flag] if flag == "--tone" => (port, password, seconds, true),
        _ => return Err(USAGE.into()),
    };
    let seconds: u64 = seconds.parse().ok().filter(|s| (1..=3600).contains(s)).ok_or(USAGE)?;
    let blocks = seconds * 1000 / BLOCK_MS;
    let listener = TcpListener::bind(("127.0.0.1", port.parse::<u16>()?))?;
    println!("listening: {blocks} blocks of {BLOCK_MS} ms, {}", if tone { "a 440 Hz tone" } else { "silence" });
    for (number, client) in listener.incoming().enumerate() {
        let client = client?;
        client.set_nodelay(true)?;
        // The samples are 48 kHz stereo, which is what rustytsc asks for: what a client
        // named instead is said at the end, with what it was sent all the same.
        let mut script = vec![Step::Sound(Sound::Begin)];
        for at in 0..blocks {
            script.push(Step::At(Duration::from_millis(at * BLOCK_MS)));
            script.push(Step::Sound(Sound::Data(block(at, 48_000, 2, tone))));
        }
        script.push(Step::At(Duration::from_millis(blocks * BLOCK_MS)));
        script.push(Step::Sound(Sound::End));
        let server = Server { security: vec![2], password: Some(password.clone().into_bytes()), width: 640, height: 480, name: b"tone".to_vec(), script, sound: true, ..Server::default() };
        let report = server.run(client);
        let format = report.messages.iter().find_map(|m| if let Message::AudioFormat { format, channels, rate } = m { Some((*format, *channels, *rate)) } else { None });
        let asked = report.messages.iter().any(|m| matches!(m, Message::Audio { enable: true }));
        let takes = report.encodings().is_some_and(|e| e.contains(&rfb::encoding::QEMU_AUDIO));
        let sound = match (takes, asked, format) {
            (false, ..) => "it never said it takes sound".to_owned(),
            (true, true, Some((3, 2, 48_000))) => "it asked for the sound, 48000 Hz stereo, 16 bits signed".to_owned(),
            (true, true, Some((format, channels, rate))) => format!("it asked for the sound in a format this server's samples aren't in (format {format}, {channels} channels, {rate} Hz)"),
            (true, ..) => "it said it takes sound and never asked for it".to_owned(),
        };
        match (&report.violation, report.played) {
            (Some(wrong), _) => println!("connection {}: the client {wrong}", number + 1),
            (None, true) => println!("connection {}: played; {sound}", number + 1),
            (None, false) => println!("connection {}: the client left before the tone's end; {sound}", number + 1),
        }
    }
    Ok(())
}
