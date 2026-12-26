//! The nodes that did not work lately, and on which network.
//!
//! What a network blocks, another does not: a node that is silent in one
//! place is fine in the next. So a failure counts only on the network it
//! happened on, for some hours, and it only moves the node to the end of the
//! choice — with nothing else to take, it is taken.
//!
//! Kept between runs: without it, a person who disconnects and connects again
//! may get the same blocked node.

use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use singula::{StarId, UnixTime};

/// How long a failure counts.
const KEPT_FOR: Duration = Duration::from_secs(6 * 60 * 60);
/// The most that are kept.
const MOST: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Failure {
    network: String,
    node: u64,
    /// When, in unix seconds.
    at: i64,
}

/// The nodes that did not work, the latest failure last.
#[derive(Debug, Default)]
pub struct Failures {
    /// Where they are kept between runs; nowhere if `None`.
    path: Option<PathBuf>,
    list: Vec<Failure>,
}

impl Failures {
    /// Those kept at `path`, which later ones are added to.
    #[must_use]
    pub fn kept_at(path: PathBuf) -> Self {
        let list = std::fs::read(&path)
            .ok()
            .and_then(|kept| serde_json::from_slice(&kept).ok())
            .unwrap_or_default();
        Self {
            path: Some(path),
            list,
        }
    }

    /// Notes that `nodes` did not work on `network`, or that the person asked
    /// for others.
    pub(crate) fn add(&mut self, network: &str, nodes: &[StarId], now: UnixTime) {
        self.forget(network, nodes);
        self.list.extend(nodes.iter().map(|node| Failure {
            network: network.to_owned(),
            node: node.0,
            at: now.0,
        }));
        self.list.retain(|f| counts(f, now));
        let over = self.list.len().saturating_sub(MOST);
        self.list.drain(..over);
        self.keep();
    }

    /// Forgets the failure of `node` on `network`: it carries traffic.
    pub(crate) fn clear(&mut self, network: &str, node: StarId) {
        let before = self.list.len();
        self.forget(network, &[node]);
        if self.list.len() != before {
            self.keep();
        }
    }

    /// The nodes that failed on `network`, the latest last.
    pub(crate) fn on(&self, network: &str, now: UnixTime) -> impl Iterator<Item = StarId> {
        self.list
            .iter()
            .filter(move |f| f.network == network && counts(f, now))
            .map(|f| StarId(f.node))
    }

    fn forget(&mut self, network: &str, nodes: &[StarId]) {
        self.list
            .retain(|f| f.network != network || !nodes.contains(&StarId(f.node)));
    }

    fn keep(&self) {
        let Some(path) = &self.path else { return };
        let kept = serde_json::to_vec_pretty(&self.list).unwrap_or_default();
        if let Err(e) = std::fs::write(path, kept) {
            tracing::warn!("cannot write {}: {e}", path.display());
        }
    }
}

/// Whether `failure` still counts at `now`. One from the future is of a clock
/// that has been set back since.
fn counts(failure: &Failure, now: UnixTime) -> bool {
    let age = now.0.saturating_sub(failure.at);
    u64::try_from(age).is_ok_and(|age| age < KEPT_FOR.as_secs())
}

/// The network this device is on, as far as it can be told without asking
/// for permissions: the first three parts of its own address there. `None`
/// offline, and while the tunnel is up.
///
/// Two networks may share one; a node is then tried later than it could be.
pub(crate) fn network() -> Option<String> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    // An address reserved for documentation. Connecting a UDP socket sends
    // nothing: it only picks the address to send from.
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) => named(ip),
        IpAddr::V6(_) => None,
    }
}

fn named(ip: Ipv4Addr) -> Option<String> {
    let [a, b, c, _] = ip.octets();
    // 198.18.0.0/15 is the TUN's.
    let tunnel = a == 198 && (b == 18 || b == 19);
    (!tunnel && !ip.is_loopback() && !ip.is_unspecified()).then(|| format!("{a}.{b}.{c}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "192.168.1";
    const NOW: UnixTime = UnixTime(1_800_000_000);

    fn after(hours: i64) -> UnixTime {
        UnixTime(NOW.0 + hours * 3600)
    }

    fn on(failures: &Failures, network: &str, now: UnixTime) -> Vec<u64> {
        failures.on(network, now).map(|s| s.0).collect()
    }

    #[test]
    fn a_failure_counts_on_its_own_network_for_some_hours() {
        let mut failures = Failures::default();
        failures.add(HOME, &[StarId(6)], NOW);
        assert_eq!(on(&failures, HOME, after(5)), [6]);
        assert_eq!(on(&failures, "10.20.30", after(5)), [0; 0]);
        assert_eq!(on(&failures, HOME, after(6)), [0; 0]);
        assert_eq!(on(&failures, HOME, after(-1)), [0; 0], "clock set back");
    }

    #[test]
    fn the_latest_failure_is_last_and_success_clears_it() {
        let mut failures = Failures::default();
        failures.add(HOME, &[StarId(6), StarId(10)], NOW);
        failures.add(HOME, &[StarId(6)], after(1));
        assert_eq!(on(&failures, HOME, after(1)), [10, 6]);
        failures.clear(HOME, StarId(10));
        assert_eq!(on(&failures, HOME, after(1)), [6]);
    }

    #[test]
    fn they_outlive_the_app() {
        let dir = std::env::temp_dir().join(format!("wanderer-failures-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("failures.json");
        Failures::kept_at(path.clone()).add(HOME, &[StarId(6)], NOW);
        let read = Failures::kept_at(path);
        assert_eq!(on(&read, HOME, after(1)), [6]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_tunnel_is_no_network() {
        assert_eq!(named(Ipv4Addr::new(198, 18, 0, 1)), None);
        assert_eq!(
            named(Ipv4Addr::new(192, 168, 1, 7)).as_deref(),
            Some("192.168.1")
        );
    }
}
