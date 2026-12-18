//! Clock offset estimation between two devices (NTP style).
//!
//! Each sample is four instants: t0 (local send), t1 (remote receive),
//! t2 (remote send), t3 (local receive). We keep the offset of the samples
//! with the shortest round trip, which carry the least network queueing error.

/// One measurement round, in microseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    pub t0: i64,
    pub t1: i64,
    pub t2: i64,
    pub t3: i64,
}

impl Sample {
    /// Round trip minus the remote processing time.
    pub fn round_trip(&self) -> i64 {
        (self.t3 - self.t0) - (self.t2 - self.t1)
    }

    /// Estimated offset: how much to add to the local clock to get the remote one.
    pub fn offset(&self) -> i64 {
        ((self.t1 - self.t0) + (self.t2 - self.t3)) / 2
    }
}

/// Keeps a window of samples and yields the best offset.
#[derive(Debug, Clone)]
pub struct ClockSync {
    window: usize,
    samples: Vec<Sample>,
}

impl ClockSync {
    pub fn new(window: usize) -> Self {
        Self {
            window: window.max(1),
            samples: Vec::new(),
        }
    }

    pub fn push(&mut self, s: Sample) {
        if s.round_trip() < 0 {
            return; // impossible sample, discarded
        }
        if self.samples.len() == self.window {
            self.samples.remove(0);
        }
        self.samples.push(s);
    }

    /// Offset of the sample with the shortest round trip, and that round trip (error bound ×2).
    pub fn estimate(&self) -> Option<(i64, i64)> {
        self.samples
            .iter()
            .min_by_key(|s| s.round_trip())
            .map(|s| (s.offset(), s.round_trip()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Simulates a round with true offset `off`, outbound delay `up` and return delay `down`.
    fn round(t0: i64, off: i64, up: i64, down: i64) -> Sample {
        let t1 = t0 + up + off;
        let t2 = t1 + 50;
        Sample {
            t0,
            t1,
            t2,
            t3: t2 - off + down,
        }
    }

    #[test]
    fn symmetric_is_exact() {
        let s = round(0, 12_345, 2_000, 2_000);
        assert_eq!(s.offset(), 12_345);
        assert_eq!(s.round_trip(), 4_000);
    }

    #[test]
    fn picks_least_congested_sample() {
        let mut c = ClockSync::new(8);
        c.push(round(0, -7_000, 30_000, 1_000)); // queueing on the way out: heavily skewed
        c.push(round(100_000, -7_000, 800, 900));
        c.push(round(200_000, -7_000, 1_000, 25_000));
        let (off, rtt) = c.estimate().unwrap();
        assert!((off + 7_000).abs() <= 100, "offset {off}");
        assert_eq!(rtt, 1_700);
    }

    #[test]
    fn window_drops_old_samples() {
        let mut c = ClockSync::new(1);
        c.push(round(0, 0, 100, 100));
        c.push(round(1, 500, 5_000, 5_000));
        assert_eq!(c.estimate().unwrap().0, 500);
    }
}
