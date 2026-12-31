//! A question to a DNS server, over a stream: where a service's servers are (its SRV
//! records, RFC 2782). As much of DNS as that needs.

use std::io::Read;

pub const PORT: u16 = 53;
const SRV: u16 = 33;
/// The most servers taken from an answer.
const MOST: usize = 4;

/// The question for `name`'s SRV records, and its number. `None` if that is no name.
pub fn question(name: &str) -> Option<(u16, Vec<u8>)> {
    let mut id = [0; 2];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut id)).ok()?;
    // One question, to be looked for further where the server doesn't know itself.
    let mut out = vec![id[0], id[1], 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name.split('.') {
        out.push(u8::try_from(label.len()).ok().filter(|n| (1..=63).contains(n))?);
        out.extend_from_slice(label.as_bytes());
    }
    out.extend_from_slice(&[0, 0, SRV as u8, 0, 1]);
    (name.len() <= 253).then_some((u16::from_be_bytes(id), out))
}

/// The servers that `message`, the answer to question `id`, names, the first to try first.
/// `None` if it is no answer; none where it says that there are none.
pub fn answer(id: u16, message: &[u8]) -> Option<Vec<(String, u16)>> {
    let word = |at: usize| Some(u16::from_be_bytes([*message.get(at)?, *message.get(at + 1)?]));
    let flags = word(2)?;
    if word(0)? != id || flags & 0x8000 == 0 {
        return None;
    }
    match flags & 0xf {
        0 => {}
        // No such name: an answer.
        3 => return Some(Vec::new()),
        _ => return None,
    }
    let (questions, answers) = (word(4)?, word(6)?);
    let mut at = 12;
    for _ in 0..questions {
        at = name(message, at)?.1 + 4;
    }
    let mut found = Vec::new();
    for _ in 0..answers {
        let start = name(message, at)?.1;
        let (kind, length) = (word(start)?, usize::from(word(start + 8)?));
        let data = start + 10;
        if kind == SRV {
            let (priority, weight, port) = (word(data)?, word(data + 2)?, word(data + 4)?);
            let target = name(message, data + 6)?.0;
            // (A lone "." says that there is no such service.)
            if port != 0 && !target.is_empty() {
                found.push((priority, std::cmp::Reverse(weight), target, port));
            }
        }
        at = data + length;
    }
    found.sort();
    found.truncate(MOST);
    Some(found.into_iter().map(|(.., target, port)| (target, port)).collect())
}

/// The name at `at`, and where what follows it is. It may go on at an earlier place.
fn name(message: &[u8], at: usize) -> Option<(String, usize)> {
    let (mut at, mut end, mut out) = (at, None, String::new());
    // (More steps than a name can have: it goes in a circle.)
    for _ in 0..128 {
        let n = usize::from(*message.get(at)?);
        match n {
            0 => return Some((out, end.unwrap_or(at + 1))),
            1..=63 => {
                let label = message.get(at + 1..at + 1 + n)?;
                if !label.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) || out.len() + n > 253 {
                    return None;
                }
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(std::str::from_utf8(label).ok()?);
                at += 1 + n;
            }
            0xc0.. => {
                end.get_or_insert(at + 2);
                at = (n & 0x3f) << 8 | usize::from(*message.get(at + 1)?);
            }
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An answer to `question` with these records, whose names point back into it.
    fn answered(question: &[u8], records: &[(u16, u16, u16, &str)]) -> Vec<u8> {
        let mut m = question.to_vec();
        m[2] = 0x81;
        m[7] = records.len() as u8;
        for (priority, weight, port, target) in records {
            m.extend_from_slice(&[0xc0, 12, 0, 33, 0, 1, 0, 0, 0, 60]);
            let mut data = [priority.to_be_bytes(), weight.to_be_bytes(), port.to_be_bytes()].concat();
            for l in target.split('.').filter(|l| !l.is_empty()) {
                data.push(l.len() as u8);
                data.extend_from_slice(l.as_bytes());
            }
            data.push(0);
            m.extend_from_slice(&(data.len() as u16).to_be_bytes());
            m.extend_from_slice(&data);
        }
        m
    }

    #[test]
    fn the_servers_come_in_their_order() {
        let (id, q) = question("_kerberos._tcp.corp.example").unwrap();
        assert_eq!(&q[2..28], b"\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x09_kerberos\x04_tcp\x04");
        let m = answered(&q, &[(10, 0, 88, "far.corp.example"), (0, 1, 88, "dc2.corp.example"), (0, 100, 750, "dc1.corp.example")]);
        let to = |h: &str, p| (h.to_string(), p);
        assert_eq!(answer(id, &m), Some(vec![to("dc1.corp.example", 750), to("dc2.corp.example", 88), to("far.corp.example", 88)]));
        assert_eq!(answer(id, &answered(&q, &[(0, 0, 0, "")])), Some(vec![]), "no such service");
        let many: Vec<_> = (0..20).map(|_| (0, 0, 88, "dc.corp.example")).collect();
        assert_eq!(answer(id, &answered(&q, &many)).unwrap().len(), MOST);
        let mut none = answered(&q, &[]);
        none[3] = 3;
        assert_eq!(answer(id, &none), Some(vec![]));
        // Another's answer, a refusal, and a question.
        none[3] = 5;
        assert!(answer(id, &none).is_none() && answer(id.wrapping_add(1), &m).is_none() && answer(id, &q).is_none());
        assert!(question("a..b").is_none() && question(&"a".repeat(64)).is_none());
    }

    #[test]
    fn a_broken_answer_is_none() {
        let (id, q) = question("_kerberos._tcp.corp.example").unwrap();
        let m = answered(&q, &[(0, 1, 88, "dc1.corp.example")]);
        for n in 0..m.len() {
            assert_eq!(answer(id, &m[..n]).filter(|s| !s.is_empty()), None, "{n}");
        }
        // A name that leads to itself, and one with more than a name in it.
        let mut round = m.clone();
        let at = q.len();
        round[at + 1] = at as u8;
        assert_eq!(answer(id, &round), None);
        assert_eq!(answer(id, &answered(&q, &[(0, 1, 88, "dc1/../x.corp.example")])), None);
    }
}
