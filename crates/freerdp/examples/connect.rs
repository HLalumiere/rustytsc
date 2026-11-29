//! Headless connection test: connect, wait, save the desktop as a PPM image, disconnect.
//!
//! ```sh
//! MSTSC_USER='CORP\alice' MSTSC_PASSWORD=... \
//!   scripts/cargo.sh run -p freerdp --example connect -- host[:port] | file.rdp \
//!   [--accept-cert] [--seconds 8] [--out desktop.ppm] [--size 1920x1080]
//! ```
//! The password comes only from the environment, so it never lands in shell history or `ps`.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use freerdp::{
    AuthRequest, CertificateDecision, CertificateInfo, Credentials, DisconnectReason, Frame, Handler,
    Session, Settings,
};

enum Msg {
    Connected,
    Frame { width: u32, height: u32, bgra: Vec<u8> },
    Done(DisconnectReason),
}

struct Headless {
    tx: mpsc::Sender<Msg>,
    accept_cert: bool,
    asked: bool,
}

impl Handler for Headless {
    fn authenticate(&mut self, req: &AuthRequest) -> Option<Credentials> {
        eprintln!("auth requested: {:?} (user {:?})", req.reason, req.username);
        if self.asked {
            eprintln!("credentials were rejected");
            return None;
        }
        self.asked = true;
        let user = std::env::var("MSTSC_USER")
            .ok()
            .or(req.username.clone())
            .or_else(|| prompt("Username (DOMAIN\\user): ", true));
        let password = std::env::var("MSTSC_PASSWORD").ok().or_else(|| prompt("Password: ", false));
        let (domain, username) = match user.as_deref().and_then(|u| u.split_once('\\')) {
            Some((d, u)) => (Some(d.to_string()), Some(u.to_string())),
            None => (std::env::var("MSTSC_DOMAIN").ok().or(req.domain.clone()), user),
        };
        Some(Credentials { username, domain, password })
    }

    fn verify_certificate(&mut self, cert: &CertificateInfo) -> CertificateDecision {
        eprintln!(
            "certificate for {}:{}\n  subject: {}\n  issuer:  {}\n  sha256:  {}{}",
            cert.host,
            cert.port,
            cert.subject,
            cert.issuer,
            cert.fingerprint,
            if cert.changed { "\n  (CHANGED since last connection)" } else { "" }
        );
        if self.accept_cert {
            CertificateDecision::AcceptThisSession
        } else {
            eprintln!("rejected (pass --accept-cert to trust it for this run)");
            CertificateDecision::Reject
        }
    }

    fn connected(&mut self, width: u32, height: u32) {
        eprintln!("connected, desktop {width}x{height}");
        let _ = self.tx.send(Msg::Connected);
    }

    fn frame(&mut self, f: &Frame<'_>) {
        let mut bgra = Vec::with_capacity((f.width * f.height * 4) as usize);
        for row in 0..f.height as usize {
            let start = row * f.stride;
            bgra.extend_from_slice(&f.data[start..start + f.width as usize * 4]);
        }
        let _ = self.tx.send(Msg::Frame { width: f.width, height: f.height, bgra });
    }

    fn disconnected(&mut self, reason: DisconnectReason) {
        let _ = self.tx.send(Msg::Done(reason));
    }
}

/// Read a line from the controlling terminal. With `echo` false the typed text isn't shown.
fn prompt(label: &str, echo: bool) -> Option<String> {
    use std::io::{BufRead, Write};
    let tty = std::fs::OpenOptions::new().read(true).write(true).open("/dev/tty").ok()?;
    let stty = |arg: &str| {
        let _ = std::process::Command::new("stty").arg(arg).stdin(tty.try_clone().unwrap()).status();
    };
    let mut out = tty.try_clone().ok()?;
    write!(out, "{label}").ok()?;
    out.flush().ok()?;
    if !echo {
        stty("-echo");
    }
    let mut line = String::new();
    let res = std::io::BufReader::new(tty.try_clone().ok()?).read_line(&mut line);
    if !echo {
        stty("echo");
        let _ = writeln!(out);
    }
    res.ok()?;
    let line = line.trim_end_matches(['\r', '\n']).to_string();
    (!line.is_empty()).then_some(line)
}

fn write_ppm(path: &str, w: u32, h: u32, bgra: &[u8]) -> std::io::Result<()> {
    let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
    out.reserve((w * h * 3) as usize);
    for px in bgra.chunks_exact(4) {
        out.extend_from_slice(&[px[2], px[1], px[0]]);
    }
    std::fs::write(path, out)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut target = None;
    let (mut accept_cert, mut seconds, mut out, mut size) = (false, 8u64, "desktop.ppm".to_string(), None);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--accept-cert" => accept_cert = true,
            "--seconds" => seconds = args.next().and_then(|s| s.parse().ok()).expect("--seconds N"),
            "--out" => out = args.next().expect("--out FILE"),
            "--size" => {
                let s = args.next().expect("--size WxH");
                let (w, h) = s.split_once('x').expect("--size WxH");
                size = Some((w.parse::<u32>().unwrap(), h.parse::<u32>().unwrap()));
            }
            _ => target = Some(a),
        }
    }
    let target = target.expect("usage: connect host[:port] | file.rdp [--accept-cert] [--seconds N] [--out F]");

    eprintln!("FreeRDP {}", freerdp::version());
    let mut settings = Settings::new().unwrap();
    settings.apply_client_defaults().unwrap();
    if target.ends_with(".rdp") {
        let file = rdpfile::RdpFile::read(&target).expect("read .rdp file");
        settings.apply_rdp_file(&file).expect("apply .rdp file");
    } else {
        let addr = rdpfile::Address::parse(&target, 3389).expect("bad address");
        settings.set_server(&addr.host, addr.port).unwrap();
    }
    use freerdp::sys::{FreeRDP_Settings_Keys_Bool as B, FreeRDP_Settings_Keys_UInt32 as U};
    // Headless: there are no local monitors, so ignore the file's multimon/span choices.
    for k in [B::FreeRDP_UseMultimon, B::FreeRDP_ForceMultimon, B::FreeRDP_SpanMonitors, B::FreeRDP_SmartSizing] {
        settings.set_bool(k, false).unwrap();
    }
    let file_size = (settings.get_u32(U::FreeRDP_DesktopWidth), settings.get_u32(U::FreeRDP_DesktopHeight));
    let (w, h) = size.unwrap_or(if file_size.0 > 0 && file_size.1 > 0 { file_size } else { (1920, 1080) });
    settings.set_u32(U::FreeRDP_DesktopWidth, w).unwrap();
    settings.set_u32(U::FreeRDP_DesktopHeight, h).unwrap();
    eprintln!("connecting to {} at {w}x{h}", settings.server_hostname().unwrap_or_default());

    let (tx, rx) = mpsc::channel();
    let handle = Session::start(settings, Headless { tx, accept_cert, asked: false }).expect("start session");

    // The capture window starts once connected, so time spent in prompts doesn't count.
    let mut deadline: Option<Instant> = None;
    let (mut last, mut frames) = (None, 0u32);
    let reason = loop {
        let wait = match deadline {
            Some(d) => {
                let left = d.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    handle.disconnect();
                }
                left.max(Duration::from_millis(50))
            }
            None => Duration::from_millis(500),
        };
        match rx.recv_timeout(wait) {
            Ok(Msg::Connected) => deadline = Some(Instant::now() + Duration::from_secs(seconds)),
            Ok(Msg::Frame { width, height, bgra }) => {
                frames += 1;
                last = Some((width, height, bgra));
            }
            Ok(Msg::Done(r)) => break r,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break DisconnectReason::Local,
        }
    };
    handle.join();

    eprintln!("{frames} frame updates; session ended: {reason:?}");
    match last {
        Some((w, h, bgra)) => {
            write_ppm(&out, w, h, &bgra).expect("write image");
            eprintln!("saved {w}x{h} desktop to {out}");
        }
        None => {
            eprintln!("no frames received");
            std::process::exit(1);
        }
    }
}
