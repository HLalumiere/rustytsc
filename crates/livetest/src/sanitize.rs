//! Results that get committed must not name the host or the account: every field is
//! scrubbed of the host (with and without the port, its DNS name and IP addresses), the
//! gateway (the same), the domain and the username, in plain and JSON-escaped form, and
//! of this machine's own names (the home folder, the login name and the host name), which
//! log lines and skip reasons carry. Anything left afterwards makes the write fail
//! instead of committing it. The password is never replaced: results that hold it are
//! not written at all.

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
        s
    }

    /// Add the IP addresses `host` resolves to (the runner does; tests don't, to stay offline).
    pub fn with_addresses(mut self, host: &str) -> Self {
        self.add_ips(resolve(host), "<host>");
        self
    }

    /// Add the IP addresses the gateway resolves to: a connect error names them.
    pub fn with_gateway_addresses(mut self, gateway: &str) -> Self {
        self.add_ips(resolve(gateway), "<gateway>");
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
        if v.is_empty() {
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
        if !v.is_empty() && !self.words.iter().any(|(s, _)| s.eq_ignore_ascii_case(v)) {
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

    /// `text` with every secret replaced (case-insensitively), or an error naming what
    /// couldn't be removed.
    pub fn scrub(&self, text: &str) -> Result<String, String> {
        // Before anything is replaced: a password holding the user name would no longer
        // be found once the name is.
        if self.holds_forbidden(text) {
            return Err("the password is in the results (in a note, or a log line); not writing them".into());
        }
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
        let lower = text.to_ascii_lowercase();
        let mut spans = cn_spans(text);
        for (secret, placeholder) in &pairs {
            mark(&mut spans, &lower, text, secret, false, placeholder);
        }
        for (word, placeholder) in &words {
            mark(&mut spans, &lower, text, word, true, placeholder);
        }
        // Whatever is left is looked for in the text that stays as it was.
        let what = |placeholder: &str| if placeholder == "~" { "home folder".to_string() } else { format!("{placeholder} value") };
        let left = |v: &str, whole: bool| matches(&lower, text, v, whole).any(|(at, end)| !overlaps(&spans, at, end));
        for (secret, placeholder) in &pairs {
            if left(secret, false) {
                return Err(format!("a {} is still in the results; not writing them", what(placeholder)));
            }
        }
        for (word, placeholder) in &words {
            if left(word, true) {
                return Err(format!("a {} is still in the results; not writing them", what(placeholder)));
            }
        }
        spans.sort_by_key(|s| s.0);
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
}

/// A part of the text to replace: start, end (bytes) and what goes in its place.
type Span = (usize, usize, &'static str);

fn overlaps(spans: &[Span], at: usize, end: usize) -> bool {
    spans.iter().any(|&(a, e, _)| at < e && a < end)
}

/// Every place `needle` is in `text` (case-insensitively, ASCII; `lower` is `text` in
/// lower case), overlapping ones too; with `whole`, only where it stands alone: not next
/// to a letter or digit on either side.
fn matches<'a>(lower: &'a str, text: &'a str, needle: &str, whole: bool) -> impl Iterator<Item = (usize, usize)> + 'a {
    let needle = needle.to_ascii_lowercase();
    let step = needle.chars().next().map_or(1, char::len_utf8);
    let alnum = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let mut from = 0;
    std::iter::from_fn(move || {
        if needle.is_empty() {
            return None;
        }
        while let Some(pos) = lower.get(from..)?.find(&needle) {
            let at = from + pos;
            let end = at + needle.len();
            from = at + step;
            if !whole || (!alnum(text[..at].chars().next_back()) && !alnum(text[end..].chars().next())) {
                return Some((at, end));
            }
        }
        None
    })
}

/// Mark each place `needle` is that no other mark covers yet, to be replaced by `with`.
fn mark(spans: &mut Vec<Span>, lower: &str, text: &str, needle: &str, whole: bool, with: &'static str) {
    for (at, end) in matches(lower, text, needle, whole) {
        if !overlaps(spans, at, end) {
            spans.push((at, end, with));
        }
    }
}

/// The places `word` stands alone in `text` (case-insensitively, ASCII), none
/// overlapping another.
fn word_matches(text: &str, word: &str) -> Vec<(usize, usize)> {
    let lower = text.to_ascii_lowercase();
    let mut found: Vec<Span> = Vec::new();
    mark(&mut found, &lower, text, word, true, "");
    found.into_iter().map(|(at, end, _)| (at, end)).collect()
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
        assert_eq!(s.scrub("pc-pc-pc and x-x-x").unwrap(), "<local-host>-pc and <local-user>-x");
        assert_eq!(word_matches("a-a-a", "a-a"), [(0, 3)]);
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
}
