//! Whether a tunnel carries more than a few kilobytes.
//!
//! A network may let a connection start and freeze it once some 16 KB have
//! gone by: every small request through such a tunnel is answered, and no
//! page opens. So a tunnel is asked for more than that at once, over a
//! connection of its own — one opened before the tunnel says nothing about
//! it.
//!
//! What is asked for is the code of the protocol's directory contract,
//! several times over, from the RPC node the app reads the chain through
//! anyway: nobody new hears from this device, and nothing about the person
//! is in the request.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use serde_json::{Value, json};
use singula::Address;

use crate::names;
use crate::reach::Resolved;

/// How many times the code is asked for: about 100 KB in all.
const COPIES: usize = 12;
/// How much of the answer is enough, well over what gets through before a
/// connection is frozen.
pub(crate) const ENOUGH: usize = 64 << 10;
/// How long the answer may take to begin.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
/// How long an answer that has begun may stand still.
const STILL_TIMEOUT: Duration = Duration::from_secs(4);

/// What came of asking for a load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// It got through.
    Through,
    /// Its beginning did, and then nothing more.
    Frozen,
    /// The RPC node answered with something smaller: no load to judge by.
    Short,
    /// No answer: the tunnel's fault, or the RPC node's.
    Silent,
}

/// A load to ask for through the tunnel.
#[derive(Debug, Clone)]
pub struct Load {
    url: reqwest::Url,
    host: String,
    addresses: Vec<Ipv4Addr>,
    port: u16,
    body: String,
    still: Duration,
}

impl Load {
    /// The code at `contract`, from the RPC node at `url`, which is reached
    /// at `at`. `None` if that is this machine or the local network: what it
    /// sends does not cross the tunnel.
    #[must_use]
    pub fn new(url: &str, at: &Resolved, contract: Address) -> Option<Self> {
        let near = |ip: &Ipv4Addr| ip.is_loopback() || ip.is_private() || ip.is_link_local();
        if at.addresses.is_empty() || at.addresses.iter().any(near) {
            return None;
        }
        Self::at(url, at, contract)
    }

    fn at(url: &str, at: &Resolved, contract: Address) -> Option<Self> {
        let url = reqwest::Url::parse(url).ok()?;
        let host = url.host_str()?.to_owned();
        let port = url.port_or_known_default()?;
        at.addresses.first()?;
        let calls: Vec<Value> = (0..COPIES)
            .map(|id| {
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "eth_getCode",
                    "params": [contract.to_string(), "latest"],
                })
            })
            .collect();
        Some(Self {
            url,
            host,
            addresses: at.addresses.clone(),
            port,
            body: Value::Array(calls).to_string(),
            still: STILL_TIMEOUT,
        })
    }

    /// The RPC node's name.
    pub(crate) fn host(&self) -> &str {
        &self.host
    }

    /// Where the RPC node is.
    pub(crate) fn at_node(&self) -> SocketAddrV4 {
        let first = self.addresses.first().copied();
        SocketAddrV4::new(first.unwrap_or(Ipv4Addr::UNSPECIFIED), self.port)
    }

    /// Asks for it, again if it freezes: once may be a poor network.
    pub(crate) async fn ask_twice(&self, entry: Option<u16>) -> Outcome {
        match self.ask(entry).await {
            Outcome::Frozen => self.ask(entry).await,
            outcome => outcome,
        }
    }

    /// Asks for it over a new connection: to the RPC node, or to the local
    /// port `entry`, which leads there.
    async fn ask(&self, entry: Option<u16>) -> Outcome {
        let mut url = self.url.clone();
        let mut addresses = self.addresses.clone();
        if let Some(port) = entry {
            addresses = vec![Ipv4Addr::LOCALHOST];
            if url.set_port(Some(port)).is_err() {
                return Outcome::Silent;
            }
        }
        // The port is the URL's; the one given here is unused.
        let addresses: Vec<SocketAddr> = addresses.iter().map(|&ip| (ip, 0).into()).collect();
        let client = names::https()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(&self.host, &addresses)
            .build();
        let Ok(client) = client.inspect_err(|e| tracing::warn!("no load to ask for: {e}")) else {
            return Outcome::Silent;
        };
        let request = client
            .post(url)
            // Without the entry's port, which is nothing to the RPC node.
            .header("host", self.url.authority())
            .header("content-type", "application/json")
            .body(self.body.clone())
            .send();
        let Ok(Ok(mut answer)) = tokio::time::timeout(ANSWER_TIMEOUT, request).await else {
            return Outcome::Silent;
        };
        let mut got = 0;
        loop {
            match tokio::time::timeout(self.still, answer.chunk()).await {
                Ok(Ok(Some(chunk))) => got += chunk.len(),
                Ok(Ok(None)) => return Outcome::Short,
                Ok(Err(_)) | Err(_) => {
                    tracing::info!(bytes = got, "an answer stopped partway");
                    return Outcome::Frozen;
                }
            }
            if got >= ENOUGH {
                return Outcome::Through;
            }
        }
    }
}

/// A local port that leads to `to` and passes the first 16 KB of what each
/// connection answers, as a network that freezes them does.
#[cfg(test)]
pub(crate) async fn freezing(to: SocketAddr) -> u16 {
    use tokio::io::AsyncReadExt as _;

    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((device, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (mut from_device, mut to_device) = device.into_split();
                let there = tokio::net::TcpStream::connect(to).await.unwrap();
                let (from_node, mut to_node) = there.into_split();
                let up = tokio::io::copy(&mut from_device, &mut to_node);
                let down = async {
                    let mut first = from_node.take(16 << 10);
                    let _ = tokio::io::copy(&mut first, &mut to_device).await;
                    std::future::pending::<()>().await;
                };
                let _ = tokio::join!(up, down);
            });
        }
    });
    port
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::*;

    /// Asks a node that announces `announced` bytes, sends `sent` of them
    /// and then keeps the connection open.
    async fn ask(announced: usize, sent: usize) -> Outcome {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let node = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 8192];
            let _ = stream.read(&mut request).await.unwrap();
            let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {announced}\r\n\r\n");
            stream.write_all(head.as_bytes()).await.unwrap();
            let _ = stream.write_all(&vec![b'0'; sent]).await;
            std::future::pending::<()>().await;
        });
        let at = Resolved {
            addresses: vec![Ipv4Addr::LOCALHOST],
            port,
        };
        let url = format!("http://rpc.example:{port}/");
        let mut load = Load::at(&url, &at, Address([7; 20])).unwrap();
        load.still = Duration::from_millis(200);
        let outcome = load.ask(None).await;
        node.abort();
        outcome
    }

    #[tokio::test]
    async fn a_large_answer_gets_through() {
        assert_eq!(ask(104_000, 104_000).await, Outcome::Through);
    }

    #[tokio::test]
    async fn an_answer_that_stops_partway_is_a_frozen_connection() {
        assert_eq!(ask(104_000, 16_000).await, Outcome::Frozen);
    }

    #[tokio::test]
    async fn a_small_answer_says_nothing_of_the_tunnel() {
        // An RPC node that refuses the request, say.
        assert_eq!(ask(200, 200).await, Outcome::Short);
    }

    #[tokio::test]
    async fn no_answer_is_told_from_a_frozen_one() {
        let at = Resolved {
            addresses: vec![Ipv4Addr::LOCALHOST],
            port: 1,
        };
        let load = Load::at("http://rpc.example:1/", &at, Address([7; 20])).unwrap();
        assert_eq!(load.ask(None).await, Outcome::Silent);
    }

    #[test]
    fn a_node_beside_the_tunnel_is_not_asked() {
        for ip in [[127, 0, 0, 1], [192, 168, 1, 5]] {
            let at = Resolved {
                addresses: vec![ip.into()],
                port: 8545,
            };
            assert!(Load::new("http://127.0.0.1:8545", &at, Address([7; 20])).is_none());
        }
    }

    const PUBLIC: &str = "sepolia-rollup.arbitrum.io";

    async fn public() -> Resolved {
        let names = names::Names::new(&wanderer_tunnel::Resolver::default());
        Resolved::lookup(&names, PUBLIC, 443).await.unwrap()
    }

    #[tokio::test]
    #[ignore = "needs the network"]
    async fn the_public_rpc_node_sends_enough() {
        let directory = singula::chain::Network::ARBITRUM_SEPOLIA.directory;
        let load = Load::new(&format!("https://{PUBLIC}/rpc"), &public().await, directory);
        assert_eq!(load.unwrap().ask(None).await, Outcome::Through);
    }

    /// The same node behind a network that passes the first 16 KB of a
    /// connection's answers and drops the rest: the TLS handshake and a short
    /// answer get through, the load does not.
    #[tokio::test]
    #[ignore = "needs the network"]
    async fn a_network_that_freezes_connections_is_noticed() {
        let node = SocketAddr::new(public().await.ips()[0], 443);
        let port = freezing(node).await;
        let at = Resolved {
            addresses: vec![Ipv4Addr::LOCALHOST],
            port,
        };
        let directory = singula::chain::Network::ARBITRUM_SEPOLIA.directory;
        let load = Load::at(&format!("https://{PUBLIC}:{port}/rpc"), &at, directory).unwrap();
        assert_eq!(load.ask(None).await, Outcome::Frozen);
    }
}
