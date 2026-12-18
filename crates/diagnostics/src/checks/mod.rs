mod phone_wifi;
mod same_network;
mod virtual_mic;
mod vpn;

use crate::Check;

/// Check registry, in order: the first one that fails usually explains the rest.
pub fn all() -> Vec<Box<dyn Check>> {
    vec![
        Box::new(phone_wifi::PhoneWifi),
        Box::new(same_network::SameNetwork),
        Box::new(vpn::Vpn),
        Box::new(virtual_mic::VirtualMic),
    ]
}
