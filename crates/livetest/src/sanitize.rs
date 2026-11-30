//! Results that get committed must not name the host or the account: every field is
//! scrubbed of the host (with and without the port, its DNS name and IP addresses), the
//! gateway, the domain and the username, in plain and JSON-escaped form. Anything left
//! afterwards makes the write fail instead of committing it.

/// Values to remove, with their placeholders.
#[derive(Debug, Default, Clone)]
pub struct Secrets {
    pairs: Vec<(String, &'static str)>,
}

impl Secrets {
    /// Secrets for this run: host (`host` or `host:port`), gateway, `DOMAIN\user` or
    /// `user@realm`. See [`with_addresses`](Self::with_addresses) for its IP addresses.
    pub fn new(host: &str, gateway: Option<&str>, account: &str) -> Self {
        let mut s = Self::default();
        let name = host.rsplit_once(':').filter(|(_, p)| p.chars().all(|c| c.is_ascii_digit())).map_or(host, |(h, _)| h);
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
            if let Some((h, _)) = g.rsplit_once(':') {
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
        s.pairs.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
        s
    }

    /// Add the IP addresses `host` resolves to (the runner does; tests don't, to stay offline).
    pub fn with_addresses(mut self, host: &str) -> Self {
        let name = host.rsplit_once(':').filter(|(_, p)| p.chars().all(|c| c.is_ascii_digit())).map_or(host, |(h, _)| h);
        if let Ok(addrs) = std::net::ToSocketAddrs::to_socket_addrs(&(name, 0)) {
            for a in addrs {
                self.add(&a.ip().to_string(), "<host>");
            }
        }
        self.pairs.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
        self
    }

    /// Add a secret and its JSON-escaped form (backslashes doubled). Very short values
    /// are kept out: they would scrub ordinary words.
    fn add(&mut self, v: &str, placeholder: &'static str) {
        let v = v.trim();
        if v.chars().count() < 3 {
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
        for (secret, placeholder) in &self.pairs {
            if contains_ci(&out, secret) {
                return Err(format!("a {placeholder} value is still in the results; not writing them"));
            }
        }
        Ok(out)
    }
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
    fn short_values_dont_scrub_ordinary_text() {
        let s = Secrets::new("ab", None, "x\\me");
        assert_eq!(s.scrub("about me and ab").unwrap(), "about me and ab");
    }
}
