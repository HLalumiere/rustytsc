//! The way to the remote computer through a tunnel ([`remote::Tunnel`]).
//!
//! FreeRDP makes every TCP connection of a session by one callback (`TCPConnect`): to the
//! computer, to the gateway or proxy before it, and to the computer a server sends the
//! session on to. Ours asks the tunnel for a socket that leads there, and has FreeRDP
//! connect to that. The settings keep the computer's own name: its certificate, the
//! credentials saved for it and Kerberos go by that, and not by the tunnel's end here.

use std::ffi::{c_char, c_int, CString};
use std::os::unix::ffi::OsStrExt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use remote::{NoTunnel, Tunnel};

use crate::ffi_util::cstr_opt;
use crate::session::{guard, state};
use crate::settings::SettingsRef;
use crate::sys;
use crate::Error;

/// How a session's connections are made.
pub(crate) struct Way {
    tunnel: Option<Arc<dyn Tunnel>>,
    /// FreeRDP's own callback, which connects.
    connect: Mutex<sys::pTCPConnect>,
    /// Why the connection being made has no way: FreeRDP tries several times for one.
    failed: Mutex<Option<NoTunnel>>,
}

impl Way {
    pub fn new(tunnel: Option<Arc<dyn Tunnel>>) -> Self {
        Self { tunnel, connect: Mutex::new(None), failed: Mutex::new(None) }
    }

    /// Whether there is a tunnel.
    pub fn through(&self) -> bool {
        self.tunnel.is_some()
    }

    fn failed(&self) -> MutexGuard<'_, Option<NoTunnel>> {
        self.failed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Another connection is about to be made: what the last one failed on is over.
    pub fn begin(&self) {
        *self.failed() = None;
        if let Some(tunnel) = &self.tunnel {
            tunnel.trouble(false);
        }
    }

    /// The connection broke: where that is the tunnel's end, that is known from here on, so
    /// that the first try to connect again makes a new one.
    pub fn after_a_break(&self) {
        if let Some(tunnel) = &self.tunnel {
            tunnel.broke();
        }
    }

    /// Why no try will do any more, if so.
    pub fn refused(&self) -> Option<Error> {
        match &*self.failed() {
            Some(NoTunnel::Refused(why)) => Some(Error::NoTunnel(why.clone())),
            _ => None,
        }
    }

    /// Why the connection failed, where it is the tunnel's doing.
    pub fn why(&self) -> Option<Error> {
        let tunnel = self.tunnel.as_ref()?;
        let failed = match &*self.failed() {
            Some(NoTunnel::Refused(why) | NoTunnel::Failed(why)) => Some(why.clone()),
            _ => None,
        };
        let why = failed.or_else(|| tunnel.trouble(true)).or_else(|| tunnel.broke().then(|| "the SSH tunnel broke".to_string()))?;
        Some(Error::NoTunnel(why))
    }

    /// The socket that leads to `host`. `None`: there is no way, and why is kept.
    fn socket(&self, tunnel: &dyn Tunnel, host: &str, port: u16) -> Option<std::path::PathBuf> {
        let mut failed = self.failed();
        if failed.is_none() {
            // (It took the stream before it knew whether the computer does: FreeRDP, seeing it
            // closed, tries another protocol, which would end the same.)
            *failed = tunnel.trouble(false).map(NoTunnel::Failed);
        }
        if failed.is_some() {
            return None;
        }
        drop(failed);
        // (It may ask the user, and wait: nothing of ours is locked meanwhile.)
        match tunnel.socket_to(host, port) {
            Ok(socket) => Some(socket),
            Err(why) => {
                *self.failed() = Some(why);
                None
            }
        }
    }
}

/// Have `ctx` connect by [`Way`]. False if that can't be: it must not connect then.
///
/// # Safety
/// `ctx` must be a fresh context whose state is set.
pub(crate) unsafe fn install(ctx: *mut sys::rdpContext) -> bool {
    let way = &state(ctx).way;
    if !way.through() {
        return true;
    }
    let theirs = sys::freerdp_get_io_callbacks(ctx);
    if theirs.is_null() {
        return false;
    }
    let mut ours = *theirs;
    *way.connect.lock().unwrap_or_else(PoisonError::into_inner) = ours.TCPConnect;
    ours.TCPConnect = Some(connect);
    sys::freerdp_set_io_callbacks(ctx, &ours) != 0
}

/// FreeRDP's `TCPConnect` (session thread): the socket it is to use, or -1.
unsafe extern "C" fn connect(ctx: *mut sys::rdpContext, settings: *mut sys::rdpSettings, host: *const c_char, port: c_int, timeout: u32) -> c_int {
    guard(-1, || {
        let st = state(ctx);
        let next = *st.way.connect.lock().unwrap_or_else(PoisonError::into_inner);
        let (Some(next), Some(tunnel), Some(host), Ok(port)) = (next, &st.way.tunnel, cstr_opt(host), u16::try_from(port)) else { return -1 };
        let socket = st.way.socket(tunnel.as_ref(), &host, port);
        if matches!(&*st.way.failed(), Some(NoTunnel::Cancelled)) {
            st.request_disconnect();
        }
        // (A path is a socket's to it.)
        match socket.and_then(|s| CString::new(s.as_os_str().as_bytes()).ok()) {
            Some(path) => next(ctx, settings, path.as_ptr(), port.into(), timeout),
            None => -1,
        }
    })
}

/// A server sends the session on by names and addresses, and FreeRDP takes a name only if it
/// is known here. Where it named no address, that left the computer we came from: take the
/// name, which the tunnel's end may know. To be called with the redirection's settings.
pub(crate) fn take_the_name(s: &mut SettingsRef) -> Result<(), Error> {
    use sys::FreeRDP_Settings_Keys_String as S;
    use sys::FreeRDP_Settings_Keys_UInt32 as U;
    let flags = s.get_u32(U::FreeRDP_RedirectionFlags);
    if flags & (sys::LB_LOAD_BALANCE_INFO | sys::LB_TARGET_NET_ADDRESS) != 0 {
        return Ok(());
    }
    let named = [(sys::LB_TARGET_FQDN, S::FreeRDP_RedirectionTargetFQDN), (sys::LB_TARGET_NETBIOS_NAME, S::FreeRDP_RedirectionTargetNetBiosName)];
    match named.into_iter().find_map(|(flag, key)| s.get_string(key).filter(|n| flags & flag != 0 && !n.is_empty())) {
        Some(name) => s.set_string(S::FreeRDP_ServerHostname, Some(&name)),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::tests::{settings_for, Recorder};
    use crate::{DisconnectReason, Session, Settings};
    use std::io::Read;
    use std::path::PathBuf;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    /// Leads everywhere to one socket, or gives its answers in turn.
    #[derive(Debug, Default)]
    struct Fake {
        socket: PathBuf,
        no: Mutex<Vec<NoTunnel>>,
        trouble: Mutex<Option<String>>,
        asked: Mutex<Vec<(String, u16)>>,
    }

    impl Tunnel for Fake {
        fn socket(&self, _: u16) -> Result<PathBuf, NoTunnel> {
            unreachable!("RDP names the computer")
        }
        fn socket_to(&self, host: &str, port: u16) -> Result<PathBuf, NoTunnel> {
            self.asked.lock().unwrap().push((host.into(), port));
            self.no.lock().unwrap().pop().map_or_else(|| Ok(self.socket.clone()), Err)
        }
        fn trouble(&self, _: bool) -> Option<String> {
            self.trouble.lock().unwrap().take()
        }
        fn broke(&self) -> bool {
            false
        }
    }

    fn ended(tunnel: &Arc<Fake>, settings: Settings) -> DisconnectReason {
        let (tx, rx) = channel();
        let h = Session::start_through(settings, Some(tunnel.clone()), Recorder(tx)).unwrap();
        let reason = rx.recv_timeout(Duration::from_secs(20)).expect("no disconnect callback");
        h.join();
        reason
    }

    #[test]
    fn it_connects_to_the_tunnels_socket_by_the_computers_own_name() {
        let dir = std::env::temp_dir().join(format!("rt-way-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("s");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let first = std::thread::spawn(move || {
            let mut byte = [0];
            listener.accept().unwrap().0.read_exact(&mut byte).unwrap();
            byte[0]
        });
        // A name that nothing here can look up.
        let tunnel = Arc::new(Fake { socket, ..Fake::default() });
        let reason = ended(&tunnel, settings_for("pc.way.invalid", 3390));
        assert_eq!(first.join().unwrap(), 3, "a TPKT, RDP's first byte");
        assert_eq!(tunnel.asked.lock().unwrap()[0], ("pc.way.invalid".into(), 3390));
        assert!(matches!(reason, DisconnectReason::Error(Error::FreeRdp { .. })), "{reason:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn without_a_tunnel_nothing_is_connected_to_and_it_is_said_why() {
        // (Were it to connect by itself, this listener would hear of it.)
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        for (no, ends) in [
            (NoTunnel::Refused("wrong key".into()), DisconnectReason::Error(Error::NoTunnel("wrong key".into()))),
            (NoTunnel::Failed("no route".into()), DisconnectReason::Error(Error::NoTunnel("no route".into()))),
            (NoTunnel::Cancelled, DisconnectReason::Local),
        ] {
            let tunnel = Arc::new(Fake { no: Mutex::new(vec![no]), ..Fake::default() });
            assert_eq!(ended(&tunnel, settings_for("127.0.0.1", port)), ends);
            assert_eq!(tunnel.asked.lock().unwrap().len(), 1, "asked for once in a connection");
        }
        assert!(listener.accept().is_err());
    }

    #[test]
    fn a_computer_the_tunnels_end_cant_reach_is_asked_for_once() {
        let way = Way::new(None);
        let fake = Fake { socket: "/s".into(), trouble: Mutex::new(Some("Connection refused".into())), ..Fake::default() };
        assert_eq!(way.socket(&fake, "pc", 3389), None, "the stream before was closed for that");
        assert_eq!(way.socket(&fake, "pc", 3389), None);
        assert_eq!(*way.failed(), Some(NoTunnel::Failed("Connection refused".into())));
        way.begin();
        assert_eq!(way.socket(&fake, "pc", 3389), Some("/s".into()));
        assert!(way.refused().is_none());
    }

    #[test]
    fn a_name_is_taken_only_where_no_address_came() {
        use sys::FreeRDP_Settings_Keys_String as S;
        use sys::FreeRDP_Settings_Keys_UInt32 as U;
        let to = |flags: u32| {
            let mut s = settings_for("farm.example", 3389);
            s.set_u32(U::FreeRDP_RedirectionFlags, flags).unwrap();
            s.set_string(S::FreeRDP_RedirectionTargetFQDN, Some("host7.example")).unwrap();
            s.set_string(S::FreeRDP_RedirectionTargetNetBiosName, Some("HOST7")).unwrap();
            take_the_name(&mut s).unwrap();
            s.server_hostname().unwrap()
        };
        assert_eq!(to(0), "farm.example");
        assert_eq!(to(sys::LB_TARGET_FQDN | sys::LB_TARGET_NETBIOS_NAME), "host7.example");
        assert_eq!(to(sys::LB_TARGET_NETBIOS_NAME), "HOST7");
        // FreeRDP took the address, or goes back to the broker.
        assert_eq!(to(sys::LB_TARGET_FQDN | sys::LB_TARGET_NET_ADDRESS), "farm.example");
        assert_eq!(to(sys::LB_TARGET_FQDN | sys::LB_LOAD_BALANCE_INFO), "farm.example");
    }
}
