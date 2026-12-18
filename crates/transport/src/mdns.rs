//! The PC's mDNS advertisement (spec §5.2), behind the `mdns` feature (the desktop enables it;
//! the phone browses with Android's `NsdManager` instead).
//!
//! Service `_pcphonic._udp.local.`, instance `pcphonic-<pc_id>`, host `pcphonic-<pc_id>.local.`
//! (never the computer's name, which is often its owner's), SRV port = the QUIC port, and a TXT
//! record with exactly `v=<majors, comma separated>` and `id=<pc_id>`. Nothing else: everything
//! sent before authentication is opaque.
//!
//! `mdns-sd` is built without its `logging` feature, so it logs nothing (it would log names
//! and addresses).

use std::fmt;
use std::net::IpAddr;
use std::time::Duration;

use mdns_sd::{ServiceDaemon, ServiceInfo};
use pcphonic_proto::{Majors, PcId};

use crate::TransportError;

/// The DNS-SD service type.
pub const SERVICE_TYPE: &str = "_pcphonic._udp.local.";
/// How long [`Advertiser::stop`] waits for the goodbye announcement to go out.
const STOP_TIMEOUT: Duration = Duration::from_secs(1);

/// The service record of this PC. `addrs` empty = every address of every up interface, kept
/// current by the daemon.
pub fn service_info(
    pc_id: &PcId,
    port: u16,
    majors: &Majors,
    addrs: &[IpAddr],
) -> Result<ServiceInfo, TransportError> {
    let id = pc_id.to_text();
    let instance = format!("pcphonic-{id}");
    let host = format!("{instance}.local.");
    let v = majors
        .as_slice()
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let txt = [("v", v.as_str()), ("id", id.as_str())];
    let info = ServiceInfo::new(SERVICE_TYPE, &instance, &host, addrs, port, &txt[..])
        .map_err(|_| TransportError::Mdns)?;
    Ok(if addrs.is_empty() {
        info.enable_addr_auto()
    } else {
        info
    })
}

/// A running advertisement. Dropping it stops the daemon without a goodbye; prefer
/// [`Advertiser::stop`].
pub struct Advertiser {
    daemon: ServiceDaemon,
    fullname: String,
    pc_id: PcId,
    port: u16,
    majors: Majors,
}

/// `Debug` hides the id.
impl fmt::Debug for Advertiser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Advertiser")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl Advertiser {
    /// Starts an mDNS daemon (its own thread, UDP 5353) and registers the service.
    pub fn start(
        pc_id: PcId,
        port: u16,
        majors: Majors,
        addrs: &[IpAddr],
    ) -> Result<Self, TransportError> {
        let info = service_info(&pc_id, port, &majors, addrs)?;
        let fullname = info.get_fullname().to_owned();
        let daemon = ServiceDaemon::new().map_err(|_| TransportError::Mdns)?;
        let adv = Self {
            daemon,
            fullname,
            pc_id,
            port,
            majors,
        };
        adv.daemon
            .register(info)
            .map_err(|_| TransportError::Mdns)?;
        Ok(adv)
    }

    /// Registers the service again with these addresses (after the PC's addresses changed).
    pub fn update(&mut self, addrs: &[IpAddr]) -> Result<(), TransportError> {
        let info = service_info(&self.pc_id, self.port, &self.majors, addrs)?;
        self.daemon.register(info).map_err(|_| TransportError::Mdns)
    }

    /// Withdraws the service (a goodbye announcement, waited for at most a second) and stops
    /// the daemon.
    pub fn stop(self) {
        if let Ok(done) = self.daemon.unregister(&self.fullname) {
            let _ = done.recv_timeout(STOP_TIMEOUT);
        }
        // `Drop` shuts the daemon down.
    }
}

impl Drop for Advertiser {
    fn drop(&mut self) {
        let _ = self.daemon.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcphonic_proto::SUPPORTED_MAJORS;

    fn id() -> PcId {
        PcId::from_fingerprint(&[7; 32])
    }

    #[test]
    fn service_info_has_only_opaque_fields() {
        let id = id();
        let text = id.to_text();
        let majors = Majors::new(&[2, 3]).unwrap();
        let addrs: Vec<IpAddr> = vec!["192.168.1.20".parse().unwrap()];
        let info = service_info(&id, 47_801, &majors, &addrs).unwrap();

        assert_eq!(info.get_type(), SERVICE_TYPE);
        assert_eq!(
            info.get_fullname(),
            format!("pcphonic-{text}.{SERVICE_TYPE}")
        );
        assert_eq!(info.get_hostname(), format!("pcphonic-{text}.local."));
        assert_eq!(info.get_port(), 47_801);

        // Exactly two TXT keys, with only the majors and the id in them.
        let props = info.get_properties();
        assert_eq!(props.len(), 2);
        assert_eq!(info.get_property_val_str("v"), Some("2,3"));
        assert_eq!(info.get_property_val_str("id"), Some(text.as_str()));
        for p in props.iter() {
            assert!(["v", "id"].contains(&p.key()), "{}", p.key());
        }
        // The instance and host hold nothing but "pcphonic-" and the id.
        let instance = info
            .get_fullname()
            .strip_suffix(&format!(".{SERVICE_TYPE}"))
            .unwrap();
        assert_eq!(instance.strip_prefix("pcphonic-"), Some(text.as_str()));
        let host = info.get_hostname().strip_suffix(".local.").unwrap();
        assert_eq!(host.strip_prefix("pcphonic-"), Some(text.as_str()));
    }

    #[test]
    fn production_majors_and_auto_addresses() {
        let majors = Majors::new(SUPPORTED_MAJORS).unwrap();
        let info = service_info(&id(), 1, &majors, &[]).unwrap();
        assert_eq!(info.get_property_val_str("v"), Some("2"));
        assert!(info.is_addr_auto());
    }

    /// Spec §8.3: needs the real network (UDP 5353 shared with Windows' own mDNS responder).
    #[test]
    #[ignore = "uses the machine's real network and port 5353"]
    fn advertised_service_resolves_on_this_machine() {
        let id = id();
        let majors = Majors::new(SUPPORTED_MAJORS).unwrap();
        let adv = Advertiser::start(id, 47_999, majors, &[]).unwrap();
        let browser = ServiceDaemon::new().unwrap();
        let events = browser.browse(SERVICE_TYPE).unwrap();
        let want = format!("pcphonic-{}.{SERVICE_TYPE}", id.to_text());
        let end = std::time::Instant::now() + Duration::from_secs(5);
        let mut resolved = false;
        while let Some(left) = end.checked_duration_since(std::time::Instant::now()) {
            match events.recv_timeout(left) {
                Ok(mdns_sd::ServiceEvent::ServiceResolved(s)) if s.get_fullname() == want => {
                    assert_eq!(s.get_port(), 47_999);
                    assert_eq!(s.get_property_val_str("id"), Some(id.to_text().as_str()));
                    resolved = true;
                    break;
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        let _ = browser.shutdown();
        adv.stop();
        assert!(resolved, "not resolved within 5 s");
    }
}
