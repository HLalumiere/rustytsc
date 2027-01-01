//! A console opened at the stand-in, whole: from the sign-in to the bytes.
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use zeroize::Zeroizing;

use crate::testing::{Account, Ends, Machine, Standin};
use crate::{Client, Error, Factor, SignedIn, Way};

struct Local {
    port: u16,
    accepts: bool,
    dialled: u32,
    judged: Vec<String>,
    /// How long the certificate is thought about, the first time.
    thinks: Duration,
}

impl Way for Local {
    type Lost = String;
    fn dial(&mut self) -> Result<TcpStream, String> {
        self.dialled += 1;
        TcpStream::connect(("127.0.0.1", self.port)).map_err(|e| e.to_string())
    }
    fn certificate(&mut self, c: &tls::Certificate) -> bool {
        std::thread::sleep(std::mem::take(&mut self.thinks));
        self.judged.push(c.fingerprint.clone());
        self.accepts
    }
}

/// A VNC server that says hello and then repeats what it hears, backwards, until "end".
fn echo() -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for client in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut client = client;
                client.write_all(b"RFB 003.008\n").unwrap();
                let mut buf = vec![0; 1 << 20];
                while let Ok(n @ 1..) = client.read(&mut buf) {
                    if &buf[..n] == b"end" {
                        return;
                    }
                    client.write_all(&buf[..n]).unwrap();
                }
            });
        }
    });
    at
}

fn standin(change: impl FnOnce(&mut Standin)) -> (Arc<Standin>, Client<Local>) {
    let mut s = Standin::new(tls::testing::Identity::self_signed("pve.test").acceptor(), echo(), "G!VE$\"ZN");
    let account = |user: &str, code: Option<&str>| Account { user: user.into(), password: "a&b=c é%+".into(), code: code.map(Into::into) };
    s.accounts = vec![account("root@pam", None), account("grace@pve", Some("123456"))];
    s.token = Some(("ada@pve!rt".into(), "615fe664-e15c".into()));
    let machine = |id, name: &str, kind, running| Machine { id, name: name.into(), kind, running };
    s.machines = vec![machine(100, "try", "qemu", true), machine(101, "off", "qemu", false), machine(200, "box", "lxc", true)];
    change(&mut s);
    let s = Arc::new(s);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let serving = s.clone();
    std::thread::spawn(move || serving.serve(listener));
    (s, Client::new("pve.test", port, Local { port, accepts: true, dialled: 0, judged: Vec::new(), thinks: Duration::ZERO }))
}

fn no_code(_: &[Factor], _: bool) -> Option<Zeroizing<String>> {
    panic!("no second factor was due")
}

const PASSWORD: &str = "a&b=c é%+";

#[test]
fn a_console_is_a_socket_that_speaks_vnc() {
    let (s, mut c) = standin(|s| s.says_so = true);
    assert!(matches!(c.console("100"), Err(Error::SignedOut)));
    assert_eq!(c.sign_in("root", PASSWORD, &mut no_code).unwrap(), SignedIn::Yes);
    let mut console = c.console("box").unwrap();
    assert_eq!((console.machine.as_str(), console.password.as_str()), ("200 (box)", "G!VE$\"ZN"));
    // One stream for all of it, and its certificate judged once.
    assert_eq!((c.way().dialled, c.way().judged.len()), (1, 1));
    let base = "/api2/json/nodes/pve-1/lxc/200";
    assert_eq!(s.asked(), ["POST /api2/json/access/ticket".to_string(), "GET /api2/json/cluster/resources".into(), format!("GET {base}/status/current"), format!("POST {base}/vncproxy"), format!("GET {base}/vncwebsocket")]);
    let mut hello = [0; 12];
    console.stream.read_exact(&mut hello).unwrap();
    assert_eq!(&hello, b"RFB 003.008\n");
    // Megabytes there and back, in order, whichever side is the slower.
    let sent: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let (mut writer, all) = (console.stream.try_clone().unwrap(), sent.clone());
    let writing = std::thread::spawn(move || writer.write_all(&all).unwrap());
    let mut got = vec![0; sent.len()];
    std::thread::sleep(Duration::from_millis(100));
    console.stream.read_exact(&mut got).unwrap();
    assert!(got == sent);
    writing.join().unwrap();
    // The console's end is an end where the server says so, not a break.
    console.stream.write_all(b"end").unwrap();
    assert_eq!(console.stream.read(&mut got).unwrap(), 0);
    assert!(!console.broke.load(Ordering::SeqCst));
    // The sign-in is still good: another console on a new stream.
    let mut again = c.console("100").unwrap();
    again.stream.read_exact(&mut hello).unwrap();
    assert_eq!((again.machine.as_str(), c.way().dialled), ("100 (try)", 2));
}

#[test]
fn what_isnt_there_or_doesnt_run_is_said() {
    let (_, mut c) = standin(|_| {});
    assert_eq!(c.sign_in("root@pam", PASSWORD, &mut no_code).unwrap(), SignedIn::Yes);
    let why = |c: &mut Client<Local>, m: &str| match c.console(m) {
        Err(Error::Refused(why)) => why,
        Err(other) => panic!("{other:?}"),
        Ok(_) => panic!("a console of {m}"),
    };
    assert_eq!(why(&mut c, "off"), "101 (off) isn't running");
    assert_eq!(why(&mut c, "nas"), "it shows this account no machine nas, only 100 (try), 101 (off), 200 (box)");
}

#[test]
fn a_sign_in_is_turned_down_or_asks_for_a_code() {
    let (_, mut c) = standin(|_| {});
    assert_eq!(c.sign_in("root", "wrong", &mut no_code).unwrap(), SignedIn::No("authentication failure".into()));
    assert!(!c.signed_in());
    // The code: asked for again once, with the word that it was wrong.
    let mut asked = Vec::new();
    let mut typed = ["000000", "123 456"].into_iter();
    let signed = c.sign_in("grace@pve", PASSWORD, &mut |f, again| {
        asked.push((f.to_vec(), again));
        typed.next().map(|t| Zeroizing::new(t.to_string()))
    });
    assert_eq!(signed.unwrap(), SignedIn::Yes);
    let kinds = vec![Factor::Totp, Factor::Recovery];
    assert_eq!(asked, [(kinds.clone(), false), (kinds, true)]);
    assert!(c.console("100").is_ok());
    assert_eq!(c.sign_in("grace@pve", PASSWORD, &mut |_, _| None).unwrap(), SignedIn::GivenUp);
    assert_eq!(c.sign_in("grace@pve", PASSWORD, &mut |_, _| Some(Zeroizing::new("1".into()))).unwrap(), SignedIn::No("authentication failure".into()));
}

#[test]
fn an_api_token_signs_in_by_itself() {
    let (_, mut c) = standin(|_| {});
    assert!(matches!(c.sign_in("ada@pve!rt", "615fe664-0000", &mut no_code).unwrap(), SignedIn::No(_)));
    assert!(matches!(c.sign_in("ada@pve!rt", "x\r\nHost: y", &mut no_code).unwrap(), SignedIn::No(_)));
    assert_eq!(c.sign_in("ada@pve!rt", " 615fe664-e15c ", &mut no_code).unwrap(), SignedIn::Yes);
    assert!(c.signed_in() && c.console("100").is_ok());
    assert!(!c.signed_in(), "the token isn't kept once the console is open");
}

#[test]
fn a_sign_in_that_has_run_out_and_a_break_are_told_apart_from_an_end() {
    let (s, mut c) = standin(|s| s.breaks = Some(Duration::from_millis(50)));
    assert_eq!(c.sign_in("root", PASSWORD, &mut no_code).unwrap(), SignedIn::Yes);
    let mut console = c.console("100").unwrap();
    let mut all = Vec::new();
    let _ = console.stream.read_to_end(&mut all);
    assert!(console.broke.load(Ordering::SeqCst));
    assert!(c.console("100").is_ok(), "the ticket is good for another");
    s.forget_tickets();
    assert!(matches!(c.console("100"), Err(Error::SignedOut)) && !c.signed_in());
}

#[test]
fn an_end_nobody_gave_a_reason_for_is_asked_about() {
    let (_, mut c) = standin(|s| (s.breaks, s.ends) = (Some(Duration::from_millis(50)), Ends::Off));
    assert_eq!(c.sign_in("root", PASSWORD, &mut no_code).unwrap(), SignedIn::Yes);
    let mut console = c.console("100").unwrap();
    // What came before the end is there all the same.
    let mut all = Vec::new();
    console.stream.read_to_end(&mut all).unwrap();
    assert_eq!(all, b"RFB 003.008\n");
    assert!(console.broke.load(Ordering::SeqCst));
    assert!(matches!(c.console("100"), Err(Error::Refused(why)) if why == "100 (try) isn't running"));
}

#[test]
fn a_certificate_nobody_accepts_ends_it_before_anything_is_sent() {
    let (s, mut c) = standin(|_| {});
    c.way().accepts = false;
    assert!(matches!(c.sign_in("root", PASSWORD, &mut no_code), Err(Error::Certificate)));
    assert!(s.asked().is_empty());
}

#[test]
fn a_stream_the_server_closed_meanwhile_is_made_anew() {
    let (_, mut c) = standin(|s| s.quiet = Duration::from_millis(100));
    c.reach().unwrap();
    std::thread::sleep(Duration::from_millis(3100));
    assert_eq!(c.sign_in("root", PASSWORD, &mut no_code).unwrap(), SignedIn::Yes);
    assert_eq!(c.way().dialled, 2);
}

/// The question about the certificate may take longer than the server waits.
#[test]
fn a_certificate_may_be_thought_about() {
    let (_, mut c) = standin(|s| s.quiet = Duration::from_millis(100));
    c.way().thinks = Duration::from_millis(3100);
    assert_eq!(c.sign_in("root", PASSWORD, &mut no_code).unwrap(), SignedIn::Yes);
    assert_eq!((c.way().dialled, c.way().judged.len()), (2, 2));
}

/// The relay to a server that does `what` with its end.
fn relayed(what: impl FnOnce(openssl::ssl::SslStream<TcpStream>) + Send + 'static) -> (std::os::unix::net::UnixStream, Arc<std::sync::atomic::AtomicBool>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let ours = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    std::thread::spawn(move || what(tls::testing::Identity::self_signed("pve.test").acceptor().accept(listener.accept().unwrap().0).unwrap()));
    let broke = Arc::new(std::sync::atomic::AtomicBool::new(false));
    (crate::relay::start(tls::connect(ours, "pve.test", &[]).unwrap().stream, Vec::new(), broke.clone()).unwrap(), broke)
}

#[test]
fn a_server_that_pings_and_never_reads_is_given_up() {
    let (mut ours, broke) = relayed(|mut server| {
        let pings = [&[0x89, 125][..], &[7; 125]].concat().repeat(500);
        while server.write_all(&pings).is_ok() {}
    });
    ours.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    assert_eq!(ours.read(&mut [0; 16]).unwrap(), 0);
    assert!(broke.load(Ordering::SeqCst));
}

#[test]
fn the_relay_ends_with_its_session_though_the_server_reads_nothing() {
    let (mut ours, broke) = relayed(|server| {
        std::thread::sleep(Duration::from_secs(30));
        drop(server);
    });
    // As much as it takes, and then no more.
    ours.set_write_timeout(Some(Duration::from_millis(300))).unwrap();
    while ours.write_all(&[1; 64 * 1024]).is_ok() {}
    drop(ours);
    let begun = std::time::Instant::now();
    while Arc::strong_count(&broke) > 1 {
        assert!(begun.elapsed() < Duration::from_secs(10), "its thread still runs");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Bytes no server would send, in the shape of what one does: each is an answer or an error,
/// and never a panic or memory without end. (The same bytes in every run.)
#[test]
fn noise_ends_in_an_error_and_no_more() {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    const WORDS: [&[u8]; 14] = [b"HTTP/1.1 200 OK\r\n", b"HTTP/1.1 101 \r\n", b"Content-Length: ", b"Transfer-Encoding: chunked", b"\r\n", b"\r\n\r\n", b"7\r\n", b"ffffffff", b":", b" ", b"\x82\x7f", b"\x89\x03abc", b"\x02\x7e\x00\x05", b"\x00\x00"];
    for _ in 0..20_000 {
        let mut noise = Vec::new();
        for _ in 0..next() % 12 {
            match next() % 3 {
                0 => noise.extend_from_slice(&next().to_le_bytes()[..(next() % 8) as usize]),
                _ => noise.extend_from_slice(WORDS[(next() % WORDS.len() as u64) as usize]),
            }
        }
        let mut rest = Vec::new();
        let _ = crate::http::read(&mut &noise[..], &mut rest, 1000);
        let (mut frames, mut data, mut answers) = (crate::websocket::Frames::default(), Vec::new(), Vec::new());
        for piece in noise.chunks(1 + (next() % 9) as usize) {
            if frames.take(piece, &mut data, &mut answers).is_err() {
                break;
            }
        }
        assert!(data.len() <= noise.len() && answers.len() <= noise.len() * 8);
    }
}
