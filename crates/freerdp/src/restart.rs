//! Waiting for a remote computer that restarts: first until it can't be reached any more
//! (it may install updates before it goes down, and still answers then), then until it can.
//! Reached means that its port takes a TCP connection: Windows' firewall often drops a ping.

use std::net::{TcpStream, ToSocketAddrs};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// How long a restart is waited for before the user is asked whether to go on.
pub const PATIENCE: Duration = Duration::from_secs(60);

/// How far the restart is, for the user ([`crate::Handler::restarting`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restarting {
    /// It still answers. `left`: seconds of waiting left.
    GoingDown { left: u32 },
    /// It went away, and isn't back.
    ComingBack { left: u32 },
    /// It answers again: a connection is about to be tried.
    Connecting,
}

/// Failed tries in a row that count as gone: one alone may be the network.
const GONE: u32 = 2;

/// What the tries to reach the computer said so far.
#[derive(Debug, Default)]
pub struct Watch {
    failed: u32,
    /// It was seen to go: from now on, reached means back.
    down: bool,
    /// Since when it is back, until it goes again.
    back: Option<Instant>,
}

impl Watch {
    /// A try's result; true once the computer is back.
    fn tried(&mut self, reached: bool) -> bool {
        self.failed = if reached { 0 } else { self.failed + 1 };
        if self.failed >= GONE {
            (self.down, self.back) = (true, None);
        }
        let back = self.down && reached;
        if back {
            self.back.get_or_insert_with(Instant::now);
        }
        back
    }

    /// A connection to it failed: the tries made meanwhile are taken in, so that the next one
    /// waits for a try of its own. True if it is back for longer than [`PATIENCE`], and still
    /// takes no connection.
    pub fn not_ready(&mut self, tries: &Receiver<bool>) -> bool {
        tries.try_iter().for_each(|reached| {
            self.tried(reached);
        });
        self.back.is_some_and(|t| t.elapsed() >= PATIENCE)
    }

    /// Whether a try made since the last look says that the computer is back.
    pub fn back(&mut self, tries: &Receiver<bool>) -> bool {
        tries.try_iter().any(|reached| self.tried(reached))
    }

    fn step(&self, left: Duration) -> Restarting {
        let left = left.as_secs_f32().ceil() as u32;
        if self.down {
            Restarting::ComingBack { left }
        } else {
            Restarting::GoingDown { left }
        }
    }
}

/// How a wait ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Waited {
    Back,
    TimeUp,
    /// The local side ended the session.
    Stopped,
}

/// Tries to reach `host`, one after the other on a thread of their own (a name's lookup
/// can't be cut short), until the receiver goes.
pub fn tries(host: String, port: u16, pause: Duration) -> std::io::Result<Receiver<bool>> {
    let (tx, rx) = channel();
    std::thread::Builder::new().name("restart".into()).spawn(move || {
        while tx.send(reached(&host, port)).is_ok() {
            std::thread::sleep(pause);
        }
    })?;
    Ok(rx)
}

fn reached(host: &str, port: u16) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let Ok(addresses) = (host, port).to_socket_addrs() else { return false };
    addresses.take(4).any(|a| TcpStream::connect_timeout(&a, Duration::from_secs(2)).is_ok())
}

/// Wait until the computer is back, or `until`. `tell` hears each second how far it is.
pub fn wait(watch: &mut Watch, tries: &Receiver<bool>, until: Instant, stop: impl Fn() -> bool, mut tell: impl FnMut(Restarting)) -> Waited {
    let mut told = None;
    loop {
        if stop() {
            return Waited::Stopped;
        }
        match tries.recv_timeout(Duration::from_millis(50)) {
            Ok(reached) if watch.tried(reached) => return Waited::Back,
            Ok(_) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Waited::TimeUp,
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Waited::TimeUp;
        }
        let step = watch.step(left);
        if told != Some(step) {
            told = Some(step);
            tell(step);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_only_after_it_went() {
        let mut w = Watch::default();
        // Installing updates, with one try lost on the way.
        assert!([true, true, false, true].into_iter().all(|r| !w.tried(r)));
        assert_eq!(w.step(Duration::from_millis(41_200)), Restarting::GoingDown { left: 42 });
        assert!(!w.tried(false) && !w.tried(false));
        assert_eq!(w.step(Duration::from_secs(30)), Restarting::ComingBack { left: 30 });
        assert!(!w.tried(false) && w.tried(true));
        // Back, but not ready for a session: the next time it is reached counts too.
        assert!(!w.tried(false) && w.tried(true));
    }

    #[test]
    fn a_wait_ends_with_the_computer_the_time_or_the_user() {
        let soon = || Instant::now() + Duration::from_millis(200);
        let (tx, rx) = channel();
        [true, false, false, true].into_iter().for_each(|r| tx.send(r).unwrap());
        let mut steps = Vec::new();
        assert_eq!(wait(&mut Watch::default(), &rx, soon(), || false, |s| steps.push(s)), Waited::Back);
        assert_eq!(steps, [Restarting::GoingDown { left: 1 }, Restarting::ComingBack { left: 1 }]);
        tx.send(true).unwrap();
        assert_eq!(wait(&mut Watch::default(), &rx, soon(), || false, |_| {}), Waited::TimeUp);
        assert_eq!(wait(&mut Watch::default(), &rx, soon(), || true, |_| {}), Waited::Stopped);
    }

    /// While the user is asked whether to wait on.
    #[test]
    fn back_is_seen_between_waits() {
        let (tx, rx) = channel();
        let mut w = Watch::default();
        assert!(!w.back(&rx));
        [true, false, false].into_iter().for_each(|r| tx.send(r).unwrap());
        assert!(!w.back(&rx));
        tx.send(true).unwrap();
        assert!(w.back(&rx) && !w.back(&rx), "told once");
    }

    #[test]
    fn one_that_is_back_and_never_ready_is_given_up() {
        let (tx, rx) = channel();
        let mut w = Watch::default();
        [false, false, true, true].into_iter().for_each(|r| tx.send(r).unwrap());
        assert!(!w.not_ready(&rx), "back just now");
        assert!(!w.back(&rx), "the tries of before are taken in");
        let long = Instant::now().checked_sub(PATIENCE).unwrap();
        w.back = Some(long);
        assert!(w.not_ready(&rx));
        // It restarts once more, as updates may have it: its time starts anew.
        [false, false, true].into_iter().for_each(|r| tx.send(r).unwrap());
        assert!(!w.not_ready(&rx));
    }

    #[test]
    fn a_port_is_reached_only_while_it_listens() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(reached("127.0.0.1", port));
        drop(l);
        assert!(!reached("127.0.0.1", port));
    }
}
