//! Proxmox VE's API, as far as a machine's console needs it.
use std::net::TcpStream;
use std::os::unix::net::UnixStream;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

use serde_json::Value;
use zeroize::Zeroizing;

use crate::http::{escaped, form, Answer, Line, Request, PATIENCE};
use crate::{relay, websocket, Error, Way};

/// A second factor that is a code to type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Factor {
    /// An authenticator app's six digits.
    Totp,
    /// One of the recovery codes.
    Recovery,
    /// A YubiKey's one-time password, which it types itself.
    Yubico,
}

/// Asks for the code of one of these second factors; the word says that the last was turned
/// down. Without one the sign-in is given up.
pub type AskCode<'a> = dyn FnMut(&[Factor], bool) -> Option<Zeroizing<String>> + 'a;

/// What came of a sign-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignedIn {
    Yes,
    /// The server turned it down, and its words for it.
    No(String),
    /// No code was given for the second factor.
    GivenUp,
}

/// What signs the requests.
enum Login {
    /// A ticket, good for two hours, and the word that goes with what changes something.
    Ticket { cookie: Zeroizing<String>, csrf: Zeroizing<String> },
    /// An API token, good for as long as it is there.
    Token(Zeroizing<String>),
}

/// A console that is open.
pub struct Console {
    /// VNC, as its server speaks it.
    pub stream: UnixStream,
    /// The password its VNC server asks for, good for this once.
    pub password: Zeroizing<String>,
    /// The machine in words: `100 (web)`.
    pub machine: String,
    /// The stream's end was the connection's, or nobody said whose (as Proxmox doesn't when
    /// the machine is shut down): known once it ended. To ask for the console again tells.
    pub broke: Arc<AtomicBool>,
}

/// A virtual machine or container, as the list has it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Machine {
    id: u32,
    name: String,
    node: String,
    /// `qemu` or `lxc`.
    kind: &'static str,
    template: bool,
}

impl Machine {
    fn words(&self) -> String {
        if self.name.is_empty() { self.id.to_string() } else { format!("{} ({})", self.id, self.name) }
    }
}

/// The API of one server, or of the cluster it is in.
pub struct Client<W> {
    way: W,
    /// As the certificate must name it.
    name: String,
    /// As a Host header has it.
    host: String,
    line: Option<Line>,
    login: Option<Login>,
}

/// `user` as the API wants it: with its realm, which is Linux's own (`pam`) where none is
/// given, as on the web page. A token's name comes after that (`ada@pve!name`).
pub fn with_realm(user: &str) -> String {
    let user = user.trim();
    let (account, token) = user.split_once('!').map_or((user, None), |(a, t)| (a, Some(t)));
    let realm = if account.is_empty() || account.contains('@') { "" } else { "@pam" };
    format!("{account}{realm}{}", token.map_or(String::new(), |t| format!("!{t}")))
}

/// The server's words for why it didn't do something, shortened.
fn said(a: &Answer) -> String {
    let body: Value = serde_json::from_slice(&a.body).unwrap_or(Value::Null);
    let message = body["message"].as_str().map(str::trim).filter(|m| !m.is_empty()).unwrap_or(&a.reason);
    // (Which of a request's fields was wrong, and why, is apart.)
    let fields: Vec<String> = body["errors"].as_object().into_iter().flatten().filter_map(|(k, v)| Some(format!("{k}: {}", v.as_str()?.trim()))).collect();
    let all = if fields.is_empty() { message.to_string() } else { format!("{message} ({})", fields.join("; ")) };
    match all.chars().take(300).collect::<String>() {
        none if none.is_empty() => format!("error {}", a.status),
        said => said,
    }
}

/// An answer that isn't a yes, as our error.
fn refusal<L>(a: &Answer) -> Error<L> {
    match a.status {
        401 => Error::SignedOut,
        400..=499 => Error::Refused(said(a)),
        // (595 to 599 are of the way to another of the cluster's nodes.)
        _ => Error::Failed(said(a)),
    }
}

/// The second factors a ticket of a sign-in that isn't whole yet asks for
/// (`PVE:!tfa!{"totp":true}:TIME::SIGNATURE`, the part in braces as in an address), and
/// whether one that isn't a code is among them.
fn factors(ticket: &str) -> (Vec<Factor>, bool) {
    let asked = ticket.split_once("!tfa!").and_then(|(_, rest)| rest.split(':').next()).and_then(unescaped).and_then(|json| serde_json::from_slice::<Value>(&json).ok()).unwrap_or(Value::Null);
    // (A kind there is none of is left out, or `false`, or an empty list, or "unavailable".)
    let has = |kind: &str| match &asked[kind] {
        Value::Null | Value::Bool(false) => false,
        Value::String(s) => s != "unavailable",
        Value::Array(codes) => !codes.is_empty(),
        _ => true,
    };
    let codes = [("totp", Factor::Totp), ("yubico", Factor::Yubico), ("recovery", Factor::Recovery)].into_iter().filter(|(k, _)| has(k)).map(|(_, f)| f).collect();
    (codes, has("webauthn") || has("u2f"))
}

/// What `%XX` stands for in `s`.
fn unescaped(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len());
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        out.push(if b == b'%' {
            let mut digit = || (bytes.next()? as char).to_digit(16);
            (digit()? * 16 + digit()?) as u8
        } else {
            b
        });
    }
    Some(out)
}

/// What the API takes for `code`, typed for one of `factors`: which it is, its looks say.
fn response(code: &str, factors: &[Factor]) -> Zeroizing<String> {
    let code = code.trim();
    let has = |f| factors.contains(&f);
    let digits = Zeroizing::new(code.chars().filter(|c| !c.is_whitespace()).collect::<String>());
    let totp = has(Factor::Totp) && (factors.len() == 1 || digits.len() <= 8 && digits.bytes().all(|b| b.is_ascii_digit()));
    Zeroizing::new(if totp {
        // (Apps show them in two groups.)
        format!("totp:{}", digits.as_str())
    } else if has(Factor::Yubico) && (!has(Factor::Recovery) || code.len() >= 32 && !code.contains('-')) {
        format!("yubico:{code}")
    } else {
        format!("recovery:{code}")
    })
}

/// The machine `named` by its number or its name, of those in the list `all`, which `user`
/// was given.
fn find(all: &Value, named: &str) -> Result<Machine, String> {
    let machines: Vec<Machine> = all
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            Some(Machine {
                id: m["vmid"].as_u64().or_else(|| m["vmid"].as_str()?.parse().ok())?.try_into().ok()?,
                // (A name of a computer's is 63 letters long at the most; and this is shown.)
                name: m["name"].as_str().unwrap_or_default().chars().take(128).collect(),
                node: m["node"].as_str()?.to_string(),
                kind: match m["type"].as_str()? {
                    "qemu" => "qemu",
                    "lxc" => "lxc",
                    _ => return None,
                },
                template: matches!(&m["template"], Value::Number(n) if n.as_u64() != Some(0)) || m["template"].as_bool() == Some(true),
            })
        })
        .collect();
    let named = named.trim();
    let list = |of: &[&Machine]| {
        let mut words: Vec<String> = of.iter().take(8).map(|m| m.words()).collect();
        if of.len() > words.len() {
            words.push(format!("and {} more", of.len() - words.len()));
        }
        words.join(", ")
    };
    let number = named.parse::<u32>().ok();
    let mut found: Vec<&Machine> = machines.iter().filter(|m| number == Some(m.id)).collect();
    if found.is_empty() {
        found = machines.iter().filter(|m| m.name.eq_ignore_ascii_case(named)).collect();
    }
    match found[..] {
        [m] if m.template => Err(format!("{} is a template, which doesn't run", m.words())),
        [m] => Ok(m.clone()),
        [] if machines.is_empty() => Err(format!("it shows this account no machines, so not {named} either")),
        [] => Err(format!("it shows this account no machine {named}, only {}", list(&machines.iter().collect::<Vec<_>>()))),
        _ => Err(format!("more than one machine is named {named}: give the number ({})", list(&found))),
    }
}

impl<W: Way> Client<W> {
    /// The API of `host` at `port`, reached by `way`. Nothing is sent yet.
    pub fn new(host: &str, port: u16, way: W) -> Self {
        let bare = if host.contains(':') { format!("[{host}]") } else { host.to_string() };
        Self { way, name: host.to_string(), host: format!("{bare}:{port}"), line: None, login: None }
    }

    pub fn way(&mut self) -> &mut W {
        &mut self.way
    }

    /// Whether a sign-in was accepted, and hasn't been found stale since. (A token's is for
    /// one console: [`Self::console`].)
    pub fn signed_in(&self) -> bool {
        self.login.is_some()
    }

    /// Reach the server, with its certificate judged, if there is no stream that can be used.
    pub fn reach(&mut self) -> Result<&mut Line, Error<W::Lost>> {
        // (Twice where the question about its certificate took so long that the server has closed
        // the stream: asked again, the caller has its answer.)
        for _ in 0..2 {
            if self.line.as_ref().is_some_and(Line::fresh) {
                break;
            }
            self.line = None;
            let tcp: TcpStream = self.way.dial().map_err(Error::Way)?;
            let limit = |tcp: &TcpStream| tcp.set_read_timeout(Some(PATIENCE)).and_then(|()| tcp.set_write_timeout(Some(PATIENCE)));
            limit(&tcp).map_err(|e| Error::Failed(e.to_string()))?;
            let since = Instant::now();
            let connected = tls::connect(tcp, &self.name, &[]).map_err(|e| match e {
                tls::Error::Silent => Error::Failed("the server didn't answer".into()),
                tls::Error::Failed(why) => Error::Failed(format!("no encrypted connection: {why}")),
            })?;
            if connected.doubtful.is_some_and(|c| !self.way.certificate(&c)) {
                return Err(Error::Certificate);
            }
            self.line = Some(Line::new(connected.stream, since));
        }
        Ok(self.line.as_mut().expect("made above"))
    }

    fn ask(&mut self, request: &Request<'_>) -> Result<Answer, Error<W::Lost>> {
        let host = self.host.clone();
        let asked = self.reach()?.ask(&host, request);
        match asked {
            Ok((answer, open)) => {
                if !open {
                    self.line = None;
                }
                Ok(answer)
            }
            Err(why) => {
                self.line = None;
                Err(Error::Failed(why))
            }
        }
    }

    /// The headers that sign a request; `changes`: one that isn't only a look.
    fn signed(&self, changes: bool) -> Vec<(&'static str, Zeroizing<String>)> {
        match &self.login {
            None => Vec::new(),
            Some(Login::Token(t)) => vec![("Authorization", t.clone())],
            Some(Login::Ticket { cookie, csrf }) => {
                let mut all = vec![("Cookie", cookie.clone())];
                if changes {
                    all.push(("CSRFPreventionToken", csrf.clone()));
                }
                all
            }
        }
    }

    /// A signed request for `path` (below the API's root), and the `data` of its answer.
    fn data(&mut self, path: &str, fields: Option<&[(&str, &str)]>) -> Result<Value, Error<W::Lost>> {
        let path = format!("/api2/json{path}");
        let request = Request { path: &path, headers: self.signed(fields.is_some()), form: fields.map(form), list: path.contains("/cluster/resources") };
        let answer = self.ask(&request)?;
        if answer.status != 200 {
            if answer.status == 401 {
                self.login = None;
            }
            return Err(refusal(&answer));
        }
        let mut body: Value = serde_json::from_slice(&answer.body).map_err(|_| Error::Failed("its answer can't be read: is this Proxmox VE?".into()))?;
        Ok(body["data"].take())
    }

    /// Sign in as `user` ([`with_realm`]): with a password, or for an API token
    /// (`ada@pve!name`) its secret. `code` is asked for one of the second factors, where
    /// the account has any; the word says that the last one was turned down.
    pub fn sign_in(&mut self, user: &str, password: &str, code: &mut AskCode<'_>) -> Result<SignedIn, Error<W::Lost>> {
        self.login = None;
        let user = with_realm(user);
        if user.contains('!') {
            let token = Zeroizing::new(format!("PVEAPIToken={user}={}", password.trim()));
            if !token.bytes().all(|b| (0x20..0x7F).contains(&b)) {
                return Ok(SignedIn::No("a token has no such characters".into()));
            }
            self.login = Some(Login::Token(token));
            // (Nothing signs a token in: a look at something shows whether it is good.)
            return match self.data("/version", None) {
                Ok(_) => Ok(SignedIn::Yes),
                Err(Error::SignedOut) => Ok(SignedIn::No("no such token, or not its secret".into())),
                Err(e) => Err(e),
            };
        }
        let mut signed = match self.ticket(&[("username", &user), ("password", password)])? {
            Ok(signed) => signed,
            Err(why) => return Ok(SignedIn::No(why)),
        };
        if signed.needs_more {
            let (kinds, other) = factors(&signed.ticket);
            if kinds.is_empty() {
                let which = if other { "a security key, which only works on its web page" } else { "one that isn't known here" };
                return Err(Error::Refused(format!("the account's second factor is {which}: an API token signs in without it")));
            }
            let challenge = signed.ticket;
            let mut again = false;
            signed = loop {
                let Some(typed) = code(&kinds, again) else { return Ok(SignedIn::GivenUp) };
                match self.ticket(&[("username", &user), ("password", &response(&typed, &kinds)), ("tfa-challenge", &challenge)])? {
                    Ok(signed) if !signed.needs_more => break signed,
                    Ok(_) => return Err(Error::Failed("it asks for a second factor after the second factor".into())),
                    // (Once more, no oftener: the server shuts an account after a few.)
                    Err(why) if again => return Ok(SignedIn::No(why)),
                    Err(_) => again = true,
                }
            };
        }
        self.login = Some(Login::Ticket { cookie: Zeroizing::new(format!("PVEAuthCookie={}", escaped(&signed.ticket).as_str())), csrf: signed.csrf });
        Ok(SignedIn::Yes)
    }

    /// Ask for a ticket: that, or the server's words for why not.
    fn ticket(&mut self, fields: &[(&str, &str)]) -> Result<Given, Error<W::Lost>> {
        let answer = self.ask(&Request { path: "/api2/json/access/ticket", headers: Vec::new(), form: Some(form(fields)), list: false })?;
        match answer.status {
            200 => {}
            401 => return Ok(Err(said(&answer))),
            _ => return Err(refusal(&answer)),
        }
        let unreadable = || Error::Failed("its answer can't be read: is this Proxmox VE?".into());
        let body: Value = serde_json::from_slice(&answer.body).map_err(|_| unreadable())?;
        let text = |key: &str| body["data"][key].as_str().map(|s| Zeroizing::new(s.to_string()));
        let ticket = text("ticket").ok_or_else(unreadable)?;
        // (It goes into a header as it is.)
        let csrf = text("CSRFPreventionToken").filter(|c| c.bytes().all(|b| b.is_ascii_graphic())).unwrap_or_default();
        Ok(Ok(Ticket { needs_more: ticket.contains(":!tfa!"), ticket, csrf }))
    }

    /// Open the console of `machine`, by its number or its name, wherever in the cluster it
    /// is. Signed in before ([`Error::SignedOut`] where that has run out).
    pub fn console(&mut self, machine: &str) -> Result<Console, Error<W::Lost>> {
        if self.login.is_none() {
            return Err(Error::SignedOut);
        }
        let m = find(&self.data("/cluster/resources?type=vm", None)?, machine).map_err(Error::Refused)?;
        let base = format!("/nodes/{}/{}/{}", escaped(&m.node).as_str(), m.kind, m.id);
        // (The list may be some ten seconds old; and the console of one that is off opens and
        // ends without a word.)
        let status = self.data(&format!("{base}/status/current"), None)?;
        match status["status"].as_str() {
            Some("running") | None => {}
            Some(_) => return Err(Error::Refused(format!("{} isn't running", m.words()))),
        }
        let given = self.data(&format!("{base}/vncproxy"), Some(&[("websocket", "1")]))?;
        let port = given["port"].as_u64().or_else(|| given["port"].as_str()?.parse().ok());
        let (Some(port), Some(ticket)) = (port, given["ticket"].as_str()) else {
            return Err(Error::Failed("it gave no console".into()));
        };
        let password = given["password"].as_str().map(|p| Zeroizing::new(p.to_string())).or_else(|| older_password(ticket)).unwrap_or_default();
        let key = websocket::key().map_err(|e| Error::Failed(e.to_string()))?;
        let path = Zeroizing::new(format!("/api2/json{base}/vncwebsocket?port={port}&vncticket={}", escaped(ticket).as_str()));
        let mut headers = self.signed(false);
        headers.extend([("Connection", "Upgrade"), ("Upgrade", "websocket"), ("Sec-WebSocket-Version", "13"), ("Sec-WebSocket-Key", key.as_str()), ("Sec-WebSocket-Protocol", "binary")].map(|(n, v)| (n, Zeroizing::new(v.to_string()))));
        let answer = self.ask(&Request { path: &path, headers, form: None, list: false })?;
        if answer.status != 101 {
            return Err(match answer.status {
                // (A server in front of it that doesn't pass them on.)
                200..=399 => Error::Refused("it doesn't take WebSocket connections".into()),
                _ => refusal(&answer),
            });
        }
        if answer.header("Sec-WebSocket-Accept") != Some(websocket::accept(&key).as_str()) {
            return Err(Error::Failed("its WebSocket answer isn't to what was asked".into()));
        }
        let line = self.line.take().ok_or_else(|| Error::Failed("its WebSocket ended at once".into()))?;
        let broke = Arc::new(AtomicBool::new(false));
        let stream = relay::start(line.tls, line.rest, broke.clone()).map_err(|e| Error::Failed(e.to_string()))?;
        // A ticket runs out by itself and is kept for a connection made again. A token is a
        // password: the caller has it where passwords are kept, and signs in with it anew.
        if matches!(self.login, Some(Login::Token(_))) {
            self.login = None;
        }
        Ok(Console { stream, password, machine: m.words(), broke })
    }
}

/// What came of asking for a ticket: one, or the server's words for why not.
type Given = Result<Ticket, String>;

/// A ticket, as the API gives one.
struct Ticket {
    ticket: Zeroizing<String>,
    csrf: Zeroizing<String>,
    needs_more: bool,
}

/// The password an older Proxmox expects, which names none beside the ticket: the ticket,
/// of which VNC takes the first eight characters.
fn older_password(ticket: &str) -> Option<Zeroizing<String>> {
    (!ticket.is_empty()).then(|| Zeroizing::new(ticket.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_without_a_realm_is_linuxs_own() {
        for (typed, sent) in [("root", "root@pam"), (" ada@pve ", "ada@pve"), ("root!ci", "root@pam!ci"), ("ada@pve!ci", "ada@pve!ci"), ("", "")] {
            assert_eq!(with_realm(typed), sent);
        }
    }

    #[test]
    fn the_second_factors_are_read_from_the_ticket() {
        use Factor::{Recovery, Totp, Yubico};
        let of = |json: &str| factors(&format!("PVE:!tfa!{}:6B373922::c2ln", escaped(json).as_str()));
        assert_eq!(of(r#"{"totp":true}"#), (vec![Totp], false));
        assert_eq!(of(r#"{"totp":true,"recovery":"low","webauthn":{"x":1}}"#), (vec![Totp, Recovery], true));
        assert_eq!(of(r#"{"totp":false,"recovery":[],"yubico":true}"#), (vec![Yubico], false));
        assert_eq!(of(r#"{"recovery":"unavailable","webauthn":{}}"#), (vec![], true));
        assert_eq!((factors("PVE:ada@pve:6B37::x"), factors("PVE:!tfa!%7:1")), ((vec![], false), (vec![], false)));
        // What was typed says which it is for.
        let r = |code: &str, f: &[Factor]| response(code, f).to_string();
        assert_eq!(r(" 123 456 ", &[Totp, Recovery]), "totp:123456");
        assert_eq!(r("1234-abcd-5678-ef90", &[Totp, Recovery]), "recovery:1234-abcd-5678-ef90");
        assert_eq!(r("1234-abcd", &[Recovery]), "recovery:1234-abcd");
        let key = "cccccccfhcbelrhifnjrrddcgrburluurftrgfdrdifj";
        assert_eq!(r(key, &[Totp, Yubico, Recovery]), format!("yubico:{key}"));
    }

    #[test]
    fn a_machine_is_found_by_its_number_or_its_name() {
        let all: Value = serde_json::from_str(
            r#"[{"vmid":100,"name":"web","node":"a","type":"qemu","template":0},{"vmid":200,"name":"box","node":"b","type":"lxc"},
                {"vmid":"201","name":"twin","node":"b","type":"lxc"},{"vmid":202,"name":"Twin","node":"b","type":"qemu"},{"vmid":300,"name":"200","node":"a","type":"qemu"},
                {"vmid":900,"name":"base","node":"a","type":"qemu","template":1},{"id":"storage/x","type":"storage"}]"#,
        )
        .unwrap();
        let found = |named: &str| find(&all, named).map(|m| (m.id, m.kind, m.node, m.name));
        assert_eq!(found("100"), Ok((100, "qemu", "a".into(), "web".into())));
        assert_eq!(found(" BOX "), Ok((200, "lxc", "b".into(), "box".into())));
        // A number is a number first, even where a name is the same.
        assert_eq!(found("200").unwrap().0, 200);
        assert_eq!(found("twin").unwrap_err(), "more than one machine is named twin: give the number (201 (twin), 202 (Twin))");
        assert_eq!(found("base").unwrap_err(), "900 (base) is a template, which doesn't run");
        assert_eq!(found("7").unwrap_err(), "it shows this account no machine 7, only 100 (web), 200 (box), 201 (twin), 202 (Twin), 300 (200), 900 (base)");
        assert_eq!(find(&Value::Null, "7").unwrap_err(), "it shows this account no machines, so not 7 either");
    }
}
