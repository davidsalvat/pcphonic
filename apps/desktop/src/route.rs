//! How the phone reaches the PC (wifi or the USB cable) and how well: the route icon and its
//! four bars (desktop app spec §2). Addresses and interface names are never logged.

use std::net::IpAddr;

use crate::netif::{self, NetIf};
use crate::receiver::Route;

/// `(loss below %, round trip below ms)` for 4, 3 and 2 bars; anything worse is 1.
const BAR_STEPS: [(f32, f32, u8); 3] = [(1.0, 30.0, 4), (2.0, 60.0, 3), (5.0, 150.0, 2)];

/// Connection quality, 1 to 4 bars, from the audio lost over the last second (%) and the
/// connection's round trip (ms). Both must be good for a bar; the worse one decides.
/// (No phone at all is 0 bars: decided by the caller.)
pub fn bars(loss_pct: f32, rtt_ms: f32) -> u8 {
    BAR_STEPS
        .iter()
        .find(|&&(loss, rtt, _)| loss_pct < loss && rtt_ms < rtt)
        .map_or(1, |&(_, _, n)| n)
}

/// The route of a connection from the phone's address `peer` that arrived on the PC's address
/// `local`: the USB cable when that address belongs to a USB tethering adapter (RNDIS or NCM)
/// and the phone is that link's gateway, as Android's USB tethering makes it; wifi otherwise.
/// So a USB-C dock's network port (also NCM, but its gateway is the router) is not the cable,
/// nor is a phone's wifi hotspot (the phone is the gateway, but not over USB), nor an address
/// no interface has (e.g. loopback).
pub fn route_of(local: IpAddr, peer: IpAddr, interfaces: &[NetIf]) -> Route {
    let local = local.to_canonical();
    let peer = peer.to_canonical();
    let cable = interfaces
        .iter()
        .filter(|i| i.addrs.contains(&local))
        .any(|i| netif::is_usb_phone(i) && i.gateways.contains(&peer));
    if cable { Route::Cable } else { Route::Wifi }
}

/// The Mic owner's connection moved to another path: both ends known before and now, and
/// either address changed (wifi to cable keeps the stream but not the addresses).
pub fn new_path(before: Option<(IpAddr, IpAddr)>, now: Option<(IpAddr, IpAddr)>) -> bool {
    matches!((before, now), (Some(b), Some(n)) if b != n)
}

/// A route in one byte, for an atomic (0: none known).
pub fn encode_route(r: Option<Route>) -> u8 {
    match r {
        None => 0,
        Some(Route::Wifi) => 1,
        Some(Route::Cable) => 2,
    }
}

/// The inverse of [`encode_route`] (anything unknown is none).
pub fn decode_route(v: u8) -> Option<Route> {
    match v {
        1 => Some(Route::Wifi),
        2 => Some(Route::Cable),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn netif(description: &str, addr: &str) -> NetIf {
        NetIf {
            name: "Ethernet 3".into(),
            description: description.into(),
            index: 7,
            addrs: vec![addr.parse().unwrap()],
            has_gateway: true,
            gateway_private: true,
            gateways: vec![],
            is_default: false,
        }
    }

    /// A phone's USB tethering adapter: the phone is the link's gateway.
    fn tether(description: &str, addr: &str, phone: &str) -> NetIf {
        NetIf {
            gateways: vec![ip(phone)],
            ..netif(description, addr)
        }
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn bars_thresholds() {
        assert_eq!(bars(0.2, 20.0), 4);
        assert_eq!(bars(1.5, 50.0), 3);
        assert_eq!(bars(4.0, 100.0), 2);
        assert_eq!(bars(8.0, 300.0), 1);
        // Either one alone pulls the bars down.
        assert_eq!(bars(0.0, 300.0), 1);
        assert_eq!(bars(8.0, 5.0), 1);
        assert_eq!(bars(0.0, 0.0), 4);
    }

    #[test]
    fn route_of_cable_interface_is_cable() {
        let ifs = [
            netif("Intel(R) Wi-Fi 6 AX201 160MHz", "192.168.1.20"),
            tether(
                "Remote NDIS based Internet Sharing Device",
                "10.83.12.5",
                "10.83.12.1",
            ),
        ];
        // Over the tethering link the phone is its gateway and connects from that address.
        assert_eq!(
            route_of(ip("10.83.12.5"), ip("10.83.12.1"), &ifs),
            Route::Cable
        );
        assert_eq!(
            route_of(ip("192.168.1.20"), ip("192.168.1.44"), &ifs),
            Route::Wifi
        );
    }

    #[test]
    fn route_round_trips_through_a_byte() {
        for r in [None, Some(Route::Wifi), Some(Route::Cable)] {
            assert_eq!(decode_route(encode_route(r)), r);
        }
        assert_eq!(decode_route(200), None);
    }

    #[test]
    fn route_of_ncm_cable_is_cable() {
        let ifs = [tether(
            "UsbNcm Host Device",
            "192.168.42.10",
            "192.168.42.129",
        )];
        assert_eq!(
            route_of(ip("192.168.42.10"), ip("192.168.42.129"), &ifs),
            Route::Cable
        );
    }

    /// Known defect: any `usbncm` adapter counted as the phone's cable, also a USB-C dock's
    /// network port. A phone's USB tethering makes the phone the link's gateway, so the phone
    /// connects from that gateway address; through a dock it connects from a home-network
    /// address while the gateway is the router.
    #[test]
    fn a_dock_network_port_is_not_the_cable() {
        let mut dock = netif("UsbNcm Host Device", "192.168.1.30");
        dock.gateways = vec![ip("192.168.1.1")];
        let ifs = [dock];
        // The phone is on wifi; the PC on the dock's port.
        assert_eq!(
            route_of(ip("192.168.1.30"), ip("192.168.1.44"), &ifs),
            Route::Wifi
        );
    }

    /// A phone sharing its wifi as a hotspot is the gateway too, but not over USB.
    #[test]
    fn a_phone_hotspot_over_wifi_is_wifi() {
        let mut wifi = netif("Intel(R) Wi-Fi 6 AX201 160MHz", "10.120.7.20");
        wifi.gateways = vec![ip("10.120.7.1")];
        assert_eq!(
            route_of(ip("10.120.7.20"), ip("10.120.7.1"), &[wifi]),
            Route::Wifi
        );
    }

    /// Review M2: IPv6 over tethering. Windows records the phone's link-local address as the
    /// gateway: a phone connecting from it is the cable; an IPv4 peer seen in its IPv6-mapped
    /// form too. A phone connecting from a global or unique-local IPv6 address shows wifi
    /// (a known limit: the PC advertises IPv4 first, so phones use it).
    #[test]
    fn route_of_ipv6_tethering() {
        let mut ifs = [tether(
            "UsbNcm Host Device",
            "192.168.42.10",
            "192.168.42.129",
        )];
        ifs[0].addrs.push(ip("fe80::10"));
        ifs[0].gateways.push(ip("fe80::1"));
        assert_eq!(route_of(ip("fe80::10"), ip("fe80::1"), &ifs), Route::Cable);
        assert_eq!(
            route_of(
                ip("::ffff:192.168.42.10"),
                ip("::ffff:192.168.42.129"),
                &ifs
            ),
            Route::Cable
        );
        ifs[0].addrs.push(ip("fd00::10"));
        assert_eq!(route_of(ip("fd00::10"), ip("fd00::1:2"), &ifs), Route::Wifi);
    }

    #[test]
    fn new_path_is_an_address_change_of_a_live_connection() {
        let wifi = Some((ip("192.168.1.20"), ip("192.168.1.44")));
        let cable = Some((ip("10.83.12.5"), ip("10.83.12.1")));
        assert!(new_path(wifi, cable));
        assert!(new_path(cable, wifi));
        assert!(!new_path(wifi, wifi));
        // A connection starting or ending is a session change, counted elsewhere.
        assert!(!new_path(None, cable));
        assert!(!new_path(wifi, None));
    }

    #[test]
    fn route_of_unknown_address_is_wifi() {
        let ifs = [netif(
            "Remote NDIS based Internet Sharing Device",
            "10.83.12.5",
        )];
        // A plugged-in phone does not make another connection a cable one.
        assert_eq!(
            route_of(ip("192.168.1.20"), ip("192.168.1.44"), &ifs),
            Route::Wifi
        );
        assert_eq!(route_of(ip("127.0.0.1"), ip("127.0.0.1"), &[]), Route::Wifi);
    }
}
