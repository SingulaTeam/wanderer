//! Where the tunnel goes and how, and what the guard lets through.
//!
//! Every field here reaches a root process from an unprivileged one, so each
//! type has a `validate` that the daemon runs before acting on it. The rules
//! are deliberately narrow: what Singula nodes actually send, no more.

use std::net::{Ipv4Addr, SocketAddrV4};

use serde::{Deserialize, Serialize};

/// How to reach one session's node, or a chain of them.
///
/// Built by the app from the sessions' tunnel settings once it has chosen a
/// cover, a server name and a transport. Nodes are IPv4 addresses, as they
/// give them in their sessions' settings.
///
/// The first node is the one the machine connects to, and the only one the
/// guard admits. Each [`onward`](Self::onward) hop is reached through the
/// ones before it, so a node sees the hop before it and no further back, and
/// traffic leaves from the last.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TunnelPlan {
    /// The first node's REALITY inbound.
    pub node: SocketAddrV4,
    /// The VLESS user id of the first node's session.
    pub uuid: String,
    /// The REALITY parameters of the chosen cover.
    pub reality: Reality,
    /// Raw TCP with a flow, or xHTTP at a path.
    pub transport: Transport,
    /// The hops after the first, in order; empty for a single node.
    #[serde(default)]
    pub onward: Vec<Hop>,
    /// Addresses whose traffic leaves the chain before its last hop.
    #[serde(default)]
    pub early_exits: Vec<EarlyExit>,
    /// Where the machine's DNS queries are answered, through the tunnel.
    #[serde(default)]
    pub resolver: Resolver,
    /// A proxy into the tunnel for other devices on the local network.
    #[serde(default)]
    pub lan_proxy: Option<LanProxy>,
}

/// A proxy into the tunnel for other devices on the local network: SOCKS5 at
/// [`listen`](Self::listen) and HTTP on the port after it, both behind a
/// user name and password, so that whoever else is on a café's network
/// cannot use it.
///
/// It listens on one of the machine's private addresses only, never on all of
/// them, and the local network must stay reachable for its answers to get
/// back: the app keeps it so while the proxy is on.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanProxy {
    /// The address and the SOCKS5 port; HTTP is on the next port.
    pub listen: SocketAddrV4,
    /// The user name both proxies ask for.
    pub user: String,
    /// The password both proxies ask for.
    pub password: String,
}

impl LanProxy {
    /// The HTTP proxy's port.
    #[must_use]
    pub fn http_port(&self) -> u16 {
        self.listen.port().saturating_add(1)
    }

    fn validate(&self) -> Result<(), InvalidPlan> {
        check("proxy address", self.listen.ip().is_private())?;
        check("proxy port", (1024..u16::MAX).contains(&self.listen.port()))?;
        check("proxy user", is_secret(&self.user))?;
        check("proxy password", is_secret(&self.password))
    }
}

/// A user name or password for the proxy: 8 to 64 letters and digits, so it
/// can sit in a proxy URL as it is.
fn is_secret(s: &str) -> bool {
    (8..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

impl std::fmt::Debug for LanProxy {
    // The password lets anyone on the network use the tunnel.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LanProxy")
            .field("listen", &self.listen)
            .finish_non_exhaustive()
    }
}

/// The DNS resolver Xray asks the machine's queries of. Every query goes
/// through the tunnel, so the resolver sees the exit node, not the user.
///
/// An address, not a name: there is nothing to resolve a resolver's name with
/// before it is up. Over DNS-over-HTTPS the exit node sees only that a
/// resolver is asked; over plain DNS, every name asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolver {
    /// The resolver's address. Query types other than A and AAAA are sent
    /// here over plain DNS too, on port 53.
    pub address: Ipv4Addr,
    /// The DNS-over-HTTPS path, such as `/dns-query`; none for plain DNS.
    pub doh_path: Option<String>,
}

impl Default for Resolver {
    /// Cloudflare, over DNS-over-HTTPS.
    fn default() -> Self {
        Self {
            address: Ipv4Addr::new(1, 1, 1, 1),
            doh_path: Some("/dns-query".into()),
        }
    }
}

impl Resolver {
    /// Reads `https://<IPv4>/<path>` for DNS-over-HTTPS or a bare IPv4
    /// address for plain DNS, as the person types it.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        let resolver = if let Some(rest) = s.strip_prefix("https://") {
            let (host, path) = rest.split_at(rest.find('/')?);
            Self {
                address: host.parse().ok()?,
                doh_path: Some(path.to_owned()),
            }
        } else {
            Self {
                address: s.parse().ok()?,
                doh_path: None,
            }
        };
        resolver.validate().ok().map(|()| resolver)
    }

    /// The server as Xray names it.
    #[must_use]
    pub fn server(&self) -> String {
        match &self.doh_path {
            Some(path) => format!("https://{}{path}", self.address),
            None => self.address.to_string(),
        }
    }

    fn validate(&self) -> Result<(), InvalidPlan> {
        check(
            "resolver address",
            routable(SocketAddrV4::new(self.address, 53)),
        )?;
        check(
            "resolver path",
            self.doh_path.as_deref().is_none_or(is_path),
        )
    }
}

/// A hop after the first: a session opened as a chain's leg.
///
/// A node serves such a session over raw TCP without a flow — Vision needs a
/// direct connection to take over, and the hop before is in the way — under
/// the same REALITY parameters as any other.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hop {
    /// The node's REALITY inbound.
    pub node: SocketAddrV4,
    /// The VLESS user id of its session.
    pub uuid: String,
    /// The REALITY parameters of its cover.
    pub reality: Reality,
}

/// Traffic to `address` leaves the chain at hop `hop` — 0 is the first —
/// rather than at the last.
///
/// For each session's Control Plane. It already knows the node of the
/// session it serves; reached from there, reports on the session tell it
/// nothing more, where reached from the last hop they would show it where the
/// chain goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EarlyExit {
    /// The hop it leaves at; never the last.
    pub hop: u8,
    /// The address, on any port.
    pub address: Ipv4Addr,
}

/// The REALITY parameters for one connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reality {
    /// The node's REALITY public key, base64url without padding.
    pub public_key: String,
    /// The short id paired with [`server_name`](Self::server_name), in hex.
    pub short_id: String,
    /// The server name to present.
    pub server_name: String,
    /// The TLS fingerprint to imitate, such as `chrome`.
    pub fingerprint: String,
}

/// The two ways a node serves every cover, on the same port.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Transport {
    /// VLESS over raw TCP with the XTLS Vision flow.
    Vision,
    /// VLESS over xHTTP at the cover's path, which the node matches exactly.
    Xhttp {
        /// The path, starting with `/`.
        path: String,
    },
}

/// What the Network Guard lets out besides the tunnel.
///
/// The node of the running plan is admitted on its own; these are the
/// endpoints the app must reach while the tunnel is down and the guard holds
/// — a Control Plane and an RPC endpoint, to open the next session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardPolicy {
    /// Endpoints reachable outside the tunnel.
    pub allowed: Vec<Endpoint>,
    /// Whether the local network stays reachable. DNS to resolvers on it is
    /// refused either way: it would tell the network every name looked up.
    pub allow_lan: bool,
}

/// One address and port, over TCP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint(pub SocketAddrV4);

/// Why a plan or a policy was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid {field}")]
pub struct InvalidPlan {
    /// The field that failed.
    pub field: &'static str,
}

/// The fingerprints Xray's uTLS can imitate that a client should use.
pub const FINGERPRINTS: &[&str] = &[
    "chrome",
    "firefox",
    "safari",
    "ios",
    "android",
    "edge",
    "360",
    "qq",
    "random",
    "randomized",
];

/// More would be a guard in name only.
pub const MAX_ALLOWED_ENDPOINTS: usize = 32;

/// The most nodes a chain may have. A fourth adds little a third does not,
/// and costs every connection another round trip.
pub const MAX_HOPS: usize = 3;

/// A Control Plane publishes a handful of addresses; this leaves room for
/// one per hop with some to spare.
pub const MAX_EARLY_EXITS: usize = 16;

impl TunnelPlan {
    /// Checks every field against what Singula nodes send.
    ///
    /// # Errors
    ///
    /// Names the first field that does not pass.
    pub fn validate(&self) -> Result<(), InvalidPlan> {
        check("node", routable(self.node))?;
        check("uuid", is_uuid(&self.uuid))?;
        self.reality.validate()?;
        if let Transport::Xhttp { path } = &self.transport {
            check("transport path", is_path(path))?;
        }
        check("onward hops", self.onward.len() < MAX_HOPS)?;
        for hop in &self.onward {
            check("hop node", routable(hop.node))?;
            check("hop uuid", is_uuid(&hop.uuid))?;
            hop.reality.validate()?;
        }
        check(
            "early exits",
            self.early_exits.len() <= MAX_EARLY_EXITS
                && self.early_exits.iter().all(|e| {
                    usize::from(e.hop) < self.onward.len()
                        && routable(SocketAddrV4::new(e.address, 1))
                }),
        )?;
        self.resolver.validate()?;
        self.lan_proxy.as_ref().map_or(Ok(()), LanProxy::validate)
    }
}

impl Reality {
    fn validate(&self) -> Result<(), InvalidPlan> {
        // An X25519 key: 32 bytes, 43 characters of base64url.
        check(
            "reality public key",
            self.public_key.len() == 43
                && self
                    .public_key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
        )?;
        check(
            "reality short id",
            self.short_id.len() <= 16
                && self.short_id.len().is_multiple_of(2)
                && self.short_id.bytes().all(|b| b.is_ascii_hexdigit()),
        )?;
        check("server name", is_host_name(&self.server_name))?;
        check(
            "fingerprint",
            FINGERPRINTS.contains(&self.fingerprint.as_str()),
        )
    }
}

impl GuardPolicy {
    /// The policy while a tunnel is up, or coming up: nothing the app needs
    /// is reachable outside it. If the tunnel breaks, what was on its way
    /// through waits rather than leaving this device directly.
    #[must_use]
    pub fn tunnel_only(&self) -> Self {
        Self {
            allowed: Vec::new(),
            allow_lan: self.allow_lan,
        }
    }

    /// This policy with `nodes` reachable too, ahead of what it allows
    /// already.
    #[must_use]
    pub fn admitting(&self, nodes: impl IntoIterator<Item = SocketAddrV4>) -> Self {
        let mut allowed: Vec<Endpoint> = Vec::new();
        let nodes = nodes.into_iter().map(Endpoint);
        for endpoint in nodes.chain(self.allowed.iter().copied()) {
            if !allowed.contains(&endpoint) {
                allowed.push(endpoint);
            }
        }
        allowed.truncate(MAX_ALLOWED_ENDPOINTS);
        Self {
            allowed,
            allow_lan: self.allow_lan,
        }
    }

    /// Checks the policy is one the guard can enforce.
    ///
    /// # Errors
    ///
    /// Refuses unroutable endpoints and more than [`MAX_ALLOWED_ENDPOINTS`].
    pub fn validate(&self) -> Result<(), InvalidPlan> {
        check(
            "allowed endpoints",
            self.allowed.len() <= MAX_ALLOWED_ENDPOINTS
                && self.allowed.iter().all(|e| routable(e.0)),
        )
    }
}

fn check(field: &'static str, ok: bool) -> Result<(), InvalidPlan> {
    if ok {
        Ok(())
    } else {
        Err(InvalidPlan { field })
    }
}

/// A public unicast address with a port: anything else is either a mistake or
/// an attempt to open a hole in the guard towards the machine's own network.
fn routable(addr: SocketAddrV4) -> bool {
    let ip = addr.ip();
    addr.port() != 0
        && !(ip.is_unspecified()
            || ip.is_loopback()
            || ip.is_private()
            || ip.is_link_local()
            || ip.is_broadcast()
            || ip.is_multicast())
}

fn is_uuid(s: &str) -> bool {
    let groups: Vec<&str> = s.split('-').collect();
    groups.iter().map(|g| g.len()).eq([8, 4, 4, 4, 12])
        && groups
            .iter()
            .all(|g| g.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// A DNS name: letters, digits, hyphens and dots.
#[must_use]
pub fn is_host_name(s: &str) -> bool {
    (1..=253).contains(&s.len())
        && s.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// An HTTP path the node can match exactly: no query, no fragment, nothing
/// that is not printable ASCII.
fn is_path(s: &str) -> bool {
    s.starts_with('/')
        && s.len() <= 256
        && s.bytes()
            .all(|b| b.is_ascii_graphic() && b != b'?' && b != b'#' && b != b'%')
}

impl std::fmt::Debug for TunnelPlan {
    // The uuid is the session's credential: anyone holding it can use it.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TunnelPlan")
            .field("node", &self.node)
            .field("server_name", &self.reality.server_name)
            .field("transport", &self.transport)
            .field(
                "onward",
                &self.onward.iter().map(|h| h.node).collect::<Vec<_>>(),
            )
            .field("resolver", &self.resolver.server())
            .field("lan_proxy", &self.lan_proxy)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn plan(transport: Transport) -> TunnelPlan {
        TunnelPlan {
            node: "203.0.113.7:443".parse().unwrap(),
            uuid: "7316e3b4-53eb-41da-90d9-23bbde8e1cc6".into(),
            reality: Reality {
                public_key: "Vfv6lG2gjLQSbkLJdcH72Eo7zW2LrNRhAyrvU_YPJGQ".into(),
                short_id: "a1b2c3d4".into(),
                server_name: "www.adobe.com".into(),
                fingerprint: "chrome".into(),
            },
            transport,
            onward: Vec::new(),
            early_exits: Vec::new(),
            resolver: Resolver::default(),
            lan_proxy: None,
        }
    }

    /// `plan` with `n` hops after it.
    pub(crate) fn chain(n: u8) -> TunnelPlan {
        let mut p = plan(Transport::Vision);
        for i in 0..n {
            p.onward.push(Hop {
                node: SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, 10 + i), 443),
                uuid: format!("0b3f5a2e-1c4d-4e6f-8a9b-{:012x}", u64::from(i)),
                reality: p.reality.clone(),
            });
        }
        p
    }

    fn field(p: &TunnelPlan) -> Option<&'static str> {
        p.validate().err().map(|e| e.field)
    }

    #[test]
    fn accepts_what_nodes_send() {
        assert_eq!(field(&plan(Transport::Vision)), None);
        let xhttp = Transport::Xhttp {
            path: "/api/v1/session/heartbeat".into(),
        };
        assert_eq!(field(&plan(xhttp)), None);
    }

    #[test]
    fn refuses_a_node_on_the_local_network() {
        for node in [
            "192.168.1.1:443",
            "127.0.0.1:443",
            "10.0.0.1:443",
            "203.0.113.7:0",
        ] {
            let mut p = plan(Transport::Vision);
            p.node = node.parse().unwrap();
            assert_eq!(field(&p), Some("node"), "{node}");
        }
    }

    #[test]
    fn refuses_malformed_fields() {
        let mut p = plan(Transport::Vision);
        p.uuid = "not-a-uuid".into();
        assert_eq!(field(&p), Some("uuid"));

        let mut p = plan(Transport::Vision);
        p.reality.public_key.push('=');
        assert_eq!(field(&p), Some("reality public key"));

        let mut p = plan(Transport::Vision);
        p.reality.short_id = "abc".into();
        assert_eq!(field(&p), Some("reality short id"));

        let mut p = plan(Transport::Vision);
        p.reality.server_name = "a b.example".into();
        assert_eq!(field(&p), Some("server name"));

        let mut p = plan(Transport::Vision);
        p.reality.fingerprint = "hellochrome_auto".into();
        assert_eq!(field(&p), Some("fingerprint"));

        for path in ["api", "/a?b=1", "/a b", "/%2e%2e"] {
            let p = plan(Transport::Xhttp { path: path.into() });
            assert_eq!(field(&p), Some("transport path"), "{path}");
        }
    }

    #[test]
    fn guard_refuses_holes_to_the_local_network() {
        let policy = |addr: &str| GuardPolicy {
            allowed: vec![Endpoint(addr.parse().unwrap())],
            allow_lan: false,
        };
        assert!(policy("203.0.113.9:443").validate().is_ok());
        assert!(policy("192.168.0.1:22").validate().is_err());

        let node = "198.51.100.4:443".parse().unwrap();
        let more = policy("203.0.113.9:443").admitting([node, node]);
        let allowed: Vec<_> = more.allowed.iter().map(|e| e.0.to_string()).collect();
        assert_eq!(allowed, ["198.51.100.4:443", "203.0.113.9:443"]);

        let many = GuardPolicy {
            allowed: vec![Endpoint("203.0.113.9:443".parse().unwrap()); MAX_ALLOWED_ENDPOINTS + 1],
            allow_lan: false,
        };
        assert!(many.validate().is_err());
    }

    #[test]
    fn debug_hides_the_uuid() {
        let shown = format!("{:?}", chain(1));
        assert!(
            !shown.contains("7316e3b4") && !shown.contains("0b3f5a2e"),
            "{shown}"
        );
    }

    #[test]
    fn chains_up_to_three_nodes() {
        assert_eq!(field(&chain(2)), None);
        assert_eq!(field(&chain(3)), Some("onward hops"));

        let mut p = chain(1);
        p.onward[0].node = "10.0.0.5:443".parse().unwrap();
        assert_eq!(field(&p), Some("hop node"));
        let mut p = chain(1);
        p.onward[0].uuid = "x".into();
        assert_eq!(field(&p), Some("hop uuid"));
    }

    #[test]
    fn traffic_leaves_early_only_before_the_last_hop() {
        let exit = |hop| EarlyExit {
            hop,
            address: Ipv4Addr::new(203, 0, 113, 50),
        };
        let mut p = chain(2);
        p.early_exits = vec![exit(0), exit(1)];
        assert_eq!(field(&p), None);
        p.early_exits.push(exit(2));
        assert_eq!(
            field(&p),
            Some("early exits"),
            "the last hop is where all traffic leaves"
        );

        let mut p = plan(Transport::Vision);
        p.early_exits = vec![exit(0)];
        assert_eq!(
            field(&p),
            Some("early exits"),
            "a single node has no early exit"
        );

        let mut p = chain(1);
        p.early_exits = vec![EarlyExit {
            hop: 0,
            address: Ipv4Addr::new(192, 168, 1, 1),
        }];
        assert_eq!(field(&p), Some("early exits"));
    }

    #[test]
    fn reads_a_resolver_as_typed() {
        let doh = Resolver::parse(" https://9.9.9.9/dns-query ").unwrap();
        assert_eq!(doh.address, Ipv4Addr::new(9, 9, 9, 9));
        assert_eq!(doh.server(), "https://9.9.9.9/dns-query");
        let plain = Resolver::parse("8.8.8.8").unwrap();
        assert_eq!(
            (plain.doh_path.as_deref(), plain.server()),
            (None, "8.8.8.8".into())
        );
        assert_eq!(
            Resolver::default().server(),
            "https://1.1.1.1/dns-query",
            "what Wanderer asked before the setting"
        );
    }

    #[test]
    fn refuses_a_resolver_it_cannot_reach_or_should_not() {
        for typed in [
            "",
            "dns.google",
            "https://dns.google/dns-query",
            "https://1.1.1.1",
            "https://1.1.1.1/dns?x=1",
            "tls://1.1.1.1",
            "1.1.1.1:53",
            "192.168.1.1",
            "https://127.0.0.1/dns-query",
            "0.0.0.0",
        ] {
            assert_eq!(Resolver::parse(typed), None, "{typed}");
        }
        let mut p = plan(Transport::Vision);
        p.resolver.address = Ipv4Addr::new(10, 0, 0, 1);
        assert_eq!(field(&p), Some("resolver address"));
        let mut p = plan(Transport::Vision);
        p.resolver.doh_path = Some("dns-query".into());
        assert_eq!(field(&p), Some("resolver path"));
    }

    #[test]
    fn a_plan_from_before_the_resolver_asks_cloudflare() {
        let mut json = serde_json::to_value(plan(Transport::Vision)).unwrap();
        json.as_object_mut().unwrap().remove("resolver");
        let read: TunnelPlan = serde_json::from_value(json).unwrap();
        assert_eq!(read.resolver, Resolver::default());
    }

    #[test]
    fn a_proxy_listens_on_the_local_network_behind_a_password() {
        let proxy = |listen: &str, password: &str| {
            let mut p = plan(Transport::Vision);
            p.lan_proxy = Some(LanProxy {
                listen: listen.parse().unwrap(),
                user: "wanderer".into(),
                password: password.into(),
            });
            field(&p)
        };
        assert_eq!(proxy("192.168.1.20:1080", "s3cretPassw0rd"), None);
        assert_eq!(proxy("10.0.0.5:20000", "s3cretPassw0rd"), None);
        for listen in ["0.0.0.0:1080", "203.0.113.7:1080", "127.0.0.1:1080"] {
            assert_eq!(
                proxy(listen, "s3cretPassw0rd"),
                Some("proxy address"),
                "{listen}"
            );
        }
        assert_eq!(
            proxy("192.168.1.20:80", "s3cretPassw0rd"),
            Some("proxy port")
        );
        assert_eq!(
            proxy("192.168.1.20:65535", "s3cretPassw0rd"),
            Some("proxy port")
        );
        assert_eq!(proxy("192.168.1.20:1080", "short"), Some("proxy password"));
        assert_eq!(
            proxy("192.168.1.20:1080", "has:colon:inside"),
            Some("proxy password")
        );
    }
}
