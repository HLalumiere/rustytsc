//! Headless connection test: connect, wait, save the desktop as a PPM image, disconnect.
//!
//! ```sh
//! RUSTYTSC_USER='CORP\alice' RUSTYTSC_PASSWORD=... \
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

/// Events forwarded from the session thread to `main`.
enum Msg {
    Connected,
    Frame { width: u32, height: u32, bgra: Vec<u8> },
    Done(DisconnectReason),
}

/// Handler that answers prompts from the terminal/environment and forwards frames.
struct Headless {
    tx: mpsc::Sender<Msg>,
    accept_cert: bool,
    asked: bool,
}

impl Handler for Headless {
    /// First request: `RUSTYTSC_USER`/`RUSTYTSC_PASSWORD`, else a tty prompt. A second request
    /// means the credentials were rejected, so cancel instead of looping.
    fn authenticate(&mut self, req: &AuthRequest) -> Option<Credentials> {
        eprintln!("auth requested: {:?} (user {:?})", req.reason, req.username);
        if self.asked {
            eprintln!("credentials were rejected");
            return None;
        }
        self.asked = true;
        let user = std::env::var("RUSTYTSC_USER")
            .ok()
            .or(req.username.clone())
            .or_else(|| prompt("Username (DOMAIN\\user): ", true).map(|u| u.to_string()));
        // Moved, not copied, out of the wiped buffer; Credentials wipes it when dropped.
        let password = std::env::var("RUSTYTSC_PASSWORD").ok().or_else(|| prompt("Password: ", false).map(|mut p| std::mem::take(&mut *p)));
        let (domain, username) = match user.as_deref().and_then(|u| u.split_once('\\')) {
            Some((d, u)) => (Some(d.to_string()), Some(u.to_string())),
            None => (std::env::var("RUSTYTSC_DOMAIN").ok().or(req.domain.clone()), user),
        };
        Some(Credentials { username, domain, password })
    }

    /// Print the certificate; accept it for this run only with `--accept-cert`. Its text
    /// comes from the server, so control characters are shown as `?`.
    fn verify_certificate(&mut self, cert: &CertificateInfo) -> CertificateDecision {
        eprintln!(
            "certificate for {}:{}\n  subject: {}\n  issuer:  {}\n  sha256:  {}{}",
            clean(&cert.host),
            cert.port,
            clean(&cert.subject),
            clean(&cert.issuer),
            clean(&cert.fingerprint),
            if cert.changed { "\n  (CHANGED since last connection)" } else { "" }
        );
        if self.accept_cert {
            CertificateDecision::AcceptThisSession
        } else {
            eprintln!("rejected (pass --accept-cert to trust it for this run)");
            CertificateDecision::Reject
        }
    }

    /// Start the capture timer in `main`.
    fn connected(&mut self, width: u32, height: u32) {
        eprintln!("connected, desktop {width}x{height}");
        let _ = self.tx.send(Msg::Connected);
    }

    /// Copy the whole frame without stride padding (simple, not fast) and send it to `main`.
    fn frame(&mut self, f: &Frame<'_>) {
        let mut bgra = Vec::with_capacity((f.width * f.height * 4) as usize);
        for row in 0..f.height as usize {
            let start = row * f.stride;
            bgra.extend_from_slice(&f.data[start..start + f.width as usize * 4]);
        }
        let _ = self.tx.send(Msg::Frame { width: f.width, height: f.height, bgra });
    }

    /// Tell `main` the session is over.
    fn disconnected(&mut self, reason: DisconnectReason) {
        let _ = self.tx.send(Msg::Done(reason));
    }
}

/// Text from the server with control characters (which start escape sequences that could
/// repaint the terminal) and bidi controls shown as `?`.
fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() || matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}') { '?' } else { c })
        .collect()
}

/// Read a line from the controlling terminal. With `echo` false the typed text isn't shown.
/// `None` without a terminal, on read errors, or for an empty answer. The answer may be
/// a password: it is read without a `BufReader` (whose buffer would be freed unwiped)
/// into a buffer that is wiped, and returned wiped on drop.
fn prompt(label: &str, echo: bool) -> Option<zeroize::Zeroizing<String>> {
    use std::io::{Read, Write};
    use zeroize::{Zeroize, Zeroizing};
    let mut tty = std::fs::OpenOptions::new().read(true).write(true).open("/dev/tty").ok()?;
    let stty = |arg: &str, tty: &std::fs::File| {
        let _ = std::process::Command::new("stty").arg(arg).stdin(tty.try_clone().unwrap()).status();
    };
    write!(tty, "{label}").ok()?;
    tty.flush().ok()?;
    if !echo {
        stty("-echo", &tty);
    }
    // In canonical mode a read returns at most one line; 4096 bytes is all a terminal's
    // line editor holds.
    let mut buf = Zeroizing::new([0u8; 4096]);
    let mut len = 0;
    let res = loop {
        match tty.read(&mut buf[len..]) {
            Ok(0) => break Ok(()),
            Ok(n) => {
                len += n;
                if buf[..len].contains(&b'\n') || len == buf.len() {
                    break Ok(());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => break Err(e),
        }
    };
    if !echo {
        stty("echo", &tty);
        let _ = writeln!(tty);
    }
    res.ok()?;
    let text = std::str::from_utf8(&buf[..len]).ok()?.trim_end_matches(['\r', '\n']);
    let mut value = Zeroizing::new(String::with_capacity(text.len()));
    value.push_str(text);
    buf.zeroize();
    (!value.is_empty()).then_some(value)
}

#[derive(Clone, Copy)]
struct VMon {
    width: u32,
    height: u32,
    scale: f64,
    /// Logical position; None = right of the previous monitor, top-aligned.
    pos: Option<(i32, i32)>,
}

/// `WxH[@scale][+X+Y]` (X/Y may be negative: `+-1920+0`).
fn parse_vmon(s: &str) -> VMon {
    let (head, pos) = match s.split_once('+') {
        Some((h, rest)) => {
            let (x, y) = rest.split_once('+').expect("position must be +X+Y");
            (h, Some((x.parse().expect("X"), y.parse().expect("Y"))))
        }
        None => (s, None),
    };
    let (size, scale) = match head.split_once('@') {
        Some((sz, sc)) => (sz, sc.parse().expect("scale")),
        None => (head, 1.0),
    };
    let (width, height) = parse_size(size);
    VMon { width, height, scale, pos }
}

/// Parse `WxH`. Panics with a usage message on bad input (this is a CLI tool).
fn parse_size(s: &str) -> (u32, u32) {
    let (w, h) = s.trim().split_once('x').expect("size must be WxH");
    (w.parse().expect("width"), h.parse().expect("height"))
}

/// Write tightly packed BGRA pixels (`w*h*4` bytes) as a binary PPM (P6, RGB).
fn write_ppm(path: &str, w: u32, h: u32, bgra: &[u8]) -> std::io::Result<()> {
    let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
    out.reserve((w * h * 3) as usize);
    for px in bgra.as_chunks::<4>().0 {
        out.extend_from_slice(&[px[2], px[1], px[0]]);
    }
    std::fs::write(path, out)
}

/// Parse arguments, connect, capture for `--seconds` after connecting, save the last
/// frame. Exits with status 1 if no frame arrived.
fn main() {
    let mut args = std::env::args().skip(1);
    let mut target = None;
    let (mut accept_cert, mut seconds, mut out, mut size) = (false, 8u64, "desktop.ppm".to_string(), None);
    let mut trusted_file = false;
    let mut monitors_arg: Option<Vec<VMon>> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            // Virtual monitors: WxH[@scale][+X+Y] with X/Y in logical coordinates, e.g.
            // --monitors 2560x1440,1920x1080@1.25+2560+576   (second one bottom-aligned)
            "--monitors" => {
                let s = args.next().expect("--monitors WxH[@S][+X+Y],...");
                monitors_arg = Some(s.split(',').map(parse_vmon).collect());
            }
            "--accept-cert" => accept_cert = true,
            // Apply the file's redirections as written (only for files you made yourself).
            "--trusted-file" => trusted_file = true,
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
        eprintln!("{}", rdpfile::trust::assess(&file));
        let trust = if trusted_file {
            freerdp::FileTrust::Trusted
        } else {
            eprintln!("untrusted file: redirections off (pass --trusted-file to apply them)");
            freerdp::FileTrust::Untrusted { allow: &[] }
        };
        settings.apply_rdp_file(&file, trust).expect("apply .rdp file");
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
    let explicit = monitors_arg.is_some();
    let monitors = monitors_arg.unwrap_or_else(|| {
        let n = if display.use_multimon && size.is_none() { display.selected_monitors.len().max(2) } else { 1 };
        vec![VMon { width: one.0, height: one.1, scale: 1.0, pos: None }; n]
    });
    if monitors.len() > 1 || explicit {
        // IDs follow selectedmonitors (the first listed one is primary, as in mstsc).
        let ids: Vec<u32> = if display.selected_monitors.len() == monitors.len() {
            display.selected_monitors.clone()
        } else {
            (0..monitors.len() as u32).collect()
        };
        // Logical (compositor) coordinates, as Wayland would report them: size is pixels
        // divided by scale. Without +X+Y a monitor goes right of the previous one, top-aligned.
        let mut next_x = 0;
        let outputs: Vec<layout::Output> = monitors
            .iter()
            .zip(&ids)
            .map(|(m, &id)| {
                let lw = (m.width as f64 / m.scale).round() as i32;
                let lh = (m.height as f64 / m.scale).round() as i32;
                let (lx, ly) = m.pos.unwrap_or((next_x, 0));
                next_x = lx + lw;
                layout::Output {
                    id,
                    name: format!("virtual-{id}"),
                    logical_x: lx,
                    logical_y: ly,
                    logical_width: lw,
                    logical_height: lh,
                    pixel_width: m.width as i32,
                    pixel_height: m.height as i32,
                    scale: m.scale,
                    physical_width_mm: 0,
                    physical_height_mm: 0,
                    orientation: layout::Orientation::Landscape,
                }
            })
            .collect();
        for o in &outputs {
            eprintln!(
                "virtual output {}: {}x{} px @{} at logical ({},{}) size {}x{}",
                o.id, o.pixel_width, o.pixel_height, o.scale, o.logical_x, o.logical_y, o.logical_width, o.logical_height
            );
        }
        let mode = if display.span {
            layout::Mode::Span { selected: ids.clone() }
        } else {
            layout::Mode::Multimon { selected: ids.clone() }
        };
        let l = layout::build(&outputs, ids[0], &mode).expect("monitor layout");
        for m in &l.monitors {
            eprintln!(
                "RDP monitor {}: {}x{} at ({},{}) scale {}%/{}%{}",
                m.output_id,
                m.width(),
                m.height(),
                m.left,
                m.top,
                m.desktop_scale_factor,
                m.device_scale_factor,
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
