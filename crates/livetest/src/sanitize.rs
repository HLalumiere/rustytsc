//! Results that get committed must not name the host or the account: every field that can
//! is scrubbed of the host (with and without the port, its DNS name and IP addresses), the
//! gateway (the same), the domain and the username, in plain and JSON-escaped form, of
//! any other computer's IP address, and of this machine's own names (the home folder, the
//! login name and the host name), which log lines and skip reasons carry. Anything left
//! afterwards makes the write fail instead of committing it. The password is never
//! replaced: results that hold it are not written at all.

use std::net::IpAddr;

use zeroize::Zeroizing;

/// Values to remove, with their placeholders. (No `Debug`: it holds the password.)
#[derive(Default, Clone)]
pub struct Secrets {
    pairs: Vec<(String, &'static str)>,
    /// Values removed only as whole words: those too short to remove wherever they
    /// appear (they would scrub parts of ordinary words), and names that are often part
    /// of other words.
    words: Vec<(String, &'static str)>,
    /// Values that must not appear at all (the password). A placeholder would still say
    /// that it had been typed there, so the write is refused instead.
    forbidden: Vec<Zeroizing<String>>,
}

impl Secrets {
    /// Secrets for this run: host (`host` or `host:port`), gateway, `DOMAIN\user` or
    /// `user@realm`. See [`with_addresses`](Self::with_addresses) and
    /// [`with_gateway_addresses`](Self::with_gateway_addresses) for their IP addresses.
    pub fn new(host: &str, gateway: Option<&str>, account: &str) -> Self {
        let mut s = Self::default();
        let name = host_name(host);
        s.add(host, "<host>");
        s.add(name, "<host>");
        // A dotted name's first label (DEV-HOST of DEV-HOST.corp.example) shows up in
        // certificates and logs too.
        if let Some(first) = first_label(name) {
            s.add(first, "<host>");
        }
        if let Some(g) = gateway.filter(|g| !g.is_empty()) {
            s.add(g, "<gateway>");
            let h = host_name(g);
            if h != g {
                s.add(h, "<gateway>");
            }
            // Its short name too, as a whole word ("gateway" is a word of its own).
            if let Some(first) = first_label(h) {
                s.add_word(first, "<gateway>");
            }
        }
        s.with_account(account)
    }

    /// The account signed in with: its name, its user and domain parts. (A run can have
    /// two: a mistyped one is asked for again.)
    pub fn with_account(mut self, account: &str) -> Self {
        let s = &mut self;
        s.add(account, "<account>");
        let (domain, user) = match account.split_once('\\') {
            Some((d, u)) => (Some(d), u),
            None => (account.split_once('@').map(|(_, r)| r), account.split_once('@').map_or(account, |(u, _)| u)),
        };
        s.add(user, "<user>");
        if let Some(d) = domain {
            s.add(d, "<domain>");
            // A realm's first label is the NetBIOS name Windows and FreeRDP print
            // (CORP\alice for alice@corp.example); a whole word, so "corporate" stays.
            if let Some(first) = first_label(d) {
                s.add_word(first, "<domain>");
            }
        }
        self
    }

    /// Add the IP addresses `host` resolves to (the runner does; tests don't, to stay
    /// offline). The runner asks at the start of a run and again at its end, and both
    /// answers count: a name can move, or stop resolving, while the cases run. An address
    /// neither lookup gave still goes, as any computer's does (`<address>`).
    pub fn with_addresses(mut self, host: &str) -> Self {
        self.add_ips(resolve(host), "<host>");
        self
    }

    /// Add the IP addresses the gateway resolves to: a connect error names them.
    pub fn with_gateway_addresses(mut self, gateway: &str) -> Self {
        self.add_ips(resolve(gateway), "<gateway>");
        self
    }

    /// The USB device shared with the remote computer, as `vid:pid`: it says what is
    /// plugged in here. Also as FreeRDP's log writes it (`VID=0x046D,PID=0x0825`).
    pub fn with_usb_device(mut self, id: &str) -> Self {
        self.add(id, "<usb-device>");
        if let Some((v, p)) = id.split_once(':') {
            self.add(&format!("VID=0x{v},PID=0x{p}"), "<usb-device>");
        }
        self
    }

    /// The VNC server asked for (`host` or `host:port`) and its user name. See
    /// [`with_vnc_addresses`](Self::with_vnc_addresses) for its IP addresses.
    pub fn with_vnc(mut self, host: &str, user: &str) -> Self {
        let name = host_name(host);
        self.add(host, "<vnc-server>");
        self.add(name, "<vnc-server>");
        if let Some(first) = first_label(name) {
            self.add(first, "<vnc-server>");
        }
        self.add(user, "<vnc-user>");
        self
    }

    /// Add the IP addresses the VNC server resolves to: the session's trace names the
    /// one it reached.
    pub fn with_vnc_addresses(mut self, host: &str) -> Self {
        self.add_ips(resolve(host), "<vnc-server>");
        self
    }

    /// The password, as a value that must not appear: [`scrub`](Self::scrub) refuses
    /// results holding it (in a note typed at the verdict prompt, or a log line).
    pub fn with_password(mut self, password: &str) -> Self {
        if !password.is_empty() {
            self.forbidden.push(Zeroizing::new(password.to_string()));
        }
        self
    }

    /// This machine's own names: the home folder (as `~`), the login name and the host
    /// name (as whole words). FreeRDP's backtraces in log lines name files under the
    /// home folder, and a skip reason can name a binary there.
    pub fn with_local(mut self) -> Self {
        let (login, dir) = login();
        let home = std::env::var("HOME").ok();
        let users = [login, std::env::var("USER").ok(), std::env::var("LOGNAME").ok()];
        self.add_local(&[home, dir], &users, local_host_name().as_deref());
        self
    }

    fn add_local(&mut self, homes: &[Option<String>], users: &[Option<String>], host: Option<&str>) {
        for home in homes.iter().flatten() {
            // Not "/" (every path would lose its first slash) nor a relative path.
            let home = home.trim_end_matches('/');
            if home.len() > 1 && home.starts_with('/') {
                self.add(home, "~");
            }
        }
        for user in users.iter().flatten() {
            self.add_word(user, "<local-user>");
        }
        if let Some(h) = host.filter(|h| !h.eq_ignore_ascii_case("localhost")) {
            self.add_word(h, "<local-host>");
            if let Some(first) = first_label(h) {
                self.add_word(first, "<local-host>");
            }
        }
    }

    fn add_ips(&mut self, ips: impl IntoIterator<Item = IpAddr>, placeholder: &'static str) {
        for ip in ips {
            self.add(&ip.to_string(), placeholder);
        }
    }

    /// Add a secret and its JSON-escaped form (backslashes doubled). Values under three
    /// characters would scrub parts of ordinary words, so they go only as whole words.
    fn add(&mut self, v: &str, placeholder: &'static str) {
        let v = v.trim();
        if !names_something(v) {
            return;
        }
        if v.chars().count() < 3 {
            self.add_word(v, placeholder);
            return;
        }
        for form in [v.to_string(), v.replace('\\', "\\\\")] {
            if !self.pairs.iter().any(|(s, _)| s.eq_ignore_ascii_case(&form)) {
                self.pairs.push((form, placeholder));
            }
        }
    }

    /// Add a secret removed only where it stands as a whole word.
    fn add_word(&mut self, v: &str, placeholder: &'static str) {
        let v = v.trim();
        if names_something(v) && !self.words.iter().any(|(s, _)| s.eq_ignore_ascii_case(v)) {
            self.words.push((v.to_string(), placeholder));
        }
    }

    /// Whether a forbidden value is in `text`: as it is, JSON-escaped, or as the
    /// Markdown table has it (`|` written `/`).
    fn holds_forbidden(&self, text: &str) -> bool {
        self.forbidden.iter().any(|value| {
            let json = Zeroizing::new(serde_json::to_string(value.as_str()).unwrap_or_default());
            let json = json.get(1..json.len().saturating_sub(1)).unwrap_or_default();
            let table = Zeroizing::new(value.replace('|', "/"));
            let found = [value.as_str(), json, table.as_str()].into_iter().any(|form| match form.chars().count() {
                0 => false,
                // As short as that, it is in many words: only a whole word counts.
                1 | 2 => !word_matches(text, form).is_empty(),
                _ => text.contains(form),
            });
            found
        })
    }

    /// An error if `text` holds the password: for a finished document, whose parts were
    /// scrubbed one by one.
    pub fn refuse_password(&self, text: &str) -> Result<(), String> {
        if self.holds_forbidden(text) {
            return Err("the password is in the results (in a note, or a log line); not writing them".into());
        }
        Ok(())
    }

    /// `text` with every secret replaced (whatever its case), or an error naming what
    /// couldn't be removed.
    pub fn scrub(&self, text: &str) -> Result<String, String> {
        // Before anything is replaced: a password holding the user name would no longer
        // be found once the name is.
        self.refuse_password(text)?;
        // Longest first, so `DOMAIN\user` goes before `user`, and the home folder before
        // the login name in it.
        let mut pairs: Vec<&(String, &str)> = self.pairs.iter().collect();
        pairs.sort_by_key(|p| std::cmp::Reverse(p.0.len()));
        let mut words: Vec<&(String, &str)> = self.words.iter().collect();
        words.sort_by_key(|p| std::cmp::Reverse(p.0.len()));
        // Everything is found in the text as it came, in one pass, and replaced at the
        // end: a value is never looked for inside a placeholder put in for another (a
        // user named "user" in `<local-user>`). Certificate subjects and issuers first:
        // they name the host even when it was typed as an IP.
        let folded = Folded::new(text);
        let mut spans = cn_spans(text);
        for (secret, placeholder) in &pairs {
            mark(&mut spans, folded.matches(secret, false), placeholder);
        }
        for (word, placeholder) in &words {
            mark(&mut spans, folded.matches(word, true), placeholder);
        }
        // Last, so an address known for the host's keeps the host's placeholder.
        mark(&mut spans, address_spans(text).into_iter(), "<address>");
        spans.sort_by_key(|s| s.0);
        self.check_kept(text, &spans)?;
        let mut out = String::with_capacity(text.len());
        let mut i = 0;
        for (at, end, with) in &spans {
            out.push_str(&text[i..*at]);
            out.push_str(with);
            i = *end;
        }
        out.push_str(&text[i..]);
        Ok(out)
    }

    /// Look for every secret in what `spans` (in order) leaves of `text`: an error names
    /// the first one still there. It reads the parts that are kept, one by one, and
    /// doesn't ask how the spans were found, so a mistake there fails the write.
    fn check_kept(&self, text: &str, spans: &[Span]) -> Result<(), String> {
        let mut from = 0;
        let ends = spans.iter().map(|s| (s.0, s.1)).chain([(text.len(), text.len())]);
        for (at, end) in ends {
            let kept = text.get(from..at).ok_or("the results' parts to remove overlap; not writing them")?;
            let rest = fold(kept);
            // A word cut by a removed part isn't a word of its own: the characters that
            // were beside this part still count.
            let (before, after) = (text[..from].chars().next_back(), text[at..].chars().next());
            let left = self.pairs.iter().find(|(v, _)| rest.contains(&fold(v))).or_else(|| {
                self.words.iter().find(|(v, _)| {
                    let v = fold(v);
                    rest.match_indices(&v).any(|(i, _)| {
                        let prev = rest[..i].chars().next_back().or(before);
                        let next = rest[i + v.len()..].chars().next().or(after);
                        !prev.is_some_and(char::is_alphanumeric) && !next.is_some_and(char::is_alphanumeric)
                    })
                })
            });
            if let Some((_, placeholder)) = left {
                let what = if *placeholder == "~" { "home folder".to_string() } else { format!("{placeholder} value") };
                return Err(format!("a {what} is still in the results; not writing them"));
            }
            from = end;
        }
        Ok(())
    }
}

/// Whether `v` can be a name: "." (the domain of an account typed as `.\user`, this
/// computer's own) and the like would take every such mark out of the text.
fn names_something(v: &str) -> bool {
    v.chars().any(char::is_alphanumeric)
}

/// A part of the text to replace: start, end (bytes) and what goes in its place.
type Span = (usize, usize, &'static str);

/// `c` with its case taken out, in any script. Upper case first: a few letters have two
/// lower-case forms and one upper-case one (σ and ς, both Σ).
fn fold_char(c: char) -> impl Iterator<Item = char> {
    c.to_uppercase().flat_map(char::to_lowercase)
}

fn fold(text: &str) -> String {
    text.chars().flat_map(fold_char).collect()
}

/// A text with its case taken out, and where each part of it came from: a letter's
/// other case can be longer or shorter than it.
struct Folded<'a> {
    text: &'a str,
    folded: String,
    /// For each byte of `folded`, the character of `text` it came from (start, end).
    from: Vec<(usize, usize)>,
}

impl<'a> Folded<'a> {
    fn new(text: &'a str) -> Self {
        let mut folded = String::with_capacity(text.len());
        let mut from = Vec::with_capacity(text.len());
        for (at, c) in text.char_indices() {
            folded.extend(fold_char(c));
            from.resize(folded.len(), (at, at + c.len_utf8()));
        }
        Folded { text, folded, from }
    }

    /// Every place `needle` is in the text (whatever its case), overlapping ones too;
    /// with `whole`, only where it stands alone: not next to a letter or digit on either
    /// side.
    fn matches(&self, needle: &str, whole: bool) -> impl Iterator<Item = (usize, usize)> + '_ {
        let needle = fold(needle);
        let step = needle.chars().next().map_or(1, char::len_utf8);
        let alnum = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        let mut next = 0;
        std::iter::from_fn(move || {
            if needle.is_empty() {
                return None;
            }
            while let Some(pos) = self.folded.get(next..)?.find(&needle) {
                let found = next + pos;
                next = found + step;
                let (at, end) = (self.from[found].0, self.from[found + needle.len() - 1].1);
                if !whole || (!alnum(self.text[..at].chars().next_back()) && !alnum(self.text[end..].chars().next())) {
                    return Some((at, end));
                }
            }
            None
        })
    }
}

/// Mark each place in `found`, to be replaced by `with`. One inside another mark is
/// covered already; one that reaches over the edge of others makes one mark of them all
/// (with the first one's replacement), so no part of either value stays.
fn mark(spans: &mut Vec<Span>, found: impl Iterator<Item = (usize, usize)>, with: &'static str) {
    for (at, end) in found {
        if spans.iter().any(|&(a, e, _)| a <= at && end <= e) {
            continue;
        }
        let mut joined = (at, end, None);
        spans.retain(|&(a, e, w)| {
            let apart = e <= at || end <= a;
            if !apart {
                joined = (joined.0.min(a), joined.1.max(e), joined.2.or(Some(w)));
            }
            apart
        });
        spans.push((joined.0, joined.1, joined.2.unwrap_or(with)));
    }
}

/// The places `word` stands alone in `text` (whatever its case), none overlapping another.
fn word_matches(text: &str, word: &str) -> Vec<(usize, usize)> {
    let mut found: Vec<Span> = Vec::new();
    mark(&mut found, Folded::new(text).matches(word, true), "");
    found.into_iter().map(|(at, end, _)| (at, end)).collect()
}

/// Every IP address in `text` that names a computer: not this machine to itself
/// (127.0.0.1, `::1`) nor "any address" (0.0.0.0, `::`). A log line has the one a session
/// reached, which need not be one the host's name resolves to here.
fn address_spans(text: &str) -> Vec<(usize, usize)> {
    let names = |ip: IpAddr| !ip.to_canonical().is_loopback() && !ip.is_unspecified();
    let mut found = Vec::new();
    // Runs of the characters an address is written with, then the address in each: an
    // IPv6 one, or IPv4 ones (which may have a port after them).
    let runs = |text: &str, base: usize, of: fn(char) -> bool| -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut at = 0;
        for part in text.split(|c| !of(c)) {
            let start = part.trim_start_matches('.');
            let from = at + part.len() - start.len();
            // The end of a sentence, or of a "name: " label.
            let run = start.trim_end_matches('.');
            if !run.is_empty() {
                out.push((base + from, base + from + run.len()));
            }
            // Past the part and the character that ended it.
            at += part.len();
            at += text[at..].chars().next().map_or(0, char::len_utf8);
        }
        out
    };
    for (at, end) in runs(text, 0, |c| c.is_ascii_hexdigit() || c == ':' || c == '.') {
        let run = &text[at..end];
        let v6 = [run, run.strip_suffix(':').unwrap_or(run)].into_iter().find_map(|r| r.parse::<std::net::Ipv6Addr>().ok().map(|ip| (ip, r.len())));
        if let Some((ip, len)) = v6 {
            // Not a path in code, as `crate::fd`.
            let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
            let path = word(text[..at].chars().next_back()) || word(text[end..].chars().next());
            if !path {
                if names(IpAddr::V6(ip)) {
                    found.push((at, at + len));
                }
                continue;
            }
        }
        for (at, end) in runs(run, at, |c| c.is_ascii_digit() || c == '.') {
            if text[at..end].parse::<std::net::Ipv4Addr>().is_ok_and(|ip| names(IpAddr::V4(ip))) {
                found.push((at, end));
            }
        }
    }
    found
}

/// The first label of a dotted name (DEV-HOST of DEV-HOST.corp.example); none for an IP
/// address or a name without dots.
fn first_label(name: &str) -> Option<&str> {
    if name.parse::<IpAddr>().is_ok() {
        return None;
    }
    name.split_once('.').map(|(first, _)| first).filter(|f| !f.is_empty())
}

/// The addresses `host` (`host`, `host:port`, `[v6]:port`) resolves to; none if it doesn't.
fn resolve(host: &str) -> Vec<IpAddr> {
    std::net::ToSocketAddrs::to_socket_addrs(&(host_name(host), 0)).map(|a| a.map(|a| a.ip()).collect()).unwrap_or_default()
}

/// The login name and home folder of this process's user, from the password database.
fn login() -> (Option<String>, Option<String>) {
    // SAFETY: passwd is plain data (integers and pointers); getpwuid_r fills it.
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buf: Vec<libc::c_char> = vec![0; 16384];
    let mut found: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: getpwuid_r writes only into `pw` and `buf` (sized as given); the strings it
    // points `pw` at are in `buf`, and are copied out below while `buf` is alive.
    let r = unsafe { libc::getpwuid_r(libc::getuid(), &mut pw, buf.as_mut_ptr(), buf.len(), &mut found) };
    if r != 0 || found.is_null() {
        return (None, None);
    }
    let text = |p: *const libc::c_char| (!p.is_null()).then(|| unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned());
    (text(pw.pw_name), text(pw.pw_dir))
}

/// This machine's host name.
fn local_host_name() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: gethostname writes at most `buf.len()` bytes into `buf`.
    if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Some(String::from_utf8_lossy(&buf[..end]).into_owned()).filter(|h| !h.is_empty())
}

/// The host part of `host`, `host:port`, `[v6]` or `[v6]:port` (a bare IPv6 address is
/// kept whole: its last group is not a port).
fn host_name(host: &str) -> &str {
    if let Some(inner) = host.strip_prefix('[') {
        return inner.split_once(']').map_or(inner, |(h, _)| h);
    }
    match host.split_once(':') {
        Some((h, port)) if !port.contains(':') && port.chars().all(|c| c.is_ascii_digit()) => h,
        _ => host,
    }
}

/// Every `CN = value` / `CN=value`: what follows `CN`, through its value (up to a comma,
/// quote, bracket or line end), to be replaced by ` = <name>`.
fn cn_spans(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut from = 0;
    while let Some(pos) = text[from..].find("CN") {
        let start = from + pos + 2;
        let after = &text[start..];
        let trimmed = after.trim_start_matches(' ');
        match trimmed.strip_prefix('=') {
            Some(value) => {
                let value = value.trim_start_matches(' ');
                let len = value.find([',', '"', '\n', '\r', ')', ']', '|', '\\']).unwrap_or(value.len());
                let end = text.len() - value.len() + len;
                spans.push((start, end, " = <name>"));
                from = end;
            }
            None => from = start,
        }
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_account_and_gateway_are_removed() {
        let s = Secrets::new("DEV-BOX.corp.example:3390", Some("gw.corp.example:443"), "CORP\\alice");
        let text = "connecting to dev-box.corp.example:3390 as CORP\\alice (json: \"CORP\\\\alice\"), \
                    subject CN = DEV-BOX.corp.example, user alice, domain corp, via GW.corp.example:443";
        let out = s.scrub(text).unwrap();
        for leaked in ["dev-box", "alice", "corp\\", "gw.corp", "3390"] {
            assert!(!out.to_ascii_lowercase().contains(leaked), "{leaked} left in: {out}");
        }
        assert!(out.contains("<host>") && out.contains("<account>") && out.contains("<gateway>"), "{out}");
    }

    #[test]
    fn the_vnc_server_and_its_user_are_removed() {
        let s = Secrets::new("", None, "").with_vnc("mac-mini.home.example:5901", "carol").with_password("hunter2!");
        let out = s.scrub("vnc: reached mac-mini.home.example:5901; MAC-MINI asks carol for a name and a password; port 5901").unwrap();
        for leaked in ["mac-mini", "home.example", "carol"] {
            assert!(!out.to_ascii_lowercase().contains(leaked), "{leaked} left in: {out}");
        }
        assert!(out.contains("<vnc-server>") && out.contains("<vnc-user>"), "{out}");
        // Its password is never published, placeholder or not.
        assert!(s.scrub("typed hunter2! by mistake").is_err());
        // Beside an RDP computer, each keeps its own placeholder.
        let s = Secrets::new("pc.corp.example", None, "CORP\\alice").with_vnc("192.0.2.7", "");
        assert_eq!(s.scrub("pc.corp.example and 192.0.2.7:5900").unwrap(), "<host> and <vnc-server>:5900");
    }

    #[test]
    fn ip_hosts_and_upn_accounts_work_too() {
        let s = Secrets::new("192.0.2.44", None, "bob@realm.example");
        let out = s.scrub("to 192.0.2.44 as bob@realm.example, bob in realm.example").unwrap();
        assert!(!out.contains("192.0.2.44") && !out.contains("bob") && !out.contains("realm.example"), "{out}");
    }

    #[test]
    fn certificate_names_go_even_for_ip_hosts() {
        let s = Secrets::new("192.0.2.44", None, "CORP\\alice");
        let out = s.scrub("subject: CN = DEV-BOX.corp.example\nissuer: CN=DEV-BOX.corp.example, O=x").unwrap();
        assert!(!out.contains("DEV-BOX"), "{out}");
        assert!(out.contains("subject: CN = <name>\n") && out.contains("O=x"), "{out}");
    }

    #[test]
    fn short_values_go_only_as_whole_words() {
        let s = Secrets::new("ab", None, "x\\me");
        assert_eq!(s.scrub("about me and ab, mean").unwrap(), "about <user> and <host>, mean");
        // A two-letter domain and user (found in the security review).
        let s = Secrets::new("192.0.2.44", None, "EC\\hl");
        let out = s.scrub("signed in as EC\\hl; user hl, domain ec; check echo").unwrap();
        assert_eq!(out, "signed in as <account>; user <user>, domain <domain>; check echo");
    }

    #[test]
    fn ipv6_hosts_lose_their_brackets_and_port() {
        assert_eq!(host_name("[2001:db8::5]:3390"), "2001:db8::5");
        assert_eq!(host_name("[2001:db8::5]"), "2001:db8::5");
        assert_eq!(host_name("2001:db8::5"), "2001:db8::5");
        assert_eq!(host_name("box.example:3390"), "box.example");
        let s = Secrets::new("[2001:db8::5]:3390", None, "CORP\\alice");
        let out = s.scrub("connecting to 2001:db8::5 port 3390").unwrap();
        assert!(!out.contains("2001:db8::5"), "{out}");
    }

    #[test]
    fn results_holding_the_password_are_refused() {
        let s = Secrets::new("192.0.2.44", None, "CORP\\alice").with_password("alice-Pa\"ss\\w|rd");
        let fine = s.scrub("signed in as CORP\\alice; note: the sign-in took a while").unwrap();
        assert_eq!(fine, "signed in as <account>; note: the sign-in took a while");
        // As typed in a note, JSON-escaped, and as the Markdown table writes `|`. It holds
        // the user name, so it is looked for before the name is replaced.
        for text in ["note: typed alice-Pa\"ss\\w|rd by mistake", "{\"note\": \"alice-Pa\\\"ss\\\\w|rd\"}", "| note: alice-Pa\"ss\\w/rd |"] {
            let e = s.scrub(text).unwrap_err();
            assert!(e.contains("password") && !e.contains("Pa\"ss"), "{text}: {e}");
        }
        // The password is case-sensitive: another case of it is not it.
        assert!(s.scrub("ALICE-PA\"SS\\W|RD").is_ok());
        // A very short one counts only as a whole word.
        let s = Secrets::new("192.0.2.44", None, "CORP\\alice").with_password("q7");
        assert!(s.scrub("q71 and aq7").is_ok());
        assert!(s.scrub("typed q7 here").is_err());
        // No password (a run on the test server alone): nothing is refused for it.
        assert!(Secrets::new("", None, "").with_password("").scrub("anything").is_ok());
    }

    #[test]
    fn this_machines_home_login_and_name_are_removed() {
        let mut s = Secrets::new("192.0.2.44", None, "CORP\\alice");
        let homes = [Some("/home/devuser/".to_string()), Some("/home/devuser".to_string()), Some("/".to_string()), None];
        s.add_local(&homes, &[Some("devuser".into()), Some("devuser".into()), None], Some("devbox.lan"));
        let text = "ERROR dli_fname=/home/devuser/.cache/rustytsc/target/libwinpr3.so; \
                    panicked at /HOME/DEVUSER/src/x.rs; devuser2 on devbox.lan (devbox); devboxes";
        let out = s.scrub(text).unwrap();
        assert_eq!(
            out,
            "ERROR dli_fname=~/.cache/rustytsc/target/libwinpr3.so; \
             panicked at ~/src/x.rs; devuser2 on <local-host> (<local-host>); devboxes"
        );
        // The login name alone, as a whole word.
        assert_eq!(s.scrub("user devuser, not devusers").unwrap(), "user <local-user>, not devusers");
        // "/" as the home folder would scrub every slash: left out; and "localhost" is no name.
        let mut s = Secrets::default();
        s.add_local(&[Some("/".into())], &[], Some("localhost"));
        assert_eq!(s.scrub("/usr/lib on localhost").unwrap(), "/usr/lib on localhost");
    }

    #[test]
    fn the_real_home_folder_goes_too() {
        let s = Secrets::default().with_local();
        if let Some(home) = std::env::var("HOME").ok().map(|h| h.trim_end_matches('/').to_string()).filter(|h| h.len() > 1) {
            assert_eq!(s.scrub(&format!("at {home}/.cache/x")).unwrap(), "at ~/.cache/x");
        }
    }

    #[test]
    fn a_upn_accounts_netbios_domain_is_removed() {
        let s = Secrets::new("192.0.2.44", None, "alice@corp.example");
        let out = s.scrub("signed in as CORP\\alice (json CORP\\\\alice); corporate corp.example").unwrap();
        assert_eq!(out, "signed in as <domain>\\<user> (json <domain>\\\\<user>); corporate <domain>");
        // A dotted domain typed as DOMAIN\user: its first label too.
        let s = Secrets::new("192.0.2.44", None, "corp.example\\alice");
        assert_eq!(s.scrub("CORP\\alice").unwrap(), "<domain>\\<user>");
    }

    /// Review 2026-12-20 #103: names that are also words in the placeholders ("user",
    /// "host", "name") are removed, not refused for being found in the placeholders.
    #[test]
    fn names_found_in_the_placeholders_dont_block_the_results() {
        let s = Secrets::new("host", None, "DESKTOP-1\\user");
        let out = s.scrub("another user as DESKTOP-1\\user on host, a username").unwrap();
        assert_eq!(out, "another <user> as <account> on <host>, a <user>name");
        // A local login "user" against the remote account's placeholder and its own.
        let mut s = Secrets::new("192.0.2.44", None, "CORP\\alice");
        s.add_local(&[], &[Some("user".into())], Some("name"));
        let out = s.scrub("user alice on name; CN = box, users").unwrap();
        assert_eq!(out, "<local-user> <user> on <local-host>; CN = <name>, users");
        let mut s = Secrets::new("192.0.2.44", None, "CORP\\local");
        s.add_local(&[], &[Some("local".into())], Some("host"));
        assert_eq!(s.scrub("local host").unwrap(), "<user> <local-host>");
    }

    /// Review 2026-12-20 #104: a word holding punctuation, found overlapping itself.
    #[test]
    fn overlapping_words_with_punctuation_dont_panic() {
        let mut s = Secrets::new("192.0.2.44", None, "CORP\\alice");
        s.add_local(&[], &[Some("x-x".into())], Some("pc-pc"));
        assert_eq!(s.scrub("pc-pc-pc and x-x-x").unwrap(), "<local-host> and <local-user>");
        assert_eq!(word_matches("a-a-a", "a-a"), [(0, 5)]);
        let s = Secrets::new("192.0.2.44", None, "CORP\\alice").with_password("!!");
        assert!(s.scrub("typed !!! there").is_err());
        assert!(s.scrub("typed !? there").is_ok());
    }

    #[test]
    fn the_gateways_short_name_and_addresses_are_removed() {
        let s = Secrets::new("192.0.2.44", Some("rdgw.corp.example:443"), "CORP\\alice");
        let out = s.scrub("rdgw: connect failed; via RDGW.corp.example:443; rdgws stays").unwrap();
        assert_eq!(out, "<gateway>: connect failed; via <gateway>; rdgws stays");
        // Its addresses (an address literal resolves without the network).
        let s = Secrets::new("192.0.2.44", None, "CORP\\alice").with_gateway_addresses("192.0.2.9:443");
        assert_eq!(s.scrub("connect to 192.0.2.9:443 failed").unwrap(), "connect to <gateway>:443 failed");
        let mut s = Secrets::new("192.0.2.44", Some("rdgw.corp.example"), "CORP\\alice");
        s.add_ips(["198.51.100.7".parse().unwrap(), "2001:db8::9".parse().unwrap()], "<gateway>");
        assert_eq!(s.scrub("198.51.100.7 or 2001:db8::9").unwrap(), "<gateway> or <gateway>");
    }

    /// Two values where one's end is the other's start: nothing of either stays.
    #[test]
    fn overlapping_secrets_leave_no_part() {
        let s = Secrets::new("db1.corp.example", Some("corp.example.net"), "OTHER\\alice");
        assert_eq!(s.scrub("at db1.corp.example.net now").unwrap(), "at <host> now");
        // Over the end of a certificate's name too.
        let s = Secrets::new("a,b.example", None, "OTHER\\alice");
        assert_eq!(s.scrub("CN = a,b.example\nnext").unwrap(), "CN = <name>\nnext");
    }

    /// The last check reads what is kept, so it fails when a value was missed.
    #[test]
    fn a_secret_left_in_the_text_is_refused() {
        let s = Secrets::new("pc.corp.example", None, "EC\\alice");
        let text = "alice at PC.corp.example, domain ec";
        let (user, host, domain) = ((0, 5, "<user>"), (9, 24, "<host>"), (33, 35, "<domain>"));
        assert_eq!(s.check_kept(text, &[user, host, domain]), Ok(()));
        for (missed, spans) in [("<user>", [host, domain]), ("<host>", [user, domain]), ("<domain>", [user, host])] {
            let e = s.check_kept(text, &spans).unwrap_err();
            assert!(e.contains(missed) && !e.contains("alice") && !e.contains("corp"), "{missed}: {e}");
        }
        // A part of one left (the first span ends early), and spans that overlap.
        assert!(s.check_kept(text, &[(0, 5, ""), (9, 12, ""), (33, 35, "")]).is_ok(), "pc alone is no value");
        assert!(s.check_kept(text, &[(0, 2, ""), host, domain]).is_ok(), "nor is a part of the name");
        assert!(s.check_kept(text, &[(0, 12, ""), host, domain]).is_err());
        // "ec" at the edge of what is kept is no word of its own if it was in one.
        assert!(s.check_kept("alicec", &[(0, 4, "")]).is_ok());
    }

    /// An account of this computer, typed as `.\user`: its domain is a dot, no name.
    #[test]
    fn a_dot_for_the_domain_takes_no_dots_away() {
        let s = Secrets::new("192.0.2.44", None, ".\\alice");
        assert_eq!(s.scrub("(exit 1). Next ... ./x of .\\alice, alice").unwrap(), "(exit 1). Next ... ./x of <account>, <user>");
    }

    /// Names in any script, in any case; the letters around them stay as they were.
    #[test]
    fn names_are_found_in_any_case() {
        let s = Secrets::new("bücher.example", None, "CORP\\Élodie");
        assert_eq!(s.scrub("ÉLODIE, élodie at BÜCHER.example; Été").unwrap(), "<user>, <user> at <host>; Été");
        // A letter whose other case has another length (İ), before and in the name.
        let s = Secrets::new("192.0.2.44", None, "CORP\\İpek");
        assert_eq!(s.scrub("İİ İPEK ß İpek").unwrap(), "İİ <user> ß <user>");
        let s = Secrets::new("192.0.2.44", None, "CORP\\νίκος");
        assert_eq!(s.scrub("ΝΊΚΟΣ").unwrap(), "<user>");
    }

    /// An address no lookup gave (the name moved, or no longer resolves) goes all the same.
    #[test]
    fn unknown_addresses_are_removed() {
        let s = Secrets::new("pc.corp.example", None, "CORP\\alice");
        assert_eq!(
            s.scrub("reached 203.0.113.9:3389, [2001:db8::7]:3389 and ::ffff:203.0.113.9: refused by 203.0.113.9.").unwrap(),
            "reached <address>:3389, [<address>]:3389 and <address>: refused by <address>."
        );
        // This machine to itself, any address, and what only looks like one.
        for kept in ["127.0.0.1:33890", "[::1]:5975", "0.0.0.0", "::", "FreeRDP 3.33.1", "at 12:30:45.678", "sha256:aa:bb:cc", "winpr::fd", "crate::dead::core", "1.2.3.4.5", "é 1. a: b."] {
            assert_eq!(s.scrub(kept).unwrap(), kept);
        }
        // One known for the host's keeps its placeholder.
        let s = s.with_addresses("203.0.113.9");
        assert_eq!(s.scrub("203.0.113.9 and 203.0.113.10").unwrap(), "<host> and <address>");
    }

    #[test]
    fn the_shared_usb_device_is_removed() {
        let s = Secrets::new("", None, "").with_usb_device("1a2b:3C4d");
        assert_eq!(s.scrub("/usb:id:1a2b:3c4d").unwrap(), "/usb:id:<usb-device>");
        assert_eq!(s.scrub("libusb_open [b=0x01,VID=0x1A2B,PID=0x3C4D]: error").unwrap(), "libusb_open [b=0x01,<usb-device>]: error");
    }
}
