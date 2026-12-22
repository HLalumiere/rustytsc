//! RDP's glue: an RD Gateway's terms of use and service messages, shown in the
//! launcher's dialog when it started the session, else on the terminal.

use std::collections::HashSet;

use freerdp::GatewayMessage;

use crate::prompt::{clean, tell, yes};

/// Show an RD Gateway's terms of use or service message: in the launcher's dialog when
/// it started us, else on the terminal. When the gateway needs consent, only a clear yes
/// agrees (no terminal: no). A message the gateway doesn't need shown is only logged.
pub fn show(msg: &GatewayMessage) -> bool {
    let text = shown_text(&msg.text);
    let what = if msg.is_consent { "terms of use" } else { "message" };
    if !msg.display_mandatory && !msg.consent_mandatory {
        eprintln!("gateway: its {what}:\n{text}");
        return true;
    }
    if crate::launcher::present() {
        let consent = msg.is_consent;
        if !msg.consent_mandatory {
            crate::launcher::notify(&promptproto::ToLauncher::Gateway { id: 0, consent, text, ask: false });
            return true;
        }
        let answer = crate::launcher::ask(|id| promptproto::ToLauncher::Gateway { id, consent, text, ask: true });
        return matches!(answer, Some(promptproto::ToSession::Gateway { accepted: true, .. }));
    }
    tell(&format!("\nThe RD Gateway's {what}:\n{text}"));
    !msg.consent_mandatory || yes("I understand and agree to the terms of this policy. Connect? [y/N]: ")
}

/// The RD Gateway's messages this session already answered. FreeRDP opens a new tunnel
/// for each auto-reconnect attempt and the gateway sends its messages with every one.
#[derive(Default)]
pub struct Seen {
    /// Terms agreed to and messages shown: kind, whether consent was needed, and text.
    answered: HashSet<(bool, bool, String)>,
}

impl Seen {
    /// `show` the message (see [`show`]), unless this session already agreed
    /// to the same terms or showed the same message: then yes without asking again.
    pub fn answer(&mut self, msg: &GatewayMessage, show: impl FnOnce(&GatewayMessage) -> bool) -> bool {
        let key = (msg.is_consent, msg.consent_mandatory, msg.text.clone());
        if self.answered.contains(&key) {
            if msg.consent_mandatory {
                eprintln!("gateway: the same terms of use as before; agreed to earlier in this session");
            }
            return true;
        }
        let ok = show(msg);
        if ok {
            self.answered.insert(key);
        }
        ok
    }
}

/// Most bytes a gateway message's text takes on the launcher's line once escaped, well
/// under [`promptproto::MAX_LINE`] (the gateway may send 64 KiB of UTF-16).
const MAX_GATEWAY_TEXT: usize = 48 * 1024;

/// A gateway message's text, safe to show: Windows line ends become newlines, and other
/// control characters are defused (see [`clean`]). Cut short past [`MAX_GATEWAY_TEXT`].
fn shown_text(text: &str) -> String {
    let mut s = clean(text.replace("\r\n", "\n").trim(), true);
    let mut size = 0;
    // A newline or backslash is escaped as two bytes.
    let cut = s.char_indices().find(|&(_, c)| {
        size += c.len_utf8() + usize::from(matches!(c, '\n' | '\\'));
        size > MAX_GATEWAY_TEXT
    });
    if let Some((at, _)) = cut {
        s.truncate(at);
        s.push_str("\n[...]");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::{show, shown_text, Seen};
    use crate::launcher::tests::{detach, fake_launcher, LOCK};
    use freerdp::GatewayMessage;
    use promptproto::{ToLauncher, ToSession};

    #[test]
    fn gateway_text_keeps_lines_and_defuses_escapes() {
        assert_eq!(shown_text("Terms\r\n\r\n1. Be nice\x1b[2J\r\n"), "Terms\n\n1. Be nice?[2J");
    }

    #[test]
    fn long_gateway_text_fits_on_a_line() {
        for unit in ["\u{6761}", "\u{1F600}", "a\\\r\n", "xx"] {
            let text = shown_text(&unit.repeat(32 * 1024));
            assert!(text.ends_with("\n[...]"), "{unit:?}");
            let m = ToLauncher::Gateway { id: 1, consent: true, text: text.clone(), ask: true };
            let line = m.encode();
            assert!(line.len() < promptproto::MAX_LINE, "{unit:?}: {}", line.len());
            assert_eq!(ToLauncher::decode(&line), Some(m), "{unit:?}");
        }
        let short = "\u{6761}".repeat(1000);
        assert_eq!(shown_text(&short), short);
    }

    #[test]
    fn gateway_consent_takes_the_launchers_answer() {
        let _g = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let consent = GatewayMessage { is_consent: true, text: "Terms\r\nAgree?".into(), display_mandatory: true, consent_mandatory: true };
        let notice = GatewayMessage { is_consent: false, text: "Maintenance at 6".into(), display_mandatory: true, consent_mandatory: false };
        for accepted in [true, false] {
            let t = fake_launcher(move |m| match m {
                ToLauncher::Gateway { id, ask: true, .. } => Some(ToSession::Gateway { id: *id, accepted }),
                _ => None,
            });
            assert_eq!(show(&consent), accepted);
            // Shown without waiting for an answer.
            assert!(show(&notice));
            detach();
            let got = t.join().unwrap();
            assert!(matches!(&got[0], ToLauncher::Gateway { consent: true, ask: true, text, .. } if text == "Terms\nAgree?"));
            assert!(matches!(&got[1], ToLauncher::Gateway { consent: false, ask: false, .. }));
        }
    }

    #[test]
    fn gateway_messages_are_answered_once_per_session() {
        let terms = GatewayMessage { is_consent: true, text: "Terms".into(), display_mandatory: true, consent_mandatory: true };
        let notice = GatewayMessage { is_consent: false, text: "Maintenance at 6".into(), display_mandatory: true, consent_mandatory: false };
        let mut seen = Seen::default();
        let mut asked = Vec::new();
        let mut answer = |seen: &mut Seen, m: &GatewayMessage, yes: bool| seen.answer(m, |m| {
            asked.push(m.text.clone());
            yes
        });
        // Declined terms are asked again; agreed ones aren't.
        assert!(!answer(&mut seen, &terms, false));
        assert!(answer(&mut seen, &terms, true));
        assert!(answer(&mut seen, &terms, false));
        // Other terms are asked.
        let other = GatewayMessage { text: "New terms".into(), ..terms.clone() };
        assert!(!answer(&mut seen, &other, false));
        // A message is shown once.
        assert!(answer(&mut seen, &notice, true));
        assert!(answer(&mut seen, &notice, true));
        // The same text needing consent isn't covered by having been shown.
        let must = GatewayMessage { consent_mandatory: true, ..notice.clone() };
        assert!(!answer(&mut seen, &must, false));
        assert_eq!(asked, ["Terms", "Terms", "New terms", "Maintenance at 6", "Maintenance at 6"]);
    }

    #[test]
    fn gateway_consent_fails_closed_when_the_launcher_goes_away() {
        let _g = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        crate::launcher::attach(ours);
        drop(theirs);
        let consent = GatewayMessage { is_consent: true, text: "Terms".into(), display_mandatory: true, consent_mandatory: true };
        assert!(!show(&consent));
        detach();
    }
}
