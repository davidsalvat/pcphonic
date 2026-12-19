//! The compressor (§5 step 8): feed-forward, log-domain peak detector, attack 5 ms,
//! release 80 ms, threshold -14 dBFS, ratio 2.5:1, soft knee 6 dB, make-up +4.5 dB, no lookahead.
//! The spec's -22 dBFS / +2 dB left -18 LUFS speech 7 dB short; make-up is "the knob" (§5,
//! "cost if wrong"). Controller ruling (Task 4 review): -14 dBFS / +4.5 dB gives the same
//! loudness as -22 / +8.5 with a quarter of the compression on normal speech, so 4 dB more
//! speech-to-floor in less-delay and denoiser-off. To be amended in §5 and DESIGN (Task 9).
//!
//! Per sample: the level `x_dB = 20 log10 |x|` goes through the soft-knee static curve, and the
//! resulting gain reduction goes through a smooth decoupled peak detector in the log domain
//! (Giannoulis, Massberg and Reiss, JAES 2012): a peak hold that releases with 80 ms, then a
//! 5 ms attack smoother. The hold keeps the reduction steady across the cycles of a tone, so
//! the static curve holds for sines too. The output is `x * 10^((make-up - GR) / 20)`.

use super::one_pole;
use super::{db_to_lin, lin_to_db};

const THRESHOLD_DB: f32 = -14.0;
const RATIO: f32 = 2.5;
const KNEE_DB: f32 = 6.0;
/// Make-up gain, dB (§5 step 8; the knob that sets the output loudness, §5 "cost if wrong").
pub const MAKEUP_DB: f32 = 4.5;
const ATTACK_S: f64 = 0.005;
const RELEASE_S: f64 = 0.080;
/// Reductions below this are snapped to exactly 0 dB.
const GR_FLOOR: f32 = 1e-6;

/// Gain reduction of the static curve for a level `x_db`, dB (>= 0).
pub(crate) fn static_gr(x_db: f32) -> f32 {
    let over = x_db - THRESHOLD_DB;
    let slope = 1.0 - 1.0 / RATIO;
    if 2.0 * over < -KNEE_DB {
        0.0
    } else if 2.0 * over > KNEE_DB {
        slope * over
    } else {
        let k = over + KNEE_DB / 2.0;
        slope * k * k / (2.0 * KNEE_DB)
    }
}

/// Feed-forward compressor. No allocation after [`Compressor::new`].
#[derive(Clone, Debug)]
pub struct Compressor {
    /// Peak hold of the reduction (instant rise, 80 ms release), dB.
    held: f32,
    /// Smoothed gain reduction (5 ms attack on `held`), dB.
    gr: f32,
    attack: f32,
    release: f32,
}

impl Default for Compressor {
    fn default() -> Self {
        Self::new()
    }
}

impl Compressor {
    pub fn new() -> Self {
        Self {
            held: 0.0,
            gr: 0.0,
            attack: one_pole(ATTACK_S) as f32,
            release: one_pole(RELEASE_S) as f32,
        }
    }

    /// Processes `buf` in place. Returns the largest gain reduction in it, dB (>= 0).
    /// Non-finite samples are treated as 0.
    pub fn process(&mut self, buf: &mut [f32]) -> f32 {
        let makeup = db_to_lin(MAKEUP_DB);
        let mut worst = 0.0f32;
        for s in buf.iter_mut() {
            let x = if s.is_finite() { *s } else { 0.0 };
            let target = static_gr(lin_to_db(x.abs()));
            self.held = target.max(self.held + self.release * (target - self.held));
            self.gr += self.attack * (self.held - self.gr);
            if self.held < GR_FLOOR && self.gr < GR_FLOOR {
                self.held = 0.0;
                self.gr = 0.0;
            }
            worst = worst.max(self.gr);
            let g = if self.gr == 0.0 {
                makeup
            } else {
                db_to_lin(MAKEUP_DB - self.gr)
            };
            *s = x * g;
        }
        worst
    }

    /// Clears the reduction.
    pub fn reset(&mut self) {
        self.held = 0.0;
        self.gr = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::{FRAME, RATE};

    fn sine(n: usize, peak_db: f32) -> Vec<f32> {
        let a = f64::from(db_to_lin(peak_db));
        (0..n)
            .map(|i| (a * (2.0 * std::f64::consts::PI * 1000.0 * i as f64 / RATE).sin()) as f32)
            .collect()
    }

    fn rms_db(x: &[f32]) -> f64 {
        let ms = x.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / x.len() as f64;
        10.0 * ms.log10()
    }

    #[test]
    fn static_curve_shape() {
        let t = THRESHOLD_DB;
        assert_eq!(static_gr(t - 18.0), 0.0);
        assert_eq!(static_gr(t - 3.0), 0.0);
        // Above the knee: 1 - 1/2.5 = 0.6 dB per dB over the threshold.
        assert!((static_gr(t + 12.0) - 7.2).abs() < 1e-5);
        // At the threshold, the knee gives (1 - 1/R) (W/2)^2 / (2W) = 0.45 dB.
        assert!((static_gr(t) - 0.45).abs() < 1e-5);
        // Continuous at both knee edges.
        assert!(static_gr(t - 2.999).abs() < 1e-3);
        assert!((static_gr(t + 2.999) - static_gr(t + 3.001)).abs() < 2e-3);
    }

    #[test]
    fn static_curve_matches_spec() {
        for in_db in [-40.0f32, THRESHOLD_DB, -2.0] {
            let mut c = Compressor::new();
            let mut x = sine(48_000, in_db);
            let orig = x.clone();
            for f in x.chunks_mut(FRAME) {
                c.process(f);
            }
            let tail = 24_000..48_000;
            let got = rms_db(&x[tail.clone()]) - rms_db(&orig[tail]);
            let want = f64::from(MAKEUP_DB - static_gr(in_db));
            assert!((got - want).abs() <= 0.3, "{in_db} dBFS: {got} vs {want}");
        }
        // Below the knee it is exactly the make-up gain.
        let mut c = Compressor::new();
        let mut x = [0.01f32; 480];
        c.process(&mut x);
        assert!(
            x.iter()
                .all(|&s| (s - 0.01 * db_to_lin(MAKEUP_DB)).abs() < 1e-7)
        );
    }

    /// Samples until the GR covers 63 % of the way from `from` to `to`.
    fn time_to_63(c: &mut Compressor, level: f32, from: f32, to: f32) -> usize {
        let goal = from + 0.632 * (to - from);
        for i in 0..48_000 {
            let mut b = [level];
            let gr = c.process(&mut b);
            if (to > from && gr >= goal) || (to < from && gr <= goal) {
                return i + 1;
            }
        }
        usize::MAX
    }

    #[test]
    fn attack_and_release_times() {
        // A constant-magnitude step from -40 to -10 dBFS and back.
        let (lo, hi) = (db_to_lin(-40.0), db_to_lin(-10.0));
        let mut c = Compressor::new();
        let mut warm = [lo; 4800];
        c.process(&mut warm);
        let att = time_to_63(&mut c, hi, 0.0, static_gr(-10.0)) as f64 / RATE * 1000.0;
        assert!((att - 5.0).abs() <= 1.0, "attack {att} ms");
        let mut settle = [hi; 48_000];
        c.process(&mut settle);
        let rel = time_to_63(&mut c, lo, static_gr(-10.0), 0.0) as f64 / RATE * 1000.0;
        assert!((rel - 80.0).abs() <= 10.0, "release {rel} ms");
    }

    #[test]
    fn reset_and_non_finite() {
        let mut c = Compressor::new();
        let mut x = [0.9f32; 4800];
        assert!(c.process(&mut x) > 5.0);
        c.reset();
        let mut y = [0.0f32; 1];
        assert_eq!(c.process(&mut y), 0.0);
        let mut bad = [f32::NAN, f32::INFINITY, -f32::INFINITY, 0.5];
        c.process(&mut bad);
        assert!(bad.iter().all(|s| s.is_finite()));
        let mut z = [0.5f32; 480];
        assert!(c.process(&mut z).is_finite());
        assert!(z.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn silence_returns_state_to_zero() {
        let mut c = Compressor::new();
        let mut x = [0.9f32; 4800];
        c.process(&mut x);
        let mut z = [0.0f32; 480];
        for _ in 0..600 {
            z.fill(0.0);
            c.process(&mut z);
        }
        assert_eq!((c.held, c.gr), (0.0, 0.0));
    }
}
