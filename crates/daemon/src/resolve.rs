//! Resolving a node's name past the guard.
//!
//! The guard drops every DNS query but the daemon's own. On Linux those carry
//! [`RESOLVER_MARK`], which only the daemon can set — `SO_MARK` needs
//! `CAP_NET_ADMIN`; on Windows the guard admits the daemon's program by its
//! application id. Either way this lets a node's name out and nothing else.
//!
//! The app asks over DNS-over-HTTPS first, and the daemon only when that got
//! no answer. The queries are plain DNS to public resolvers. A query reveals only the
//! node's name, and the connection that follows reveals its address anyway.
//! IPv4 only, as the tunnel is.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use wanderer_tunnel::dns;
#[cfg(unix)]
use wanderer_tunnel::guard::RESOLVER_MARK;

/// Asked in turn until one answers.
const RESOLVERS: [Ipv4Addr; 2] = [Ipv4Addr::new(1, 1, 1, 1), Ipv4Addr::new(8, 8, 8, 8)];
const TIMEOUT: Duration = Duration::from_secs(3);
/// A classic DNS message over UDP is at most 512 bytes; EDNS answers can be
/// larger, and an A query for one name never needs more than this.
const MAX_ANSWER: usize = 1232;

/// The IPv4 addresses of `host`; empty when it has none.
pub(crate) async fn resolve(host: &str) -> std::io::Result<Vec<Ipv4Addr>> {
    let mut last = std::io::Error::other("no resolver answered");
    for resolver in RESOLVERS {
        match ask(resolver, host).await {
            Ok(addresses) => return Ok(addresses),
            Err(e) => last = e,
        }
    }
    Err(last)
}

async fn ask(resolver: Ipv4Addr, host: &str) -> std::io::Result<Vec<Ipv4Addr>> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    #[cfg(unix)]
    socket.set_mark(RESOLVER_MARK)?;
    socket.set_nonblocking(true)?;
    socket.bind(&SocketAddr::from(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).into())?;
    let socket = UdpSocket::from_std(socket.into())?;
    socket.connect(SocketAddrV4::new(resolver, 53)).await?;

    // Unpredictable, with the kernel's random source port, so an off-path
    // spoofer has 32 bits to guess.
    let id: u16 = rand::random();
    let query = dns::query(id, host).ok_or(std::io::ErrorKind::InvalidInput)?;
    socket.send(&query).await?;
    let mut buf = vec![0; MAX_ANSWER];
    let n = tokio::time::timeout(TIMEOUT, socket.recv(&mut buf))
        .await
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
    dns::answer(id, &buf[..n]).ok_or_else(|| std::io::Error::other("unreadable DNS answer"))
}
