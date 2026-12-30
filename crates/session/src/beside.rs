//! A SPICE server over a distance, through an SSH tunnel: what is done about its two habits
//! that are slow there. Between the library and `ssh`'s socket, on each channel's way.
//!
//! - It tests the connection's speed as a session starts, and on one it calls fast sends photos
//!   and films without loss, and fewer messages at once. The test is held back for a moment, so
//!   that it calls a distant one slow (`spice::link` does the same without a tunnel).
//! - It waits once 80 of its messages are on their way, however small they are, and a page of
//!   text is a thousand. With `rustytsc ssh helper` a script beside it (`beside.sh`, run by the
//!   SSH computer's bash, written nowhere) confirms them there. What is on its way is then held
//!   to what the connection carries in a moment, so that it is never old.
//!
//! Where the script can't run, the channel goes without. Where it ends in the middle of a
//! session that the server goes on with, that is the way's end ([`Helper::fell`]): the session
//! is brought back, without it.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

const SCRIPT: &str = include_str!("beside.sh");

/// SPICE's: how a connection begins, two kinds of channel, two messages of a client's, and
/// what each side can (bits of the first word).
const MAGIC: &[u8] = b"REDQ";
const MAIN: u8 = 1;
const DISPLAY: u8 = 2;
const ACK_SYNC: u16 = 1;
const ACK: u16 = 2;
const CAN_CHOOSE: u32 = 1 << 0;
const CAN_SASL: u32 = 1 << 2;
const SHORT_HEADS: u32 = 1 << 3;
const TICKET: usize = 128;

/// A server this far away has its test held back, for so long: it calls a connection slow that
/// takes more than 195 ms for the test's 256,000 bytes.
const FAR: Duration = Duration::from_millis(5);
const HOLD: Duration = Duration::from_millis(300);
/// What comes before the test on its channel is far less.
const TEST: usize = 100_000;

/// How long the script may take to be there, and an answer of the server's.
const READY: Duration = Duration::from_secs(5);
const ANSWER: Duration = Duration::from_secs(30);

/// Within this, a server that closes one channel has closed them all.
const TOGETHER: Duration = Duration::from_millis(300);

/// Bytes on their way: at least, at first, and at most.
const LEAST: u64 = 48 << 10;
const FIRST: u64 = 96 << 10;
const MOST: u64 = 16 << 20;
/// How long they may wait on the way, beyond the way's own time.
const QUEUE: Duration = Duration::from_millis(60);
/// The way's speed is the best of the last two seconds, each measured over so long.
const MEASURE: Duration = Duration::from_millis(50);
const REMEMBER: Duration = Duration::from_secs(2);

/// The script on the SSH computer.
pub struct Helper {
    /// Runs it there, its text to come on standard input.
    pub run: Box<dyn Fn() -> Command + Send + Sync>,
    /// The computer, for messages.
    pub on: String,
    /// It could run so far.
    pub works: Arc<AtomicBool>,
    /// It ended by itself, and took a display's channel with it.
    pub fell: Arc<AtomicBool>,
}

/// The way to a server's port.
pub struct Way {
    /// `ssh`'s socket.
    pub socket: PathBuf,
    pub helper: Option<Helper>,
    /// The main channels that are open.
    mains: AtomicUsize,
}

impl Way {
    pub fn new(socket: PathBuf, helper: Option<Helper>) -> Self {
        Self { socket, helper, mains: AtomicUsize::new(0) }
    }

    /// Whether the server goes on with the session, though a channel of it ended.
    fn goes_on(&self) -> bool {
        let until = Instant::now() + TOGETHER;
        while self.mains.load(Ordering::Acquire) > 0 {
            if Instant::now() >= until {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }
}

/// The channels that come to `listener`, until it is dropped.
pub struct Served(Arc<UnixListener>);

impl std::fmt::Debug for Served {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Served")
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        // SAFETY: a listener that is open. Its thread's `accept` fails then.
        unsafe { libc::shutdown(self.0.as_raw_fd(), libc::SHUT_RDWR) };
    }
}

pub fn serve(listener: UnixListener, way: Way) -> io::Result<Served> {
    let (listener, way) = (Arc::new(listener), Arc::new(way));
    let ours = listener.clone();
    std::thread::Builder::new().name("ssh-ways".into()).spawn(move || {
        while let Ok((client, _)) = ours.accept() {
            let way = way.clone();
            // (Without a thread, it is closed.)
            let _ = std::thread::Builder::new().name("ssh-way".into()).spawn(move || {
                let _ = channel(&client, &way);
                let _ = client.shutdown(Shutdown::Both);
            });
        }
    })?;
    Ok(Served(listener))
}

/// One connection of the library's (or of `spice::reach`'s, which looks for TLS first).
fn channel(mut client: &UnixStream, way: &Way) -> io::Result<()> {
    let mut link = vec![0; 4];
    client.read_exact(&mut link)?;
    if link != MAGIC {
        return plain(client, way, &link);
    }
    link.resize(16, 0);
    client.read_exact(&mut link[4..])?;
    let size = word(&link, 12) as usize;
    if size > 4096 {
        return plain(client, way, &link);
    }
    link.resize(16 + size, 0);
    client.read_exact(&mut link[16..])?;
    match (link.get(20), &way.helper) {
        (Some(&MAIN), helper) => tested(client, way, &link, helper.is_some()),
        (Some(&DISPLAY), Some(helper)) if helper.works.load(Ordering::Relaxed) => {
            if helped(client, way, helper, &link)? {
                return Ok(());
            }
            plain(client, way, &link)
        }
        _ => plain(client, way, &link),
    }
}

/// The four bytes at `at`, or 0 where there are none.
fn word(bytes: &[u8], at: usize) -> u32 {
    at.checked_add(4).and_then(|end| bytes.get(at..end)).map_or(0, |b| u32::from_le_bytes(b.try_into().expect("four bytes")))
}

/// What a side can, of a message with a list of that whose counts are at `at`.
fn can(message: &[u8], at: usize) -> u32 {
    if word(message, at) == 0 { 0 } else { word(message, word(message, at + 8) as usize) }
}

/// All that comes, both ways, after `first` of the client's.
fn plain(client: &UnixStream, way: &Way, first: &[u8]) -> io::Result<()> {
    let server = UnixStream::connect(&way.socket)?;
    (&server).write_all(first)?;
    carry(client, &server, None)
}

/// Whatever comes, both ways, to the end of either. The server's test held back for `hold`.
fn carry(client: &UnixStream, server: &UnixStream, hold: Option<Duration>) -> io::Result<()> {
    let (up_from, up_to) = (client.try_clone()?, server.try_clone()?);
    let up = std::thread::Builder::new().name("ssh-way-up".into()).spawn(move || {
        let _ = io::copy(&mut &up_from, &mut &up_to);
        close(&up_from, &up_to);
    })?;
    let down = match hold {
        Some(hold) => held_back(server, client, hold),
        None => io::copy(&mut &*server, &mut &*client).map(drop),
    };
    close(client, server);
    let _ = up.join();
    down
}

fn close(one: &UnixStream, other: &UnixStream) {
    let _ = one.shutdown(Shutdown::Both);
    let _ = other.shutdown(Shutdown::Both);
}

fn held_back(mut server: &UnixStream, mut client: &UnixStream, hold: Duration) -> io::Result<()> {
    let (mut buf, mut seen) = (vec![0; 64 << 10], 0);
    while seen < TEST {
        let n = server.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        seen += n;
        if seen >= TEST {
            std::thread::sleep(hold);
        }
        client.write_all(&buf[..n])?;
    }
    io::copy(&mut server, &mut client).map(drop)
}

/// The server's answer to a link: all of it.
fn answer(mut from: impl Read) -> io::Result<Vec<u8>> {
    let mut reply = vec![0; 16];
    from.read_exact(&mut reply)?;
    let size = word(&reply, 12) as usize;
    if !reply.starts_with(MAGIC) || size > 4096 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    reply.resize(16 + size, 0);
    from.read_exact(&mut reply[16..])?;
    Ok(reply)
}

/// The main channel, with the server's test on it.
fn tested(mut client: &UnixStream, way: &Way, link: &[u8], helper: bool) -> io::Result<()> {
    let server = UnixStream::connect(&way.socket)?;
    server.set_read_timeout(Some(ANSWER))?;
    (&server).write_all(link)?;
    let reply = answer(&server)?;
    client.write_all(&reply)?;
    // The password's way there and back is the distance.
    let mut ticket = vec![0; if can(&reply[16..], 166) & CAN_CHOOSE != 0 { 4 } else { 0 } + TICKET];
    let taken = can(&reply[16..], 166) & CAN_SASL == 0 && word(&reply, 16) == 0;
    let mut hold = None;
    if taken {
        client.read_exact(&mut ticket)?;
        let asked = Instant::now();
        (&server).write_all(&ticket)?;
        let mut said = [0; 4];
        (&server).read_exact(&mut said)?;
        client.write_all(&said)?;
        hold = (helper || asked.elapsed() >= FAR).then_some(HOLD);
    }
    server.set_read_timeout(None)?;
    way.mains.fetch_add(1, Ordering::AcqRel);
    let ended = carry(client, &server, hold);
    way.mains.fetch_sub(1, Ordering::AcqRel);
    ended
}

/// A child, ended with the connection it is for.
struct Ending(Arc<Mutex<Child>>);

fn end(child: &Mutex<Child>) {
    let mut child = child.lock().unwrap_or_else(PoisonError::into_inner);
    let _ = child.kill();
    let _ = child.wait();
}

impl Drop for Ending {
    fn drop(&mut self) {
        end(&self.0);
    }
}

/// What a child says, by a time.
struct By<'a>(&'a File, Instant);

impl Read for By<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.1.saturating_duration_since(Instant::now());
        let mut fd = libc::pollfd { fd: self.0.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid pollfd for the length of the call.
        match unsafe { libc::poll(&raw mut fd, 1, left.as_millis() as libc::c_int) } {
            0 => Err(io::ErrorKind::TimedOut.into()),
            -1 => Err(io::Error::last_os_error()),
            _ => (&mut { self.0 }).read(buf),
        }
    }
}

/// Wait for the script's first word, past whatever a login says there: whether it can.
fn ready(from: &File) -> bool {
    let (mut by, mut line) = (By(from, Instant::now() + READY), Vec::new());
    // (A byte at a time: what follows is the server's.)
    for _ in 0..64 << 10 {
        let mut byte = [0];
        if by.read_exact(&mut byte).is_err() {
            return false;
        }
        match byte[0] {
            b'\n' => match line.strip_prefix(b"rustytsc-beside ") {
                Some(word) => return word == b"ready",
                None => line.clear(),
            },
            b => line.push(b),
        }
    }
    false
}

/// `bytes` for the server, as the script takes them.
fn give(to: &Mutex<ChildStdin>, bytes: &[u8]) -> io::Result<()> {
    // (Short enough that a line is written at once there.)
    for part in bytes.chunks(200) {
        let mut line = String::from("u ");
        part.iter().for_each(|b| line.push_str(&format!("\\x{b:02x}")));
        tell(to, &line)?;
    }
    Ok(())
}

fn tell(to: &Mutex<ChildStdin>, line: &str) -> io::Result<()> {
    to.lock().unwrap_or_else(PoisonError::into_inner).write_all(format!("{line}\n").as_bytes())
}

/// A display's channel, by the script. False, with nothing sent to the client yet, where it
/// can't be.
fn helped(mut client: &UnixStream, way: &Way, helper: &Helper, link: &[u8]) -> io::Result<bool> {
    let mut run = (helper.run)();
    run.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    // SAFETY: prctl alone, which may be called there. (This thread stays for as long as it runs.)
    unsafe {
        run.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        })
    };
    let mut child = run.spawn()?;
    let (stdin, stdout) = (child.stdin.take().expect("piped"), child.stdout.take().expect("piped"));
    let mut stdout = File::from(OwnedFd::from(stdout));
    let (child, stdin) = (Ending(Arc::new(Mutex::new(child))), Arc::new(Mutex::new(stdin)));
    // (One that has ended already takes nothing.)
    let _ = tell(&stdin, SCRIPT);
    if !ready(&stdout) {
        if helper.works.swap(false, Ordering::Relaxed) {
            eprintln!("ssh: the helper can't run on {} (it needs bash, Perl or GNU awk, and a user who may run commands): the tunnel goes without", helper.on);
        }
        return Ok(false);
    }

    let mut limit = FIRST;
    let mut may = limit;
    let begun = tell(&stdin, &format!("r {may}")).and_then(|()| give(&stdin, link)).and_then(|()| answer(By(&stdout, Instant::now() + ANSWER)));
    let Ok(reply) = begun else { return Ok(false) };
    let theirs = can(&reply[16..], 166);
    // (One that turned us down, or that is another kind than any of the last ten years.)
    if word(&reply, 16) != 0 || theirs & can(&link[16..], 6) & SHORT_HEADS == 0 || theirs & CAN_SASL != 0 {
        return Ok(false);
    }
    client.write_all(&reply)?;
    let mut ticket = vec![0; if theirs & CAN_CHOOSE != 0 { 4 } else { 0 } + TICKET];
    client.read_exact(&mut ticket)?;
    let asked = Instant::now();
    give(&stdin, &ticket)?;
    let mut said = [0; 4];
    By(&stdout, asked + ANSWER).read_exact(&mut said)?;
    let trip = asked.elapsed();
    client.write_all(&said)?;

    let left = Arc::new(AtomicBool::new(false));
    let (from, to, ends, leaves) = (client.try_clone()?, stdin.clone(), child.0.clone(), left.clone());
    let up = std::thread::Builder::new().name("ssh-way-up".into()).spawn(move || {
        let _ = upward(&from, &to);
        leaves.store(true, Ordering::Release);
        end(&ends);
    })?;
    let mut rates: VecDeque<(Instant, f64)> = VecDeque::new();
    let (mut buf, mut got) = (vec![0; 64 << 10], (reply.len() + said.len()) as u64);
    let (mut since, mut seen) = (Instant::now(), 0u64);
    let mut down = || -> io::Result<()> {
        loop {
            let n = stdout.read(&mut buf)?;
            if n == 0 {
                return Ok(());
            }
            client.write_all(&buf[..n])?;
            (got, seen) = (got + n as u64, seen + n as u64);
            let now = Instant::now();
            let took = now - since;
            if took >= MEASURE {
                rates.push_back((now, seen as f64 / took.as_secs_f64()));
                rates.retain(|(when, _)| now - *when < REMEMBER);
                limit = room(rates.iter().map(|r| r.1).fold(0.0, f64::max), trip);
                (since, seen) = (now, 0);
            }
            if got + limit > may + limit / 8 {
                may = got + limit;
                // (A script that has ended may have left some of the server's last words.)
                let _ = tell(&stdin, &format!("r {may}"));
            }
        }
    };
    let _ = down();
    // (Said before the library sees the channel close, and asks.)
    if !left.load(Ordering::Acquire) && way.goes_on() {
        helper.works.store(false, Ordering::Relaxed);
        helper.fell.store(true, Ordering::Release);
        eprintln!("ssh: the helper on {} ended: the session goes on without it", helper.on);
    }
    let _ = client.shutdown(Shutdown::Both);
    drop(child);
    let _ = up.join();
    Ok(true)
}

/// How many bytes may be on their way, at so many a second over such a round trip.
fn room(rate: f64, trip: Duration) -> u64 {
    ((rate * (trip + QUEUE).as_secs_f64()) as u64).clamp(LEAST, MOST)
}

/// The client's messages, but those that confirm the server's: the script does that.
fn upward(mut from: &UnixStream, to: &Mutex<ChildStdin>) -> io::Result<()> {
    loop {
        let mut message = vec![0; 6];
        from.read_exact(&mut message)?;
        let (kind, size) = (u16::from_le_bytes([message[0], message[1]]), word(&message, 2) as usize);
        if size > 1 << 20 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        message.resize(6 + size, 0);
        from.read_exact(&mut message[6..])?;
        if kind != ACK && kind != ACK_SYNC {
            // (Not the end of this: that is the client's, or comes from the server.)
            let _ = give(to, &message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// A server's answer to a link: no error, a key, and what it can.
    fn reply(theirs: u32) -> Vec<u8> {
        let mut body = [0u32.to_le_bytes().to_vec(), vec![7; 162]].concat();
        [1u32, 0, 178, theirs].iter().for_each(|w| body.extend(w.to_le_bytes()));
        [MAGIC, &2u32.to_le_bytes(), &2u32.to_le_bytes(), &(body.len() as u32).to_le_bytes(), &body].concat()
    }

    fn link(kind: u8) -> Vec<u8> {
        let mut body = vec![9, 0, 0, 0, kind, 0];
        [1u32, 0, 18, 11].iter().for_each(|w| body.extend(w.to_le_bytes()));
        [MAGIC, &2u32.to_le_bytes(), &2u32.to_le_bytes(), &(body.len() as u32).to_le_bytes(), &body].concat()
    }

    fn message(kind: u16, body: &[u8]) -> Vec<u8> {
        [&kind.to_le_bytes()[..], &(body.len() as u32).to_le_bytes(), body].concat()
    }

    /// The server's side of a beginning, up to "let in".
    fn let_in(s: &mut (impl Read + Write), theirs: u32) {
        s.read_exact(&mut vec![0; link(0).len()]).unwrap();
        s.write_all(&reply(theirs)).unwrap();
        s.read_exact(&mut [0; 4 + TICKET]).unwrap();
        s.write_all(&[0; 4]).unwrap();
    }

    /// The client's.
    fn sign_in(mut c: &UnixStream, kind: u8, theirs: u32) {
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        c.write_all(&link(kind)).unwrap();
        let mut said = vec![0; reply(0).len()];
        c.read_exact(&mut said).unwrap();
        assert!(said == reply(theirs));
        c.write_all(&[1; 4 + TICKET]).unwrap();
        c.read_exact(&mut [0; 4]).unwrap();
    }

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("rustytsc-beside-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir(&folder).unwrap();
        folder
    }

    fn helper(command: String) -> Helper {
        let run = move || {
            let mut bash = Command::new("bash");
            // (The script ends its whole process group: as sshd, one of its own.)
            bash.args(["-c", &command]).process_group(0);
            bash
        };
        Helper { run: Box::new(run), on: "lab".into(), works: Arc::new(AtomicBool::new(true)), fell: Arc::default() }
    }

    #[test]
    fn the_script_confirms_a_display_s_messages_in_time_and_none_too_early() {
        if !Command::new("perl").args(["-e", "1"]).status().is_ok_and(|s| s.success()) {
            return;
        }
        // A server as strict as the real one: it waits above 80, and one confirmed too early
        // makes it wait for ever.
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let sizes = |n: usize| [20, 208, 2400, 1, 0, 9000][n % 6] + n % 7;
        let count = 2000;
        let serving = std::thread::spawn(move || {
            let mut s = server.accept().unwrap().0;
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let_in(&mut s, 11);
            s.write_all(&message(3, &[5u32.to_le_bytes(), 40u32.to_le_bytes()].concat())).unwrap();
            let (mut waiting, mut asked) = (1i32, Vec::new());
            for n in 0..count {
                while waiting > 80 {
                    let mut head = [0; 6];
                    s.read_exact(&mut head).unwrap_or_else(|e| panic!("nothing confirmed at {n}: {e}"));
                    let mut body = vec![0; word(&head, 2) as usize];
                    s.read_exact(&mut body).unwrap();
                    match head[0] {
                        1 => assert_eq!(body, 5u32.to_le_bytes()),
                        2 => waiting -= 40,
                        kind => asked.push((kind, body)),
                    }
                    assert!(waiting >= 0, "too early at {n}");
                }
                s.write_all(&message(304, &vec![n as u8; sizes(n)])).unwrap();
                waiting += 1;
            }
            // (Closed with something unread, what is still to be sent would be dropped.)
            s.shutdown(Shutdown::Write).unwrap();
            let _ = io::copy(&mut s, &mut io::sink());
            asked
        });
        let folder = folder("strict");
        let served = serve(UnixListener::bind(folder.join("way")).unwrap(), Way::new(folder.join("none"), Some(helper(format!("echo Welcome; exec bash -s 127.0.0.1 {port}"))))).unwrap();
        let mut client = &UnixStream::connect(folder.join("way")).unwrap();
        sign_in(client, DISPLAY, 11);
        // Its own confirmations stay here; the rest arrives, zero bytes and all.
        client.write_all(&[message(ACK_SYNC, &5u32.to_le_bytes()), message(ACK, &[]), message(101, &[0, 37, 92, 10, 255, 0])].concat()).unwrap();
        let mut head = [0; 14];
        client.read_exact(&mut head).unwrap();
        for n in 0..count {
            let mut there = vec![0; 6 + sizes(n)];
            client.read_exact(&mut there).unwrap();
            assert!(there == message(304, &vec![n as u8; sizes(n)]), "message {n}");
        }
        assert_eq!(serving.join().unwrap(), [(101, vec![0, 37, 92, 10, 255, 0])]);
        // The server's end is the client's.
        assert_eq!(client.read(&mut [0; 9]).unwrap(), 0);
        drop(served);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn where_it_cannot_run_the_channel_goes_without() {
        let folder = folder("without");
        let server = UnixListener::bind(folder.join("ssh")).unwrap();
        let serving = std::thread::spawn(move || {
            // Twice by a script that isn't let run, and once what is no SPICE.
            for _ in 0..2 {
                let mut s = server.accept().unwrap().0;
                let_in(&mut s, 11);
                s.write_all(b"there").unwrap();
            }
            let mut s = server.accept().unwrap().0;
            let mut hello = [0; 5];
            s.read_exact(&mut hello).unwrap();
            hello
        });
        let helper = helper("echo This account is currently not available.; exit 1".into());
        let works = helper.works.clone();
        let _served = serve(UnixListener::bind(folder.join("way")).unwrap(), Way::new(folder.join("ssh"), Some(helper))).unwrap();
        for _ in 0..2 {
            let mut client = &UnixStream::connect(folder.join("way")).unwrap();
            sign_in(client, DISPLAY, 11);
            let mut there = [0; 5];
            client.read_exact(&mut there).unwrap();
            assert_eq!(&there, b"there");
            assert!(!works.load(Ordering::Relaxed));
        }
        (&UnixStream::connect(folder.join("way")).unwrap()).write_all(b"\x16\x03\x01ab").unwrap();
        assert_eq!(&serving.join().unwrap(), b"\x16\x03\x01ab");
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// Whether a server that takes so long to answer has its test held back.
    fn held_at(away: u64) -> bool {
        let folder = folder("held");
        let server = UnixListener::bind(folder.join("ssh")).unwrap();
        let serving = std::thread::spawn(move || {
            let mut s = server.accept().unwrap().0;
            s.read_exact(&mut vec![0; link(0).len()]).unwrap();
            s.write_all(&reply(11)).unwrap();
            s.read_exact(&mut [0; 4 + TICKET]).unwrap();
            std::thread::sleep(Duration::from_millis(away));
            s.write_all(&[0; 4]).unwrap();
            s.write_all(&message(4, &vec![1; 256_000])).unwrap();
            s.write_all(&message(5, &[2])).unwrap();
        });
        let _served = serve(UnixListener::bind(folder.join("way")).unwrap(), Way::new(folder.join("ssh"), None)).unwrap();
        let mut client = &UnixStream::connect(folder.join("way")).unwrap();
        sign_in(client, MAIN, 11);
        let from = Instant::now();
        let mut there = Vec::new();
        client.read_to_end(&mut there).unwrap();
        assert!(there == [message(4, &vec![1; 256_000]), message(5, &[2])].concat());
        serving.join().unwrap();
        std::fs::remove_dir_all(folder).unwrap();
        from.elapsed() >= HOLD * 9 / 10
    }

    #[test]
    fn the_test_is_held_back_for_a_distant_server_alone() {
        assert!(held_at(20));
        // (A busy computer may take as long as a distant one, now and then.)
        assert!((0..5).any(|_| !held_at(0)));
    }

    /// A helper that says it is there, answers as a server that lets in, and ends.
    #[test]
    fn a_helper_that_ends_is_told_from_a_server_that_does() {
        for (name, stays) in [("stays", true), ("goes", false)] {
            let folder = folder(name);
            std::fs::write(folder.join("reply"), reply(11)).unwrap();
            let helper = helper(format!("echo rustytsc-beside ready; cat {}; sleep 0.3; printf '\\0\\0\\0\\0last'", folder.join("reply").display()));
            let (works, fell) = (helper.works.clone(), helper.fell.clone());
            let server = UnixListener::bind(folder.join("ssh")).unwrap();
            let _served = serve(UnixListener::bind(folder.join("way")).unwrap(), Way::new(folder.join("ssh"), Some(helper))).unwrap();
            // The main channel, which the server ends with the display's or doesn't.
            let main = UnixStream::connect(folder.join("way")).unwrap();
            let theirs = std::thread::spawn(move || {
                let mut s = server.accept().unwrap().0;
                let_in(&mut s, 11);
                s
            });
            sign_in(&main, MAIN, 11);
            let theirs = theirs.join().unwrap();
            let mut display = &UnixStream::connect(folder.join("way")).unwrap();
            sign_in(display, DISPLAY, 11);
            if !stays {
                drop(theirs);
            }
            let mut last = Vec::new();
            display.read_to_end(&mut last).unwrap();
            assert_eq!(last, b"last");
            assert_eq!((fell.load(Ordering::Relaxed), works.load(Ordering::Relaxed)), (stays, !stays), "{name}");
            std::fs::remove_dir_all(folder).unwrap();
        }
    }

    #[test]
    fn as_much_is_on_its_way_as_the_connection_carries_in_a_moment() {
        let ms = Duration::from_millis;
        // 50 Mbit/s over 20 ms, a slow one, and one that nothing holds back.
        assert_eq!(room(6.25e6, ms(20)), 500_000);
        assert_eq!((room(1e5, ms(60)), room(1e10, ms(60)), room(0.0, ms(0))), (LEAST, MOST, LEAST));
    }

    #[test]
    fn the_docs_show_the_script_that_is_sent() {
        let page = include_str!("../../../docs/SSH-HELPER.md");
        assert!(page.contains(&format!("```bash\n{SCRIPT}```\n")), "docs/SSH-HELPER.md has another script: copy crates/session/src/beside.sh into it");
        assert!(SCRIPT.is_ascii() && SCRIPT.ends_with("}\n"));
    }
}
