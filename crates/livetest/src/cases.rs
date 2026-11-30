//! The test catalogue (`tests/live/cases.toml`) and the `.rdp` files generated from it.
//!
//! Every file is written from scratch: the host (and gateway, and chosen monitors) the
//! runner asked for, then the case's own keys. Values may use `{host}`, `{gateway}`,
//! `{monitors}` (the chosen ids, comma-separated) and `{monitors_subset}` (the first two).

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

/// The whole catalogue.
#[derive(Debug, Deserialize)]
pub struct Catalogue {
    #[serde(rename = "case")]
    pub cases: Vec<Case>,
}

/// One live test case.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    pub id: String,
    pub area: String,
    pub title: String,
    /// `.rdp` keys: `"screen mode id" = "i:2"` (type and value, as in the file).
    #[serde(default)]
    pub rdp: BTreeMap<String, String>,
    /// Raw lines appended as they are (odd or invalid lines, duplicates).
    #[serde(default)]
    pub raw: Vec<String>,
    /// Don't write `full address` (the case sets its own, or uses `/v:`).
    #[serde(default)]
    pub no_address: bool,
    /// `utf16` (mstsc's format, the default) or `utf8`.
    #[serde(default = "utf16")]
    pub encoding: String,
    /// Extra switches after the file.
    #[serde(default)]
    pub args: Vec<String>,
    /// Extra environment.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Capabilities the case needs (see `--capabilities`, plus the runner's own:
    /// `gateway`, `monitors2`, `monitors3`, `system-freerdp`, `not-built`).
    #[serde(default)]
    pub requires: Vec<String>,
    /// `normal` (the runner's credentials), `wrong-first` (a wrong password first, then
    /// the terminal prompt), `prompt` (none: you type them) or `none` (no connection).
    #[serde(default = "normal")]
    pub credentials: String,
    /// `debug`, `release` or `system` (the system-FreeRDP build).
    #[serde(default = "debug")]
    pub build: String,
    /// Run this instead of connecting (e.g. `/l`); the file isn't used.
    #[serde(default)]
    pub no_connect: bool,
    pub steps: String,
    pub pass: String,
    /// Log lines (substrings) that must appear, and that mustn't.
    #[serde(default)]
    pub require_log: Vec<String>,
    #[serde(default)]
    pub forbid_log: Vec<String>,
    /// `ERROR` lines containing one of these don't fail the error check.
    #[serde(default)]
    pub allow_errors: Vec<String>,
    /// `zero`, `nonzero` or `any`.
    #[serde(default = "zero")]
    pub exit: String,
    /// Sample the session's CPU for 15 s (after you press Enter) and fail above this
    /// share of one core, in percent.
    #[serde(default)]
    pub max_cpu: Option<f64>,
}

fn utf16() -> String {
    "utf16".into()
}
fn normal() -> String {
    "normal".into()
}
fn debug() -> String {
    "debug".into()
}
fn zero() -> String {
    "zero".into()
}

/// What the runner asked for, filled into every case.
#[derive(Debug, Clone, Default)]
pub struct Target {
    /// `host` or `host:port`.
    pub host: String,
    pub gateway: Option<String>,
    /// Chosen monitor ids (as `/l` numbers them).
    pub monitors: Vec<u32>,
}

impl Target {
    /// `s` with the placeholders filled in.
    pub fn fill(&self, s: &str) -> String {
        let ids = |v: &[u32]| v.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        s.replace("{host}", &self.host)
            .replace("{gateway}", self.gateway.as_deref().unwrap_or(""))
            .replace("{monitors_subset}", &ids(&self.monitors[..self.monitors.len().min(2)]))
            .replace("{monitors}", &ids(&self.monitors))
    }
}

impl Catalogue {
    /// Parse and check the catalogue: unique ids, known option values.
    pub fn parse(text: &str) -> Result<Self, String> {
        let c: Catalogue = toml::from_str(text).map_err(|e| e.to_string())?;
        let mut seen = std::collections::BTreeSet::new();
        for case in &c.cases {
            if !seen.insert(case.id.as_str()) {
                return Err(format!("case {} appears twice", case.id));
            }
            let check = |what: &str, v: &str, ok: &[&str]| {
                if ok.contains(&v) {
                    Ok(())
                } else {
                    Err(format!("case {}: {what} must be one of {ok:?}, not {v:?}", case.id))
                }
            };
            check("encoding", &case.encoding, &["utf16", "utf8"])?;
            check("credentials", &case.credentials, &["normal", "wrong-first", "prompt", "none"])?;
            check("build", &case.build, &["debug", "release", "system"])?;
            check("exit", &case.exit, &["zero", "nonzero", "any"])?;
            for v in case.rdp.values() {
                let ty = v.split_once(':').map(|(t, _)| t);
                if !matches!(ty, Some("s" | "i" | "b")) {
                    return Err(format!("case {}: rdp value {v:?} must start with s:, i: or b:", case.id));
                }
            }
        }
        Ok(c)
    }

    /// Read `path`.
    pub fn load(path: &Path) -> Result<Self, String> {
        Self::parse(&std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?)
    }
}

impl Case {
    /// The file's text for `target`.
    pub fn text(&self, target: &Target) -> String {
        let mut lines = Vec::new();
        if !self.no_address {
            lines.push(format!("full address:s:{}", target.host));
        }
        if let Some(g) = &target.gateway {
            if !g.is_empty() && !self.rdp.contains_key("gatewayhostname") {
                lines.push(format!("gatewayhostname:s:{g}"));
                lines.push("gatewayusagemethod:i:1".into());
            }
        }
        for (k, v) in &self.rdp {
            lines.push(format!("{k}:{}", target.fill(v)));
        }
        lines.extend(self.raw.iter().map(|l| target.fill(l)));
        lines.join("\r\n") + "\r\n"
    }

    /// Write the case's file into `dir` as `<id>.rdp`.
    pub fn write(&self, target: &Target, dir: &Path) -> Result<std::path::PathBuf, String> {
        let mut f = rdpfile::RdpFile::parse_str(&self.text(target));
        f.set_encoding(if self.encoding == "utf8" { rdpfile::Encoding::Utf8 { bom: false } } else { rdpfile::Encoding::Utf16Le { bom: true } });
        let path = dir.join(format!("{}.rdp", self.id));
        f.write(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(path)
    }

    /// The switches, filled in.
    pub fn args(&self, target: &Target) -> Vec<String> {
        self.args.iter().map(|a| target.fill(a)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalogue() -> Catalogue {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/live/cases.toml");
        Catalogue::load(&path).expect("catalogue parses")
    }

    #[test]
    fn every_case_generates_a_file_that_parses_back() {
        let target = Target { host: "test-host.example:3390".into(), gateway: Some("gw.example".into()), monitors: vec![0, 1, 2] };
        let dir = std::env::temp_dir().join(format!("livetest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = catalogue();
        assert!(c.cases.len() >= 40, "{} cases", c.cases.len());
        for case in &c.cases {
            let path = case.write(&target, &dir).unwrap();
            let f = rdpfile::RdpFile::read(&path).unwrap();
            if !case.no_address {
                assert_eq!(f.get_str("full address"), Some("test-host.example:3390"), "{}", case.id);
            }
            for (k, v) in &case.rdp {
                let (_, want) = v.split_once(':').unwrap();
                let want = target.fill(want);
                let got = f.get(k).map(|e| e.str_value().to_string());
                assert_eq!(got.as_deref(), Some(want.as_str()), "case {} key {k}", case.id);
            }
            let utf8 = matches!(f.encoding(), rdpfile::Encoding::Utf8 { .. });
            assert_eq!(utf8, case.encoding == "utf8", "case {} encoding", case.id);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn placeholders_fill_in() {
        let t = Target { host: "h:1".into(), gateway: None, monitors: vec![2, 0, 1] };
        assert_eq!(t.fill("/v:{host} {monitors} {monitors_subset}"), "/v:h:1 2,0,1 2,0");
    }

    #[test]
    fn bad_catalogues_are_rejected() {
        let one = "[[case]]\nid=\"X\"\narea=\"a\"\ntitle=\"t\"\nsteps=\"s\"\npass=\"p\"\n";
        assert!(Catalogue::parse(one).is_ok());
        assert!(Catalogue::parse(&format!("{one}{one}")).is_err(), "duplicate ids");
        assert!(Catalogue::parse(&one.replace("steps", "build=\"fast\"\nsteps")).is_err());
        assert!(Catalogue::parse(&one.replace("steps", "rdp={k=\"x:1\"}\nsteps")).is_err());
        assert!(Catalogue::parse(&one.replace("steps", "colour=\"red\"\nsteps")).is_err(), "unknown field");
    }
}
