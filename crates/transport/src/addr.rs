//! Source-address filter for incoming QUIC connections (spec §4.1).
//!
//! The PC refuses, before any handshake work, connection attempts whose source is not a
//! private, link-local or loopback address: PCphonic only ever talks inside a home network.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Whether `ip` may reach the PC's QUIC server: RFC 1918, carrier-grade NAT (100.64/10),
/// IPv4 link-local (169.254/16), IPv6 unique-local (fc00::/7) and link-local (fe80::/10),
/// loopback, and the same IPv4 ranges written as IPv4-mapped IPv6 (a dual-stack socket reports
/// IPv4 peers that way).
pub fn is_private_source(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => private_v4(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => private_v4(v4),
            None => private_v6(v6),
        },
    }
}

fn private_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        // 100.64.0.0/10 (RFC 6598): the first octet is 100, the top two bits of the second are 01.
        || (a == 100 && (b & 0xc0) == 0x40)
}

fn private_v6(ip: Ipv6Addr) -> bool {
    let first = ip.segments()[0];
    ip.is_loopback()
        // fc00::/7, unique local.
        || (first & 0xfe00) == 0xfc00
        // fe80::/10, link local.
        || (first & 0xffc0) == 0xfe80
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn private_source_table() {
        for s in [
            "10.1.2.3",
            "172.31.0.1",
            "192.168.0.1",
            "100.64.0.1",
            "100.127.255.254",
            "169.254.1.1",
            "127.0.0.1",
            "fd00::1",
            "fc00::1",
            "fe80::1",
            "febf::1",
            "::1",
            "::ffff:192.168.1.2",
            "::ffff:127.0.0.1",
        ] {
            assert!(is_private_source(ip(s)), "{s} should be accepted");
        }
        for s in [
            "8.8.8.8",
            "100.128.0.1",
            "100.63.255.255",
            "172.32.0.1",
            "0.0.0.0",
            "255.255.255.255",
            "224.0.0.251",
            "2001:db8::1",
            "fec0::1",
            "ff02::1",
            "::",
            "::ffff:8.8.8.8",
        ] {
            assert!(!is_private_source(ip(s)), "{s} should be refused");
        }
    }
}
