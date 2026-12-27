//! A stand-in for `rustytsc-session`, for smoke tests of the app's tabs and windows
//! without a remote computer (`scripts/tabs-smoke.sh`): run the app with
//! `--session-binary=` pointing here. It says it connected, then speaks the host
//! protocol: a solid picture in a colour of its own at each size the app gives, a
//! panel for Statistics, Scaling echoed back, and Disconnect ends it. Every message
//! from the app (but pointer motion and buffer releases) is logged to stderr as
//! `fake NAME: MESSAGE`, NAME being the file's `full address`.

use std::io::Write;
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixStream;

use hostproto::{fourcc, shm, BufferInfo, BufferKind, Channel, Rect, ToApp, ToSession};
use promptproto::{Status, ToLauncher};

const POOL: usize = 3;

fn fd_arg(args: &[String], option: &str) -> Option<i32> {
    args.iter().find_map(|a| a.strip_prefix(option)?.strip_prefix('=')?.parse().ok())
}

/// What `/v:` gives, as the session takes it: the computer, over the file's.
fn server_of(args: &[String]) -> Option<&str> {
    args.iter().rev().find_map(|a| a.strip_prefix("/v:"))
}

/// The connection's name: `/v:`'s computer, else the file's `full address`, else the
/// file's name.
fn name_of(args: &[String]) -> String {
    if let Some(server) = server_of(args) {
        return server.to_string();
    }
    let Some(file) = args.iter().rev().find(|a| a.ends_with(".rdp") || a.ends_with(".rustytsc")) else { return "fake".into() };
    std::fs::read(file)
        .ok()
        .and_then(|b| rdpfile::RdpFile::parse_bytes(&b).ok())
        .and_then(|f| f.get_str("full address").map(str::to_string))
        .unwrap_or_else(|| file.clone())
}

/// The file's protocol, when it isn't the first one (RDP): the checks read that the app
/// handed it on.
fn protocol_of(args: &[String]) -> Option<&'static str> {
    use rdpfile::catalog::Protocol;
    let file = args.iter().rev().find(|a| a.ends_with(".rdp") || a.ends_with(".rustytsc"));
    let mut f = file.and_then(|file| rdpfile::RdpFile::parse_bytes(&std::fs::read(file).ok()?).ok()).unwrap_or_default();
    if let Some(server) = server_of(args) {
        f.set_str("full address", server);
    }
    let p = Protocol::of_file(&f);
    (p != Protocol::default()).then(|| p.name())
}

/// A colour of its own (XRGB8888 as bytes B, G, R, X).
fn colour(name: &str) -> [u8; 4] {
    let h = name.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619));
    [(h & 0xff) as u8 | 0x40, (h >> 8 & 0xff) as u8 | 0x40, (h >> 16 & 0xff) as u8 | 0x40, 0xff]
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let name = name_of(&args);
    // A file that isn't the user's own (the real session asks before it connects).
    if !args.iter().any(|a| a == "--trust-file") && args.iter().any(|a| a.ends_with(".rdp") || a.ends_with(".rustytsc")) {
        println!("fake {name}: its settings are not the user's own");
    }
    // One write a line: the app and the other fakes share the log.
    let log = |what: &str| {
        let line = format!("fake {name}: {what}\n");
        eprint!("{line}");
    };
    let (Some(prompt_fd), Some(host_fd)) = (fd_arg(&args, promptproto::OPTION), fd_arg(&args, hostproto::OPTION)) else {
        log("needs --prompt-fd and --host-fd (run it from the app)");
        std::process::exit(2);
    };
    // SAFETY: the app passed these descriptors to us, open, and nothing else owns them.
    let mut prompt = unsafe { UnixStream::from_raw_fd(prompt_fd) };
    let mut chan = Channel::new(unsafe { UnixStream::from_raw_fd(host_fd) });
    let mut status = |s: Status| {
        let _ = prompt.write_all(ToLauncher::Status(s).encode().as_bytes());
    };
    status(Status::Connecting { host: name.clone() });
    let say = |chan: &Channel, m: ToApp| {
        if let Err(e) = chan.send(&m) {
            eprintln!("fake: {e}");
        }
    };
    say(&chan, ToApp::Hello { version: hostproto::VERSION, dmabuf: false, own_window: false, fullscreen: false });
    say(&chan, ToApp::Title(name.clone()));
    status(Status::Connected);
    if let Some(p) = protocol_of(&args) {
        log(&format!("its protocol is {p}"));
    }
    log("connected");

    let fill = colour(&name);
    let mut pool = 0u32;
    let mut busy = [false; POOL];
    let mut maps: Vec<shm::Mapping> = Vec::new();
    loop {
        let m = match chan.recv::<ToSession>() {
            Ok(m) => m,
            Err(e) => {
                log(&format!("the app went away ({e})"));
                break;
            }
        };
        if !matches!(m, ToSession::Pointer { .. } | ToSession::Release { .. }) {
            log(&format!("{m:?}"));
        }
        match m {
            ToSession::Size { width, height, .. } => {
                let (w, h) = (width.max(2) & !1, height.max(1));
                let len = w as usize * h as usize * 4;
                let mut fds = Vec::new();
                maps.clear();
                for i in 0..POOL {
                    let fd = shm::create(&format!("fake-tab-{i}"), len).expect("a buffer");
                    let mut map = shm::Mapping::new(std::os::fd::AsFd::as_fd(&fd), len, true).expect("a mapping");
                    for px in map.as_mut_slice().as_chunks_mut::<4>().0 {
                        px.copy_from_slice(&fill);
                    }
                    maps.push(map);
                    fds.push(fd);
                }
                pool += 1;
                busy = [false; POOL];
                let info = BufferInfo { width: w, height: h, stride: w * 4, format: fourcc::XRGB8888, offset: 0, modifier: 0 };
                say(&chan, ToApp::Buffers { serial: pool, kind: BufferKind::Shm, buffers: vec![info; POOL], fds });
                busy[0] = true;
                say(&chan, ToApp::Frame { pool, buffer: 0, damage: vec![Rect { x: 0, y: 0, width: w, height: h }] });
            }
            ToSession::Release { pool: p, buffer } if p == pool => {
                if let Some(b) = busy.get_mut(buffer as usize) {
                    *b = false;
                }
            }
            ToSession::Stats(on) => {
                let (w, h) = if on { (160u32, 48u32) } else { (0, 0) };
                // Premultiplied white at 80 %.
                let pixels = [204u8, 204, 204, 204].repeat((w * h) as usize);
                say(&chan, ToApp::Overlay { x: 8, y: 8, width: w, height: h, pixels });
            }
            ToSession::Scaling(s) => say(&chan, ToApp::Scaling(s)),
            ToSession::Disconnect => {
                status(Status::Ended { ok: true, message: String::new() });
                break;
            }
            _ => {}
        }
    }
    log("ended");
}
