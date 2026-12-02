//! Results that get committed must not name the host or the account: every field is
//! scrubbed of the host (with and without the port, its DNS name and IP addresses), the
//! gateway, the domain and the username, in plain and JSON-escaped form. Anything left
//! afterwards makes the write fail instead of committing it.

/// Values to remove, with their placeholders.
#[derive(Debug, Default, Clone)]
pub struct Secrets {
    pairs: Vec<(String, &'static str)>,
    /// Values too short to remove wherever they appear (they would scrub ordinary
    /// words): removed only as whole words.
    words: Vec<(String, &'static str)>,
}

impl Secrets {
    /// Secrets for this run: host (`host` or `host:port`), gateway, `DOMAIN\user` or
    /// `user@realm`. See [`with_addresses`](Self::with_addresses) for its IP addresses.
    pub fn new(host: &str, gateway: Option<&str>, account: &str) -> Self {
        let mut s = Self::default();
        let name = host_name(host);
        s.add(host, "<host>");
        s.add(name, "<host>");
        // A dotted name's first label (DEV-HOST of DEV-HOST.corp.example) shows up in
        // certificates and logs too.
        if name.parse::<std::net::IpAddr>().is_err() {
            if let Some((first, _)) = name.split_once('.') {
                s.add(first, "<host>");
            }
        }
        if let Some(g) = gateway.filter(|g| !g.is_empty()) {
            s.add(g, "<gateway>");
            if let Some(h) = Some(host_name(g)).filter(|h| *h != g) {
                s.add(h, "<gateway>");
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
        }
        // Longest first, so `DOMAIN\user` goes before `user`.
        s.pairs.sort_by_key(|p| std::cmp::Reverse(p.0.len()));
        s
    }

    /// Add the IP addresses `host` resolves to (the runner does; tests don't, to stay offline).
    pub fn with_addresses(mut self, host: &str) -> Self {
        let name = host_name(host);
        if let Ok(addrs) = std::net::ToSocketAddrs::to_socket_addrs(&(name, 0)) {
            for a in addrs {
                self.add(&a.ip().to_string(), "<host>");
            }
        }
        self.pairs.sort_by_key(|p| std::cmp::Reverse(p.0.len()));
        self
    }

    /// Add a secret and its JSON-escaped form (backslashes doubled). Values under three
    /// characters would scrub parts of ordinary words, so they go only as whole words.
    fn add(&mut self, v: &str, placeholder: &'static str) {
        let v = v.trim();
        if v.is_empty() {
            return;
        }
        if v.chars().count() < 3 {
            if !self.words.iter().any(|(s, _)| s.eq_ignore_ascii_case(v)) {
                self.words.push((v.to_string(), placeholder));
            }
            return;
        }
        for form in [v.to_string(), v.replace('\\', "\\\\")] {
            if !self.pairs.iter().any(|(s, _)| s.eq_ignore_ascii_case(&form)) {
                self.pairs.push((form, placeholder));
            }
        }
    }

    /// `text` with every secret replaced (case-insensitively), or an error naming what
    /// couldn't be removed.
    pub fn scrub(&self, text: &str) -> Result<String, String> {
        // Certificate subjects and issuers name the host even when it was typed as an IP.
        let mut out = scrub_cn(text);
        for (secret, placeholder) in &self.pairs {
            out = replace_ci(&out, secret, placeholder);
        }
        for (word, placeholder) in &self.words {
            out = replace_word_ci(&out, word, placeholder);
        }
        for (secret, placeholder) in &self.pairs {
            if contains_ci(&out, secret) {
                return Err(format!("a {placeholder} value is still in the results; not writing them"));
            }
        }
        for (word, placeholder) in &self.words {
            if replace_word_ci(&out, word, "") != out {
                return Err(format!("a {placeholder} value is still in the results; not writing them"));
            }
        }
        Ok(out)
    }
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

/// Case-insensitive (ASCII) replacement of `word` in `hay` where it stands alone: not
/// next to a letter or digit on either side.
fn replace_word_ci(hay: &str, word: &str, with: &str) -> String {
    let (lh, lw) = (hay.to_ascii_lowercase(), word.to_ascii_lowercase());
    let alnum = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let mut out = String::with_capacity(hay.len());
    let mut i = 0;
    let mut from = 0;
    while let Some(pos) = lh[from..].find(&lw) {
        let at = from + pos;
        let end = at + lw.len();
        if !alnum(hay[..at].chars().next_back()) && !alnum(hay[end..].chars().next()) {
            out.push_str(&hay[i..at]);
            out.push_str(with);
            i = end;
        }
        from = at + lw.chars().next().map_or(1, char::len_utf8);
    }
    out.push_str(&hay[i..]);
    out
}

/// Every `CN = value` / `CN=value` with its value (up to a comma, quote, bracket or line
/// end) replaced by `<name>`.
fn scrub_cn(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find("CN") {
        let after = &rest[pos + 2..];
        let trimmed = after.trim_start_matches(' ');
        if let Some(value) = trimmed.strip_prefix('=') {
            let value = value.trim_start_matches(' ');
            let end = value.find([',', '"', '\n', '\r', ')', ']', '|', '\\']).unwrap_or(value.len());
            out.push_str(&rest[..pos]);
            out.push_str("CN = <name>");
            rest = &value[end..];
        } else {
            out.push_str(&rest[..pos + 2]);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Case-insensitive (ASCII) replacement of every `needle` in `hay`.
fn replace_ci(hay: &str, needle: &str, with: &str) -> String {
    let (lh, ln) = (hay.to_ascii_lowercase(), needle.to_ascii_lowercase());
    let mut out = String::with_capacity(hay.len());
    let mut i = 0;
    while let Some(pos) = lh[i..].find(&ln) {
        out.push_str(&hay[i..i + pos]);
        out.push_str(with);
        i += pos + ln.len();
    }
    out.push_str(&hay[i..]);
    out
}

fn contains_ci(hay: &str, needle: &str) -> bool {
    hay.to_ascii_lowercase().contains(&needle.to_ascii_lowercase())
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
}
