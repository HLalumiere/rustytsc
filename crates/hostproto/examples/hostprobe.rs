//! A test host without GTK (PLAN.md "The app" §7, layer 2): starts `rustytsc-session
//! --host-fd` like the app would, gives it a tab size, releases every buffer once read,
//! changes the size halfway, and reports what came: frames, damage, the pools, and how
//! much of the last picture isn't black. No window, no screenshot.
//!
//! ```text
//! hostprobe SESSION SECONDS WIDTHxHEIGHT[,WIDTHxHEIGHT] [--ppm FILE] [--pointer X,Y]
//!           [--keys CODE:KEYSYM,...] -- SESSION-ARGS...
//! ```
//!
//! `--pointer`: where the pointer goes once a picture came, in the tab (10,10 without).
//! `--keys`: keys typed a second after that, each pressed and released: its evdev code
//! and what it types as an X keysym (decimal or 0x hex), as the app's tab sends them.

use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::{Duration, Instant};

use hostproto::{shm, Channel, Locks, ToApp, ToSession};

fn number(s: &str) -> u32 {
    match s.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16).expect("a hex number"),
        None => s.parse().expect("a number"),
    }
}

fn size(s: &str) -> (u32, u32) {
    let (w, h) = s.split_once('x').expect("WIDTHxHEIGHT");
    (w.parse().expect("width"), h.parse().expect("height"))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let split = args.iter().position(|a| a == "--").expect("-- before the session's arguments");
    let (ours, theirs) = args.split_at(split);
    let theirs = &theirs[1..];
    let session = &ours[0];
    let seconds: u64 = ours[1].parse().expect("seconds");
    let sizes: Vec<(u32, u32)> = ours[2].split(',').map(size).collect();
    let option = |name: &str| ours.iter().position(|a| a == name).map(|i| ours[i + 1].clone());
    let ppm = option("--ppm");
    let pointer = option("--pointer").map_or((10.0, 10.0), |p| {
        let (x, y) = p.split_once(',').expect("X,Y");
        (x.parse().expect("x"), y.parse().expect("y"))
    });
    let keys: Vec<(u32, u32)> = option("--keys").map_or(Vec::new(), |k| {
        k.split(',').map(|k| k.split_once(':').expect("CODE:KEYSYM")).map(|(code, keysym)| (number(code), number(keysym))).collect()
    });
    let mut keys_at: Option<Instant> = None;

    let (mut app, child_end) = Channel::pair().expect("socket pair");
    let fd = child_end.as_raw_fd();
    let mut cmd = Command::new(session);
    cmd.args(theirs).arg(format!("{}={fd}", hostproto::OPTION));
    // SAFETY: only fcntl between fork and exec: the child keeps its end open.
    unsafe {
        cmd.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().expect("start the session");
    drop(child_end);

    let start = Instant::now();
    let deadline = start + Duration::from_secs(seconds);
    let mut sent_size = 0;
    app.send(&ToSession::Size { width: sizes[0].0, height: sizes[0].1, scale: 1.0 }).expect("send size");
    println!("{:7.3} sent size {}x{}", 0.0, sizes[0].0, sizes[0].1);
    let mut maps: Vec<(u32, shm::Mapping, (u32, u32), usize)> = Vec::new();
    let mut pool = 0;
    let (mut frames, mut damaged, mut first_frame) = (0u64, 0u64, None);
    let mut last: Option<(Vec<u8>, (u32, u32), usize)> = None;
    let mut pointer_sent = false;
    while Instant::now() < deadline {
        // A second size halfway through.
        if sizes.len() > 1 && sent_size == 0 && start.elapsed() > Duration::from_secs(seconds / 2) {
            sent_size = 1;
            app.send(&ToSession::Size { width: sizes[1].0, height: sizes[1].1, scale: 1.0 }).expect("send size");
            println!("{:7.3} sent size {}x{}", start.elapsed().as_secs_f64(), sizes[1].0, sizes[1].1);
        }
        if !pointer_sent && frames > 0 {
            pointer_sent = true;
            app.send(&ToSession::Pointer { x: pointer.0, y: pointer.1 }).expect("send pointer");
            keys_at = (!keys.is_empty()).then(|| Instant::now() + Duration::from_secs(1));
        }
        if keys_at.is_some_and(|at| Instant::now() >= at) {
            keys_at = None;
            // As the app's tab does: the keyboard comes to the view, then the keys.
            app.send(&ToSession::Focus { focused: true, keys: Vec::new(), locks: Locks::default() }).expect("send focus");
            for &(code, keysym) in &keys {
                app.send(&ToSession::Key { code, pressed: true, keysym }).expect("send key");
                app.send(&ToSession::Key { code, pressed: false, keysym: 0 }).expect("send key");
            }
            println!("{:7.3} sent {} key(s)", start.elapsed().as_secs_f64(), keys.len());
        }
        let mut p = libc::pollfd { fd: app.socket().as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid pollfd.
        if unsafe { libc::poll(&mut p, 1, 200) } <= 0 {
            if let Ok(Some(status)) = child.try_wait() {
                println!("session ended early: {status}");
                break;
            }
            continue;
        }
        match app.fill() {
            Ok(true) => {}
            Ok(false) => {
                println!("{:7.3} the session closed the socket", start.elapsed().as_secs_f64());
                break;
            }
            Err(e) => panic!("{e}"),
        }
        while let Some(m) = app.try_next::<ToApp>().expect("a valid message") {
            let t = start.elapsed().as_secs_f64();
            match m {
                ToApp::Buffers { serial, buffers, fds, kind } => {
                    maps.clear();
                    pool = serial;
                    for (b, fd) in buffers.iter().zip(&fds) {
                        let len = b.stride as usize * b.height as usize;
                        maps.push((serial, shm::Mapping::new(fd.as_fd(), len, false).expect("map"), (b.width, b.height), b.stride as usize));
                    }
                    println!("{t:7.3} pool {serial}: {} {kind:?} buffers {}x{}", buffers.len(), buffers[0].width, buffers[0].height);
                }
                ToApp::Frame { pool: fp, buffer, damage } => {
                    frames += 1;
                    first_frame.get_or_insert(t);
                    damaged += damage.iter().map(|r| r.width as u64 * r.height as u64).sum::<u64>();
                    if fp == pool {
                        if let Some((_, map, sz, stride)) = maps.get(buffer as usize) {
                            last = Some((map.as_slice().to_vec(), *sz, *stride));
                        }
                    }
                    app.send(&ToSession::Release { pool: fp, buffer }).expect("release");
                }
                ToApp::Hello { version, dmabuf, own_window, fullscreen } => println!("{t:7.3} hello: version {version}, dmabuf {dmabuf}, own window {own_window}, full screen {fullscreen}"),
                ToApp::Title(s) => println!("{t:7.3} title: {s}"),
                ToApp::Cursor { width, height, .. } => println!("{t:7.3} cursor {width}x{height}"),
                ToApp::CursorNamed(n) => println!("{t:7.3} cursor {n}"),
                other => println!("{t:7.3} {other:?}"),
            }
        }
    }
    let _ = app.send(&ToSession::Disconnect);
    let ended = Instant::now();
    loop {
        if let Ok(Some(s)) = child.try_wait() {
            println!("session exited: {s} after the disconnect");
            break;
        }
        if ended.elapsed() > Duration::from_secs(10) {
            println!("session still running 10 s after Disconnect; killing it");
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    println!("frames: {frames}, first at {:.3} s, damaged pixels in all: {damaged}", first_frame.unwrap_or(f64::NAN));
    if let Some((px, (w, h), stride)) = last {
        let (mut lit, mut colours) = (0u64, std::collections::HashSet::new());
        for y in 0..h as usize {
            for x in 0..w as usize {
                let p = &px[y * stride + x * 4..][..3];
                if p.iter().any(|c| *c > 16) {
                    lit += 1;
                }
                if colours.len() < 10_000 {
                    colours.insert([p[0], p[1], p[2]]);
                }
            }
        }
        println!("last picture {w}x{h}: {:.1} % not black, {} colours{}", 100.0 * lit as f64 / (w as f64 * h as f64), colours.len(), if colours.len() >= 10_000 { "+" } else { "" });
        if let Some(path) = ppm {
            let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
            for y in 0..h as usize {
                for x in 0..w as usize {
                    let p = &px[y * stride + x * 4..][..3];
                    out.extend_from_slice(&[p[2], p[1], p[0]]);
                }
            }
            std::fs::write(&path, out).expect("write the picture");
            println!("written: {path}");
        }
    } else {
        println!("no picture came");
    }
}
