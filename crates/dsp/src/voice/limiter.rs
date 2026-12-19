//! The look-ahead limiter (§5 step 10): the only stage that guarantees the -1.0 dBFS sample-peak
//! ceiling.
//!
//! Per sample the required gain is `r = min(1, ceiling / |x|)`. The output is the input delayed
//! by exactly [`LOOKAHEAD`] samples, times a gain that is never above the minimum `r` over the
//! window from the delayed sample to the newest one (a sliding minimum over a fixed monotonic
//! queue). A new lower minimum is reached by a linear ramp over [`LOOKAHEAD`] samples, before
//! the sample that needs it leaves the delay line; when the minimum rises again, the gain
//! recovers with a 50 ms one-pole. Non-finite input samples are treated as 0.

use super::one_pole;
use super::{db_to_lin, lin_to_db};

/// Look-ahead, samples (1 ms at 48 kHz); also the output delay.
pub const LOOKAHEAD: usize = 48;
/// Sample-peak ceiling, dBFS.
pub const CEILING_DB: f32 = -1.0;
const RELEASE_S: f64 = 0.050;
/// Capacity of the monotonic queue (a power of two above the window, `LOOKAHEAD + 1`).
const QUEUE: usize = 64;

/// Look-ahead limiter. No allocation after [`Limiter::new`].
#[derive(Clone, Debug)]
pub struct Limiter {
    ceiling: f32,
    delay: [f32; LOOKAHEAD],
    /// Next slot of `delay` (holds the sample written `LOOKAHEAD` samples ago).
    pos: usize,
    /// Monotonic queue of `(sample index, r)`, increasing in `r` from the front: its front is
    /// the minimum `r` of the window.
    q_at: [u64; QUEUE],
    q_r: [f32; QUEUE],
    q_head: usize,
    q_len: usize,
    /// Index of the next input sample.
    n: u64,
    /// Gain before the final per-sample bound, linear.
    gain: f32,
    /// Per-sample decrement of the running attack ramp (0 when none).
    slope: f32,
    release: f32,
}

impl Default for Limiter {
    fn default() -> Self {
        Self::new()
    }
}

impl Limiter {
    pub fn new() -> Self {
        Self {
            ceiling: db_to_lin(CEILING_DB),
            delay: [0.0; LOOKAHEAD],
            pos: 0,
            q_at: [0; QUEUE],
            q_r: [1.0; QUEUE],
            q_head: 0,
            q_len: 0,
            n: 0,
            gain: 1.0,
            slope: 0.0,
            release: one_pole(RELEASE_S) as f32,
        }
    }

    /// Gain that brings a sample of magnitude `a` to the ceiling (1 at or below it).
    #[inline]
    fn required(&self, a: f32) -> f32 {
        if a > self.ceiling {
            self.ceiling / a
        } else {
            1.0
        }
    }

    /// Adds `r` of sample `self.n` to the window and returns the window's minimum.
    #[inline]
    fn window_min(&mut self, r: f32) -> f32 {
        while self.q_len > 0 && self.q_r[(self.q_head + self.q_len - 1) % QUEUE] >= r {
            self.q_len -= 1;
        }
        let tail = (self.q_head + self.q_len) % QUEUE;
        self.q_at[tail] = self.n;
        self.q_r[tail] = r;
        self.q_len += 1;
        // The window is the delayed sample (`n - LOOKAHEAD`) up to the newest one.
        while self.q_at[self.q_head] + (LOOKAHEAD as u64) < self.n {
            self.q_head = (self.q_head + 1) % QUEUE;
            self.q_len -= 1;
        }
        self.q_r[self.q_head]
    }

    /// Processes `buf` in place (the output is delayed by [`LOOKAHEAD`] samples). Returns the
    /// largest gain reduction applied, dB (>= 0).
    pub fn process(&mut self, buf: &mut [f32]) -> f32 {
        let mut least = 1.0f32;
        for s in buf.iter_mut() {
            let x = if s.is_finite() { *s } else { 0.0 };
            let m = self.window_min(self.required(x.abs()));
            if m < self.gain {
                // Attack: a ramp steep enough to reach `m` within LOOKAHEAD samples, so every
                // pending requirement is met before its sample leaves the delay line.
                self.slope = self.slope.max((self.gain - m) / LOOKAHEAD as f32);
                self.gain = (self.gain - self.slope).max(m);
                if self.gain <= m {
                    self.slope = 0.0;
                }
            } else {
                // Release toward the window minimum, never above it.
                self.slope = 0.0;
                self.gain += self.release * (m - self.gain);
                if m - self.gain < 1e-6 {
                    self.gain = m;
                }
            }
            let d = self.delay[self.pos];
            self.delay[self.pos] = x;
            self.pos = (self.pos + 1) % LOOKAHEAD;
            // The ramp already meets the delayed sample's requirement; the bound guards against
            // rounding so the ceiling holds exactly.
            let g = self.gain.min(self.required(d.abs()));
            least = least.min(g);
            *s = d * g;
            self.n += 1;
        }
        -lin_to_db(least)
    }

    /// Clears the delay line, the window and the gain. `n`, `q_at` and `q_r` are left as they
    /// are: with `q_len = 0` no stale slot is reachable, and `n` only has to keep growing.
    pub fn reset(&mut self) {
        self.delay = [0.0; LOOKAHEAD];
        self.pos = 0;
        self.q_head = 0;
        self.q_len = 0;
        self.gain = 1.0;
        self.slope = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::{FRAME, RATE};
    use proptest::prelude::*;

    fn limit() -> f32 {
        db_to_lin(CEILING_DB + 0.05)
    }

    #[test]
    fn delay_is_exactly_48() {
        let mut l = Limiter::new();
        let mut x = [0.0f32; FRAME];
        x[0] = 0.5;
        x[100] = -0.25;
        let gr = l.process(&mut x);
        assert_eq!(gr, 0.0);
        let hits: Vec<(usize, f32)> = x
            .iter()
            .enumerate()
            .filter(|(_, s)| **s != 0.0)
            .map(|(i, s)| (i, *s))
            .collect();
        assert_eq!(hits, vec![(48, 0.5), (148, -0.25)]);
    }

    #[test]
    fn below_ceiling_is_transparent() {
        let mut l = Limiter::new();
        let a = db_to_lin(-20.0);
        let x: Vec<f32> = (0..48_000)
            .map(|i| a * (2.0 * std::f64::consts::PI * 1000.0 * i as f64 / RATE).sin() as f32)
            .collect();
        let mut y = x.clone();
        for f in y.chunks_mut(FRAME) {
            assert_eq!(l.process(f), 0.0);
        }
        assert!(y[..LOOKAHEAD].iter().all(|&s| s == 0.0));
        assert_eq!(&y[LOOKAHEAD..], &x[..x.len() - LOOKAHEAD]);
    }

    #[test]
    fn peak_is_limited_and_released() {
        let mut l = Limiter::new();
        let mut x = [0.0f32; 4 * FRAME];
        x[10..1500].iter_mut().for_each(|s| *s = 0.1);
        x[500] = 2.0;
        let gr = l.process(&mut x);
        assert!((gr - (lin_to_db(2.0) - CEILING_DB)).abs() < 0.01, "GR {gr}");
        assert!((x[548] - db_to_lin(CEILING_DB)).abs() < 1e-4, "{}", x[548]);
        // Linear attack: halfway down 24 samples before the peak.
        let mid = 0.1 * (1.0 + db_to_lin(CEILING_DB) / 2.0) / 2.0;
        assert!((x[524] - mid).abs() < 0.002, "{} vs {mid}", x[524]);
        // Release: back above 0.099 within ~5 time constants (250 ms).
        let mut more = [0.1f32; 12_000];
        l.process(&mut more);
        assert!(more[11_999] > 0.099);
    }

    #[test]
    fn reset_clears_the_delay_line() {
        let mut l = Limiter::new();
        let mut x = [5.0f32; FRAME];
        l.process(&mut x);
        l.reset();
        let mut z = [0.0f32; FRAME];
        assert_eq!(l.process(&mut z), 0.0);
        assert!(z.iter().all(|&s| s == 0.0));
    }

    fn signal() -> impl Strategy<Value = Vec<f32>> {
        let len = 1..4 * FRAME;
        prop_oneof![
            // Random values up to +-64.
            proptest::collection::vec(-64.0f32..64.0, len.clone()),
            // Full-scale square, any period and amplitude.
            (2usize..200, 0.5f32..64.0, len.clone()).prop_map(|(p, a, n)| {
                (0..n)
                    .map(|i| if (i / p) % 2 == 0 { a } else { -a })
                    .collect()
            }),
            // Impulse trains on silence or a quiet bed.
            (1usize..100, -64.0f32..64.0, 0.0f32..0.5, len.clone()).prop_map(|(p, a, bed, n)| {
                (0..n).map(|i| if i % p == 0 { a } else { bed }).collect()
            }),
            // DC steps.
            (-64.0f32..64.0, -64.0f32..64.0, len.clone(), 0usize..2000)
                .prop_map(|(a, b, n, at)| (0..n).map(|i| if i < at { a } else { b }).collect()),
            // Non-finite and extreme values mixed in.
            proptest::collection::vec(
                prop_oneof![
                    Just(f32::NAN),
                    Just(f32::INFINITY),
                    Just(f32::NEG_INFINITY),
                    Just(f32::MAX),
                    Just(f32::MIN_POSITIVE),
                    -64.0f32..64.0,
                ],
                len
            ),
        ]
    }

    proptest! {
        #[test]
        fn ceiling_holds(parts in proptest::collection::vec(signal(), 1..4)) {
            let mut l = Limiter::new();
            for mut x in parts {
                // Odd frame sizes too.
                for f in x.chunks_mut(173) {
                    let gr = l.process(f);
                    prop_assert!(gr.is_finite() && gr >= 0.0);
                    for &y in f.iter() {
                        prop_assert!(y.is_finite(), "y = {}", y);
                        prop_assert!(y.abs() <= limit(), "y = {}", y);
                    }
                }
            }
        }
    }
}
