//! The de-esser (§5 step 7): a dynamic high band driven by the ratio of sibilance-band energy
//! to full-band energy, so it reacts to "s" sounds whatever the overall level.
//!
//! Detector: band = 2nd-order high-pass at 5 kHz followed by a 2nd-order low-pass at 10 kHz.
//! Mean-square envelopes of the band and of the full signal (attack 1 ms, release 60 ms) give
//! `R = E_band / E_full`. With `T = -6 dB` and a gate (band level >= -45 dBFS), the reduction is
//! `GR = clamp(2 (R_dB - T), 0, max)`, smoothed with attack 1 ms / release 60 ms. It is applied
//! as `y = x + (g - 1) HP5k(x)` with `g = 10^(-GR/20)`. No lookahead.
//!
//! `HP5k` in the gain path is the complement of a 2nd-order Butterworth low-pass at 5 kHz,
//! `HP5k(x) = x - LP5k(x)`, so `y = LP5k(x) + g (x - LP5k(x))`: exactly `x` when `g = 1`, and a
//! real cut of about GR above 7 kHz. With the detector's 2nd-order high-pass in that place, its
//! phase shift (about 60 degrees an octave above the corner) leaves the band only ~1.5 dB lower
//! at 8 dB of GR.
//!
//! The gate reads a fast (1 ms attack and release) mean square of the band, not `E_band`: when
//! a sibilant ends in silence, both 60 ms envelopes decay together and their ratio stays at the
//! sibilant's, so a gate on `E_band` would hold the reduction for ~0.4 s (until `E_band` fell
//! 30 dB) and cut the start of the next word. The fast gate closes within a few ms of silence
//! and the reduction then releases with its 60 ms.

use super::biquad::{Biquad, Coeffs};
use super::{follow, one_pole};
use std::f64::consts::FRAC_1_SQRT_2;

/// Band edges, Hz.
const BAND_LO_HZ: f64 = 5_000.0;
const BAND_HI_HZ: f64 = 10_000.0;
/// Time constants, seconds.
const ATTACK_S: f64 = 0.001;
const RELEASE_S: f64 = 0.060;
/// Ratio threshold, dB.
const THRESHOLD_DB: f32 = -6.0;
/// GR per dB of ratio above the threshold.
const SLOPE: f32 = 2.0;
/// Band energy gate, dBFS (mean square).
const GATE_DB: f64 = -45.0;

/// Ratio-detecting de-esser. No allocation after [`DeEsser::new`].
#[derive(Clone, Debug)]
pub struct DeEsser {
    /// Detector band: high-pass at 5 kHz, then low-pass at 10 kHz.
    hp: Biquad,
    lp: Biquad,
    /// Gain path: low-pass at 5 kHz whose complement is the high band.
    split: Biquad,
    max_db: f32,
    e_band: f64,
    e_full: f64,
    /// Smoothed gain reduction, dB.
    gr: f64,
    attack: f64,
    release: f64,
    /// Fast mean square of the band, for the gate.
    e_gate: f64,
    gate: f64,
}

impl DeEsser {
    /// A de-esser whose reduction never exceeds `max_db` (clamped to at least 0).
    pub fn new(max_db: f32) -> Self {
        let q = FRAC_1_SQRT_2;
        Self {
            hp: Biquad::new(Coeffs::highpass(BAND_LO_HZ, q)),
            lp: Biquad::new(Coeffs::lowpass(BAND_HI_HZ, q)),
            split: Biquad::new(Coeffs::lowpass(BAND_LO_HZ, q)),
            max_db: sanitize(max_db),
            e_band: 0.0,
            e_full: 0.0,
            gr: 0.0,
            attack: one_pole(ATTACK_S),
            release: one_pole(RELEASE_S),
            e_gate: 0.0,
            gate: 10f64.powf(GATE_DB / 10.0),
        }
    }

    /// Changes the largest reduction, dB.
    pub fn set_max_db(&mut self, max_db: f32) {
        self.max_db = sanitize(max_db);
    }

    /// Processes `buf` in place. Returns the largest gain reduction in it, dB (>= 0).
    pub fn process(&mut self, buf: &mut [f32]) -> f32 {
        let mut worst = 0.0f64;
        let max = f64::from(self.max_db);
        for s in buf.iter_mut() {
            let x = if s.is_finite() { *s } else { 0.0 };
            let hp = self.hp.process(x);
            let band = self.lp.process(hp);
            let high = f64::from(x) - f64::from(self.split.process(x));
            self.e_band = follow(
                self.e_band,
                f64::from(band).powi(2),
                self.attack,
                self.release,
            );
            self.e_full = follow(self.e_full, f64::from(x).powi(2), self.attack, self.release);
            self.e_gate = follow(
                self.e_gate,
                f64::from(band).powi(2),
                self.attack,
                self.attack,
            );
            let target = if self.e_gate >= self.gate && self.e_full > 0.0 {
                let r_db = 10.0 * (self.e_band / self.e_full).log10();
                (f64::from(SLOPE) * (r_db - f64::from(THRESHOLD_DB))).clamp(0.0, max)
            } else {
                0.0
            };
            self.gr = follow(self.gr, target, self.attack, self.release);
            // Below the floor of any audible change: snap to exactly no reduction.
            if self.gr < 1e-6 {
                self.gr = 0.0;
            }
            worst = worst.max(self.gr);
            *s = if self.gr == 0.0 {
                x
            } else {
                let g = 10f64.powf(-self.gr / 20.0);
                (f64::from(x) + (g - 1.0) * high) as f32
            };
        }
        worst as f32
    }

    /// Clears the filters, envelopes and reduction.
    pub fn reset(&mut self) {
        self.hp.reset();
        self.lp.reset();
        self.split.reset();
        self.e_band = 0.0;
        self.e_full = 0.0;
        self.e_gate = 0.0;
        self.gr = 0.0;
    }
}

/// A non-finite or negative maximum is 0 (no reduction).
fn sanitize(max_db: f32) -> f32 {
    if max_db.is_finite() {
        max_db.max(0.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::{FRAME, RATE};

    /// White noise band-limited to 5–10 kHz (4th-order edges), scaled to RMS `rms`.
    fn sibilant(n: usize, rms: f64) -> Vec<f32> {
        let mut rng: u64 = 0x9E37_79B9_7F4A_7C15;
        let q = [0.5412, 1.3066];
        let mut f: Vec<Biquad> = q
            .iter()
            .map(|&q| Biquad::new(Coeffs::highpass(5_500.0, q)))
            .chain(q.iter().map(|&q| Biquad::new(Coeffs::lowpass(9_500.0, q))))
            .collect();
        let raw: Vec<f32> = (0..n + 4800)
            .map(|_| {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                let mut x = (rng >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0;
                for b in &mut f {
                    x = b.process(x);
                }
                x
            })
            .skip(4800)
            .collect();
        let cur = (raw.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / n as f64).sqrt();
        raw.iter()
            .map(|&x| (f64::from(x) * rms / cur) as f32)
            .collect()
    }

    fn db(x: f64) -> f64 {
        10f64.powf(x / 20.0)
    }

    /// Runs `x` through `d` one sample at a time; returns the GR after each sample.
    fn gr_trace(d: &mut DeEsser, x: &[f32]) -> Vec<f32> {
        x.iter()
            .map(|&s| {
                let mut b = [s];
                d.process(&mut b)
            })
            .collect()
    }

    /// 200 Hz sawtooth-like voiced sound: harmonics with 1/k amplitude up to 20 kHz.
    fn voiced(n: usize, scale: f64) -> Vec<f32> {
        (0..n)
            .map(|i| {
                let t = i as f64 / RATE;
                ((1..=100)
                    .map(|k| (2.0 * std::f64::consts::PI * 200.0 * k as f64 * t).sin() / k as f64)
                    .sum::<f64>()
                    * scale) as f32
            })
            .collect()
    }

    #[test]
    fn full_reduction_when_band_dominates() {
        let mut d = DeEsser::new(8.0);
        let x = sibilant(4800, db(-12.0));
        let gr = gr_trace(&mut d, &x);
        // Spec §7: at least 6 dB within 3 ms of the onset (8 dB itself cannot be reached that
        // soon: the 1 ms attack on the clamped reduction gives at most 8 (1 - e^-3) = 7.6 dB).
        let at_3ms = gr[(0.003 * RATE) as usize - 1];
        assert!(at_3ms >= 6.0, "GR at 3 ms: {at_3ms}");
        // ...near the full 8 dB shortly after, never more.
        let at_10ms = gr[(0.010 * RATE) as usize];
        assert!(at_10ms >= 7.5, "GR at 10 ms: {at_10ms}");
        assert!(gr.iter().all(|&g| g <= 8.0 + 1e-4));
        // The band is cut by about that much at the output.
        let mut d = DeEsser::new(8.0);
        let mut y = sibilant(9600, db(-12.0));
        let x = y.clone();
        for f in y.chunks_mut(FRAME) {
            d.process(f);
        }
        let tail = 4800..9600;
        let ex: f64 = x[tail.clone()].iter().map(|&s| f64::from(s).powi(2)).sum();
        let ey: f64 = y[tail].iter().map(|&s| f64::from(s).powi(2)).sum();
        let cut = 10.0 * (ex / ey).log10();
        assert!((6.0..=10.5).contains(&cut), "band cut {cut} dB");
    }

    #[test]
    fn releases_when_voice_follows_the_burst() {
        let mut d = DeEsser::new(8.0);
        let burst = (0.120 * RATE) as usize;
        let mut x = sibilant(burst, db(-12.0));
        x.extend(voiced(24_000, 0.25));
        let gr = gr_trace(&mut d, &x);
        let back = gr[burst..]
            .iter()
            .position(|&g| g <= 0.5)
            .expect("releases");
        let ms = back as f64 / RATE * 1000.0;
        // The 60 ms release from 8 dB to 0.5 dB alone takes 60 ln 16 = 166 ms.
        assert!(ms <= 250.0, "back to 0.5 dB after {ms} ms");
    }

    /// A sibilant that ends a word: the band and full envelopes then decay together, so their
    /// ratio stays at the burst's. The reduction must still let go (ruling: <= 0.5 dB within
    /// 300 ms), not hold until the next word.
    #[test]
    fn releases_when_silence_follows_the_burst() {
        let mut d = DeEsser::new(8.0);
        let burst = (0.120 * RATE) as usize;
        let mut x = sibilant(burst, db(-12.0));
        x.extend(std::iter::repeat_n(0.0, 24_000));
        let gr = gr_trace(&mut d, &x);
        assert!(
            gr[burst - 1] >= 7.5,
            "GR during the burst {}",
            gr[burst - 1]
        );
        let back = gr[burst..]
            .iter()
            .position(|&g| g <= 0.5)
            .expect("releases");
        let ms = back as f64 / RATE * 1000.0;
        assert!(ms <= 250.0, "back to 0.5 dB after {ms} ms");
    }

    #[test]
    fn voiced_band_ratio_gives_no_reduction() {
        let mut x = voiced(48_000, 0.25);
        let mut d = DeEsser::new(8.0);
        let mut worst = 0.0f32;
        for f in x.chunks_mut(FRAME) {
            worst = worst.max(d.process(f));
        }
        assert!(worst <= 0.5, "GR {worst}");
    }

    #[test]
    fn quiet_sibilant_below_gate_untouched() {
        let mut d = DeEsser::new(8.0);
        let mut x = sibilant(48_000, db(-50.0));
        let orig = x.clone();
        let mut worst = 0.0f32;
        for f in x.chunks_mut(FRAME) {
            worst = worst.max(d.process(f));
        }
        assert_eq!(worst, 0.0);
        // g = 1 exactly, so y = x + 0 * HP(x) = x.
        assert_eq!(x, orig);
    }

    #[test]
    fn max_and_reset_and_non_finite() {
        let mut d = DeEsser::new(4.0);
        let gr = gr_trace(&mut d, &sibilant(4800, db(-12.0)));
        assert!(gr.iter().all(|&g| g <= 4.0 + 1e-4));
        assert!(gr[4799] >= 3.9);
        d.reset();
        let mut z = [0.0f32; 8];
        assert_eq!(d.process(&mut z), 0.0);
        let mut bad = [f32::NAN, f32::INFINITY, -f32::INFINITY, 0.5];
        d.process(&mut bad);
        assert!(bad.iter().all(|s| s.is_finite()));
        let mut after = sibilant(480, db(-12.0));
        let g = d.process(&mut after);
        assert!(g.is_finite() && after.iter().all(|s| s.is_finite()));
        // A max of 0 (or a non-finite one) never reduces.
        d.reset();
        d.set_max_db(f32::NAN);
        let mut x = sibilant(4800, db(-12.0));
        assert_eq!(d.process(&mut x), 0.0);
    }

    #[test]
    fn silence_flushes_envelopes_to_zero() {
        let mut d = DeEsser::new(8.0);
        let mut x = sibilant(4800, db(-12.0));
        d.process(&mut x);
        // 60 s of digital silence: past the ~42 s where an unflushed envelope turns subnormal.
        let mut z = [0.0f32; FRAME];
        for _ in 0..6000 {
            z.fill(0.0);
            d.process(&mut z);
        }
        assert_eq!((d.e_band, d.e_full, d.e_gate, d.gr), (0.0, 0.0, 0.0, 0.0));
    }
}
