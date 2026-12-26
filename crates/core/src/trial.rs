//! Which way to a node gets through, found before the tunnel goes up.
//!
//! A network that blocks a way seldom refuses it: it says nothing, and only
//! waiting tells. Trying a node's ways one after another in the tunnel adds
//! those waits up. A session's credentials hold for every way at once, so
//! they are tried overlapping instead, in an Xray of the app's own, beside
//! the tunnel's: one local entry per way, and a [`Load`] asked for through
//! each. The tunnel then goes up on the first that carries it.
//!
//! The ways begin one by one, [`STEP`] apart, the likeliest first. All at
//! once, one address would answer to every cover's name in the same second,
//! which no real server does.
//!
//! The entries listen on the loopback interface for the seconds the trial
//! takes, and lead to the RPC node only.

use std::future::Future;
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::front::RELAY_MARK;
use crate::load::{Load, Outcome};
use crate::transport::Candidate;

/// How long after one way the next begins, if none has failed sooner: longer
/// than a way that works takes on all but the slowest networks, so that the
/// likeliest one is mostly tried alone.
const STEP: Duration = Duration::from_millis(1500);

/// Runs an Xray beside the tunnel's, without privileges.
pub trait Runner: Send + Sync + 'static {
    /// Whether it shares a process with the tunnel's Xray, as on Android.
    const BESIDE: bool;
    /// A running Xray.
    type Running: Send;

    /// Starts one on `config`; it runs once it takes connections at the
    /// local port `ready`.
    ///
    /// # Errors
    ///
    /// Says why it does not run.
    fn start(
        &self,
        config: &str,
        ready: u16,
    ) -> impl Future<Output = Result<Self::Running, String>> + Send;

    /// Stops it.
    fn stop(&self, running: Self::Running) -> impl Future<Output = ()> + Send;
}

/// What a trial came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trial {
    /// This way, counting from 0, carries traffic.
    Carries(usize),
    /// None does; `heard` says whether any brought at least the beginning of
    /// an answer. If not, the RPC node may be what is silent.
    Nothing { heard: bool },
}

/// Tries `ways` with `load`, telling `begun` of each as it begins, counting
/// from 0.
///
/// # Errors
///
/// Says why the trial could not be held.
pub(crate) async fn hold<R: Runner>(
    runner: &R,
    load: &Load,
    ways: &[Candidate],
    begun: impl Fn(usize) + Send,
) -> Result<Trial, String> {
    let mut ports = free_ports(ways.len() + 1).map_err(|e| format!("no free local port: {e}"))?;
    let ready = ports.pop().unwrap_or_default();
    let config = config(ways, &ports, ready, load.at_node(), R::BESIDE).to_string();
    let running = runner.start(&config, ready).await?;
    let found = race(ways.len(), |way| {
        begun(way);
        let load = load.clone();
        let port = ports[way];
        async move { load.ask_twice(Some(port)).await }
    })
    .await;
    runner.stop(running).await;
    Ok(found)
}

/// Asks each of `ways` ways, [`STEP`] apart or as soon as one has failed,
/// until one answers.
async fn race<F, A>(ways: usize, ask: F) -> Trial
where
    F: Fn(usize) -> A,
    A: Future<Output = Outcome> + Send + 'static,
{
    let mut asked = JoinSet::new();
    let mut begun = 0;
    let mut next = Instant::now();
    let mut heard = false;
    loop {
        tokio::select! {
            biased;
            Some(answer) = asked.join_next() => {
                match answer {
                    // Too small an answer to judge by still came this way.
                    Ok((way, Outcome::Through | Outcome::Short)) => return Trial::Carries(way),
                    Ok((_, Outcome::Frozen)) => heard = true,
                    Ok((_, Outcome::Silent)) | Err(_) => {}
                }
                next = Instant::now();
            }
            () = tokio::time::sleep_until(next), if begun < ways => {
                let (way, answer) = (begun, ask(begun));
                asked.spawn(async move { (way, answer.await) });
                begun += 1;
                next = Instant::now() + STEP;
            }
            else => return Trial::Nothing { heard },
        }
    }
}

/// An entry per way, each to `to` through its way, and one at `ready` that
/// leads nowhere: a connection to any other would set out for the node.
fn config(ways: &[Candidate], ports: &[u16], ready: u16, to: SocketAddrV4, beside: bool) -> Value {
    let entry = |tag: &str, port: u16| {
        json!({
            "tag": tag,
            "listen": "127.0.0.1",
            "port": port,
            "protocol": "dokodemo-door",
            "settings": { "address": to.ip().to_string(), "port": to.port(), "network": "tcp" },
        })
    };
    let mut inbounds = Vec::new();
    let mut outbounds = Vec::new();
    let mut rules = Vec::new();
    for (i, (way, port)) in ways.iter().zip(ports).enumerate() {
        let (from, tag) = (format!("entry-{i}"), format!("way-{i}"));
        inbounds.push(entry(&from, *port));
        rules.push(json!({ "type": "field", "inboundTag": [from], "outboundTag": tag }));
        let mut outbound = wanderer_tunnel::xray::entry(&way.plan, &tag);
        if beside {
            outbound["streamSettings"]["sockopt"] = json!({ "mark": RELAY_MARK });
        }
        outbounds.push(outbound);
    }
    // The last to open, so the others have.
    inbounds.push(entry("ready", ready));
    outbounds.push(json!({ "tag": "nowhere", "protocol": "blackhole" }));
    rules.push(json!({ "type": "field", "inboundTag": ["ready"], "outboundTag": "nowhere" }));
    json!({
        "log": { "loglevel": "warning", "access": "none" },
        "inbounds": inbounds,
        "outbounds": outbounds,
        "routing": { "rules": rules },
    })
}

/// `count` different ports on 127.0.0.1 nothing listens on now.
///
/// # Errors
///
/// Fails when the system gives none.
pub fn free_ports(count: usize) -> std::io::Result<Vec<u16>> {
    // Held until all are found, or the same one could come twice.
    let held: Vec<TcpListener> = (0..count)
        .map(|_| TcpListener::bind((Ipv4Addr::LOCALHOST, 0)))
        .collect::<Result<_, _>>()?;
    held.iter()
        .map(|l| l.local_addr().map(|a| a.port()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Races ways that each end after so many milliseconds; how it went, and
    /// how long it took.
    async fn raced(ways: &'static [(u64, Outcome)]) -> (Trial, u128) {
        let start = Instant::now();
        let found = race(ways.len(), |way| async move {
            let (after, outcome) = ways[way];
            tokio::time::sleep(Duration::from_millis(after)).await;
            outcome
        })
        .await;
        (found, start.elapsed().as_millis())
    }

    #[tokio::test(start_paused = true)]
    async fn a_way_that_works_is_tried_alone() {
        let ways = &[(800, Outcome::Through), (0, Outcome::Through)];
        assert_eq!(raced(ways).await, (Trial::Carries(0), 800));
    }

    #[tokio::test(start_paused = true)]
    async fn silent_ways_are_not_waited_for() {
        let ways = &[
            (5000, Outcome::Silent),
            (5000, Outcome::Silent),
            (800, Outcome::Through),
        ];
        assert_eq!(raced(ways).await, (Trial::Carries(2), 3800));
    }

    #[tokio::test(start_paused = true)]
    async fn a_refused_way_gives_its_turn_at_once() {
        let ways = &[(10, Outcome::Silent), (800, Outcome::Through)];
        assert_eq!(raced(ways).await, (Trial::Carries(1), 810));
    }

    #[tokio::test(start_paused = true)]
    async fn a_dead_node_is_told_in_one_wait_and_the_steps() {
        let ways = &[(5000, Outcome::Silent); 4];
        assert_eq!(
            raced(ways).await,
            (Trial::Nothing { heard: false }, 3 * 1500 + 5000)
        );
        let ways = &[(5000, Outcome::Silent), (4000, Outcome::Frozen)];
        assert_eq!(raced(ways).await.0, Trial::Nothing { heard: true });
    }

    #[test]
    fn ports_are_all_different() {
        let mut ports = free_ports(16).unwrap();
        ports.sort_unstable();
        ports.dedup();
        assert_eq!(ports.len(), 16);
    }

    const PRIVATE_KEY: &str = "ULw3MVRstZBmlk2V7etFFtrHI7-L4WDxB2Ig0dlUfF0";
    const PUBLIC_KEY: &str = "RoVb1JP4IfCan5Wv47SJKYtXkSulY_esacbfRPlTP2I";
    const SERVER_NAME: &str = "www.adobe.com";
    const SHORT_ID: &str = "a1b2c3d4";
    const UUID: &str = "0b3f5a2e-1c4d-4e6f-8a9b-000000000001";

    /// Runs the Xray `XRAY_BIN` names.
    struct Here;

    impl Runner for Here {
        const BESIDE: bool = false;
        type Running = tokio::process::Child;

        async fn start(&self, config: &str, ready: u16) -> Result<Self::Running, String> {
            use tokio::io::AsyncWriteExt as _;

            let mut child = tokio::process::Command::new(std::env::var("XRAY_BIN").unwrap())
                .args(["run", "-format", "json", "-c", "stdin:"])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let mut stdin = child.stdin.take().unwrap();
            stdin.write_all(config.as_bytes()).await.unwrap();
            drop(stdin);
            while tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, ready))
                .await
                .is_err()
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Ok(child)
        }

        async fn stop(&self, mut running: Self::Running) {
            running.kill().await.unwrap();
        }
    }

    fn way(port: u16) -> Candidate {
        Candidate {
            cover: "default".into(),
            plan: wanderer_tunnel::TunnelPlan {
                node: SocketAddrV4::new(Ipv4Addr::LOCALHOST, port),
                uuid: UUID.into(),
                reality: wanderer_tunnel::Reality {
                    public_key: PUBLIC_KEY.into(),
                    short_id: SHORT_ID.into(),
                    server_name: SERVER_NAME.into(),
                    fingerprint: "chrome".into(),
                },
                transport: wanderer_tunnel::Transport::Vision,
                onward: Vec::new(),
                early_exits: Vec::new(),
                resolver: wanderer_tunnel::Resolver::default(),
                lan_proxy: None,
            },
        }
    }

    /// One node, reached over a network that says nothing, over one that
    /// freezes connections, and freely.
    #[tokio::test]
    #[ignore = "needs XRAY_BIN and the network"]
    async fn the_way_that_gets_through_is_found() {
        let node = free_ports(1).unwrap()[0];
        let config = json!({
            "log": { "loglevel": "warning" },
            "inbounds": [{
                "listen": "127.0.0.1",
                "port": node,
                "protocol": "vless",
                "settings": {
                    "clients": [{ "id": UUID, "flow": "xtls-rprx-vision" }],
                    "decryption": "none",
                },
                "streamSettings": {
                    "network": "raw",
                    "security": "reality",
                    "realitySettings": {
                        "dest": format!("{SERVER_NAME}:443"),
                        "serverNames": [SERVER_NAME],
                        "privateKey": PRIVATE_KEY,
                        "shortIds": [SHORT_ID],
                    },
                },
            }],
            "outbounds": [{ "protocol": "freedom" }],
        });
        let served = Here.start(&config.to_string(), node).await.unwrap();

        let silent = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let silent_port = silent.local_addr().unwrap().port();
        let freezing = crate::load::freezing((Ipv4Addr::LOCALHOST, node).into()).await;

        let host = "sepolia-rollup.arbitrum.io";
        let names = crate::names::Names::new(&wanderer_tunnel::Resolver::default());
        let at = crate::reach::Resolved::lookup(&names, host, 443)
            .await
            .unwrap();
        let directory = singula::chain::Network::ARBITRUM_SEPOLIA.directory;
        let load = Load::new(&format!("https://{host}/rpc"), &at, directory).unwrap();

        // A node that has just started learns the site it borrows from first.
        let _ = hold(&Here, &load, &[way(node)], |_| ()).await;

        let free = hold(&Here, &load, &[way(node), way(silent_port)], |_| ()).await;
        assert_eq!(free, Ok(Trial::Carries(0)));

        let began = Instant::now();
        let third = [way(silent_port), way(freezing), way(node)];
        let third = hold(&Here, &load, &third, |_| ()).await;
        assert!(
            began.elapsed() < Duration::from_secs(8),
            "waited for the silent way"
        );
        assert_eq!(third, Ok(Trial::Carries(2)));

        let began = Instant::now();
        let dead = hold(&Here, &load, &[(); 4].map(|()| way(silent_port)), |_| ()).await;
        assert!(
            began.elapsed() < Duration::from_secs(12),
            "tried one by one"
        );
        assert_eq!(dead, Ok(Trial::Nothing { heard: false }));

        let frozen = hold(&Here, &load, &[way(freezing)], |_| ()).await;
        assert_eq!(frozen, Ok(Trial::Nothing { heard: true }));
        Here.stop(served).await;
    }
}
