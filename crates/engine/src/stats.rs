//! Lock-free latency histograms and counters, written from real-time callbacks and read elsewhere.

use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

const BUCKETS: usize = 5_000;
const BUCKET_US: u64 = 100;

/// Summary of a histogram. Percentiles have 100 us resolution; the overflow bucket reports `max_us`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Percentiles {
    pub count: u64,
    pub p50_us: u64,
    pub p95_us: u64,
    pub p99_us: u64,
    pub max_us: u64,
    /// Sum of all recorded values (the mean is `sum_us / count`).
    pub sum_us: u64,
}

/// Fixed 5 000 buckets of 100 us (0..500 ms); the last bucket also holds everything above.
#[derive(Debug)]
pub struct Histogram {
    buckets: Box<[AtomicU64]>,
    count: AtomicU64,
    sum: AtomicU64,
    max: AtomicU64,
}

impl Default for Histogram {
    fn default() -> Self {
        Self::new()
    }
}

impl Histogram {
    pub fn new() -> Self {
        Self {
            buckets: (0..BUCKETS).map(|_| AtomicU64::new(0)).collect(),
            count: AtomicU64::new(0),
            sum: AtomicU64::new(0),
            max: AtomicU64::new(0),
        }
    }

    /// Records one value. Wait-free, no allocation.
    pub fn record(&self, us: u64) {
        let idx = ((us / BUCKET_US) as usize).min(BUCKETS - 1);
        self.buckets[idx].fetch_add(1, Ordering::Relaxed);
        self.count.fetch_add(1, Ordering::Relaxed);
        self.sum.fetch_add(us, Ordering::Relaxed);
        self.max.fetch_max(us, Ordering::Relaxed);
    }

    /// Summarizes everything recorded since the last `take` and starts over (per-interval reports).
    pub fn take(&self) -> Percentiles {
        self.summarize(true)
    }

    /// Summarizes everything recorded so far without clearing it (whole-session report).
    pub fn snapshot(&self) -> Percentiles {
        self.summarize(false)
    }

    fn summarize(&self, reset: bool) -> Percentiles {
        let read = |a: &AtomicU64| {
            if reset {
                a.swap(0, Ordering::Relaxed)
            } else {
                a.load(Ordering::Relaxed)
            }
        };
        let counts: Vec<u64> = self.buckets.iter().map(read).collect();
        let sum = read(&self.sum);
        let max = read(&self.max);
        read(&self.count);
        let total: u64 = counts.iter().sum();
        if total == 0 {
            return Percentiles::default();
        }
        let at = |q: f64| {
            let rank = ((q * total as f64).ceil() as u64).clamp(1, total);
            let mut seen = 0;
            for (i, c) in counts.iter().enumerate() {
                seen += c;
                if seen >= rank {
                    return if i == BUCKETS - 1 {
                        max
                    } else {
                        (i as u64 * BUCKET_US).min(max)
                    };
                }
            }
            max
        };
        Percentiles {
            count: total,
            p50_us: at(0.50),
            p95_us: at(0.95),
            p99_us: at(0.99),
            max_us: max,
            sum_us: sum,
        }
    }
}

/// Clock offset (add to PC time to get phone time) in one atomic, so readers never see a torn
/// value/valid pair. `i64::MIN` means unknown.
#[derive(Debug)]
pub struct SharedOffset(AtomicI64);

impl Default for SharedOffset {
    fn default() -> Self {
        Self(AtomicI64::new(i64::MIN))
    }
}

impl SharedOffset {
    pub fn set(&self, offset_us: i64) {
        self.0.store(offset_us.max(i64::MIN + 1), Ordering::Relaxed);
    }

    /// Back to unknown (the phone changed or left).
    pub fn clear(&self) {
        self.0.store(i64::MIN, Ordering::Relaxed);
    }

    pub fn get(&self) -> Option<i64> {
        match self.0.load(Ordering::Relaxed) {
            i64::MIN => None,
            v => Some(v),
        }
    }
}

/// Everything the receiver measures. Shared as `Arc<Stats>`; all access is relaxed atomics.
#[derive(Debug, Default)]
pub struct Stats {
    /// Phone capture -> send (phone clock only).
    pub capture_to_send: Histogram,
    /// One-way network time, using the clock offset.
    pub network: Histogram,
    /// Arrival -> start of playout.
    pub jitter_wait: Histogram,
    /// Output latency reported by the audio device.
    pub output: Histogram,
    /// Sum of the four stages: capture -> sound leaves the device.
    pub total: Histogram,

    /// Valid audio datagrams received.
    pub received: AtomicU64,
    /// Frames given up on: a newer frame had already arrived, or the stream stalled for longer
    /// than the buffer can wait. A frame that is merely late (underrun) is not counted here.
    pub lost: AtomicU64,
    /// Frames that arrived after their turn.
    pub late: AtomicU64,
    pub duplicate: AtomicU64,
    /// Dropouts: frames played as silence (lost or waiting for a late stream) plus frames
    /// shed to recover from a burst.
    pub silence_frames: AtomicU64,
    /// Single samples removed by drift correction.
    pub samples_dropped: AtomicU64,
    /// Single samples repeated by drift correction.
    pub samples_duplicated: AtomicU64,
    /// Datagrams that were not usable (bad format, wrong frame size, too far ahead).
    pub ignored: AtomicU64,
    /// Jitter-buffer depth in frames, observed at the last audio callback.
    pub depth_frames: AtomicU64,
    /// Adaptive jitter-buffer target in frames, observed at the last audio callback: the base
    /// target on a regular stream, higher while the network delivers audio in clumps.
    pub target_frames: AtomicU64,
    /// Whole frames discarded to recover from a burst.
    pub frames_shed: AtomicU64,
    /// Whole frames skipped inside a pause to drain excess delay (not dropouts). Their samples
    /// are also counted in `samples_dropped`.
    pub frames_skipped_quiet: AtomicU64,
    /// Valid datagrams dropped because the ring to the audio thread was full.
    pub ring_full: AtomicU64,
    /// Clock offset between phone and PC, published by the network side for the audio side.
    pub offset: SharedOffset,
    /// Times a playing stream jumped and the jitter buffer had to re-anchor.
    pub resyncs: AtomicU64,
    /// Frames the phone has produced in the current stream, from its sequence numbers (highest
    /// seen minus first, plus one), so loss, lateness and underruns do not change it. 0 before
    /// the first frame; it falls back when the stream restarts (new session or counter jump).
    pub stream_frames: AtomicU64,
}

impl Stats {
    pub fn new() -> Self {
        Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_percentiles() {
        // The brief's 1..=1000 ms exceeds the 500 ms range, so values are k * 100 us here
        // (0.1..100 ms): p50 = 50 ms, p99 = 99 ms.
        let h = Histogram::new();
        for k in 1..=1000u64 {
            h.record(k * 100);
        }
        let p = h.snapshot();
        assert_eq!(p.count, 1000);
        assert!(p.p50_us.abs_diff(50_000) <= 100, "{p:?}");
        assert!(p.p95_us.abs_diff(95_000) <= 100, "{p:?}");
        assert!(p.p99_us.abs_diff(99_000) <= 100, "{p:?}");
        assert_eq!(p.max_us, 100_000);
        assert_eq!(p.sum_us, 100 * 1000 * 1001 / 2);
    }

    #[test]
    fn overflow_values_report_the_exact_max() {
        let h = Histogram::new();
        h.record(10_000);
        h.record(900_000);
        h.record(1_200_000);
        let p = h.take();
        assert_eq!(p.count, 3);
        assert_eq!(p.max_us, 1_200_000);
        assert_eq!(p.p99_us, 1_200_000);
        assert_eq!(h.take().count, 0, "take resets");
    }

    #[test]
    fn empty_histogram_is_all_zero() {
        assert_eq!(Histogram::new().take(), Percentiles::default());
    }
}
