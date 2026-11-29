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

fn parse_size(s: &str) -> (u32, u32) {
    let (w, h) = s.trim().split_once('x').expect("size must be WxH");
    (w.parse().expect("width"), h.parse().expect("height"))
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
    let mut monitors_arg: Option<Vec<(u32, u32)>> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            // Virtual monitors left to right, e.g. --monitors 2560x1440,1920x1080
            "--monitors" => {
                let s = args.next().expect("--monitors WxH[,WxH...]");
                monitors_arg = Some(s.split(',').map(parse_size).collect());
            }
            "--accept-cert" => accept_cert = true,
            "--seconds" => seconds = args.next().and_then(|s| s.parse().ok()).expect("--seconds N"),
            "--out" => out = args.next().expect("--out FILE"),
            "--size" => size = Some(parse_size(&args.next().expect("--size WxH"))),
            _ => target = Some(a),
        }
    }
    let target = target.expect("usage: connect host[:port] | file.rdp [--accept-cert] [--seconds N] [--out F]");

    eprintln!("FreeRDP {}", freerdp::version());
    let mut settings = Settings::new().unwrap();
    settings.apply_client_defaults().unwrap();
    let mut display = rdpfile::RdpConfig::default().display;
    if target.ends_with(".rdp") {
        let file = rdpfile::RdpFile::read(&target).expect("read .rdp file");
        settings.apply_rdp_file(&file).expect("apply .rdp file");
        display = file.config().display;
    } else {
        let addr = rdpfile::Address::parse(&target, 3389).expect("bad address");
        settings.set_server(&addr.host, addr.port).unwrap();
    }
    use freerdp::sys::{FreeRDP_Settings_Keys_Bool as B, FreeRDP_Settings_Keys_UInt32 as U};
    // No window here, so smart sizing doesn't apply. The monitor layout is virtual.
    for k in [B::FreeRDP_UseMultimon, B::FreeRDP_ForceMultimon, B::FreeRDP_SpanMonitors, B::FreeRDP_SmartSizing] {
        settings.set_bool(k, false).unwrap();
    }
    let file_size = (settings.get_u32(U::FreeRDP_DesktopWidth), settings.get_u32(U::FreeRDP_DesktopHeight));
    let one = size.unwrap_or(if file_size.0 > 0 && file_size.1 > 0 { file_size } else { (1920, 1080) });

    // Virtual monitors: --monitors, or for a `use multimon` file one monitor per
    // selectedmonitors entry (two if none are listed), each at the file's desktop size.
    let monitors = monitors_arg.unwrap_or_else(|| {
        if display.use_multimon && size.is_none() {
            vec![one; display.selected_monitors.len().max(2)]
        } else {
            vec![one]
        }
    });
    if monitors.len() > 1 {
        // IDs follow selectedmonitors (the first listed one is primary, as in mstsc).
        let ids: Vec<u32> = if display.selected_monitors.len() == monitors.len() {
            display.selected_monitors.clone()
        } else {
            (0..monitors.len() as u32).collect()
        };
        let mut x = 0;
        let outputs: Vec<layout::Output> = monitors
            .iter()
            .zip(&ids)
            .map(|(&(w, h), &id)| {
                let o = layout::Output {
                    id,
                    name: format!("virtual-{id}"),
                    logical_x: x,
                    logical_y: 0,
                    logical_width: w as i32,
                    logical_height: h as i32,
                    pixel_width: w as i32,
                    pixel_height: h as i32,
                    scale: 1.0,
                    physical_width_mm: 0,
                    physical_height_mm: 0,
                    orientation: layout::Orientation::Landscape,
                };
                x += w as i32;
                o
            })
            .collect();
        let mode = if display.span {
            layout::Mode::Span { selected: ids.clone() }
        } else {
            layout::Mode::Multimon { selected: ids.clone() }
        };
        let l = layout::build(&outputs, ids[0], &mode).expect("monitor layout");
        for m in &l.monitors {
            eprintln!(
                "monitor {}: {}x{} at ({},{}){}",
                m.output_id,
                m.width(),
                m.height(),
                m.left,
                m.top,
                if m.primary { " primary" } else { "" }
            );
        }
        settings.set_layout(&l).expect("apply monitor layout");
    } else {
        settings.set_u32(U::FreeRDP_DesktopWidth, one.0).unwrap();
        settings.set_u32(U::FreeRDP_DesktopHeight, one.1).unwrap();
    }
    eprintln!(
        "connecting to {} with a {}x{} desktop",
        settings.server_hostname().unwrap_or_default(),
        settings.get_u32(U::FreeRDP_DesktopWidth),
        settings.get_u32(U::FreeRDP_DesktopHeight)
    );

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
