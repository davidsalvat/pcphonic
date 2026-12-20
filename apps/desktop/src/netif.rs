//! The PC's network interfaces (spec §5.2, §6): which addresses to put in the QR, the
//! `Addresses` message and mDNS, and whether a phone is plugged in with USB tethering.
//!
//! Interface names, descriptions and addresses are never logged: they can identify the user's
//! network and hardware.

use std::net::IpAddr;

use pcphonic_proto::is_lan_addr;

/// One up, non-loopback interface, reduced to what PCphonic needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetIf {
    /// Windows' friendly name ("Wi-Fi", "vEthernet (WSL)"), else the adapter name.
    pub name: String,
    /// The adapter's driver description ("Remote NDIS based Internet Sharing Device").
    pub description: String,
    /// OS interface index (`IfIndex`), for `cable protect`.
    pub index: u32,
    pub addrs: Vec<IpAddr>,
    pub has_gateway: bool,
    /// The gateway is a home-network address (a tethering phone is its subnet's gateway).
    pub gateway_private: bool,
    /// The gateways' addresses (a tethering phone is its link's gateway). Personal data:
    /// never logged.
    pub gateways: Vec<IpAddr>,
    /// Windows' default route goes out through this interface.
    pub is_default: bool,
}

/// The RNDIS adapter Windows installs for a phone's USB tethering: only phones present it (USB
/// docks use NCM or a vendor driver).
const RNDIS_DESCRIPTION: &str = "remote ndis";

/// Description fragments of the USB tethering adapters Windows installs for a phone (RNDIS and
/// NCM), compared case-insensitively.
const TETHER_DESCRIPTIONS: [&str; 2] = [RNDIS_DESCRIPTION, "usbncm"];

/// Name or description fragments of virtual adapters, compared case-insensitively.
const VIRTUAL_MARKERS: [&str; 8] = [
    "vethernet",
    "hyper-v",
    "wsl",
    "virtualbox",
    "vmware",
    "tap-",
    "wireguard",
    "wintun",
];

/// Up, non-loopback interfaces with at least one address.
pub fn list() -> Vec<NetIf> {
    netdev::get_interfaces()
        .into_iter()
        .filter(|i| i.is_up() && !i.is_loopback())
        .map(|i| {
            let addrs: Vec<IpAddr> = i
                .ipv4
                .iter()
                .map(|n| IpAddr::V4(n.addr()))
                .chain(i.ipv6.iter().map(|n| IpAddr::V6(n.addr())))
                .filter(|a| !a.is_loopback() && !a.is_unspecified())
                .collect();
            let gateways: Vec<IpAddr> = i.gateway.as_ref().map_or_else(Vec::new, |g| {
                g.ipv4
                    .iter()
                    .map(|a| IpAddr::V4(*a))
                    .chain(g.ipv6.iter().map(|a| IpAddr::V6(*a)))
                    .filter(|a| !a.is_unspecified())
                    .collect()
            });
            NetIf {
                name: i.friendly_name.clone().unwrap_or_else(|| i.name.clone()),
                description: i.description.clone().unwrap_or_default(),
                index: i.index,
                addrs,
                has_gateway: !gateways.is_empty(),
                gateway_private: gateways.iter().any(|g| is_lan_addr(*g)),
                gateways,
                is_default: i.default,
            }
        })
        .filter(|i| !i.addrs.is_empty())
        .collect()
}

fn contains_any(text: &str, fragments: &[&str]) -> bool {
    let text = text.to_ascii_lowercase();
    fragments.iter().any(|f| text.contains(f))
}

/// A phone's USB tethering adapter (RNDIS or NCM), whatever its gateway.
pub fn is_usb_phone(i: &NetIf) -> bool {
    contains_any(&i.description, &TETHER_DESCRIPTIONS)
}

/// A phone sharing its connection over USB (RNDIS or NCM) with a home-network gateway.
pub fn is_tether(i: &NetIf) -> bool {
    i.gateway_private && is_usb_phone(i)
}

/// A virtual adapter (Hyper-V/WSL switch, VM host-only networks, VPN tunnels): a phone can
/// never reach the PC through it.
pub fn is_virtual(i: &NetIf) -> bool {
    contains_any(&i.name, &VIRTUAL_MARKERS) || contains_any(&i.description, &VIRTUAL_MARKERS)
}

/// The addresses a phone may use to reach this PC, best first: home-network addresses only
/// (never loopback, link-local or public), IPv4 before IPv6, and within each family those of
/// tethered phones first, then of other interfaces with a gateway; never of virtual adapters.
/// At most `max`, no repeats.
pub fn advertised_addrs(ifs: &[NetIf], max: usize) -> Vec<IpAddr> {
    let mut ranked: Vec<(bool, u8, IpAddr)> = Vec::new();
    for i in ifs.iter().filter(|i| !is_virtual(i)) {
        let rank = if is_tether(i) {
            0
        } else if i.has_gateway {
            1
        } else {
            continue;
        };
        for a in i.addrs.iter().filter(|a| is_lan_addr(**a)) {
            ranked.push((a.is_ipv6(), rank, *a));
        }
    }
    // Stable: interfaces keep their order within a rank.
    ranked.sort_by_key(|&(v6, rank, _)| (v6, rank));
    let mut out: Vec<IpAddr> = Vec::new();
    for (_, _, a) in ranked {
        if out.len() >= max {
            break;
        }
        if !out.contains(&a) {
            out.push(a);
        }
    }
    out
}

/// A phone sharing its connection over this USB adapter (`phone`: the streaming phone's
/// address, if any). An RNDIS adapter is always a phone; an NCM one (the driver also runs
/// USB-C docks' network ports) only when `phone` is its gateway, as Android's USB tethering
/// makes it.
pub fn is_phone_tether(i: &NetIf, phone: Option<IpAddr>) -> bool {
    let phone = phone.map(|p| p.to_canonical());
    is_tether(i)
        && (contains_any(&i.description, &[RNDIS_DESCRIPTION])
            || phone.is_some_and(|p| i.gateways.contains(&p)))
}

/// The phone's tethering adapter through which Windows sends this PC's internet traffic (it
/// may spend the phone's mobile data), by [`is_phone_tether`].
pub fn default_route_tether(ifs: &[NetIf], phone: Option<IpAddr>) -> Option<&NetIf> {
    ifs.iter()
        .find(|i| i.is_default && is_phone_tether(i, phone))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn netif(name: &str, description: &str, addrs: &[&str], gateway: Option<bool>) -> NetIf {
        NetIf {
            name: name.to_owned(),
            description: description.to_owned(),
            index: 7,
            addrs: addrs.iter().map(|a| ip(a)).collect(),
            has_gateway: gateway.is_some(),
            gateway_private: gateway == Some(true),
            gateways: Vec::new(),
            is_default: false,
        }
    }

    fn tether() -> NetIf {
        netif(
            "Ethernet 3",
            "Remote NDIS based Internet Sharing Device",
            &["10.42.0.5", "fe80::1234"],
            Some(true),
        )
    }

    fn fixture() -> Vec<NetIf> {
        vec![
            netif(
                "vEthernet (WSL)",
                "Hyper-V Virtual Ethernet Adapter",
                &["172.22.0.1"],
                None,
            ),
            netif(
                "Wi-Fi",
                "Intel(R) Wi-Fi 6 AX201 160MHz",
                &["192.168.1.20", "2a01:4f8::20", "fe80::1"],
                Some(true),
            ),
            tether(),
            netif(
                "WireGuard Tunnel",
                "WireGuard Tunnel",
                &["10.8.0.2"],
                Some(true),
            ),
        ]
    }

    #[test]
    fn advertised_addrs_tether_first_then_gateway_and_skip_virtual() {
        assert_eq!(
            advertised_addrs(&fixture(), 3),
            [ip("10.42.0.5"), ip("192.168.1.20")]
        );
        assert_eq!(advertised_addrs(&fixture(), 1), [ip("10.42.0.5")]);
        assert!(advertised_addrs(&fixture(), 0).is_empty());
    }

    #[test]
    fn advertised_addrs_put_ipv4_before_ipv6_and_skip_repeats_and_gatewayless() {
        let ifs = vec![
            netif("Wi-Fi", "wifi", &["fd00::20", "192.168.1.20"], Some(true)),
            netif("Ethernet", "lan", &["fd00::21", "192.168.1.20"], Some(true)),
            // No gateway: a direct cable to another device, not the phone's network.
            netif("Ethernet 2", "lan", &["192.168.50.1"], None),
        ];
        assert_eq!(
            advertised_addrs(&ifs, 8),
            [ip("192.168.1.20"), ip("fd00::20"), ip("fd00::21")]
        );
    }

    #[test]
    fn tether_needs_private_gateway() {
        assert!(is_tether(&tether()));
        let ncm = netif(
            "Ethernet 4",
            "UsbNcm Host Device",
            &["10.0.0.2"],
            Some(true),
        );
        assert!(is_tether(&ncm));
        let lower = netif(
            "x",
            "remote ndis based internet sharing device",
            &[],
            Some(true),
        );
        assert!(is_tether(&lower), "case-insensitive");
        let public_gw = netif(
            "Ethernet 3",
            "Remote NDIS based Internet Sharing Device",
            &["10.42.0.5"],
            Some(false),
        );
        assert!(!is_tether(&public_gw));
        let no_gw = netif(
            "Ethernet 3",
            "Remote NDIS based Internet Sharing Device",
            &["10.42.0.5"],
            None,
        );
        assert!(!is_tether(&no_gw));
        assert!(!is_tether(&fixture()[1]), "wifi is not a cable");
    }

    #[test]
    fn virtual_adapters_are_recognised() {
        for (name, desc) in [
            ("vEthernet (WSL)", "Hyper-V Virtual Ethernet Adapter"),
            ("Ethernet 5", "Hyper-V Virtual Ethernet Adapter"),
            ("WSL", "x"),
            ("VirtualBox Host-Only Network", "x"),
            ("VMware Network Adapter VMnet8", "x"),
            ("Ethernet 6", "TAP-Windows Adapter V9"),
            ("WireGuard Tunnel", "x"),
            ("x", "Wintun Userspace Tunnel"),
        ] {
            assert!(is_virtual(&netif(name, desc, &[], None)), "{name} / {desc}");
        }
        assert!(!is_virtual(&fixture()[1]));
        assert!(!is_virtual(&tether()));
    }

    #[test]
    fn default_route_on_tether_is_detected() {
        let mut ifs = fixture();
        assert_eq!(default_route_tether(&ifs, None), None);
        ifs[1].is_default = true;
        assert_eq!(default_route_tether(&ifs, None), None, "wifi carries it");
        ifs[1].is_default = false;
        ifs[2].is_default = true;
        // RNDIS is only ever a phone: no streaming phone needed to tell.
        assert_eq!(default_route_tether(&ifs, None), Some(&ifs[2]));
    }

    /// Review M4: Windows' NCM driver also drives USB-C docks' network ports. An NCM adapter
    /// carrying the default route is the phone's tethering only when the phone is its gateway
    /// (as for the route icon); a dock's gateway is the router.
    #[test]
    fn a_dock_carrying_the_default_route_is_not_a_tethered_phone() {
        let mut dock = netif(
            "Ethernet 5",
            "UsbNcm Host Device",
            &["192.168.1.30"],
            Some(true),
        );
        dock.gateways = vec![ip("192.168.1.1")];
        dock.is_default = true;
        let ifs = [dock];
        assert_eq!(default_route_tether(&ifs, None), None);
        assert_eq!(default_route_tether(&ifs, Some(ip("192.168.1.44"))), None);
        let mut phone = ifs[0].clone();
        phone.gateways = vec![ip("10.42.0.1")];
        let phone = [phone];
        assert_eq!(
            default_route_tether(&phone, Some(ip("10.42.0.1"))),
            Some(&phone[0])
        );
    }

    /// The rule shared by the cable warning and `cable protect`: RNDIS is always the phone's
    /// tethering; NCM only when the phone (canonical address, IPv4-mapped too) is its gateway.
    #[test]
    fn phone_tether_rule() {
        assert!(is_phone_tether(&tether(), None));
        let mut ncm = netif(
            "Ethernet 4",
            "UsbNcm Host Device",
            &["10.42.0.5"],
            Some(true),
        );
        ncm.gateways = vec![ip("10.42.0.1")];
        assert!(!is_phone_tether(&ncm, None));
        assert!(!is_phone_tether(&ncm, Some(ip("192.168.1.44"))));
        assert!(is_phone_tether(&ncm, Some(ip("10.42.0.1"))));
        assert!(is_phone_tether(&ncm, Some(ip("::ffff:10.42.0.1"))));
        assert!(!is_phone_tether(&fixture()[1], None), "wifi is not a cable");
    }

    #[test]
    fn list_returns_interfaces_with_addresses() {
        // Whatever this machine has; only the invariants are checked.
        for i in list() {
            assert!(!i.addrs.is_empty());
            assert!(i.addrs.iter().all(|a| !a.is_loopback()));
        }
    }
}
