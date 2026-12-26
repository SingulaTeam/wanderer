//! Learning that a newer Wanderer is out, and whether it must be had.
//!
//! The version says it by itself: `major.minor.patch`, where a release that
//! older ones cannot live beside — the network or the protocol moved on —
//! raises the minor or the major number, and any other only the patch.
//! Whether to connect stays the person's choice either way: a website must
//! not be able to switch the app off.
//!
//! The site is told nothing that tells one app from another.

use std::net::{SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::LOCATION;
use semver::Version;
use serde::Serialize;
use wanderer_tunnel::Resolver;

use crate::names::{self, Names};

/// Leads to the latest release's page, whose address ends with its tag. A
/// prerelease is never the latest.
const LATEST: &str = "https://github.com/SingulaTeam/wanderer/releases/latest";
const TIMEOUT: Duration = Duration::from_secs(20);

/// A newer version than the one running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Update {
    /// The version to update to.
    pub version: Version,
    /// Whether the one running may no longer connect.
    pub required: bool,
}

impl Update {
    /// What the release of `latest` means for an app of version `running`;
    /// `None` when there is nothing newer.
    #[must_use]
    pub fn from(running: &Version, latest: &Version) -> Option<Self> {
        (running < latest).then(|| Self {
            version: latest.clone(),
            required: (running.major, running.minor) != (latest.major, latest.minor),
        })
    }
}

/// Asks for the latest release's version, the site's name looked up through
/// `resolver`.
///
/// # Errors
///
/// Says why there is no answer: the site not reached, or no release named.
pub async fn latest(resolver: &Resolver) -> Result<Version, String> {
    ask(
        names::https()
            .https_only(true)
            .dns_resolver(Arc::new(ByNames(Arc::new(Names::new(resolver))))),
        LATEST,
    )
    .await
}

async fn ask(client: reqwest::ClientBuilder, url: &str) -> Result<Version, String> {
    let response = client
        .timeout(TIMEOUT)
        // Where it leads is the answer.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?
        .head(url)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    response
        .headers()
        .get(LOCATION)
        .and_then(|to| to.to_str().ok())
        .and_then(released)
        .ok_or_else(|| format!("no release named: {}", response.status()))
}

/// The version of the release whose page is at `page`.
fn released(page: &str) -> Option<Version> {
    let (_, tag) = page.split_once("/releases/tag/v")?;
    Version::parse(tag).ok()
}

/// [`Names`] for an HTTP client.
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
    fn a_patch_can_wait_and_anything_more_cannot() {
        let required = |running, latest| {
            Update::from(&version(running), &version(latest)).map(|update| update.required)
        };
        assert_eq!(required("0.9.0", "0.9.1"), Some(false));
        assert_eq!(required("0.9.9", "0.9.10"), Some(false));
        assert_eq!(required("0.9.5", "0.10.0"), Some(true));
        assert_eq!(required("0.9.0", "1.0.0"), Some(true));
        assert_eq!(required("1.0.0", "2.0.1"), Some(true));
        assert_eq!(required("0.9.0", "0.9.0"), None);
        assert_eq!(required("0.10.0", "0.9.9"), None, "nothing older");
    }

    async fn answered(head: &'static str) -> Result<Version, String> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/releases/latest", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = stream.read(&mut [0; 2048]).await.unwrap();
            let head = format!("HTTP/1.1 {head}\r\nconnection: close\r\n\r\n");
            stream.write_all(head.as_bytes()).await.unwrap();
        });
        ask(names::https(), &url).await
    }

    #[tokio::test]
    async fn reads_the_version_off_where_the_latest_release_is() {
        let page = "302 Found\r\nlocation: https://github.com/o/r/releases/tag/v0.10.2";
        assert_eq!(answered(page).await.unwrap(), version("0.10.2"));

        for other in [
            // No release yet.
            "302 Found\r\nlocation: https://github.com/o/r/releases",
            "302 Found\r\nlocation: https://github.com/o/r/releases/tag/nightly",
            "200 OK",
            "404 Not Found",
        ] {
            assert!(answered(other).await.is_err(), "{other}");
        }
    }

    #[tokio::test]
    #[ignore = "needs the network"]
    async fn the_site_names_the_latest_release() {
        let latest = latest(&Resolver::default()).await.unwrap();
        assert!(latest >= version("0.8.3"), "{latest}");
    }
}
