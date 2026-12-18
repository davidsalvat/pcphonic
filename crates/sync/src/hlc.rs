//! Hybrid logical clock (HLC, Kulkarni et al. 2014).
//!
//! Produces timestamps close to the physical clock but always increasing and totally ordered,
//! even when the two devices' clocks disagree.

/// HLC timestamp. The derived order (physical, logical, node) is the total order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Timestamp {
    /// Physical microseconds.
    pub physical_us: u64,
    pub logical: u32,
    /// Tie-breaker between devices.
    pub node: u16,
}

#[derive(Debug, Clone)]
pub struct Hlc {
    last: Timestamp,
}

impl Hlc {
    pub fn new(node: u16) -> Self {
        Self {
            last: Timestamp {
                node,
                ..Timestamp::default()
            },
        }
    }

    /// Timestamp for a local event, given the current physical clock.
    pub fn now(&mut self, physical_us: u64) -> Timestamp {
        if physical_us > self.last.physical_us {
            self.last.physical_us = physical_us;
            self.last.logical = 0;
        } else {
            self.last.logical += 1;
        }
        self.last
    }

    /// Updates the clock on receiving a remote timestamp and returns the timestamp of the receive event.
    pub fn observe(&mut self, remote: Timestamp, physical_us: u64) -> Timestamp {
        let max_pt = physical_us
            .max(self.last.physical_us)
            .max(remote.physical_us);
        let logical = if max_pt == self.last.physical_us && max_pt == remote.physical_us {
            self.last.logical.max(remote.logical) + 1
        } else if max_pt == self.last.physical_us {
            self.last.logical + 1
        } else if max_pt == remote.physical_us {
            remote.logical + 1
        } else {
            0
        };
        self.last.physical_us = max_pt;
        self.last.logical = logical;
        self.last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn increases_even_if_clock_stalls() {
        let mut c = Hlc::new(1);
        let a = c.now(100);
        let b = c.now(100);
        let d = c.now(50); // the physical clock goes backwards
        assert!(a < b && b < d);
    }

    #[test]
    fn receive_is_after_send() {
        let mut pc = Hlc::new(1);
        let mut phone = Hlc::new(2);
        let sent = phone.now(1_000); // the phone is ahead
        let received = pc.observe(sent, 400);
        assert!(received > sent);
        assert!(pc.now(401) > received);
    }

    #[test]
    fn tie_is_broken_by_node() {
        let a = Timestamp {
            physical_us: 5,
            logical: 0,
            node: 1,
        };
        let b = Timestamp { node: 2, ..a };
        assert!(a < b);
    }
}
