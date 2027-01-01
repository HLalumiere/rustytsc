//! A console of Proxmox VE's (`vnc proxmox machine`): the address is the Proxmox server's,
//! and the way to the machine's VNC leads through its API ([`::proxmox`]).
//!
//! The account is asked for, remembered and held as any server's ([`SignIn`]), under the
//! Proxmox server's name and port: one saved password does for all its machines. The VNC
//! server behind it wants a password too, which Proxmox makes for each connection and
//! nobody sees.
//!
//! This runs where a way to a server is made: on the thread of its own that the crate has
//! for it, once for the first connection and once for each that brings the session back.

use std::net::TcpStream;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use proxmox::{Client, Factor, SignedIn};
use rdpfile::RdpFile;
use remote::{Credentials, Tunnel};
use zeroize::Zeroizing;

use crate::signin::SignIn;
use crate::{keyring, prompt, tunnel};

/// The machine `file` names, by its number or its name.
pub fn machine(file: &RdpFile) -> Option<String> {
    rdpfile::catalog::proxmox_machine(file).map(str::to_string)
}

/// The way to the API: the network's, or an SSH tunnel's; and who judges what is there.
struct There {
    host: String,
    port: u16,
    tunnel: Option<Arc<tunnel::Ssh>>,
    sign_in: SignIn,
}

impl proxmox::Way for There {
    type Lost = rfb::Error;

    fn dial(&mut self) -> rfb::Result<TcpStream> {
        let Some(tunnel) = &self.tunnel else {
            let stream = rfb::dial(&self.host, self.port, super::CONNECT_TIMEOUT)?;
            // (The console's VNC server has nothing to ask it with whether it is still
            // there: the kernel watches.)
            let _ = rfb::watch(&stream, rfb::Keepalive::default());
            return Ok(stream);
        };
        let socket = tunnel.socket(self.port).map_err(super::no_tunnel)?;
        // (Only read, written and polled, as any socket is.)
        Ok(OwnedFd::from(std::os::unix::net::UnixStream::connect(socket)?).into())
    }

    fn certificate(&mut self, certificate: &tls::Certificate) -> bool {
        self.sign_in.certificate(certificate)
    }
}

/// What the session's side must know of the console that is open.
#[derive(Clone)]
pub struct Open {
    /// Its VNC server's password, until that was given.
    password: Arc<Mutex<Option<Zeroizing<String>>>>,
    /// Its connection broke (the last one's).
    broke: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    /// The account's password in the keyring, for as long as the session lasts.
    held: Arc<Mutex<Option<keyring::Held>>>,
    /// The session has ended.
    over: Arc<AtomicBool>,
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Open {
    /// What its VNC server is given.
    pub fn credentials(&self) -> Option<Credentials> {
        let mut password = locked(&self.password).take()?;
        Some(Credentials { username: None, domain: None, password: Some(std::mem::take(&mut *password)) })
    }

    /// The stream's end was the connection's, and not the console's.
    pub fn broke(&self) -> bool {
        locked(&self.broke).as_ref().is_some_and(|b| b.load(Ordering::SeqCst))
    }

    /// The session has ended: the keyring holds nothing for it any more.
    pub fn ended(&self) {
        // (A sign-in may be under way on its own thread, which looks at this once it has
        // held its password: one of the two lets go of it.)
        self.over.store(true, Ordering::SeqCst);
        *locked(&self.held) = None;
    }
}

/// The way to one machine's console.
pub struct Proxmox {
    client: Client<There>,
    machine: String,
    open: Open,
    /// A connection was made before.
    back: bool,
}

/// What a second factor's question says.
fn code_text(factors: &[Factor]) -> String {
    let kinds: Vec<&str> = factors
        .iter()
        .map(|f| match f {
            Factor::Totp => "the code your authenticator app shows",
            Factor::Yubico => "the one-time password of your YubiKey (touch it)",
            Factor::Recovery => "a recovery code",
        })
        .collect();
    format!("Type {}.", kinds.join(", or "))
}

fn never(why: String) -> rfb::Error {
    rfb::Error::NoWay { why, passing: false }
}

impl Proxmox {
    /// To `machine` of the Proxmox server that `sign_in` is for.
    pub fn new(sign_in: SignIn, tunnel: Option<Arc<tunnel::Ssh>>, machine: String) -> Self {
        let open = Open { password: Arc::default(), broke: Arc::default(), held: sign_in.held.clone(), over: Arc::default() };
        let (host, port) = (sign_in.host.clone(), sign_in.port);
        Self { client: Client::new(&host, port, There { host: host.clone(), port, tunnel, sign_in }), machine, open, back: false }
    }

    pub fn open(&self) -> Open {
        self.open.clone()
    }

    /// The server as people know it.
    fn place(&mut self) -> String {
        prompt::clean(&self.client.way().sign_in.place(), false)
    }

    /// A stream that speaks the machine's VNC.
    pub fn connect(&mut self) -> rfb::Result<TcpStream> {
        // (A session brought back signs in with what was typed for it, if it must at all.)
        if std::mem::replace(&mut self.back, true) {
            self.client.way().sign_in.anew();
        }
        let mut stale = self.client.signed_in();
        loop {
            if !self.client.signed_in() {
                self.sign_in()?;
            }
            match self.client.console(&self.machine) {
                Ok(console) => {
                    eprintln!("proxmox: the console of {}", prompt::clean(&console.machine, false));
                    *locked(&self.open.password) = Some(console.password);
                    *locked(&self.open.broke) = Some(console.broke);
                    return Ok(OwnedFd::from(console.stream).into());
                }
                // A sign-in lasts two hours.
                Err(proxmox::Error::SignedOut) if std::mem::take(&mut stale) => eprintln!("proxmox: the sign-in has run out; signing in again"),
                Err(e) => return Err(self.lost(e)),
            }
        }
    }

    /// Sign in, asking as often as any server is.
    fn sign_in(&mut self) -> rfb::Result<()> {
        loop {
            self.client.way().sign_in.reached();
            // Who it is, before anyone types a password.
            if let Err(e) = self.client.reach().map(drop) {
                return Err(self.lost(e));
            }
            let place = self.place();
            let sign_in = &mut self.client.way().sign_in;
            let Some(given) = sign_in.credentials(true) else {
                return Err(sign_in.why.take().map_or(rfb::Error::Cancelled, never));
            };
            let user = given.username.clone().unwrap_or_default();
            let password = given.password.as_deref().unwrap_or_default();
            let signed = self.client.sign_in(&user, password, &mut |factors, again| prompt::code(&place, &code_text(factors), again));
            match signed.map_err(|e| self.lost(e))? {
                SignedIn::Yes => {
                    eprintln!("proxmox: signed in to {place} as {}", prompt::clean(&proxmox::with_realm(&user), false));
                    self.client.way().sign_in.signed_in();
                    if self.open.over.load(Ordering::SeqCst) {
                        self.open.ended();
                        return Err(rfb::Error::Cancelled);
                    }
                    return Ok(());
                }
                SignedIn::GivenUp => return Err(rfb::Error::Cancelled),
                SignedIn::No(why) => {
                    let again = self.client.way().sign_in.again();
                    let why = prompt::clean(&why, false);
                    eprintln!("proxmox: {place} didn't accept the sign-in ({why}){}", if again { "; asking again" } else { "" });
                    if !again {
                        return Err(never(format!("Proxmox didn't accept the sign-in ({why})")));
                    }
                }
            }
        }
    }

    /// The crate's error in the session's terms.
    fn lost(&mut self, e: proxmox::Error<rfb::Error>) -> rfb::Error {
        let why = |w: &str| format!("Proxmox: {}", prompt::clean(w, false));
        match e {
            proxmox::Error::Way(e) => e,
            proxmox::Error::Certificate => self.client.way().sign_in.why.take().map_or(rfb::Error::Cancelled, never),
            proxmox::Error::SignedOut => never(why("the account may not do this")),
            proxmox::Error::Refused(w) => never(why(&w)),
            // (What the SSH computer couldn't reach, it says itself.)
            proxmox::Error::Failed(w) => {
                let tunnel = self.client.way().tunnel.as_ref().and_then(|t| t.trouble(true));
                rfb::Error::NoWay { why: tunnel.unwrap_or_else(|| why(&w)), passing: true }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_question_names_the_codes_that_are_taken() {
        assert_eq!(code_text(&[Factor::Totp]), "Type the code your authenticator app shows.");
        assert_eq!(code_text(&[Factor::Totp, Factor::Recovery]), "Type the code your authenticator app shows, or a recovery code.");
    }

    #[test]
    fn a_consoles_password_is_given_once() {
        let open = Open { password: Arc::new(Mutex::new(Some(Zeroizing::new("G!VE".into())))), broke: Arc::default(), held: Arc::default(), over: Arc::default() };
        assert_eq!(open.credentials().and_then(|c| c.password.clone()).as_deref(), Some("G!VE"));
        assert!(open.credentials().is_none() && !open.broke());
        *locked(&open.broke) = Some(Arc::new(AtomicBool::new(true)));
        assert!(open.clone().broke());
    }
}
