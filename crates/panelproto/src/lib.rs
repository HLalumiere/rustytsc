//! Messages between the live test runner (`crates/livetest`) and the session's test panel
//! (`crates/session/src/app/testpanel.rs`), one per line over two pipes. The runner passes
//! `--test-fd=<in>,<out>`: the session reads [`ToSession`] lines from `in` and
//! writes [`ToRunner`] lines to `out`.
//!
//! A line is tab-separated fields; `\`, tab and newline inside a field are escaped as
//! `\\`, `\t` and `\n`.

/// The session's option naming the two descriptors.
pub const OPTION: &str = "--test-fd";

/// What the runner tells the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToSession {
    /// Show a case: its checks, and one button (`button`, e.g. "Done") that answers
    /// [`ToRunner::Done`]. A check is its lines in the order to show them, `true` for
    /// what to see, `false` for a step before or after it. On the line, a check is one
    /// field, a line of it starting `=` for what to see and `-` for a step.
    Case { id: String, title: String, progress: String, button: String, expect: Vec<Vec<(bool, String)>> },
    /// The case's automatic checks (ok, text); the panel now offers the verdict buttons.
    Checks { checks: Vec<(bool, String)> },
    /// Show nothing (an automatic case, or one judged in the terminal).
    Hide,
    /// Disconnect, as if the window were closed.
    Close,
}

/// What the panel tells the runner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToRunner {
    /// The case's button was clicked.
    Done,
    /// A verdict button: `p`, `f`, `s` or `r`.
    Verdict(char),
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

fn line(fields: &[&str]) -> String {
    fields.iter().map(|f| escape(f)).collect::<Vec<_>>().join("\t") + "\n"
}

fn fields(l: &str) -> Vec<String> {
    l.trim_end_matches(['\r', '\n']).split('\t').map(unescape).collect()
}

impl ToSession {
    /// One line, newline included.
    pub fn encode(&self) -> String {
        match self {
            ToSession::Case { id, title, progress, button, expect } => {
                let mut f = vec!["case".to_string(), id.clone(), title.clone(), progress.clone(), button.clone()];
                f.extend(expect.iter().map(|c| c.iter().map(|(see, text)| format!("{}{text}", if *see { '=' } else { '-' })).collect::<Vec<_>>().join("\n")));
                line(&f.iter().map(String::as_str).collect::<Vec<_>>())
            }
            ToSession::Checks { checks } => {
                let mut f = vec!["checks".to_string()];
                for (ok, text) in checks {
                    f.push(if *ok { "1" } else { "0" }.into());
                    f.push(text.clone());
                }
                line(&f.iter().map(String::as_str).collect::<Vec<_>>())
            }
            ToSession::Hide => line(&["hide"]),
            ToSession::Close => line(&["close"]),
        }
    }

    /// Parse one line; `None` if it isn't a message.
    pub fn decode(l: &str) -> Option<Self> {
        let f = fields(l);
        match f.first()?.as_str() {
            "case" if f.len() >= 5 => Some(ToSession::Case {
                id: f[1].clone(),
                title: f[2].clone(),
                progress: f[3].clone(),
                button: f[4].clone(),
                expect: f[5..]
                    .iter()
                    .map(|c| {
                        // A line with neither mark is shown as what to see.
                        let line = |l: &str| l.strip_prefix('-').map_or_else(|| (true, l.strip_prefix('=').unwrap_or(l).to_string()), |s| (false, s.to_string()));
                        c.split('\n').map(line).collect()
                    })
                    .collect(),
            }),
            "checks" if f.len() % 2 == 1 => Some(ToSession::Checks { checks: f[1..].chunks(2).map(|c| (c[0] == "1", c[1].clone())).collect() }),
            "hide" => Some(ToSession::Hide),
            "close" => Some(ToSession::Close),
            _ => None,
        }
    }
}

impl ToRunner {
    /// One line, newline included.
    pub fn encode(&self) -> String {
        match self {
            ToRunner::Done => line(&["done"]),
            ToRunner::Verdict(c) => line(&["verdict", &c.to_string()]),
        }
    }

    /// Parse one line; `None` if it isn't a message.
    pub fn decode(l: &str) -> Option<Self> {
        let f = fields(l);
        match (f.first()?.as_str(), f.get(1).and_then(|v| v.chars().next())) {
            ("done", _) => Some(ToRunner::Done),
            ("verdict", Some(c @ ('p' | 'f' | 's' | 'r'))) if f.len() == 2 => Some(ToRunner::Verdict(c)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip() {
        let all = [
            ToSession::Case {
                id: "F1".into(),
                title: "Text both ways".into(),
                progress: "11/64".into(),
                button: "Done".into(),
                expect: vec![
                    vec![(true, "Both arrive exactly.".into())],
                    vec![(false, "one step".into()), (false, "- another".into()), (true, "=Copy\ttabs, \\ backslashes".into()), (false, "after".into())],
                ],
            },
            ToSession::Case { id: "A4".into(), title: "t".into(), progress: "1/1".into(), button: String::new(), expect: vec![] },
            ToSession::Checks { checks: vec![(true, "no panic".into()), (false, "log has \"x\": not found".into())] },
            ToSession::Checks { checks: vec![] },
            ToSession::Hide,
            ToSession::Close,
        ];
        for m in all {
            let l = m.encode();
            assert_eq!(l.matches('\n').count(), 1, "{l:?}");
            assert_eq!(ToSession::decode(&l), Some(m));
        }
        for m in [ToRunner::Done, ToRunner::Verdict('p'), ToRunner::Verdict('r')] {
            assert_eq!(ToRunner::decode(&m.encode()), Some(m));
        }
    }

    #[test]
    fn junk_is_not_a_message() {
        assert_eq!(ToSession::decode(""), None);
        assert_eq!(ToSession::decode("case\tonly\ttwo"), None);
        assert_eq!(ToSession::decode("checks\t1"), None);
        assert_eq!(ToRunner::decode("verdict\tx"), None);
        assert_eq!(ToRunner::decode("verdict"), None);
        assert_eq!(ToRunner::decode("hello"), None);
    }
}
