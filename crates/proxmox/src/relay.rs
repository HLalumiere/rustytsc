//! Between the WebSocket and a socket of this computer's: a thread that carries the bytes
//! either way, until one of the two ends.
use std::io::{self, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use openssl::ssl::{ErrorCode, SslStream};

use crate::websocket::{self, Frames};

/// How much is read at once, and how much of ours waits for a slow server before no more
/// is taken.
const PIECE: usize = 64 * 1024;

/// The most that waits for the server before it is given up. Of ours no more than some two
/// [`PIECE`]s ever wait; past that it is answers to pings, of which a server could ask for any
/// number without reading one.
const MOST: usize = 16 * PIECE;

/// How long the last words may take, once one end is gone.
const LAST: Duration = Duration::from_secs(2);

/// Bytes on their way to one end, sent as far as `at`.
#[derive(Default)]
struct Out {
    bytes: Vec<u8>,
    at: usize,
}

impl Out {
    fn is_empty(&self) -> bool {
        self.at == self.bytes.len()
    }
    fn waiting(&self) -> &[u8] {
        &self.bytes[self.at..]
    }
    fn sent(&mut self, n: usize) {
        self.at += n;
        if self.is_empty() {
            self.bytes.clear();
            self.at = 0;
        }
    }
}

/// What a step with a socket that doesn't wait came to.
enum Step {
    /// So many bytes went.
    Did(usize),
    /// Nothing now: once the socket can be read, or (`true`) written.
    Wait(bool),
    /// The other side ended it.
    End,
}

/// A step with TLS, in those terms.
fn tls(done: Result<usize, openssl::ssl::Error>) -> io::Result<Step> {
    match done {
        Ok(n) => Ok(Step::Did(n)),
        Err(e) => match e.code() {
            ErrorCode::WANT_READ => Ok(Step::Wait(false)),
            ErrorCode::WANT_WRITE => Ok(Step::Wait(true)),
            ErrorCode::ZERO_RETURN => Ok(Step::End),
            // (The stream's end without TLS's own: as most servers close one.)
            ErrorCode::SYSCALL if e.io_error().is_none() => Ok(Step::End),
            ErrorCode::SSL if e.to_string().contains("unexpected eof") => Ok(Step::End),
            _ => Err(e.into_io_error().unwrap_or_else(io::Error::other)),
        },
    }
}

/// A step with our own socket.
fn plain(done: io::Result<usize>) -> io::Result<Step> {
    match done {
        Ok(0) => Ok(Step::End),
        Ok(n) => Ok(Step::Did(n)),
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => Ok(Step::Wait(false)),
        Err(e) => Err(e),
    }
}

/// Carry between `server`, a WebSocket from here on (`rest`: what came of it already), and
/// the socket this gives. `broke` is set when the connection to the server broke, before
/// the socket's end shows.
pub fn start(server: SslStream<TcpStream>, rest: Vec<u8>, broke: Arc<AtomicBool>) -> io::Result<UnixStream> {
    let (ours, theirs) = UnixStream::pair()?;
    theirs.set_nonblocking(true)?;
    server.get_ref().set_nonblocking(true)?;
    let _ = server.get_ref().set_nodelay(true);
    std::thread::Builder::new().name("proxmox-relay".into()).spawn(move || {
        if let Err(Broke) = carry(server, &rest, &theirs) {
            broke.store(true, Ordering::SeqCst);
        }
        let _ = theirs.shutdown(std::net::Shutdown::Both);
    })?;
    Ok(ours)
}

/// The connection to the server broke, or ended without a WebSocket's word that it would.
/// Proxmox never gives that word: a machine that was shut down and its own web service
/// starting anew end a console alike, so whoever asks for the console again learns which.
struct Broke;

fn carry(mut server: SslStream<TcpStream>, rest: &[u8], mut local: &UnixStream) -> Result<(), Broke> {
    let (mut inward, mut outward, mut frames) = (Out::default(), Out::default(), Frames::default());
    let broke = |_| Broke;
    frames.take(rest, &mut inward.bytes, &mut outward.bytes).map_err(broke)?;
    let mut piece = vec![0u8; PIECE];
    // Once one end is gone: when what is left for the other is given up.
    let mut last: Option<Instant> = None;
    // (`local` has ended, or the server has.)
    let (mut left, mut gone) = (false, frames.closed);
    let mut unsaid = false;
    loop {
        let mut did = false;
        // TLS may have to write in order to read, and the other way round.
        let (mut read, mut write) = (false, false);
        // What came goes on before more is taken, so a slow reader slows the server.
        if !inward.is_empty() && !left {
            match plain(local.write(inward.waiting())) {
                Ok(Step::Did(n)) => (did, _) = (true, inward.sent(n)),
                Ok(Step::Wait(_)) => {}
                Ok(Step::End) | Err(_) => left = true,
            }
        }
        if inward.is_empty() && !gone && !left {
            match tls(server.ssl_read(&mut piece)) {
                Ok(Step::Did(n)) => {
                    did = true;
                    frames.take(&piece[..n], &mut inward.bytes, &mut outward.bytes).map_err(broke)?;
                    gone = frames.closed;
                    if outward.waiting().len() > MOST {
                        return Err(Broke);
                    }
                }
                Ok(Step::Wait(writes)) => (read, write) = (!writes, writes),
                Ok(Step::End) => (gone, unsaid) = (true, true),
                Err(_) => return Err(Broke),
            }
        }
        let room = outward.waiting().len() < PIECE && !left && !gone;
        if room {
            match plain(local.read(&mut piece)) {
                Ok(Step::Did(n)) => {
                    did = true;
                    websocket::binary(&piece[..n], &mut outward.bytes).map_err(broke)?;
                }
                Ok(Step::Wait(_)) => {}
                Ok(Step::End) | Err(_) => left = true,
            }
        }
        if left && last.is_none() {
            // (A word that we go, where the server is there to hear it.)
            if !gone {
                let _ = websocket::close(&mut outward.bytes);
            }
            inward = Out::default();
        }
        if !outward.is_empty() {
            match tls(server.ssl_write(outward.waiting())) {
                Ok(Step::Did(n)) => (did, _) = (true, outward.sent(n)),
                Ok(Step::Wait(writes)) => (read, write) = (read || !writes, write || writes),
                // (Nobody there to hear the last words: that is no fault.)
                Ok(Step::End) => outward = Out::default(),
                Err(_) if gone || left => outward = Out::default(),
                Err(_) => return Err(Broke),
            }
        }
        if left || gone {
            let until = *last.get_or_insert_with(|| Instant::now() + LAST);
            if inward.is_empty() && outward.is_empty() || Instant::now() >= until {
                let _ = server.shutdown();
                return if unsaid { Err(Broke) } else { Ok(()) };
            }
        }
        if did {
            continue;
        }
        let events = |r: bool, w: bool| if r { libc::POLLIN } else { 0 } | if w { libc::POLLOUT } else { 0 };
        let ends = [(server.get_ref().as_raw_fd(), events(read, write)), (local.as_raw_fd(), events(room && !left, !inward.is_empty() && !left))];
        let mut fds = ends.map(|(fd, events)| libc::pollfd { fd, events, revents: 0 });
        // (An end alone wakes us too, and without rest: the server's is left out where nothing is
        // asked of it, and ours once it has ended.)
        if fds[0].events == 0 {
            fds[0].fd = -1;
        }
        if left {
            fds[1].fd = -1;
        }
        let limit = last.map_or(-1, |l| l.saturating_duration_since(Instant::now()).as_millis() as i32 + 1);
        // SAFETY: two valid entries for the length of the call, their sockets open.
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, limit) } < 0 && io::Error::last_os_error().kind() != ErrorKind::Interrupted {
            return Err(Broke);
        }
        // The session's end, while nothing was wanted of it.
        if fds[1].events == 0 && fds[1].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
            left = true;
        }
    }
}
