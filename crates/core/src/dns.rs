//! DNS messages: a query for a name's IPv4 addresses, and its answer.
//!
//! The same over UDP and over HTTPS. IPv4 only, as the tunnel is.

use std::net::Ipv4Addr;

const TYPE_A: u16 = 1;
const CLASS_IN: u16 = 1;
/// The response code for a name that does not exist.
const NAME_ERROR: u8 = 3;
const MAX_LABEL: usize = 63;
const MAX_NAME: usize = 253;

/// An A query for `host`, recursion desired.
///
/// `None` if `host` cannot be a name: an empty label, or one longer than DNS
/// allows.
#[must_use]
pub(crate) fn query(id: u16, host: &str) -> Option<Vec<u8>> {
    let host = host.trim_end_matches('.');
    if host.len() > MAX_NAME {
        return None;
    }
    let mut q = Vec::with_capacity(18 + host.len());
    q.extend_from_slice(&id.to_be_bytes());
    q.extend_from_slice(&[0x01, 0x00]); // standard query, recursion desired
    q.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]); // one question
    for label in host.split('.') {
        if label.is_empty() || label.len() > MAX_LABEL {
            return None;
        }
        q.push(u8::try_from(label.len()).ok()?);
        q.extend_from_slice(label.as_bytes());
    }
    q.push(0);
    q.extend_from_slice(&TYPE_A.to_be_bytes());
    q.extend_from_slice(&CLASS_IN.to_be_bytes());
    Some(q)
}

/// The A records of an answer to query `id`; empty when the name has none or
/// does not exist. `None` if it is no answer to it, or the resolver failed.
#[must_use]
pub(crate) fn answer(id: u16, msg: &[u8]) -> Option<Vec<Ipv4Addr>> {
    let u16_at = |i: usize| Some(u16::from_be_bytes([*msg.get(i)?, *msg.get(i + 1)?]));
    if u16_at(0)? != id || msg.get(2)? & 0x80 == 0 {
        return None; // not ours, or not an answer
    }
    match msg.get(3)? & 0x0f {
        0 => {}
        NAME_ERROR => return Some(Vec::new()),
        _ => return None,
    }
    let questions = u16_at(4)?;
    let answers = u16_at(6)?;

    let mut at = 12;
    for _ in 0..questions {
        at = skip_name(msg, at)? + 4;
    }
    let mut out = Vec::new();
    for _ in 0..answers {
        at = skip_name(msg, at)?;
        let (kind, class, len) = (u16_at(at)?, u16_at(at + 2)?, usize::from(u16_at(at + 8)?));
        let data = msg.get(at + 10..at + 10 + len)?;
        if kind == TYPE_A && class == CLASS_IN && len == 4 {
            out.push(Ipv4Addr::new(data[0], data[1], data[2], data[3]));
        }
        at += 10 + len;
    }
    Some(out)
}

/// Where the name at `at` ends.
fn skip_name(msg: &[u8], mut at: usize) -> Option<usize> {
    loop {
        let len = *msg.get(at)?;
        match len {
            0 => return Some(at + 1),
            l if l & 0xc0 == 0xc0 => return Some(at + 2), // a pointer ends the name
            l => at += 1 + usize::from(l),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_a_standard_query() {
        let q = query(0xabcd, "node.example.org").unwrap();
        assert_eq!(&q[..4], &[0xab, 0xcd, 0x01, 0x00]);
        assert_eq!(&q[12..17], b"\x04node");
        assert_eq!(&q[q.len() - 5..], &[0, 0, 1, 0, 1]);
    }

    /// An answer as resolvers send it: the question, a CNAME, then an A
    /// record, names compressed.
    fn reply(id: u16, rcode: u8) -> Vec<u8> {
        let mut m = query(id, "a.example").unwrap();
        m[2] = 0x81;
        m[3] = 0x80 | rcode;
        m[7] = 2; // two answers
        // CNAME a.example -> b, pointer to the question name
        m.extend_from_slice(&[0xc0, 12, 0, 5, 0, 1, 0, 0, 0, 60, 0, 4, 1, b'b', 0xc0, 14]);
        // A for the alias
        m.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 203, 0, 113, 9]);
        m
    }

    #[test]
    fn reads_the_a_records_past_a_cname() {
        assert_eq!(
            answer(7, &reply(7, 0)),
            Some(vec![Ipv4Addr::new(203, 0, 113, 9)])
        );
    }

    #[test]
    fn refuses_answers_to_other_queries_and_reports_no_name() {
        assert_eq!(answer(8, &reply(7, 0)), None, "another id");
        assert_eq!(answer(7, &reply(7, 3)), Some(vec![]), "NXDOMAIN");
        assert_eq!(answer(7, &reply(7, 2)), None, "the resolver failed");
        assert_eq!(answer(7, &reply(7, 0)[..20]), None, "cut short");
    }

    #[test]
    fn refuses_what_cannot_be_a_name() {
        assert!(query(0, "a.example.").is_some());
        assert!(query(0, "").is_none());
        assert!(query(0, "a..example").is_none());
        assert!(query(0, &"a".repeat(64)).is_none());
        assert!(query(0, &["a"; 200].join(".")).is_none());
    }
}
