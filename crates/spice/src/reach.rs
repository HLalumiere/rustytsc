//! A server is reached once before the library connects: whether its port speaks TLS,
//! and what certificate it shows there.
//!
//! The library judges certificates itself and only says yes or no; ours are the user's to
//! judge where they don't verify. So the handshake is made here first, with nothing sent
//! after it, and the library is then held to the public key it found ([`crate::Session`]).

use std::cell::Cell;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::rc::Rc;
use std::time::Duration;

use tls::Certificate;

/// What a server's port speaks.
#[derive(Debug, PartialEq, Eq)]
pub enum Reached {
    /// Something, and not TLS.
    Plain,
    Tls {
        /// The certificate, when it doesn't verify.
        doubtful: Option<Certificate>,
        /// Its public key, DER.
        public_key: Vec<u8>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Unreached {
    /// Nobody there, and why.
    Connect(String),
    /// It took the connection and said nothing.
    Silent,
    /// It speaks TLS, and there is no agreeing with it.
    Tls(String),
}

/// A stream that remembers the first byte it read.
struct Heard {
    stream: TcpStream,
    first: Rc<Cell<Option<u8>>>,
}

impl Read for Heard {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.stream.read(buf)?;
        if n > 0 && self.first.get().is_none() {
            self.first.set(Some(buf[0]));
        }
        Ok(n)
    }
}

impl Write for Heard {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// What a TLS server answers with: a handshake's record, or an alert's.
const TLS_RECORDS: [u8; 2] = [0x16, 0x15];

pub fn reach(host: &str, port: u16, patience: Duration) -> Result<Reached, Unreached> {
    let failed = |e: io::Error| Unreached::Connect(e.to_string());
    let mut last = Unreached::Connect("the name has no address".into());
    for address in (host, port).to_socket_addrs().map_err(failed)? {
        match TcpStream::connect_timeout(&address, patience) {
            Ok(stream) => return speaks(stream, host, patience),
            Err(e) => last = failed(e),
        }
    }
    Err(last)
}

fn speaks(stream: TcpStream, host: &str, patience: Duration) -> Result<Reached, Unreached> {
    let limits = stream.set_read_timeout(Some(patience)).and_then(|()| stream.set_write_timeout(Some(patience)));
    limits.map_err(|e| Unreached::Connect(e.to_string()))?;
    let first = Rc::new(Cell::new(None));
    match tls::connect(Heard { stream, first: first.clone() }, host, &[]) {
        Ok(mut met) => {
            let _ = met.stream.shutdown();
            Ok(Reached::Tls { doubtful: met.doubtful, public_key: met.public_key })
        }
        Err(tls::Error::Silent) => Err(Unreached::Silent),
        Err(tls::Error::Failed(why)) if first.get().is_some_and(|b| TLS_RECORDS.contains(&b)) => Err(Unreached::Tls(why)),
        // (A SPICE port without TLS answers that this was no SPICE, or hangs up. What
        // else it may be, the library finds out.)
        Err(tls::Error::Failed(_)) => Ok(Reached::Plain),
    }
}
