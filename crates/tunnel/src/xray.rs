//! The Xray configuration for a plan.
//!
//! The shape is the one the leak tests passed with: a TUN that takes the two
//! halves of the IPv4 space and of the IPv6 one (a single `0.0.0.0/0` loses to
//! the existing default route on metric), the proxy as the first and therefore
//! default outbound, and no direct outbound at all, so nothing Xray handles
//! can leave outside the tunnel. DNS sent into the TUN is answered by Xray
//! itself, from the plan's resolver, through the proxy.
//!
//! A chain is one outbound per node, each dialled through the one before it;
//! the last is the default. Addresses that leave the chain early are routed
//! to their hop's outbound by destination.
//!
//! IPv6 is carried inside the tunnel, where the node has it; nodes themselves
//! are always dialled over IPv4. Xray accepts a connection before the node has
//! made it, so an app cannot tell that a node has no IPv6 and turn to IPv4 by
//! itself. The TUN's IPv6 address is therefore a unique local one: systems
//! prefer IPv4 to it (RFC 6724), and use IPv6 only for what has nothing else.
//!
//! Only the TUN differs between systems. On Linux and Windows Xray creates it
//! and sets its routes; on Android the VPN service does both, with the same
//! addresses, and Xray reads the descriptor it was given.

use serde_json::{Value, json};

use crate::TUN_NAME;
use crate::plan::{LanProxy, Reality, Transport, TunnelPlan};

/// The system Xray runs on, and how it is set up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host {
    /// Linux, with the guard in nftables.
    Linux {
        /// Whether systemd-resolved runs. Xray then points it at the TUN;
        /// without it, Xray refuses to start the TUN when asked to.
        systemd_resolved: bool,
        /// Whether a new interface gets IPv6. Where it does not, Xray could
        /// not set the TUN up with it, and only IPv4 is tunnelled.
        ipv6: bool,
    },
    /// Windows, with Wintun.
    Windows {
        /// As on Linux.
        ipv6: bool,
    },
    /// Android: the VPN service owns the interface and hands Xray its
    /// descriptor (see [`ANDROID_TUN_FD`]).
    Android,
}

impl Host {
    /// Whether IPv6 goes into the tunnel. The VPN service always takes it.
    fn ipv6(self) -> bool {
        match self {
            Self::Linux { ipv6, .. } | Self::Windows { ipv6 } => ipv6,
            Self::Android => true,
        }
    }
}

/// The environment variable Xray reads the TUN's descriptor from on
/// Android.
pub const ANDROID_TUN_FD: &str = "xray.tun.fd";

/// The TUN's address; the next one is where Xray answers DNS.
///
/// From 198.18.0.0/15, reserved for benchmarking (RFC 2544): home routers,
/// Docker and VPNs claim the private ranges, and an address one of them also
/// holds — Docker's networks start at 172.17–172.31 — would collide.
const GATEWAY: &str = "198.18.0.1/30";
/// The TUN's IPv6 address, from a prefix of Wanderer's own (RFC 4193); see
/// above for why not a global one.
const GATEWAY6: &str = "fd57:616e:6465:7265::1/126";
/// The TUN's own address, for a system that sets the interface up itself.
pub const ADDRESS: [u8; 4] = [198, 18, 0, 1];
/// Where Xray answers DNS sent into the TUN.
pub const DNS: [u8; 4] = [198, 18, 0, 2];
/// The TUN's prefix length.
pub const PREFIX: u8 = 30;
/// The TUN's MTU.
pub const MTU: u16 = 1500;
/// The default route split in two, each more specific than any default.
pub const ROUTES: [&str; 2] = ["0.0.0.0/1", "128.0.0.0/1"];
/// The same for IPv6.
const ROUTES6: [&str; 2] = ["::/1", "8000::/1"];
const VISION_FLOW: &str = "xtls-rprx-vision";
/// The default outbound: the chain's last hop.
const PROXY: &str = "proxy";

/// The configuration that carries the machine's traffic along `plan`.
///
/// The plan must have passed [`TunnelPlan::validate`].
#[must_use]
pub fn config(plan: &TunnelPlan, host: Host) -> Value {
    let mut config = json!({
        // No access log: it would record every destination the user visits.
        "log": { "loglevel": "warning", "access": "none" },
        "dns": {
            // Asked through the tunnel, so the resolver sees the node, not
            // the user.
            "servers": [plan.resolver.server()],
            // An address of a kind that does not go into the tunnel would
            // only be dropped by the guard.
            "queryStrategy": if host.ipv6() { "UseIP" } else { "UseIPv4" },
        },
        "inbounds": [{
            "tag": "tun",
            "protocol": "tun",
            "settings": tun(host),
        }],
        "outbounds": [],
        "routing": { "rules": [{
            "type": "field",
            "inboundTag": ["tun"],
            "port": 53,
            "outboundTag": "dns",
        }] },
    });
    let mut outbounds = hops(plan);
    outbounds.push(dns(&plan.resolver.address.to_string()));
    config["outbounds"] = Value::Array(outbounds);
    if let Some(rules) = config["routing"]["rules"].as_array_mut() {
        rules.extend(early_exits(plan));
    }
    if let (Some(proxy), Some(inbounds)) = (&plan.lan_proxy, config["inbounds"].as_array_mut()) {
        inbounds.extend(lan_proxy(proxy));
    }
    if host == Host::Android {
        // Xray runs inside the app there, and the app reads its counters
        // directly; nothing listens for them.
        config["stats"] = json!({});
        config["policy"] = json!({
            "system": { "statsInboundUplink": true, "statsInboundDownlink": true },
        });
    }
    config
}

fn tun(host: Host) -> Value {
    let dns = std::net::Ipv4Addr::from(DNS).to_string();
    let mut gateway = vec![GATEWAY];
    let mut routes = ROUTES.to_vec();
    if host.ipv6() {
        gateway.push(GATEWAY6);
        routes.extend(ROUTES6);
    }
    match host {
        Host::Linux {
            systemd_resolved, ..
        } => json!({
            "name": TUN_NAME,
            "mtu": MTU,
            "gateway": gateway,
            "autoSystemRoutingTable": routes,
            "autoSystemDnsToGateway": systemd_resolved,
        }),
        Host::Windows { .. } => json!({
            "name": TUN_NAME,
            "mtu": MTU,
            "gateway": gateway,
            // Set on the adapter; inside the gateway's /30, as the leak
            // filters need.
            "dns": [dns],
            "autoSystemRoutingTable": routes,
            // While Xray runs: DNS only through the TUN, and IPv6, if it has
            // no route into it, not at all. The guard covers the rest, and
            // the time Xray does not run.
            "autoSystemWfpBlockLeak": ["dns", "misconfigtun"],
        }),
        // Addresses, routes and DNS are the VPN service's. The name is
        // unused there, but without one Xray lists the system's interfaces
        // to pick a free one, which Android does not let an app do.
        Host::Android => json!({ "name": TUN_NAME, "mtu": MTU }),
    }
}

/// SOCKS5 and HTTP for other devices on the local network, into the chain
/// like the machine's own traffic: the default outbound is its last hop.
/// SOCKS5 carries TCP only, so no UDP port is opened beside it.
fn lan_proxy(proxy: &LanProxy) -> [Value; 2] {
    let listen = proxy.listen.ip().to_string();
    [
        json!({
            "tag": "lan-socks",
            "listen": listen,
            "port": proxy.listen.port(),
            "protocol": "socks",
            "settings": {
                "auth": "password",
                "accounts": [{ "user": proxy.user, "pass": proxy.password }],
                "udp": false,
            },
        }),
        json!({
            "tag": "lan-http",
            "listen": listen,
            "port": proxy.http_port(),
            "protocol": "http",
            "settings": {
                "accounts": [{ "user": proxy.user, "pass": proxy.password }],
            },
        }),
    ]
}

/// Answers the DNS sent into the TUN: A and AAAA by Xray's own resolver
/// (over `DoH`, through the proxy); every other type — TXT, MX, SRV, which mail
/// clients and messengers need — passed to the same resolver over plain DNS,
/// through the proxy too. Without the second rule Xray answers those with
/// nothing.
fn dns(forward_to: &str) -> Value {
    json!({
        "tag": "dns",
        "protocol": "dns",
        "settings": {
            "rewriteAddress": forward_to,
            "rewritePort": 53,
            "rules": [
                { "action": "hijack", "qType": "1,28" },
                { "action": "direct" },
            ],
        },
        // The forwarded queries leave through the tunnel, never beside it.
        "streamSettings": { "sockopt": { "dialerProxy": "proxy" } },
    })
}

/// The tag of hop `i` of `count`.
fn tag(i: usize, count: usize) -> String {
    if i + 1 == count {
        PROXY.to_owned()
    } else {
        format!("hop{i}")
    }
}

/// One outbound per node, the last hop first: Xray's default outbound is its
/// first.
fn hops(plan: &TunnelPlan) -> Vec<Value> {
    let count = plan.onward.len() + 1;
    let mut outbounds = vec![entry(plan, &tag(0, count))];
    for (i, hop) in plan.onward.iter().enumerate() {
        let mut next = vless(&tag(i + 1, count), hop.node, &hop.uuid, &hop.reality, "");
        next["streamSettings"]["sockopt"] = json!({ "dialerProxy": tag(i, count) });
        outbounds.push(next);
    }
    outbounds.reverse();
    outbounds
}

/// The outbound to the plan's first node, tagged `tag`.
#[must_use]
pub fn entry(plan: &TunnelPlan, tag: &str) -> Value {
    let (flow, network) = match &plan.transport {
        Transport::Vision => (VISION_FLOW, "raw"),
        Transport::Xhttp { .. } => ("", "xhttp"),
    };
    let mut outbound = vless(tag, plan.node, &plan.uuid, &plan.reality, flow);
    outbound["streamSettings"]["network"] = json!(network);
    if let Transport::Xhttp { path } = &plan.transport {
        outbound["streamSettings"]["xhttpSettings"] = json!({ "path": path, "mode": "auto" });
    }
    outbound
}

/// VLESS over REALITY on raw TCP to `node`.
fn vless(
    tag: &str,
    node: std::net::SocketAddrV4,
    uuid: &str,
    reality: &Reality,
    flow: &str,
) -> Value {
    json!({
        "tag": tag,
        "protocol": "vless",
        "settings": {
            "vnext": [{
                "address": node.ip().to_string(),
                "port": node.port(),
                "users": [{ "id": uuid, "encryption": "none", "flow": flow }],
            }],
        },
        "streamSettings": {
            "network": "raw",
            "security": "reality",
            "realitySettings": {
                "serverName": reality.server_name,
                "fingerprint": reality.fingerprint,
                "publicKey": reality.public_key,
                "shortId": reality.short_id,
            },
        },
    })
}

/// A rule per hop that some addresses leave at.
fn early_exits(plan: &TunnelPlan) -> Vec<Value> {
    let count = plan.onward.len() + 1;
    (0..count)
        .filter_map(|hop| {
            let ips: Vec<String> = plan
                .early_exits
                .iter()
                .filter(|e| usize::from(e.hop) == hop)
                .map(|e| e.address.to_string())
                .collect();
            (!ips.is_empty()).then(|| {
                json!({
                    "type": "field",
                    "inboundTag": ["tun"],
                    "ip": ips,
                    "outboundTag": tag(hop, count),
                })
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::tests::plan;

    const HOST: Host = Host::Linux {
        systemd_resolved: true,
        ipv6: true,
    };

    #[test]
    fn vision_runs_raw_tcp_with_the_flow() {
        let c = config(&plan(Transport::Vision), HOST);
        let proxy = &c["outbounds"][0];
        assert_eq!(proxy["tag"], "proxy", "the proxy is the default outbound");
        assert_eq!(proxy["settings"]["vnext"][0]["address"], "203.0.113.7");
        assert_eq!(
            proxy["settings"]["vnext"][0]["users"][0]["flow"],
            VISION_FLOW
        );
        assert_eq!(proxy["streamSettings"]["network"], "raw");
        assert!(proxy["streamSettings"]["xhttpSettings"].is_null());
    }

    #[test]
    fn xhttp_sends_no_flow_and_the_exact_path() {
        let path = "/api/v1/session/heartbeat";
        let c = config(&plan(Transport::Xhttp { path: path.into() }), HOST);
        let proxy = &c["outbounds"][0];
        assert_eq!(proxy["settings"]["vnext"][0]["users"][0]["flow"], "");
        assert_eq!(proxy["streamSettings"]["network"], "xhttp");
        assert_eq!(proxy["streamSettings"]["xhttpSettings"]["path"], path);
        assert_eq!(proxy["streamSettings"]["security"], "reality");
    }

    #[test]
    fn dns_is_asked_of_the_plans_resolver() {
        let c = config(&plan(Transport::Vision), HOST);
        assert_eq!(c["dns"]["servers"], json!(["https://1.1.1.1/dns-query"]));
        assert_eq!(c["outbounds"][1]["settings"]["rewriteAddress"], "1.1.1.1");

        let mut p = plan(Transport::Vision);
        p.resolver = crate::Resolver::parse("8.8.8.8").unwrap();
        let c = config(&p, HOST);
        assert_eq!(c["dns"]["servers"], json!(["8.8.8.8"]));
        assert_eq!(c["outbounds"][1]["settings"]["rewriteAddress"], "8.8.8.8");
    }

    #[test]
    fn nothing_can_leave_outside_the_proxy() {
        let c = config(&plan(Transport::Vision), HOST);
        let protocols: Vec<&str> = c["outbounds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["protocol"].as_str().unwrap())
            .collect();
        assert_eq!(protocols, ["vless", "dns"], "no freedom outbound");
        assert_eq!(
            c["outbounds"][1]["streamSettings"]["sockopt"]["dialerProxy"], "proxy",
            "forwarded DNS goes through the tunnel"
        );
        assert_eq!(
            c["inbounds"][0]["settings"]["autoSystemRoutingTable"],
            json!(["0.0.0.0/1", "128.0.0.0/1", "::/1", "8000::/1"])
        );
        assert_eq!(c["log"]["access"], "none");
    }

    #[test]
    fn each_system_gets_its_own_tun() {
        let tun = |host| config(&plan(Transport::Vision), host)["inbounds"][0]["settings"].clone();
        assert_eq!(tun(HOST)["autoSystemDnsToGateway"], true);
        let windows = tun(Host::Windows { ipv6: true });
        assert_eq!(windows["dns"], json!(["198.18.0.2"]));
        assert_eq!(
            windows["autoSystemWfpBlockLeak"],
            json!(["dns", "misconfigtun"])
        );
        let android = tun(Host::Android);
        assert_eq!(android["name"], TUN_NAME, "or Xray lists the interfaces");
        assert!(android["gateway"].is_null() && android["autoSystemRoutingTable"].is_null());
    }

    #[test]
    fn ipv6_goes_into_the_tunnel_where_the_system_has_it() {
        for (host, ipv6) in [
            (HOST, true),
            (Host::Windows { ipv6: true }, true),
            (
                Host::Linux {
                    systemd_resolved: true,
                    ipv6: false,
                },
                false,
            ),
            (Host::Windows { ipv6: false }, false),
        ] {
            let c = config(&plan(Transport::Vision), host);
            let tun = &c["inbounds"][0]["settings"];
            let count = if ipv6 { 2 } else { 1 };
            assert_eq!(tun["gateway"].as_array().unwrap().len(), count, "{host:?}");
            assert_eq!(
                tun["autoSystemRoutingTable"].as_array().unwrap().len(),
                2 * count,
                "{host:?}"
            );
            let strategy = if ipv6 { "UseIP" } else { "UseIPv4" };
            assert_eq!(c["dns"]["queryStrategy"], strategy, "{host:?}");
        }
        let android = config(&plan(Transport::Vision), Host::Android);
        assert_eq!(android["dns"]["queryStrategy"], "UseIP");
    }

    #[test]
    fn the_tun_has_a_unique_local_ipv6_address() {
        // With a global one systems would prefer IPv6, also at a node that
        // has none.
        let address = GATEWAY6.split('/').next().unwrap();
        assert!(
            address
                .parse::<std::net::Ipv6Addr>()
                .unwrap()
                .is_unique_local()
        );
    }

    #[test]
    fn a_chain_dials_each_hop_through_the_one_before() {
        let c = config(&crate::plan::tests::chain(2), HOST);
        let out = c["outbounds"].as_array().unwrap();
        let tags: Vec<&str> = out.iter().map(|o| o["tag"].as_str().unwrap()).collect();
        assert_eq!(
            tags,
            ["proxy", "hop1", "hop0", "dns"],
            "the last hop is the default"
        );

        let address = |o: &Value| o["settings"]["vnext"][0]["address"].clone();
        assert_eq!(
            address(&out[2]),
            "203.0.113.7",
            "the first hop is the plan's node"
        );
        assert_eq!(address(&out[1]), "198.51.100.10");
        assert_eq!(address(&out[0]), "198.51.100.11");

        let via = |o: &Value| o["streamSettings"]["sockopt"]["dialerProxy"].clone();
        assert_eq!(via(&out[0]), "hop1");
        assert_eq!(via(&out[1]), "hop0");
        assert!(via(&out[2]).is_null(), "the first hop is dialled directly");

        assert_eq!(
            out[2]["settings"]["vnext"][0]["users"][0]["flow"],
            VISION_FLOW
        );
        for leg in &out[..2] {
            assert_eq!(
                leg["settings"]["vnext"][0]["users"][0]["flow"], "",
                "a leg has no flow"
            );
            assert_eq!(leg["streamSettings"]["network"], "raw");
        }
    }

    #[test]
    fn early_exits_leave_at_their_hop() {
        let mut p = crate::plan::tests::chain(1);
        p.early_exits = vec![
            crate::plan::EarlyExit {
                hop: 0,
                address: "203.0.113.50".parse().unwrap(),
            },
            crate::plan::EarlyExit {
                hop: 0,
                address: "203.0.113.51".parse().unwrap(),
            },
        ];
        let c = config(&p, HOST);
        let rules = c["routing"]["rules"].as_array().unwrap();
        assert_eq!(rules[0]["outboundTag"], "dns", "DNS first");
        assert_eq!(rules[1]["outboundTag"], "hop0");
        assert_eq!(rules[1]["ip"], json!(["203.0.113.50", "203.0.113.51"]));
        assert_eq!(rules.len(), 2);
    }

    #[test]
    fn only_android_counts_in_xray() {
        assert!(config(&plan(Transport::Vision), HOST)["stats"].is_null());
        let android = config(&plan(Transport::Vision), Host::Android);
        assert_eq!(android["policy"]["system"]["statsInboundUplink"], true);
    }

    #[test]
    fn a_lan_proxy_listens_on_its_address_behind_the_password() {
        let mut p = plan(Transport::Vision);
        assert_eq!(config(&p, HOST)["inbounds"].as_array().unwrap().len(), 1);
        p.lan_proxy = Some(LanProxy {
            listen: "192.168.1.20:1080".parse().unwrap(),
            user: "wanderer".into(),
            password: "s3cretPassw0rd".into(),
        });
        let c = config(&p, HOST);
        let inbounds = c["inbounds"].as_array().unwrap();
        let (socks, http) = (&inbounds[1], &inbounds[2]);
        assert_eq!(
            (socks["listen"].clone(), socks["port"].clone()),
            (json!("192.168.1.20"), json!(1080))
        );
        assert_eq!(
            (http["listen"].clone(), http["port"].clone()),
            (json!("192.168.1.20"), json!(1081))
        );
        assert_eq!(socks["settings"]["auth"], "password");
        assert_eq!(socks["settings"]["udp"], false);
        for inbound in [socks, http] {
            assert_eq!(
                inbound["settings"]["accounts"],
                json!([{ "user": "wanderer", "pass": "s3cretPassw0rd" }])
            );
        }
        assert_eq!(
            c["outbounds"][0]["tag"], "proxy",
            "their traffic takes the chain"
        );
    }
}
