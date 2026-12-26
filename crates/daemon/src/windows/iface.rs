//! The TUN interface, by its name.
//!
//! Xray creates the Wintun adapter under the name the plan gives it; Windows
//! calls that its alias.

use windows_sys::Win32::NetworkManagement::IpHelper::{
    ConvertInterfaceAliasToLuid, FreeMibTable, GetIfEntry2, GetIpInterfaceTable,
    IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL, MIB_IF_ROW2, MIB_IPINTERFACE_ROW,
    MIB_IPINTERFACE_TABLE,
};
use windows_sys::Win32::NetworkManagement::Ndis::NET_LUID_LH;
use windows_sys::Win32::Networking::WinSock::AF_INET6;

use super::wide;

/// The interface's locally unique id, if it exists.
pub(crate) fn luid(alias: &str) -> Option<u64> {
    let alias = wide(alias);
    let mut luid = NET_LUID_LH { Value: 0 };
    // SAFETY: `alias` is NUL-terminated and outlives the call; `luid` is a
    // valid place for the result.
    let status = unsafe { ConvertInterfaceAliasToLuid(alias.as_ptr(), &raw mut luid) };
    // SAFETY: every bit pattern of the union is a valid u64.
    (status == 0).then_some(unsafe { luid.Value })
}

/// Bytes sent and received on the interface: `(out, in)`.
pub(crate) fn octets(alias: &str) -> Option<(u64, u64)> {
    let luid = luid(alias)?;
    let mut row = MIB_IF_ROW2 {
        InterfaceLuid: NET_LUID_LH { Value: luid },
        ..MIB_IF_ROW2::default()
    };
    // SAFETY: `row` is a valid MIB_IF_ROW2 with the LUID set, as GetIfEntry2
    // requires; it fills in the rest.
    let status = unsafe { GetIfEntry2(&raw mut row) };
    (status == 0).then_some((row.OutOctets, row.InOctets))
}

/// Whether a new interface gets IPv6.
///
/// Where it is disabled for the whole system, only the loopback interface and
/// Windows' own transition tunnels may still have it.
pub(crate) fn ipv6() -> bool {
    let mut table: *mut MIB_IPINTERFACE_TABLE = std::ptr::null_mut();
    // SAFETY: `table` is a valid place for the pointer to the result.
    let status = unsafe { GetIpInterfaceTable(AF_INET6, &raw mut table) };
    if status != 0 || table.is_null() {
        return false;
    }
    // SAFETY: on success `table` points to `NumEntries` rows, laid out from
    // `Table` on, until it is freed below.
    let rows = unsafe {
        std::slice::from_raw_parts(
            (&raw const (*table).Table).cast::<MIB_IPINTERFACE_ROW>(),
            usize::try_from((*table).NumEntries).unwrap_or(0),
        )
    };
    let found = rows.iter().any(|row| {
        // SAFETY: every bit pattern of the union is a valid u64. The type is
        // in its upper 16 bits.
        let kind = u32::try_from(unsafe { row.InterfaceLuid.Value } >> 48).unwrap_or(0);
        kind != IF_TYPE_SOFTWARE_LOOPBACK && kind != IF_TYPE_TUNNEL
    });
    // SAFETY: allocated by GetIpInterfaceTable, freed once, not used after.
    unsafe { FreeMibTable(table.cast()) };
    found
}
