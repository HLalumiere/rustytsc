//! A stand-in for Proxmox VE in front of a VNC server, for the smoke scripts.
//!
//! ```text
//! cargo run -p proxmox --features testing --example standin -- PORT VNCPORT VNCPASSWORD [--break=MS] [--forget | --off]
//! ```
//! On 127.0.0.1 alone, with a certificate of its own making. Its accounts: `root@pam` and
//! `grace@pve` (whose second factor is 123456), both with the password `made-up-word`, and
//! the token `ada@pve!rt` with the secret `made-up-secret`. Its machines: 100 (try), 101
//! (off, which doesn't run) and the container 200 (box), all with the one VNC server as
//! their console. `--break`: the first console's connection breaks after so many
//! milliseconds; `--forget`: and every sign-in so far is void with it; `--off`: the machines
//! are shut down then, which ends it in good order.
//! It prints its certificate's fingerprint, and then each request.
use proxmox::testing::{Account, Ends, Machine, Standin};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    const USAGE: &str = "usage: standin PORT VNCPORT VNCPASSWORD [--break=MS] [--forget | --off]";
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [port, vnc, password, more @ ..] = &args[..] else { return Err(USAGE.into()) };
    let identity = tls::testing::Identity::self_signed("pve.test");
    let print: Vec<String> = openssl::hash::hash(openssl::hash::MessageDigest::sha256(), &identity.certificate)?.iter().map(|b| format!("{b:02x}")).collect();
    let mut s = Standin::new(identity.acceptor(), ([127, 0, 0, 1], vnc.parse()?).into(), password);
    for option in more {
        match option.strip_prefix("--break=") {
            Some(ms) => s.breaks = Some(Duration::from_millis(ms.parse()?)),
            None if option == "--forget" => s.ends = Ends::Forgotten,
            None if option == "--off" => s.ends = Ends::Off,
            None => return Err(USAGE.into()),
        }
    }
    let account = |user: &str, code: Option<&str>| Account { user: user.into(), password: "made-up-word".into(), code: code.map(Into::into) };
    s.accounts = vec![account("root@pam", None), account("grace@pve", Some("123456"))];
    s.token = Some(("ada@pve!rt".into(), "made-up-secret".into()));
    let machine = |id, name: &str, kind, running| Machine { id, name: name.into(), kind, running };
    s.machines = vec![machine(100, "try", "qemu", true), machine(101, "off", "qemu", false), machine(200, "box", "lxc", true)];
    let listener = TcpListener::bind(("127.0.0.1", port.parse::<u16>()?))?;
    println!("listening: certificate sha256:{}", print.join(":"));
    let s = Arc::new(s);
    let (seen, mut shown) = (s.clone(), 0);
    std::thread::spawn(move || loop {
        let asked = seen.asked();
        asked[shown..].iter().for_each(|a| println!("{a}"));
        shown = asked.len();
        std::thread::sleep(Duration::from_millis(50));
    });
    s.serve(listener);
    Ok(())
}
