//! Looking names up outside the tunnel without showing them to the network.
//!
//! The names the app needs before a tunnel is up — the RPC node, a Control
//! Plane it has no address of, a node published by name — are asked over
//! DNS-over-HTTPS, of the resolver the person set. The network sees that a
//! resolver is asked, not what.
//!
//! A network may block the resolver. The system's DNS is asked then: it shows
//! the names, but without them the app could not start at all.

use std::net::{IpAddr, Ipv4Addr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use wanderer_tunnel::{Endpoint, Resolver, dns};

/// How long the resolver has to answer.
const TIMEOUT: Duration = Duration::from_secs(3);
/// More than any answer to a query for one name takes.
const MAX_ANSWER: usize = 16 << 10;
const MESSAGE: &str = "application/dns-message";

/// Looks names up. Once its resolver has failed to answer, it is not waited
/// for again: make a new one for each round of lookups.
#[derive(Debug)]
pub struct Names {
    /// `None` if no HTTP client can be built here.
    client: Option<reqwest::Client>,
    url: String,
    resolver: Ipv4Addr,
    silent: AtomicBool,
}

impl Names {
    /// Asks `resolver`, or the default one if `resolver` is plain DNS, which
    /// the network can read.
    #[must_use]
    pub fn new(resolver: &Resolver) -> Self {
        let resolver = if resolver.doh_path.is_some() {
            resolver.clone()
        } else {
            Resolver::default()
        };
        Self::at(resolver.server(), resolver.address)
    }

    fn at(url: String, resolver: Ipv4Addr) -> Self {
        let builder = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none());
        // Android's own certificate store is reached through Java, which
        // nothing here sets up.
        #[cfg(target_os = "android")]
        let builder = builder.tls_certs_only(
            webpki_root_certs::TLS_SERVER_ROOT_CERTS
                .iter()
                .filter_map(|der| reqwest::Certificate::from_der(der).ok()),
        );
        Self {
            client: builder
                .build()
                .inspect_err(|e| tracing::warn!("no DNS-over-HTTPS: {e}"))
                .ok(),
            url,
            resolver,
            silent: AtomicBool::new(false),
        }
    }

    /// Where the resolver is asked: what a guard must admit.
    #[must_use]
    pub fn endpoint(&self) -> Endpoint {
        Endpoint(SocketAddrV4::new(self.resolver, 443))
    }

    /// The IPv4 addresses of `host`: from the resolver, or from the system if
    /// the resolver does not answer.
    ///
    /// # Errors
    ///
    /// Fails when `host` has no IPv4 address, or nothing answers.
    pub async fn lookup(&self, host: &str) -> std::io::Result<Vec<Ipv4Addr>> {
        if let Some(answered) = self.over_https(host).await {
            return answered;
        }
        system(host).await
    }

    /// What the resolver says of `host`; `None` if it did not answer, or if
    /// `host` is none of its business: an address, or a name of this machine.
    pub async fn over_https(&self, host: &str) -> Option<std::io::Result<Vec<Ipv4Addr>>> {
        if host.parse::<IpAddr>().is_ok() || !host.trim_end_matches('.').contains('.') {
            return None;
        }
        if self.silent.load(Ordering::Relaxed) {
            return None;
        }
        // Id 0, as RFC 8484 advises: HTTP pairs the answer with the query.
        let query = dns::query(0, host)?;
        let Some(addresses) = self.ask(query).await else {
            tracing::warn!("no answer over DNS-over-HTTPS; asking the system");
            self.silent.store(true, Ordering::Relaxed);
            return None;
        };
        Some(found(host, addresses))
    }

    async fn ask(&self, query: Vec<u8>) -> Option<Vec<Ipv4Addr>> {
        let mut response = self
            .client
            .as_ref()?
            .post(&self.url)
            .header("content-type", MESSAGE)
            .header("accept", MESSAGE)
            .body(query)
            .send()
            .await
            .ok()
            .filter(|r| r.status().is_success())?;
        let mut answer = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if answer.len() + chunk.len() > MAX_ANSWER {
                return None;
            }
            answer.extend_from_slice(&chunk);
        }
        dns::answer(0, &answer)
    }
}

/// The IPv4 addresses of `host`, by the system's DNS. With the tunnel up it
/// asks through the tunnel.
///
/// # Errors
///
/// Fails when `host` has no IPv4 address, or does not resolve.
pub async fn system(host: &str) -> std::io::Result<Vec<Ipv4Addr>> {
    let addresses = tokio::net::lookup_host((host, 0))
        .await?
        .filter_map(|a| match a.ip() {
            IpAddr::V4(ip) => Some(ip),
            IpAddr::V6(_) => None,
        })
        .collect();
    found(host, addresses)
}

fn found(host: &str, mut addresses: Vec<Ipv4Addr>) -> std::io::Result<Vec<Ipv4Addr>> {
    addresses.dedup();
    if addresses.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("{host} has no IPv4 address"),
        ));
    }
    Ok(addresses)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::*;

    /// A resolver that answers every query with `status` and, after the
    /// query's own question, `rcode` and `address`; and how often it was
    /// asked.
    async fn resolver(
        status: &'static str,
        rcode: u8,
        address: Option<[u8; 4]>,
    ) -> (Names, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let url = format!("http://{}/dns-query", listener.local_addr().unwrap());
        let asked = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&asked);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                count.fetch_add(1, Ordering::Relaxed);
                let mut request = vec![0; 4096];
                let mut n = 0;
                let query = loop {
                    n += stream.read(&mut request[n..]).await.unwrap();
                    let end = request[..n].windows(4).position(|w| w == b"\r\n\r\n");
                    // The question ends with type A, class IN.
                    if let Some(end) = end.filter(|_| request[..n].ends_with(&[0, 1, 0, 1])) {
                        break request[end + 4..n].to_vec();
                    }
                };
                let mut answer = query;
                answer[2] = 0x81;
                answer[3] = 0x80 | rcode;
                if let Some(ip) = address {
                    answer[7] = 1;
                    answer.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
                    answer.extend_from_slice(&ip);
                }
                let head = format!(
                    "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    answer.len()
                );
                stream.write_all(head.as_bytes()).await.unwrap();
                stream.write_all(&answer).await.unwrap();
            }
        });
        (Names::at(url, Ipv4Addr::LOCALHOST), asked)
    }

    #[tokio::test]
    async fn asks_the_resolver_and_not_the_system() {
        let (names, _) = resolver("200 OK", 0, Some([203, 0, 113, 9])).await;
        assert_eq!(
            names.lookup("cp.example").await.unwrap(),
            [Ipv4Addr::new(203, 0, 113, 9)]
        );
    }

    #[tokio::test]
    async fn takes_the_resolvers_word_that_a_name_does_not_exist() {
        let (names, _) = resolver("200 OK", 3, None).await;
        let answered = names.over_https("cp.example").await;
        assert!(matches!(answered, Some(Err(_))), "{answered:?}");
    }

    #[tokio::test]
    async fn leaves_it_to_the_system_once_the_resolver_fails() {
        for (status, rcode) in [("503 Service Unavailable", 0), ("200 OK", 2)] {
            let (names, asked) = resolver(status, rcode, None).await;
            assert!(names.over_https("cp.example").await.is_none());
            assert!(names.over_https("other.example").await.is_none());
            assert_eq!(asked.load(Ordering::Relaxed), 1, "asked once only");
        }
    }

    #[tokio::test]
    async fn asks_nobody_about_addresses_and_this_machine() {
        let (names, asked) = resolver("200 OK", 0, Some([203, 0, 113, 9])).await;
        assert_eq!(
            names.lookup("127.0.0.1").await.unwrap(),
            [Ipv4Addr::LOCALHOST]
        );
        assert!(names.over_https("localhost").await.is_none());
        assert!(names.lookup("::1").await.is_err(), "IPv4 only");
        assert_eq!(asked.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn asks_a_plain_resolver_nothing_outside_the_tunnel() {
        let plain = Resolver::parse("9.9.9.9").unwrap();
        assert_eq!(Names::new(&plain).url, "https://1.1.1.1/dns-query");
        let quad9 = Resolver::parse("https://9.9.9.9/dns-query").unwrap();
        assert_eq!(Names::new(&quad9).url, "https://9.9.9.9/dns-query");
    }

    #[tokio::test]
    #[ignore = "needs the network"]
    async fn a_public_resolver_answers() {
        let names = Names::new(&Resolver::default());
        let answered = names.over_https("one.one.one.one").await;
        assert!(
            answered
                .unwrap()
                .unwrap()
                .contains(&Ipv4Addr::new(1, 1, 1, 1))
        );
    }
}
