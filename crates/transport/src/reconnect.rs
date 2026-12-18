//! When the phone tries again to reach its PC (spec §4.7): a pure state machine fed a clock.
//!
//! Attempt now, then after 0.5, 1, 2, 4 and 8 s, then every 10 s; every non-zero delay is
//! multiplied by a uniform factor in [0.8, 1.2] (seeded, so tests are exact) so many phones
//! woken by the same event do not retry in step. After [`GIVE_UP_AFTER`] of searching the
//! phone gives up. A network change, a new mDNS/probe candidate or the screen turning on
//! calls [`Backoff::reset`] (retry now); a successful connection calls [`Backoff::found`].

use std::time::Duration;

/// Delays before each attempt, then [`STEADY`] for every later one.
const SCHEDULE: [Duration; 6] = [
    Duration::ZERO,
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
];
/// Delay between attempts once [`SCHEDULE`] is used up.
const STEADY: Duration = Duration::from_secs(10);
/// Searching stops after this long without finding the PC.
pub const GIVE_UP_AFTER: Duration = Duration::from_secs(30 * 60);
/// Jitter bounds (± 20 %).
const JITTER_MIN: f64 = 0.8;
const JITTER_SPAN: f64 = 0.4;

/// What to do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Wait this long, then attempt.
    Wait(Duration),
    /// Stop searching.
    GiveUp,
}

/// The reconnection schedule of one search.
#[derive(Debug, Clone)]
pub struct Backoff {
    rng: u64,
    step: usize,
    /// `now` of the first [`Backoff::next`] since creation or [`Backoff::found`].
    started: Option<Duration>,
}

impl Backoff {
    pub fn new(seed: u64) -> Self {
        Self {
            rng: seed,
            step: 0,
            started: None,
        }
    }

    /// The wait before the next attempt. `now` is any monotonic clock (only differences
    /// matter); the first call starts the search clock.
    pub fn next(&mut self, now: Duration) -> Next {
        let started = *self.started.get_or_insert(now);
        if now.saturating_sub(started) >= GIVE_UP_AFTER {
            return Next::GiveUp;
        }
        let base = SCHEDULE.get(self.step).copied().unwrap_or(STEADY);
        self.step = self.step.saturating_add(1);
        if base.is_zero() {
            return Next::Wait(base);
        }
        Next::Wait(base.mul_f64(JITTER_MIN + JITTER_SPAN * self.uniform()))
    }

    /// Something changed (network, new candidate, screen on): attempt now and restart the delay
    /// schedule. The search clock keeps running, so a flapping network cannot search forever.
    pub fn reset(&mut self) {
        self.step = 0;
    }

    /// Connected: the next search starts afresh (schedule and clock).
    pub fn found(&mut self) {
        self.step = 0;
        self.started = None;
    }

    /// Uniform in [0, 1) from a 64-bit LCG (Knuth's MMIX constants); the top 53 bits.
    fn uniform(&mut self) -> f64 {
        self.rng = self
            .rng
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.rng >> 11) as f64 / (1u64 << 53) as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    fn wait(n: Next) -> Duration {
        match n {
            Next::Wait(d) => d,
            Next::GiveUp => panic!("gave up"),
        }
    }

    fn within_20pct(got: Duration, base: Duration) -> bool {
        got >= base.mul_f64(0.8) && got <= base.mul_f64(1.2)
    }

    #[test]
    fn schedule_with_jitter_bounds() {
        for seed in [0, 1, 42, u64::MAX, 0xdead_beef] {
            let mut b = Backoff::new(seed);
            let mut now = Duration::ZERO;
            assert_eq!(b.next(now), Next::Wait(Duration::ZERO));
            for base_ms in [500, 1_000, 2_000, 4_000, 8_000, 10_000, 10_000, 10_000] {
                let d = wait(b.next(now));
                let base = Duration::from_millis(base_ms);
                assert!(within_20pct(d, base), "seed {seed}: {d:?} vs {base:?}");
                now += d;
            }
        }
    }

    #[test]
    fn jitter_varies_and_is_reproducible() {
        let run = |seed| {
            let mut b = Backoff::new(seed);
            (0..20).map(|_| wait(b.next(s(0)))).collect::<Vec<_>>()
        };
        assert_eq!(run(7), run(7));
        assert_ne!(run(7), run(8));
        let steady: Vec<_> = run(7).into_iter().skip(6).collect();
        assert!(steady.windows(2).any(|w| w[0] != w[1]), "no jitter");
    }

    #[test]
    fn reset_restarts_schedule_not_search_clock() {
        let mut b = Backoff::new(3);
        for _ in 0..8 {
            b.next(s(0));
        }
        b.reset();
        assert_eq!(b.next(s(100)), Next::Wait(Duration::ZERO));
        assert!(within_20pct(
            wait(b.next(s(101))),
            Duration::from_millis(500)
        ));
        // The clock started at the first call (0 s), not at the reset.
        b.reset();
        assert_eq!(b.next(GIVE_UP_AFTER), Next::GiveUp);
    }

    #[test]
    fn gives_up_after_30_min() {
        let mut b = Backoff::new(9);
        let t0 = s(1_000);
        assert_eq!(b.next(t0), Next::Wait(Duration::ZERO));
        assert!(matches!(
            b.next(t0 + GIVE_UP_AFTER - Duration::from_millis(1)),
            Next::Wait(_)
        ));
        assert_eq!(b.next(t0 + GIVE_UP_AFTER), Next::GiveUp);
        assert_eq!(b.next(t0 + GIVE_UP_AFTER + s(5)), Next::GiveUp);
        assert_eq!(GIVE_UP_AFTER, s(1_800));
    }

    #[test]
    fn found_restarts_everything() {
        let mut b = Backoff::new(5);
        for i in 0..10 {
            b.next(s(i));
        }
        b.found();
        // A new search starting 40 min later begins at "now", with a fresh clock.
        let t = s(2_400);
        assert_eq!(b.next(t), Next::Wait(Duration::ZERO));
        assert!(within_20pct(wait(b.next(t)), Duration::from_millis(500)));
        assert!(matches!(b.next(t + s(29 * 60)), Next::Wait(_)));
        assert_eq!(b.next(t + GIVE_UP_AFTER), Next::GiveUp);
    }
}
