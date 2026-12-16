//! Sharing a running connection with someone else.
//!
//! A shared connection is the sessions this app keeps open, every hop of
//! them, handed to another device as a link: `singula://share/<code>`. The
//! other device brings up the same chain and pings nothing — this app keeps
//! the sessions alive, and they end when it disconnects. The network counts
//! the people on one session by their addresses at the entry node, up to a
//! limit it sets, and closes a session that keeps over its traffic limit,
//! however many share it.
//!
//! The code is small enough for one QR code: a version byte, the transport,
//! then each hop's address, session id and REALITY parameters in binary,
//! base64url without padding.
//!
//! ```text
//! 1 | transport (0 Vision, 1 xHTTP + len + path) | hops
//!   | per hop: IPv4 port uuid[16] key[32] len short_id fingerprint len server_name
//! ```

use std::net::{Ipv4Addr, SocketAddrV4};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use wanderer_tunnel::plan::{FINGERPRINTS, MAX_HOPS};
use wanderer_tunnel::{Hop, Reality, Resolver, Transport, TunnelPlan};

/// What a link starts with.
pub const PREFIX: &str = "singula://share/";

/// The format's version: a link of another is refused, not misread.
const VERSION: u8 = 1;

/// Why a link could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ShareError {
    /// Not a link this version can read.
    #[error("not a shared connection, or one from another version of Wanderer")]
    Unreadable,
    /// Read, but not a connection the daemon would bring up.
    #[error("the shared connection is invalid: {0}")]
    Invalid(&'static str),
}

/// The link to `plan`'s chain. What is this device's alone — where its DNS
/// goes, which addresses leave the chain early — stays here.
///
/// # Errors
///
/// Returns [`ShareError::Invalid`] if a field cannot be written in the format,
/// which a plan nodes sent never has.
pub fn link(plan: &TunnelPlan) -> Result<String, ShareError> {
    let mut out = vec![VERSION];
    match &plan.transport {
        Transport::Vision => out.push(0),
        Transport::Xhttp { path } => {
            out.push(1);
            short(&mut out, path.as_bytes(), "transport path")?;
        }
    }
    let hops = 1 + plan.onward.len();
    out.push(u8::try_from(hops).map_err(|_| ShareError::Invalid("onward hops"))?);
    hop(&mut out, plan.node, &plan.uuid, &plan.reality)?;
    for h in &plan.onward {
        hop(&mut out, h.node, &h.uuid, &h.reality)?;
    }
    Ok(format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(out)))
}

/// The chain a link names, with `resolver` for this device's DNS, checked as
/// the daemon would check it. Takes the link or the code alone, with
/// whitespace around it.
///
/// # Errors
///
/// Returns [`ShareError::Unreadable`] if it is not a link of this format, and
/// [`ShareError::Invalid`] if what it names would not pass the daemon.
pub fn read(text: &str, resolver: Resolver) -> Result<TunnelPlan, ShareError> {
    let text = text.trim();
    let code = text.strip_prefix(PREFIX).unwrap_or(text);
    let bytes = URL_SAFE_NO_PAD
        .decode(code)
        .map_err(|_| ShareError::Unreadable)?;
    let mut r = Reader(&bytes);
    if r.byte()? != VERSION {
        return Err(ShareError::Unreadable);
    }
    let transport = match r.byte()? {
        0 => Transport::Vision,
        1 => Transport::Xhttp {
            path: r.text()?.to_owned(),
        },
        _ => return Err(ShareError::Unreadable),
    };
    let hops = usize::from(r.byte()?);
    if !(1..=MAX_HOPS).contains(&hops) {
        return Err(ShareError::Invalid("onward hops"));
    }
    let mut chain = Vec::with_capacity(hops);
    for _ in 0..hops {
        chain.push(r.hop()?);
    }
    if !r.0.is_empty() {
        return Err(ShareError::Unreadable);
    }
    let entry = chain.remove(0);
    let plan = TunnelPlan {
        node: entry.node,
        uuid: entry.uuid,
        reality: entry.reality,
        transport,
        onward: chain,
        early_exits: Vec::new(),
        resolver,
        lan_proxy: None,
    };
    plan.validate().map_err(|e| ShareError::Invalid(e.field))?;
    Ok(plan)
}

fn hop(
    out: &mut Vec<u8>,
    node: SocketAddrV4,
    uuid: &str,
    reality: &Reality,
) -> Result<(), ShareError> {
    out.extend(node.ip().octets());
    out.extend(node.port().to_be_bytes());
    let id = hex(&uuid.replace('-', "")).ok_or(ShareError::Invalid("uuid"))?;
    if id.len() != 16 {
        return Err(ShareError::Invalid("uuid"));
    }
    out.extend(id);
    let key = URL_SAFE_NO_PAD
        .decode(&reality.public_key)
        .ok()
        .filter(|k| k.len() == 32)
        .ok_or(ShareError::Invalid("reality public key"))?;
    out.extend(key);
    let short_id = hex(&reality.short_id).ok_or(ShareError::Invalid("reality short id"))?;
    short(out, &short_id, "reality short id")?;
    let fingerprint = FINGERPRINTS
        .iter()
        .position(|f| *f == reality.fingerprint)
        .ok_or(ShareError::Invalid("fingerprint"))?;
    out.push(u8::try_from(fingerprint).map_err(|_| ShareError::Invalid("fingerprint"))?);
    short(out, reality.server_name.as_bytes(), "server name")
}

/// `bytes` after their length in one byte.
fn short(out: &mut Vec<u8>, bytes: &[u8], field: &'static str) -> Result<(), ShareError> {
    out.push(u8::try_from(bytes.len()).map_err(|_| ShareError::Invalid(field))?);
    out.extend_from_slice(bytes);
    Ok(())
}

fn hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

fn to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Reads the format front to back; running out is [`ShareError::Unreadable`].
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], ShareError> {
        if self.0.len() < n {
            return Err(ShareError::Unreadable);
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }

    fn byte(&mut self) -> Result<u8, ShareError> {
        Ok(self.take(1)?[0])
    }

    fn short(&mut self) -> Result<&'a [u8], ShareError> {
        let n = usize::from(self.byte()?);
        self.take(n)
    }

    fn text(&mut self) -> Result<&'a str, ShareError> {
        std::str::from_utf8(self.short()?).map_err(|_| ShareError::Unreadable)
    }

    fn hop(&mut self) -> Result<Hop, ShareError> {
        let ip = self.take(4)?;
        let ip = Ipv4Addr::new(ip[0], ip[1], ip[2], ip[3]);
        let port = self.take(2)?;
        let port = u16::from_be_bytes([port[0], port[1]]);
        let id = to_hex(self.take(16)?);
        let uuid = format!(
            "{}-{}-{}-{}-{}",
            &id[..8],
            &id[8..12],
            &id[12..16],
            &id[16..20],
            &id[20..]
        );
        let public_key = URL_SAFE_NO_PAD.encode(self.take(32)?);
        let short_id = to_hex(self.short()?);
        let fingerprint = FINGERPRINTS
            .get(usize::from(self.byte()?))
            .ok_or(ShareError::Unreadable)?;
        let server_name = self.text()?.to_owned();
        Ok(Hop {
            node: SocketAddrV4::new(ip, port),
            uuid,
            reality: Reality {
                public_key,
                short_id,
                server_name,
                fingerprint: (*fingerprint).to_owned(),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reality(i: u8) -> Reality {
        Reality {
            public_key: URL_SAFE_NO_PAD.encode([i; 32]),
            short_id: "a1b2c3d4e5f60708".into(),
            server_name: "www.adobe.com".into(),
            fingerprint: "chrome".into(),
        }
    }

    fn chain(hops: u8, transport: Transport) -> TunnelPlan {
        TunnelPlan {
            node: "203.0.113.7:443".parse().unwrap(),
            uuid: "7316e3b4-53eb-41da-90d9-23bbde8e1cc6".into(),
            reality: reality(1),
            transport,
            onward: (1..hops)
                .map(|i| Hop {
                    node: SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, i), 8443),
                    uuid: format!("0b3f5a2e-1c4d-4e6f-8a9b-{:012x}", u64::from(i)),
                    reality: reality(i + 1),
                })
                .collect(),
            early_exits: Vec::new(),
            resolver: Resolver::default(),
            lan_proxy: None,
        }
    }

    #[test]
    fn a_chain_comes_back_whole() {
        for hops in 1..=3 {
            for transport in [
                Transport::Vision,
                Transport::Xhttp {
                    path: "/api/v1/session/heartbeat".into(),
                },
            ] {
                let plan = chain(hops, transport);
                let link = link(&plan).unwrap();
                assert_eq!(read(&link, Resolver::default()).unwrap(), plan);
            }
        }
    }

    #[test]
    fn three_hops_fit_one_qr_code_easily() {
        let link = link(&chain(
            3,
            Transport::Xhttp {
                path: "/api/v1/session/heartbeat".into(),
            },
        ))
        .unwrap();
        assert!(link.len() < 500, "{} characters", link.len());
    }

    #[test]
    fn what_is_this_devices_stays_here() {
        let mut plan = chain(2, Transport::Vision);
        plan.early_exits.push(wanderer_tunnel::EarlyExit {
            hop: 0,
            address: Ipv4Addr::new(203, 0, 113, 50),
        });
        let mine = Resolver::parse("9.9.9.9").unwrap();
        let read = read(&link(&plan).unwrap(), mine.clone()).unwrap();
        assert_eq!(read.early_exits, []);
        assert_eq!(read.resolver, mine);
    }

    #[test]
    fn takes_the_code_alone_and_with_space_around() {
        let plan = chain(1, Transport::Vision);
        let link = link(&plan).unwrap();
        let code = link.strip_prefix(PREFIX).unwrap();
        assert_eq!(
            read(&format!("  {code}\n"), Resolver::default()).unwrap(),
            plan
        );
    }

    #[test]
    fn refuses_what_it_cannot_read() {
        let link = link(&chain(2, Transport::Vision)).unwrap();
        let code = link.strip_prefix(PREFIX).unwrap();
        let bytes = URL_SAFE_NO_PAD.decode(code).unwrap();
        let mut other_version = bytes.clone();
        other_version[0] = 2;
        for bad in [
            String::new(),
            "not base64 at all!".into(),
            URL_SAFE_NO_PAD.encode(&bytes[..bytes.len() - 1]),
            URL_SAFE_NO_PAD.encode([bytes.as_slice(), &[0]].concat()),
            URL_SAFE_NO_PAD.encode(other_version),
        ] {
            assert_eq!(
                read(&bad, Resolver::default()),
                Err(ShareError::Unreadable),
                "{bad}"
            );
        }
    }

    #[test]
    fn refuses_a_node_on_the_local_network() {
        let mut plan = chain(1, Transport::Vision);
        plan.node = "192.168.1.1:443".parse().unwrap();
        let link = link(&plan).unwrap();
        assert_eq!(
            read(&link, Resolver::default()),
            Err(ShareError::Invalid("node"))
        );
    }
}
