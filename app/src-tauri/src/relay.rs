//! The relay to Control Planes' fronts.
//!
//! An Xray with one local entry per front (see `wanderer_core::front`). On a
//! desktop it runs as the app's child, with the app's rights — the Xray the
//! package installs for the daemon; on Android it is a second instance in the
//! app's process, beside the tunnel's.
//!
//! The ways to a node are tried in one more of the same kind ([`Trials`]).

use std::collections::HashMap;
use std::net::SocketAddrV4;

use singula::StarId;
use wanderer_core::front::{Entry, relay_config};
use wanderer_core::trial::{Runner, free_ports};

/// A running relay, stopped when dropped.
pub(crate) struct Relay {
    entries: HashMap<StarId, u16>,
    #[cfg(desktop)]
    _child: tokio::process::Child,
}

impl Relay {
    /// Starts a relay to `fronts`: each Control Plane, the address of its
    /// front, and its REALITY key.
    pub(crate) async fn start(fronts: &[(StarId, SocketAddrV4, String)]) -> Result<Self, String> {
        let ports = free_ports(fronts.len()).map_err(|e| format!("no free local port: {e}"))?;
        let entries: Vec<Entry> = fronts
            .iter()
            .zip(&ports)
            .map(|((star, front, public_key), &port)| Entry {
                star: *star,
                port,
                front: *front,
                public_key: public_key.clone(),
            })
            .collect();
        let config = relay_config(&entries, Trials::BESIDE).to_string();
        let entries = entries.iter().map(|e| (e.star, e.port)).collect();
        #[cfg(target_os = "android")]
        {
            crate::android::start_relay(&config).await?;
            Ok(Self { entries })
        }
        #[cfg(desktop)]
        Ok(Self {
            entries,
            _child: run(&config, ports.first().copied().unwrap_or_default()).await?,
        })
    }

    /// The local port of `star`'s entry, if it has a front.
    pub(crate) fn entry(&self, star: StarId) -> Option<u16> {
        self.entries.get(&star).copied()
    }
}

/// Runs the trials of the ways to a node.
pub(crate) struct Trials;

#[cfg(desktop)]
impl Runner for Trials {
    const BESIDE: bool = false;
    type Running = tokio::process::Child;

    async fn start(&self, config: &str, ready: u16) -> Result<Self::Running, String> {
        run(config, ready).await
    }

    async fn stop(&self, mut running: Self::Running) {
        running.kill().await.ok();
    }
}

#[cfg(target_os = "android")]
impl Runner for Trials {
    const BESIDE: bool = true;
    type Running = ();

    async fn start(&self, config: &str, _: u16) -> Result<(), String> {
        crate::android::start_trial(config).await
    }

    async fn stop(&self, (): ()) {
        crate::android::stop_trial().await;
    }
}

/// Starts Xray as the app's child, on `config`; it runs once it takes
/// connections at the local port `ready`.
#[cfg(desktop)]
async fn run(config: &str, ready: u16) -> Result<tokio::process::Child, String> {
    use std::process::Stdio;
    use std::time::Duration;
    use tokio::io::AsyncWriteExt as _;

    let mut command = tokio::process::Command::new(xray_path());
    command
        .args(["run", "-format", "json", "-c", "stdin:"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // no console window
    let mut child = command
        .spawn()
        .map_err(|e| format!("cannot run Xray: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(config.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
    }
    for _ in 0..100 {
        if tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, ready))
            .await
            .is_ok()
        {
            return Ok(child);
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!("Xray exited ({status})"));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err("Xray does not take connections".into())
}

/// The Xray the package installs; `WANDERER_XRAY` overrides it for
/// development.
#[cfg(desktop)]
fn xray_path() -> std::path::PathBuf {
    if let Some(path) = std::env::var_os("WANDERER_XRAY") {
        return path.into();
    }
    #[cfg(windows)]
    {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|dir| dir.join("xray.exe")))
            .unwrap_or_else(|| "xray.exe".into())
    }
    #[cfg(not(windows))]
    {
        "/usr/lib/wanderer/xray".into()
    }
}
