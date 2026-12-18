//! The addresses the phone tries for one PC, best source first (spec §4.7, §5.2).
//!
//! Cable addresses come first (the tethering link is the fastest and never isolated), then the
//! last known ones (QR and `Addresses` messages), then what mDNS and the broadcast probe found.
//! An address reported by several sources keeps the best one. Nothing here is trusted: every
//! address is only a place to try the pinned QUIC handshake.

use std::fmt;
use std::net::SocketAddr;

/// Where a candidate address came from, best first (the derived order is the try order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Source {
    /// The USB tethering link (spec §6).
    Cable,
    /// Stored: from the QR or the PC's last `Addresses` message.
    LastKnown,
    /// Found by mDNS (Android `NsdManager`, filtered by `pc_id`).
    Mdns,
    /// Answered our broadcast probe.
    Probe,
}

/// Most candidates kept. A LAN host that sees our probes could otherwise grow the list without
/// bound by answering from many addresses; a full set only takes an address from a better
/// source, in place of the newest of the worst.
pub const MAX_CANDIDATES: usize = 16;

/// The candidate addresses of one PC, in insertion order with their best source.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct CandidateSet {
    entries: Vec<(SocketAddr, Source)>,
}

/// `Debug` hides the addresses.
impl fmt::Debug for CandidateSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CandidateSet")
            .field("len", &self.entries.len())
            .finish()
    }
}

impl CandidateSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `addr`; if it is already there, keeps the better of the two sources (and its
    /// original position among equals).
    pub fn add(&mut self, addr: SocketAddr, src: Source) {
        if let Some(entry) = self.entries.iter_mut().find(|(a, _)| *a == addr) {
            entry.1 = entry.1.min(src);
            return;
        }
        if self.entries.len() >= MAX_CANDIDATES {
            // The newest entry among those with the worst source.
            let Some(worst) = self
                .entries
                .iter()
                .enumerate()
                .max_by_key(|(i, (_, s))| (*s, *i))
                .map(|(i, (_, s))| (i, *s))
            else {
                return;
            };
            if src >= worst.1 {
                return;
            }
            self.entries.remove(worst.0);
        }
        self.entries.push((addr, src));
    }

    /// The addresses to try, by source, then in insertion order.
    pub fn ordered(&self) -> Vec<SocketAddr> {
        let mut v = self.entries.clone();
        // Stable: equal sources keep their insertion order.
        v.sort_by_key(|(_, s)| *s);
        v.into_iter().map(|(a, _)| a).collect()
    }

    /// Forgets what mDNS and the probe found (they are re-learned on the next search); cable
    /// and last-known addresses stay.
    pub fn clear_discovered(&mut self) {
        self.entries
            .retain(|(_, s)| matches!(s, Source::Cable | Source::LastKnown));
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(last: u8, port: u16) -> SocketAddr {
        SocketAddr::from(([192, 168, 1, last], port))
    }

    #[test]
    fn cable_then_last_known_then_mdns_then_probe() {
        let mut c = CandidateSet::new();
        c.add(a(4, 1), Source::Probe);
        c.add(a(3, 1), Source::Mdns);
        c.add(a(2, 1), Source::LastKnown);
        c.add(a(1, 1), Source::Cable);
        c.add(a(5, 1), Source::LastKnown);
        assert_eq!(
            c.ordered(),
            vec![a(1, 1), a(2, 1), a(5, 1), a(3, 1), a(4, 1)]
        );
    }

    #[test]
    fn duplicate_keeps_best_source() {
        let mut c = CandidateSet::new();
        c.add(a(1, 1), Source::LastKnown);
        c.add(a(2, 1), Source::Probe);
        c.add(a(3, 1), Source::Mdns);
        // Seen again by a better source: moves ahead of mDNS.
        c.add(a(2, 1), Source::Cable);
        // Seen again by a worse source: unchanged.
        c.add(a(1, 1), Source::Probe);
        assert_eq!(c.len(), 3);
        assert_eq!(c.ordered(), vec![a(2, 1), a(1, 1), a(3, 1)]);
        // Same IP, other port: another candidate.
        c.add(a(1, 2), Source::Probe);
        assert_eq!(c.len(), 4);
    }

    #[test]
    fn clear_discovered_keeps_cable_and_last_known() {
        let mut c = CandidateSet::new();
        c.add(a(1, 1), Source::Probe);
        c.add(a(2, 1), Source::Cable);
        c.add(a(3, 1), Source::Mdns);
        c.add(a(4, 1), Source::LastKnown);
        c.clear_discovered();
        assert_eq!(c.ordered(), vec![a(2, 1), a(4, 1)]);
        c.clear_discovered();
        assert_eq!(c.len(), 2);
        let mut d = CandidateSet::new();
        d.add(a(1, 1), Source::Probe);
        d.clear_discovered();
        assert!(d.is_empty());
    }

    #[test]
    fn set_is_bounded_and_prefers_better_sources() {
        let mut c = CandidateSet::new();
        for i in 0..40 {
            c.add(a(i, 1), Source::Probe);
        }
        assert_eq!(c.len(), MAX_CANDIDATES);
        // A better source still gets in, replacing the newest probe answer.
        c.add(a(200, 1), Source::LastKnown);
        assert_eq!(c.len(), MAX_CANDIDATES);
        let order = c.ordered();
        assert_eq!(order[0], a(200, 1));
        assert!(!order.contains(&a(15, 1)));
        assert!(order.contains(&a(0, 1)));
    }

    #[test]
    fn debug_hides_addresses() {
        let mut c = CandidateSet::new();
        c.add(a(77, 1), Source::Cable);
        assert!(!format!("{c:?}").contains("192"));
    }
}
