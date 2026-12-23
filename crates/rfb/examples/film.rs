//! A server that shows a film: the strict test server, playing a recorded H.264 stream
//! as rectangles of Open H.264 (encoding 50) to each client that connects. For checking
//! a whole session against a real decoder (`scripts/vnc-smoke.sh`), and the session's
//! own conduct: the server stops at the first thing the texts don't allow.
//!
//! ```text
//! cargo run -p rfb --features testserver --example film -- PORT PASSWORD DESKTOP X,Y,SIZE FILE
//!   film 5950 secret 640x480 40,40,320x240 film.h264
//! ```
//! FILE is an Annex B stream whose frames each begin with a delimiter (x264's `aud=1`):
//! this program has no decoder, and cuts the stream there. SIZE is the size of its
//! pictures. The first frame goes out with ResetContext, then one frame and two
//! frames to a rectangle in turn, each update once the client has asked for one.
//!
//! It listens on 127.0.0.1 alone and says "listening" once it does; for each
//! connection, how it ended: "played" with every frame sent and nothing wrong, or what
//! was. What the stream shows isn't known here: a client that asks for the whole
//! picture after the film gets that rectangle in magenta.
use rfb::testserver::{Draw, Server, Step};
use std::net::TcpListener;

/// "640x480" as its two numbers.
fn size(text: &str) -> Option<(u16, u16)> {
    let (w, h) = text.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// The stream's frames: each from a delimiter (NAL unit type 9) to the next.
fn frames(stream: &[u8]) -> Vec<&[u8]> {
    let starts: Vec<usize> = stream.windows(4).enumerate().filter(|(_, w)| w[..3] == [0, 0, 1] && w[3] & 0x1f == 9).map(|(at, _)| if at > 0 && stream[at - 1] == 0 { at - 1 } else { at }).collect();
    let ends = starts.iter().skip(1).copied().chain([stream.len()]);
    starts.iter().zip(ends).map(|(&from, to)| &stream[from..to]).collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    const USAGE: &str = "usage: film PORT PASSWORD DESKTOP X,Y,SIZE FILE (film 5950 secret 640x480 40,40,320x240 film.h264)";
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [port, password, desktop, place, file] = &args[..] else { return Err(USAGE.into()) };
    let (width, height) = size(desktop).ok_or(USAGE)?;
    let mut at = place.splitn(3, ',');
    let (Some(x), Some(y), Some((w, h))) = (at.next().and_then(|v| v.parse::<u16>().ok()), at.next().and_then(|v| v.parse::<u16>().ok()), at.next().and_then(size)) else { return Err(USAGE.into()) };
    if u32::from(x) + u32::from(w) > u32::from(width) || u32::from(y) + u32::from(h) > u32::from(height) {
        return Err("the film's rectangle isn't inside the desktop".into());
    }
    let stream = std::fs::read(file)?;
    let frames = frames(&stream);
    if frames.is_empty() {
        return Err("no frame begins with a delimiter in that file (x264's aud=1 writes them)".into());
    }
    // One frame, then two, then one: several frames to a rectangle are part of the
    // encoding. The first rectangle asks for a new context, which a first one is anyway.
    let mut script = Vec::new();
    let mut left = &frames[..];
    while !left.is_empty() {
        let (now, rest) = left.split_at(if script.len() % 2 == 1 { 2.min(left.len()) } else { 1 });
        let data = now.concat();
        let flags = u32::from(script.is_empty());
        let body = [&(data.len() as u32).to_be_bytes()[..], &flags.to_be_bytes(), &data].concat();
        let shows = vec![[255, 0, 255]; usize::from(w) * usize::from(h)];
        script.push(Step::Update(vec![Draw::Sent { x, y, width: w, height: h, encoding: rfb::encoding::OPEN_H264, body, shows }]));
        left = rest;
    }
    let server = Server { security: vec![2], password: Some(password.clone().into_bytes()), width, height, name: b"film".to_vec(), script, ..Server::default() };
    let listener = TcpListener::bind(("127.0.0.1", port.parse::<u16>()?))?;
    println!("listening: {} frames in {} updates", frames.len(), server.script.len());
    for (number, client) in listener.incoming().enumerate() {
        let client = client?;
        client.set_nodelay(true)?;
        let report = server.clone().run(client);
        match (&report.violation, report.played) {
            (Some(wrong), _) => println!("connection {}: the client {wrong}", number + 1),
            (None, true) => println!("connection {}: played", number + 1),
            (None, false) => println!("connection {}: the client left before the film's end", number + 1),
        }
    }
    Ok(())
}
