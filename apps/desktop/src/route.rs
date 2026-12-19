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

/// The route of a connection that arrived on the PC's address `local`: the USB cable when that
/// address belongs to a phone's USB tethering adapter, wifi otherwise (also when no interface
/// has it, e.g. loopback).
pub fn route_of(local: IpAddr, interfaces: &[NetIf]) -> Route {
    let local = local.to_canonical();
    let cable = interfaces
        .iter()
        .filter(|i| i.addrs.contains(&local))
        .any(netif::is_usb_phone);
    if cable { Route::Cable } else { Route::Wifi }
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
            is_default: false,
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
            netif("Remote NDIS based Internet Sharing Device", "10.83.12.5"),
        ];
        assert_eq!(route_of(ip("10.83.12.5"), &ifs), Route::Cable);
        assert_eq!(route_of(ip("192.168.1.20"), &ifs), Route::Wifi);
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
        let ifs = [netif("UsbNcm Host Device", "192.168.42.10")];
        assert_eq!(route_of(ip("192.168.42.10"), &ifs), Route::Cable);
    }

    #[test]
    fn route_of_unknown_address_is_wifi() {
        let ifs = [netif(
            "Remote NDIS based Internet Sharing Device",
            "10.83.12.5",
        )];
        // A plugged-in phone does not make another connection a cable one.
        assert_eq!(route_of(ip("192.168.1.20"), &ifs), Route::Wifi);
        assert_eq!(route_of(ip("127.0.0.1"), &[]), Route::Wifi);
    }
}
