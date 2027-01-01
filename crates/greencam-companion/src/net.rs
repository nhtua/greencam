//! Active LAN IPv4 discovery for the local Wi-Fi companion server.

use std::net::{IpAddr, Ipv4Addr, UdpSocket};

/// Returns `true` when `ip` is a usable LAN IPv4 address: not loopback
/// (`127.0.0.0/8`), link-local (`169.254.0.0/16`), unspecified (`0.0.0.0`),
/// multicast (`224.0.0.0/4`), or broadcast (`255.255.255.255`).
fn is_usable_lan_ipv4(ip: Ipv4Addr) -> bool {
    !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && !ip.is_broadcast()
}

/// Probes the OS routing table via a non-sending UDP socket connect to learn
/// the primary outbound IPv4 address. Returns `None` when offline or on error.
fn probe_primary_ipv4() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if is_usable_lan_ipv4(ip) => Some(ip),
        _ => None,
    }
}

/// Filters out unusable addresses, ranks `primary` first (when usable), and
/// deduplicates while preserving discovery order.
fn rank_lan_ipv4s(
    candidates: impl IntoIterator<Item = Ipv4Addr>,
    primary: Option<Ipv4Addr>,
) -> Vec<Ipv4Addr> {
    let mut ranked = Vec::new();
    if let Some(ip) = primary {
        if is_usable_lan_ipv4(ip) {
            ranked.push(ip);
        }
    }
    for ip in candidates {
        if is_usable_lan_ipv4(ip) && !ranked.contains(&ip) {
            ranked.push(ip);
        }
    }
    ranked
}

/// Discovers usable LAN IPv4 addresses via `if-addrs`, ranking the active
/// default-route IPv4 first (when available).
///
/// Excludes loopback (`127.0.0.0/8`), link-local (`169.254.0.0/16`),
/// unspecified (`0.0.0.0`), multicast, and broadcast addresses, and
/// deduplicates results. Never panics when offline.
#[allow(dead_code)] // Wired into server.rs in Wave 3.
pub fn discover_lan_ipv4s() -> Vec<Ipv4Addr> {
    let primary = probe_primary_ipv4();
    let candidates = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|iface| match iface.addr.ip() {
            IpAddr::V4(ip) => Some(ip),
            IpAddr::V6(_) => None,
        });
    rank_lan_ipv4s(candidates, primary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rank_excludes_unusable_and_deduplicates() {
        let input = [
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::new(127, 0, 1, 1),
            Ipv4Addr::new(169, 254, 1, 20),
            Ipv4Addr::UNSPECIFIED,
            Ipv4Addr::new(224, 0, 0, 1),
            Ipv4Addr::BROADCAST,
            Ipv4Addr::new(10, 0, 0, 5),
            Ipv4Addr::new(192, 168, 1, 42),
            Ipv4Addr::new(10, 0, 0, 5),
            Ipv4Addr::new(192, 168, 1, 42),
        ];
        let ranked = rank_lan_ipv4s(input, Some(Ipv4Addr::new(192, 168, 1, 42)));
        assert_eq!(
            ranked,
            vec![Ipv4Addr::new(192, 168, 1, 42), Ipv4Addr::new(10, 0, 0, 5)]
        );
    }

    #[test]
    fn rank_ignores_unusable_primary_and_handles_empty() {
        assert!(rank_lan_ipv4s([], None).is_empty());
        assert!(
            rank_lan_ipv4s([Ipv4Addr::LOCALHOST], Some(Ipv4Addr::new(169, 254, 9, 9))).is_empty()
        );
    }

    #[test]
    fn discover_lan_ipv4s_excludes_loopback_and_link_local() {
        let ips = discover_lan_ipv4s();
        for (i, ip) in ips.iter().enumerate() {
            assert!(!ip.is_loopback(), "loopback IP leaked: {ip}");
            assert!(!ip.is_link_local(), "link-local IP leaked: {ip}");
            assert!(!ip.is_unspecified(), "unspecified IP leaked: {ip}");
            assert!(!ip.is_multicast(), "multicast IP leaked: {ip}");
            assert!(!ip.is_broadcast(), "broadcast IP leaked: {ip}");
            assert!(!ips[..i].contains(ip), "duplicate IP returned: {ip}");
        }
    }
}
