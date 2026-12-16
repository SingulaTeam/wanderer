//! The Windows Firewall rule that lets devices on the local network reach
//! the proxy into the tunnel.
//!
//! The Network Guard governs what leaves the machine; what arrives is the
//! firewall's, and Windows blocks connections to a program that has no rule.
//! The rule admits the proxy's two ports on its address, from the local
//! subnet only, to Xray only, and goes when the proxy does. Other systems
//! need none: Linux's guard filters nothing that arrives, and Android's VPN
//! service none either.

use wanderer_tunnel::LanProxy;

/// The rule's name, which `close` deletes it by.
#[cfg(windows)]
const RULE: &str = "Wanderer proxy for the local network";

/// Lets the local subnet reach `proxy`, served by the Xray at `xray`.
///
/// # Errors
///
/// Returns `netsh`'s complaint if the rule could not be added.
#[cfg(windows)]
pub(crate) async fn open(xray: &std::path::Path, proxy: &LanProxy) -> Result<(), String> {
    close().await;
    let name = format!("name={RULE}");
    let local_ip = format!("localip={}", proxy.listen.ip());
    let ports = format!("localport={},{}", proxy.listen.port(), proxy.http_port());
    let program = format!("program={}", xray.display());
    netsh(&[
        "advfirewall",
        "firewall",
        "add",
        "rule",
        &name,
        "dir=in",
        "action=allow",
        "protocol=TCP",
        &local_ip,
        &ports,
        "remoteip=localsubnet",
        &program,
        "profile=any",
    ])
    .await
}

/// Removes the rule; harmless when there is none.
#[cfg(windows)]
pub(crate) async fn close() {
    let name = format!("name={RULE}");
    // Fails when there is no rule, which is the usual case.
    let _ = netsh(&["advfirewall", "firewall", "delete", "rule", &name]).await;
}

#[cfg(windows)]
async fn netsh(args: &[&str]) -> Result<(), String> {
    let out = tokio::process::Command::new("netsh")
        .args(args)
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| format!("cannot run netsh: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }
}

/// Nothing to open elsewhere.
#[cfg(not(windows))]
#[allow(clippy::unused_async, reason = "the same signature as on Windows")]
pub(crate) async fn open(_xray: &std::path::Path, _proxy: &LanProxy) -> Result<(), String> {
    Ok(())
}

/// Nothing to close elsewhere.
#[cfg(not(windows))]
#[allow(clippy::unused_async, reason = "the same signature as on Windows")]
pub(crate) async fn close() {}
