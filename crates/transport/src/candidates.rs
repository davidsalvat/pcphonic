//! The addresses the phone tries for one PC, best source first (spec §4.7, §5.2).
//!
//! Cable addresses come first (the tethering link is the fastest and never isolated), then the
//! last known ones (QR and `Addresses` messages), then what mDNS and the broadcast probe found.
//! An address reported by several sources keeps the best one. Nothing here is trusted: every
//! address is only a place to try the pinned QUIC handshake.
//!
//! The set never locks out a PC that moved: each `Addresses` message replaces the last-known
//! list, a host's probe answers take one entry (its newest), and a full set makes room for any
//! new address by dropping the stalest entry among those of the worst source present.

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
/// bound by answering from many addresses. A full set takes every new address in place of the
/// least recently seen entry among those with the worst source, so a flood of probe answers
/// only churns probe answers while the genuine PC, answering again, stays fresh.
pub const MAX_CANDIDATES: usize = 16;

#[derive(Clone, Copy)]
struct Entry {
    addr: SocketAddr,
    src: Source,
    /// When this address was last reported (a counter): eviction drops the stalest.
    seen: u64,
}

/// The candidate addresses of one PC, in insertion order with their best source.
#[derive(Clone, Default)]
pub struct CandidateSet {
    entries: Vec<Entry>,
    clock: u64,
}

/// Equal when the same addresses would be tried in the same order; when each was last seen does
/// not count (a PC answering again is no news).
impl PartialEq for CandidateSet {
    fn eq(&self, other: &Self) -> bool {
        self.entries.len() == other.entries.len()
            && self
                .entries
                .iter()
                .zip(&other.entries)
                .all(|(a, b)| a.addr == b.addr && a.src == b.src)
    }
}

impl Eq for CandidateSet {}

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
    /// original position among equals). A probe answer replaces an earlier probe answer from
    /// the same host (other port).
    pub fn add(&mut self, addr: SocketAddr, src: Source) {
        self.clock += 1;
        let seen = self.clock;
        if let Some(e) = self.entries.iter_mut().find(|e| e.addr == addr) {
            e.src = e.src.min(src);
            e.seen = seen;
            return;
        }
        if src == Source::Probe {
            self.entries
                .retain(|e| !(e.src == Source::Probe && e.addr.ip() == addr.ip()));
        }
        if self.entries.len() >= MAX_CANDIDATES {
            // The least recently seen entry among those with the worst source.
            if let Some(i) = self
                .entries
                .iter()
                .enumerate()
                .max_by_key(|(_, e)| (e.src, std::cmp::Reverse(e.seen)))
                .map(|(i, _)| i)
            {
                self.entries.remove(i);
            }
        }
        self.entries.push(Entry { addr, src, seen });
    }

    /// The PC's current addresses (its `Addresses` message): last-known entries not in `addrs`
    /// are dropped, and `addrs` are added as last known. Other sources are kept.
    pub fn set_last_known(&mut self, addrs: &[SocketAddr]) {
        self.entries
            .retain(|e| e.src != Source::LastKnown || addrs.contains(&e.addr));
        for a in addrs {
            self.add(*a, Source::LastKnown);
        }
    }

    /// The addresses to try, by source, then in insertion order.
    pub fn ordered(&self) -> Vec<SocketAddr> {
        let mut v = self.entries.clone();
        // Stable: equal sources keep their insertion order.
        v.sort_by_key(|e| e.src);
        v.into_iter().map(|e| e.addr).collect()
    }

    /// Forgets what mDNS and the probe found (they are re-learned on the next search); cable
    /// and last-known addresses stay.
    pub fn clear_discovered(&mut self) {
        self.entries
            .retain(|e| matches!(e.src, Source::Cable | Source::LastKnown));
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
        // The stalest answers made room: 24..39 are left.
        assert!(!c.ordered().contains(&a(23, 1)));
        assert!(c.ordered().contains(&a(24, 1)));
        // A better source gets in, replacing the stalest probe answer.
        c.add(a(200, 1), Source::LastKnown);
        assert_eq!(c.len(), MAX_CANDIDATES);
        let order = c.ordered();
        assert_eq!(order[0], a(200, 1));
        assert!(!order.contains(&a(24, 1)));
        assert!(order.contains(&a(39, 1)));
    }

    #[test]
    fn probe_flood_does_not_push_out_a_pc_that_keeps_answering() {
        let mut c = CandidateSet::new();
        c.add(a(1, 1), Source::Probe);
        for i in 10..100 {
            c.add(a(i, 1), Source::Probe);
            // The genuine PC answers each probe round too.
            if i % 4 == 0 {
                c.add(a(1, 1), Source::Probe);
            }
        }
        assert!(c.ordered().contains(&a(1, 1)));
        // Seeing the same address again is not a change (no new connection attempt).
        let before = c.clone();
        c.add(a(1, 1), Source::Probe);
        assert_eq!(c, before);
    }

    #[test]
    fn new_last_known_list_replaces_the_old_one() {
        let mut c = CandidateSet::new();
        c.add(a(1, 1), Source::LastKnown);
        c.add(a(2, 1), Source::LastKnown);
        c.add(a(9, 1), Source::Cable);
        c.add(a(5, 1), Source::Mdns);
        // The PC's new `Addresses`: .2 stays, .1 goes, .3 is new. Other sources are untouched.
        c.set_last_known(&[a(2, 1), a(3, 1)]);
        assert_eq!(c.ordered(), vec![a(9, 1), a(2, 1), a(3, 1), a(5, 1)]);
        // An address mDNS already found and now also last known: listed once, as last known.
        c.set_last_known(&[a(5, 1)]);
        assert_eq!(c.ordered(), vec![a(9, 1), a(5, 1)]);
        // A cable address in the new list stays a cable candidate (the better source).
        c.set_last_known(&[a(9, 1)]);
        assert_eq!(c.ordered(), vec![a(9, 1)]);
    }

    #[test]
    fn one_probe_answer_per_ip() {
        let mut c = CandidateSet::new();
        for port in 1..=40 {
            c.add(a(7, port), Source::Probe);
        }
        // The newest answer from that host replaces the older one.
        assert_eq!(c.ordered(), vec![a(7, 40)]);
        // Other sources may still list several ports of one host.
        c.add(a(7, 41), Source::Mdns);
        c.add(a(7, 42), Source::LastKnown);
        assert_eq!(c.len(), 3);
        // A probe answer for an address already known from a better source changes nothing.
        c.add(a(7, 42), Source::Probe);
        assert_eq!(c.len(), 3);
    }

    #[test]
    fn full_set_still_takes_a_fresh_candidate() {
        // Sixteen last-known addresses (the worst source present).
        let mut c = CandidateSet::new();
        for i in 0..16 {
            c.add(a(i, 1), Source::LastKnown);
        }
        assert_eq!(c.len(), MAX_CANDIDATES);
        // The PC moved: mDNS finds it. The oldest lowest-priority entry makes room.
        c.add(a(100, 1), Source::Mdns);
        assert_eq!(c.len(), MAX_CANDIDATES);
        assert!(c.ordered().contains(&a(100, 1)));
        assert!(!c.ordered().contains(&a(0, 1)));
        // Same for a probe answer, and for a fresh last-known address.
        c.add(a(101, 1), Source::Probe);
        assert!(c.ordered().contains(&a(101, 1)));
        c.add(a(102, 1), Source::LastKnown);
        assert!(c.ordered().contains(&a(102, 1)));
        assert_eq!(c.len(), MAX_CANDIDATES);
        // A full set of cable addresses still takes a new cable address.
        let mut d = CandidateSet::new();
        for i in 0..16 {
            d.add(a(i, 1), Source::Cable);
        }
        d.add(a(200, 1), Source::Probe);
        assert!(d.ordered().contains(&a(200, 1)));
        assert!(!d.ordered().contains(&a(0, 1)));
    }

    #[test]
    fn debug_hides_addresses() {
        let mut c = CandidateSet::new();
        c.add(a(77, 1), Source::Cable);
        assert!(!format!("{c:?}").contains("192"));
    }
}
