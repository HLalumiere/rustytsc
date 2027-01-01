//! HTTP/1.1 as its client, as much of it as the API needs: a request, and its whole answer.
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use openssl::ssl::SslStream;
use zeroize::Zeroizing;

/// The most an answer's head, and its body, may take; and the body of a list. (A cluster of ten
/// thousand machines lists them in some 5 MB. Read as JSON it may take many times as much.)
const MAX_HEAD: usize = 32 * 1024;
const MAX_BODY: usize = 1024 * 1024;
pub const MAX_LIST: usize = 16 * 1024 * 1024;

/// How many answers that only say "wait" (HTTP's 1xx) may come before the one.
const INTERIM: usize = 8;

/// How long the server may take for one answer. (A console takes up to ten seconds to start.)
pub const PATIENCE: Duration = Duration::from_secs(30);

/// How long a stream is used again after its last answer: the server closes one that is
/// quiet for some five seconds, and a request sent as it does is lost.
const FRESH: Duration = Duration::from_secs(3);

/// A stream to the server, and what came on it beyond the last answer.
pub struct Line {
    pub tls: SslStream<TcpStream>,
    pub rest: Vec<u8>,
    used: Instant,
}

/// An answer.
#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    /// What the status line says after the number: Proxmox puts its error there.
    pub reason: String,
    headers: Vec<(String, String)>,
    pub body: Zeroizing<Vec<u8>>,
}

impl Answer {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    /// Whether one of `name`'s comma-separated words is `word`.
    pub fn says(&self, name: &str, word: &str) -> bool {
        self.headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name)).any(|(_, v)| v.split(',').any(|w| w.trim().eq_ignore_ascii_case(word)))
    }
}

/// What is sent: a method, a path, and headers and a form where there are any.
#[derive(Default)]
pub struct Request<'a> {
    pub path: &'a str,
    pub headers: Vec<(&'static str, Zeroizing<String>)>,
    /// A form's fields: with them it is a POST, without a GET.
    pub form: Option<Zeroizing<String>>,
    /// The answer may be a list: as long as [`MAX_LIST`].
    pub list: bool,
}

/// `s` as it may stand in a path, a query, a form or a cookie: all but letters, digits and
/// four signs as `%XX`.
pub fn escaped(s: &str) -> Zeroizing<String> {
    let mut out = Zeroizing::new(String::with_capacity(s.len() * 3));
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push('%');
            out.push(HEX[usize::from(b >> 4)] as char);
            out.push(HEX[usize::from(b & 15)] as char);
        }
    }
    out
}

/// A form's fields, encoded.
pub fn form(fields: &[(&str, &str)]) -> Zeroizing<String> {
    let mut out = Zeroizing::new(String::with_capacity(fields.iter().map(|(k, v)| k.len() + v.len() * 3 + 2).sum()));
    for (i, (key, value)) in fields.iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        out.push_str(key);
        out.push('=');
        out.push_str(&escaped(value));
    }
    out
}

fn words(e: &std::io::Error) -> String {
    match e.kind() {
        ErrorKind::WouldBlock | ErrorKind::TimedOut => format!("no answer in {} seconds", PATIENCE.as_secs()),
        ErrorKind::UnexpectedEof => "it closed the connection".into(),
        _ => e.to_string(),
    }
}

impl Line {
    /// Over `tls`, which the server has been waiting on since `since`.
    pub fn new(tls: SslStream<TcpStream>, since: Instant) -> Self {
        Self { tls, rest: Vec::new(), used: since }
    }

    /// Whether another request may go over it.
    pub fn fresh(&self) -> bool {
        self.used.elapsed() < FRESH && self.rest.is_empty()
    }

    /// Send `request` to `host` (as a Host header has it), and read the answer. Whether the
    /// stream can take another request is the second. An answer that changes protocols (101)
    /// has no body: what came after its head is in `rest`.
    pub fn ask(&mut self, host: &str, request: &Request<'_>) -> Result<(Answer, bool), String> {
        let method = if request.form.is_some() { "POST" } else { "GET" };
        // (In one buffer of its size, wiped after: it may hold a password.)
        let size = request.headers.iter().map(|(n, v)| n.len() + v.len() + 4).sum::<usize>() + request.form.as_ref().map_or(0, |f| f.len()) + request.path.len() + host.len() + 256;
        let mut out = Zeroizing::new(Vec::with_capacity(size));
        write!(out, "{method} {} HTTP/1.1\r\nHost: {host}\r\nAccept: application/json\r\n", request.path).expect("into memory");
        for (name, value) in &request.headers {
            write!(out, "{name}: {}\r\n", value.as_str()).expect("into memory");
        }
        if let Some(form) = &request.form {
            write!(out, "Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{}", form.len(), form.as_str()).expect("into memory");
        } else {
            out.extend_from_slice(b"\r\n");
        }
        self.tls.write_all(&out).and_then(|()| self.tls.flush()).map_err(|e| words(&e))?;
        let answer = read(&mut self.tls, &mut self.rest, if request.list { MAX_LIST } else { MAX_BODY });
        self.used = Instant::now();
        answer
    }
}

/// An answer from `from`, where `rest` has what came before and is left with what came after.
/// Its body is `most` bytes long at the most. Whether the stream stays open is the second.
pub fn read(from: &mut impl Read, rest: &mut Vec<u8>, most: usize) -> Result<(Answer, bool), String> {
    for _ in 0..INTERIM {
        let (answer, open) = one(from, rest, most)?;
        if answer.status == 101 || answer.status >= 200 {
            return Ok((answer, open));
        }
    }
    Err("it doesn't come to an answer".into())
}

/// The next answer, one that says "wait" too.
fn one(from: &mut impl Read, rest: &mut Vec<u8>, most: usize) -> Result<(Answer, bool), String> {
    let begun = Instant::now();
    let mut more = |rest: &mut Vec<u8>| -> Result<bool, String> {
        // (Each read has the socket's patience; an answer a byte at a time has no more.)
        if begun.elapsed() > PATIENCE {
            return Err(format!("no whole answer in {} seconds", PATIENCE.as_secs()));
        }
        let mut piece = Zeroizing::new([0u8; 16 * 1024]);
        let n = from.read(&mut piece[..]).map_err(|e| words(&e))?;
        rest.extend_from_slice(&piece[..n]);
        Ok(n > 0)
    };
    let end = loop {
        if let Some(at) = rest.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        if rest.len() > MAX_HEAD {
            return Err("it doesn't answer as a web server does".into());
        }
        if !more(rest)? {
            return Err(if rest.is_empty() { "it closed the connection" } else { "it doesn't answer as a web server does" }.into());
        }
    };
    let head = String::from_utf8_lossy(&rest[..end]).into_owned();
    rest.drain(..end + 4);
    let mut lines = head.split("\r\n");
    let (status, reason) = lines.next().and_then(status).ok_or("it doesn't answer as a web server does")?;
    let headers: Vec<(String, String)> = lines.filter_map(|l| l.split_once(':')).map(|(n, v)| (n.trim().to_string(), v.trim().to_string())).collect();
    let mut answer = Answer { status, reason, headers, body: Zeroizing::default() };
    // (None of these has a body.)
    if status < 200 {
        return Ok((answer, true));
    }
    let mut open = !answer.says("Connection", "close");
    if answer.says("Transfer-Encoding", "chunked") {
        // (Proxmox's own server never does this; one in front of it may.)
        loop {
            let size = loop {
                if let Some(at) = rest.windows(2).position(|w| w == b"\r\n") {
                    let line: Vec<u8> = rest.drain(..at + 2).collect();
                    let digits = std::str::from_utf8(&line[..at]).ok().and_then(|l| l.split(';').next()).map(str::trim);
                    break digits.and_then(|d| usize::from_str_radix(d, 16).ok()).ok_or("its answer can't be read")?;
                }
                if rest.len() > 1024 || !more(rest)? {
                    return Err("its answer can't be read".into());
                }
            };
            if size > most - answer.body.len() {
                return Err("its answer is too long".into());
            }
            while rest.len() < size + 2 {
                if !more(rest)? {
                    return Err("its answer ended early".into());
                }
            }
            answer.body.extend_from_slice(&rest[..size]);
            rest.drain(..size + 2);
            if size == 0 {
                // (No trailers were asked for: what would follow makes the stream useless.)
                return Ok((answer, open && rest.is_empty()));
            }
        }
    }
    match answer.header("Content-Length").map(|n| n.parse::<usize>()) {
        Some(Ok(size)) if size <= most => {
            while rest.len() < size {
                if !more(rest)? {
                    return Err("its answer ended early".into());
                }
            }
            answer.body.extend_from_slice(&rest[..size]);
            rest.drain(..size);
        }
        Some(Ok(_)) => return Err("its answer is too long".into()),
        Some(Err(_)) => return Err("its answer can't be read".into()),
        // As long as the stream.
        None => {
            open = false;
            loop {
                if rest.len() > most {
                    return Err("its answer is too long".into());
                }
                if !more(rest)? {
                    break;
                }
            }
            answer.body.append(rest);
        }
    }
    Ok((answer, open))
}

/// A status line's number, and what it says after it.
fn status(line: &str) -> Option<(u16, String)> {
    let rest = line.strip_prefix("HTTP/1.")?.get(1..)?.strip_prefix(' ')?;
    let (number, reason) = rest.split_once(' ').unwrap_or((rest, ""));
    Some((number.parse().ok().filter(|n| (100..1000).contains(n))?, reason.trim().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stream that gives `0` bytes at a time.
    struct Slow<'a>(usize, &'a [u8]);
    impl Read for Slow<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.0.min(self.1.len()).min(buf.len());
            buf[..n].copy_from_slice(&self.1[..n]);
            self.1 = &self.1[n..];
            Ok(n)
        }
    }

    fn of(text: &str) -> Result<(u16, String, String, bool, String), String> {
        let mut all = Vec::new();
        for at_a_time in [1, 7, 100_000] {
            let mut rest = Vec::new();
            all.push(read(&mut Slow(at_a_time, text.as_bytes()), &mut rest, 100).map(|(a, open)| {
                let body = String::from_utf8(a.body.to_vec()).unwrap();
                (a.status, a.reason, body, open)
            }));
        }
        assert!(all.windows(2).all(|w| w[0] == w[1]), "however it is cut: {all:?}");
        let mut rest = Vec::new();
        let _ = read(&mut text.as_bytes(), &mut rest, 100);
        all.remove(0).map(|(status, reason, body, open)| (status, reason, body, open, String::from_utf8(rest).unwrap()))
    }

    #[test]
    fn an_answer_is_read_whole_however_it_comes() {
        let s = |s: &str| s.to_string();
        assert_eq!(of("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello").unwrap(), (200, s("OK"), s("hello"), true, s("")));
        assert_eq!(of("HTTP/1.1 401 authentication failure\r\nconnection: Close\r\ncontent-length: 0\r\n\r\n").unwrap(), (401, s("authentication failure"), s(""), false, s("")));
        // No length: as long as the stream. In pieces, as a server in front may send it.
        assert_eq!(of("HTTP/1.0 500 x y\r\n\r\nall of it").unwrap(), (500, s("x y"), s("all of it"), false, s("")));
        assert_eq!(of("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\nA;x=1\r\n0123456789\r\n0\r\n\r\n").unwrap(), (200, s("OK"), s("abc0123456789"), true, s("")));
        // One that says "wait" goes ahead of the answer.
        assert_eq!(of("HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").unwrap(), (200, s("OK"), s("ok"), true, s("")));
        // Another protocol from here: the head alone, and nothing after it is lost.
        assert_eq!(of("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\r\n\u{1}RFB").unwrap(), (101, s("Switching Protocols"), s(""), true, s("\u{1}RFB")));
    }

    #[test]
    fn what_is_no_answer_is_said() {
        for (text, why) in [
            ("", "it closed the connection"),
            ("SSH-2.0-x\r\n\r\n", "it doesn't answer as a web server does"),
            ("HTTP/1.1 9999 x\r\n\r\n", "it doesn't answer as a web server does"),
            ("HTTP/1.1 200 OK\r\nConte", "it doesn't answer as a web server does"),
            ("HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nshort", "its answer ended early"),
            ("HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\n", "its answer can't be read"),
            ("HTTP/1.1 200 OK\r\nContent-Length: 101\r\n\r\n", "its answer is too long"),
            ("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\n", "its answer is too long"),
            ("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n", "its answer can't be read"),
        ] {
            assert_eq!(of(text).unwrap_err(), why, "{text:?}");
        }
        // A head without an end is given up.
        assert!(read(&mut std::io::repeat(b'x'), &mut Vec::new(), 100).is_err());
        // Nor is one waited for that never comes to be.
        assert_eq!(of(&"HTTP/1.1 102 Processing\r\n\r\n".repeat(20)).unwrap_err(), "it doesn't come to an answer");
    }

    #[test]
    fn a_form_holds_any_text() {
        assert_eq!(form(&[("username", "ada@pve"), ("password", "a&b=c é%+")]).as_str(), "username=ada%40pve&password=a%26b%3Dc%20%C3%A9%25%2B");
        assert_eq!(escaped("PVE:x/~.-_").as_str(), "PVE%3Ax%2F~.-_");
    }
}
