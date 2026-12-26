//! What this machine offers the tunnel.
//!
//! Looked up on every connect rather than once at startup: the daemon starts
//! early in the boot, and IPv6 can be switched on or off while it runs.

use wanderer_tunnel::xray::Host;

/// The host Xray is configured for.
#[cfg(unix)]
pub(crate) fn detect() -> Host {
    /// systemd-resolved's own socket, present while it runs.
    const RESOLVED: &str = "/run/systemd/resolve/io.systemd.Resolve";
    /// What a new interface, as the TUN is, starts with. Absent where the
    /// kernel has no IPv6 at all.
    const NO_IPV6: &str = "/proc/sys/net/ipv6/conf/default/disable_ipv6";
    Host::Linux {
        systemd_resolved: std::path::Path::new(RESOLVED).exists(),
        ipv6: std::fs::read_to_string(NO_IPV6).is_ok_and(|v| v.trim() == "0"),
    }
}

/// The host Xray is configured for.
#[cfg(windows)]
pub(crate) fn detect() -> Host {
    Host::Windows {
        ipv6: crate::windows::iface::ipv6(),
    }
}
