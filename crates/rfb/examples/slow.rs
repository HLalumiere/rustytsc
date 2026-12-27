//! A slow link on this machine, with no rights needed: connections to a local port go
//! on to a server, and what the server sends comes back at a given speed. For checking
//! what follows the link (`scripts/rfb-servers.sh`).
//!
//! ```text
//! cargo run -p rfb --example slow -- LISTEN-PORT HOST:PORT KBIT [KBIT-FILE]
//! ```
//! It listens on 127.0.0.1 alone, and says "listening" once it does. What the client
//! sends goes on as it comes. With a KBIT-FILE, the speed is read from it again for each
//! piece sent, so a script can change the link under a connection; at 0 nothing comes back
//! until it says another speed.
//!
//! Little is held here: the server is read no faster than the client is written to, and
//! the sockets' own buffers are made small, so a server that sends too much finds its
//! connection full, as it would on a real slow link.
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

/// A socket's buffer, the small way: `option` is SO_RCVBUF or SO_SNDBUF. (Not smaller
/// than two of this machine's own packets, 64 kB each: TCP stalls on a window that
/// doesn't hold one.)
fn small(stream: &TcpStream, option: libc::c_int) {
    let bytes: libc::c_int = 128 * 1024;
    // SAFETY: the descriptor is open for the call, and the value is an int of the size
    // given.
    unsafe { libc::setsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, option, std::ptr::addr_of!(bytes).cast(), std::mem::size_of::<libc::c_int>() as libc::socklen_t) };
}

/// What goes out at a time: a packet's worth, as on a real link, so that an update of
/// several arrives over its time and not at once.
const PACKET: usize = 1448;

/// From `from` to `to`, at `kbit()` kbit/s.
fn relay(mut from: TcpStream, mut to: TcpStream, kbit: impl Fn() -> u64) {
    let mut buf = [0u8; PACKET];
    let mut due = Instant::now();
    loop {
        let asked = Instant::now();
        let n = match from.read(&mut buf) {
            Ok(n) if n > 0 => n,
            _ => break,
        };
        while kbit() == 0 {
            std::thread::sleep(Duration::from_millis(20));
        }
        // (The speed as it is now: the wait for these bytes may have been a long one.)
        let rate = kbit().max(1) * 1000 / 8;
        // (Bytes that were waiting are read at once.)
        let idle = asked.elapsed() > Duration::from_micros(200);
        // Not before the bytes sent so far have had their time. (A wait of under a
        // millisecond isn't slept: it adds up to one.)
        let now = Instant::now();
        if due > now + Duration::from_millis(1) {
            std::thread::sleep(due - now);
        }
        // A sleep that went on too long is made up for, a twentieth of a second of it
        // at the most. A link that had nothing to carry has saved nothing up: what
        // comes after a pause takes its time from the first byte, as on a wire.
        let now = Instant::now();
        let least = if idle { now } else { now.checked_sub(Duration::from_millis(50)).unwrap_or(now) };
        due = due.max(least) + Duration::from_secs_f64(n as f64 / rate as f64);
        if to.write_all(&buf[..n]).is_err() {
            break;
        }
    }
    let _ = to.shutdown(Shutdown::Both);
    let _ = from.shutdown(Shutdown::Both);
}

/// Join `client` to a connection of its own to `target`, each way on a thread.
fn join(client: TcpStream, target: &str, kbit: impl Fn() -> u64 + Send + 'static) -> std::io::Result<()> {
    let server = TcpStream::connect(target)?;
    client.set_nodelay(true)?;
    server.set_nodelay(true)?;
    small(&server, libc::SO_RCVBUF);
    small(&client, libc::SO_SNDBUF);
    let (client_in, server_out) = (client.try_clone()?, server.try_clone()?);
    // The client's side as it comes: fast enough never to matter.
    std::thread::spawn(move || relay(client_in, server_out, || 1_000_000));
    std::thread::spawn(move || relay(server, client, kbit));
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [port, target, kbit, rest @ ..] = &args[..] else {
        return Err("usage: slow LISTEN-PORT HOST:PORT KBIT [KBIT-FILE]".into());
    };
    let kbit: u64 = kbit.parse()?;
    let file = rest.first().cloned();
    let listener = TcpListener::bind(("127.0.0.1", port.parse::<u16>()?))?;
    println!("listening");
    for client in listener.incoming() {
        let file = file.clone();
        let speed = move || file.as_ref().and_then(|f| std::fs::read_to_string(f).ok()?.trim().parse().ok()).unwrap_or(kbit);
        // One that comes to nothing (the server isn't there, say) is hung up on, and the
        // next is waited for.
        if let Err(e) = client.and_then(|client| join(client, target, speed)) {
            println!("not joined: {e}");
        }
    }
    Ok(())
}
