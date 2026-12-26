//! The guard's scripts are ones nftables itself accepts, applied for real in
//! a throwaway user and network namespace, so no root is needed.
//!
//! Needs `nft` and `unshare`: `cargo test -- --ignored`.

#![allow(
    clippy::unwrap_used,
    reason = "a failed unwrap in a test is the test failing"
)]

use std::fmt::Write as _;
use std::io::Write as _;
use std::process::{Command, Stdio};

use wanderer_tunnel::guard::{install, remove};
use wanderer_tunnel::{Endpoint, GuardPolicy};

/// Runs the scripts one after another in one fresh namespace, as the daemon
/// would over a connect, a reconnect and a disconnect.
fn apply(scripts: &[String]) -> std::process::Output {
    let mut shell = String::new();
    for (i, script) in scripts.iter().enumerate() {
        let _ = writeln!(shell, "nft -f - <<'S{i}' || exit 1\n{script}S{i}");
    }
    shell.push_str("nft list tables\n");
    let mut child = Command::new("unshare")
        .args(["-rn", "sh"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(shell.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
#[ignore = "needs nft and unprivileged user namespaces"]
fn nftables_accepts_install_replace_and_remove() {
    let cp = Endpoint("198.51.100.4:443".parse().unwrap());
    let node = Some("203.0.113.7:443".parse().unwrap());
    let open = GuardPolicy {
        allowed: vec![cp],
        allow_lan: true,
    };

    let out = apply(&[
        remove(),
        install(&GuardPolicy::default(), None),
        install(&open, node),
        install(&open, None),
    ]);
    let tables = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(tables.contains("table inet wanderer"), "{tables}");

    let out = apply(&[install(&open, node), remove()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains("wanderer"));
}

/// Whether a connection to an endpoint the policy names leaves by the machine's
/// own link, with no tunnel up.
fn leaves_directly(policy: &GuardPolicy) -> bool {
    let script = install(policy, Some("203.0.113.7:443".parse().unwrap()));
    // The link leads nowhere: only whether a packet goes out on it counts. It
    // sends one of its own as it comes up, before the guard is there.
    let shell = format!(
        "ip link set lo up && ip link add link0 type dummy && ip link set link0 arp off multicast off addrgenmode none up \
         && ip addr add 192.0.2.2/24 dev link0 && ip route add default dev link0 || exit 1
nft -f - <<'S' || exit 1
{script}S
ip -s -j link show link0
timeout 1 bash -c ': > /dev/tcp/198.51.100.4/443' 2>/dev/null
nft list chain inet wanderer output > /dev/null || exit 1
ip -s -j link show link0
"
    );
    let out = Command::new("unshare")
        .args(["-rn", "bash", "-c", &shell])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let sent: Vec<u64> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|line| {
            let link: serde_json::Value = serde_json::from_str(line).unwrap();
            link[0]["stats64"]["tx"]["packets"].as_u64().unwrap()
        })
        .collect();
    assert_eq!(sent.len(), 2, "{sent:?}");
    sent[1] > sent[0]
}

#[test]
#[ignore = "needs nft, ip and unprivileged user namespaces"]
fn with_a_tunnel_the_control_planes_are_reached_only_through_it() {
    let holding = GuardPolicy {
        allowed: vec![Endpoint("198.51.100.4:443".parse().unwrap())],
        allow_lan: false,
    };
    assert!(leaves_directly(&holding), "to open a session");
    assert!(!leaves_directly(&holding.tunnel_only()));
}
