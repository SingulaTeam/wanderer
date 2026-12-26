//! Learning that a newer Wanderer is out, and whether this one still works
//! with the network.
//!
//! Every release carries `update.json`: its version, and the oldest one that
//! still works. A version alone would not say that: a release may change much
//! and break nothing. Whether to connect stays the person's choice either
//! way — a file on a website must not be able to switch the app off.
//!
//! The file is asked for with nothing that tells one app from another.

use std::net::{SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use semver::Version;
use serde::{Deserialize, Serialize};
use wanderer_tunnel::Resolver;

use crate::names::{self, Names};

/// The latest release's file; a prerelease is never the latest.
const LATEST: &str = "https://github.com/SingulaTeam/wanderer/releases/latest/download/update.json";
const TIMEOUT: Duration = Duration::from_secs(20);
/// Far more than the file takes.
const MAX_FILE: usize = 4 << 10;

/// What the latest release says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Published {
    /// The release's version.
    pub version: Version,
    /// The oldest version that still works with the network.
    pub minimum: Version,
}

/// A newer version than the one running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Update {
    /// The version to update to.
    pub version: Version,
    /// Whether the one running may no longer connect.
    pub required: bool,
}

impl Published {
    /// What it means for an app of version `running`; `None` when there is
    /// nothing newer.
    #[must_use]
    pub fn update_for(&self, running: &Version) -> Option<Update> {
        (*running < self.version).then(|| Update {
            version: self.version.clone(),
            required: *running < self.minimum,
        })
    }
}

/// Asks what the latest release is, its host's name looked up through
/// `resolver`.
///
/// # Errors
///
/// Says why there is no answer: the site not reached, or no such file.
pub async fn published(resolver: &Resolver) -> Result<Published, String> {
    let client = names::https()
        .timeout(TIMEOUT)
        .https_only(true)
        .dns_resolver(Arc::new(ByNames(Arc::new(Names::new(resolver)))))
        .build()
        .map_err(|e| e.to_string())?;
    fetch(&client, LATEST).await
}

async fn fetch(client: &reqwest::Client, url: &str) -> Result<Published, String> {
    let mut response = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| e.to_string())?;
    let mut file = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        if file.len() + chunk.len() > MAX_FILE {
            return Err("the file is too long".into());
        }
        file.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&file).map_err(|e| e.to_string())
}

/// [`Names`] for an HTTP client, which follows a release to another host.
struct ByNames(Arc<Names>);

impl Resolve for ByNames {
    fn resolve(&self, name: Name) -> Resolving {
        let names = Arc::clone(&self.0);
        Box::pin(async move {
            let found = names.lookup(name.as_str()).await?;
            // The client puts the URL's port in place of 0.
            let addresses = found
                .into_iter()
                .map(|ip| SocketAddr::V4(SocketAddrV4::new(ip, 0)));
            Ok(Box::new(addresses) as Addrs)
        })
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::*;

    fn version(v: &str) -> Version {
        Version::parse(v).unwrap()
    }

    #[test]
    fn tells_a_needed_update_from_one_that_can_wait() {
        let latest = Published {
            version: version("0.10.0"),
            minimum: version("0.9.0"),
        };
        let required = |running| {
            latest
                .update_for(&version(running))
                .map(|update| update.required)
        };
        assert_eq!(required("0.8.3"), Some(true));
        assert_eq!(required("0.9.0"), Some(false));
        assert_eq!(required("0.9.7"), Some(false));
        assert_eq!(required("0.10.0"), None);
        assert_eq!(required("0.11.0"), None);
    }

    #[test]
    fn asks_nobody_to_update_to_what_they_have() {
        let wrong = Published {
            version: version("0.9.0"),
            minimum: version("1.0.0"),
        };
        assert_eq!(wrong.update_for(&version("0.9.0")), None);
    }

    /// What this repository would publish as its next release.
    #[test]
    fn this_version_is_not_older_than_the_minimum() {
        let minimum = version(include_str!("../../../MINIMUM_VERSION").trim());
        assert!(minimum <= version(env!("CARGO_PKG_VERSION")));
    }

    async fn served(status: &'static str, body: String) -> Result<Published, String> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/update.json", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 2048];
            let _ = stream.read(&mut request).await.unwrap();
            let head = format!(
                "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).await.unwrap();
            let _ = stream.write_all(body.as_bytes()).await;
        });
        fetch(&names::https().build().unwrap(), &url).await
    }

    #[tokio::test]
    async fn reads_the_file_and_nothing_else() {
        // A later release may say more.
        let file = r#"{"version":"0.10.0","minimum":"0.9.0","notes":"…"}"#;
        let read = served("200 OK", file.into()).await.unwrap();
        assert_eq!(read.version, version("0.10.0"));
        assert_eq!(read.minimum, version("0.9.0"));

        assert!(served("404 Not Found", file.into()).await.is_err());
        assert!(served("200 OK", "<html>".into()).await.is_err());
        assert!(served("200 OK", " ".repeat(MAX_FILE + 1)).await.is_err());
    }

    #[tokio::test]
    #[ignore = "needs the network"]
    async fn the_latest_release_can_be_asked() {
        // A release from before the file is reached all the same.
        let answered = published(&Resolver::default()).await;
        assert!(
            answered.as_ref().is_ok() || answered.as_ref().is_err_and(|e| e.contains("404")),
            "{answered:?}"
        );
    }
}
