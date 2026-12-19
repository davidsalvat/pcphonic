//! The PC clock in microseconds.
//!
//! WASAPI callback timestamps (`cpal::StreamInstant`) are QueryPerformanceCounter time. The
//! engine needs network arrival times on that same clock, so [`PcClock`] is anchored once to a
//! `StreamInstant` from `Stream::now()` and advanced with `std::time::Instant`, which on Windows
//! also reads QueryPerformanceCounter: the two never drift apart.

use std::time::Instant;

use cpal::StreamInstant;

/// A stream instant in microseconds.
pub fn instant_us(i: StreamInstant) -> u64 {
    u64::try_from(i.as_nanos() / 1_000).unwrap_or(u64::MAX)
}

/// Microseconds taken by `frames` at `rate` Hz (no floating point, no allocation).
pub fn frames_us(frames: u64, rate: u32) -> u64 {
    frames.saturating_mul(1_000_000) / u64::from(rate.max(1))
}

#[derive(Debug, Clone, Copy)]
pub struct PcClock {
    base: Instant,
    base_us: u64,
}

impl PcClock {
    /// Anchors the clock: `now` must be the stream's current instant, read just before this call.
    pub fn anchored(now: StreamInstant) -> Self {
        Self {
            base: Instant::now(),
            base_us: instant_us(now),
        }
    }

    /// Current PC time on the stream-timestamp scale.
    pub fn now_us(&self) -> u64 {
        let elapsed = u64::try_from(self.base.elapsed().as_micros()).unwrap_or(u64::MAX);
        self.base_us.saturating_add(elapsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instant_us_converts_nanoseconds() {
        assert_eq!(instant_us(StreamInstant::new(2, 500_000)), 2_000_500);
        assert_eq!(instant_us(StreamInstant::ZERO), 0);
    }

    #[test]
    fn frames_us_at_48k() {
        assert_eq!(frames_us(480, 48_000), 10_000);
        assert_eq!(frames_us(48_000, 48_000), 1_000_000);
        assert_eq!(frames_us(1, 0), 1_000_000);
    }

    #[test]
    fn pc_clock_starts_at_anchor_and_advances() {
        let c = PcClock::anchored(StreamInstant::new(100, 0));
        let a = c.now_us();
        assert!((100_000_000..100_100_000).contains(&a), "{a}");
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(c.now_us() >= a + 4_000);
    }
}
