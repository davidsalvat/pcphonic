mod charge_only_cable;
mod phone_wifi;
mod router_isolation;
mod same_network;
mod virtual_mic;
mod voice_clipping;
mod voice_quiet;
mod vpn;

pub use charge_only_cable::SILENT_SECS as CHARGE_ONLY_SILENT_SECS;
pub use voice_clipping::CLIPPING_SECS;
pub use voice_quiet::QUIET_SECS;

use crate::Check;

/// Check registry, in order: the first one that fails usually explains the rest.
pub fn all() -> Vec<Box<dyn Check>> {
    vec![
        Box::new(phone_wifi::PhoneWifi),
        Box::new(charge_only_cable::ChargeOnlyCable),
        Box::new(same_network::SameNetwork),
        Box::new(router_isolation::RouterIsolation),
        Box::new(vpn::Vpn),
        Box::new(virtual_mic::VirtualMic),
        Box::new(voice_quiet::VoiceQuiet),
        Box::new(voice_clipping::VoiceClipping),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_order() {
        let ids: Vec<_> = all().iter().map(|c| c.id()).collect();
        assert_eq!(
            ids,
            vec![
                "phone_no_wifi",
                "charge_only_cable",
                "different_networks",
                "router_isolation",
                "vpn_active",
                "virtual_mic_missing",
                "voice_quiet",
                "voice_clipping",
            ]
        );
    }
}
