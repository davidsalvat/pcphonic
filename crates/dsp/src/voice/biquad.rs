//! Biquad filters: RBJ-cookbook coefficients at [`RATE`], the BS.1770 K-weighting pair and a
//! 4th-order Butterworth high-pass.
//!
//! Transposed direct form II. Coefficients are `f64`; the two state values are `f64` too (the
//! sample in and out stay `f32`), because low-frequency poles (the 38 Hz K-weighting high-pass,
//! the 80 Hz high-pass) sit close to the unit circle, where `f32` state turns rounding into
//! low-frequency noise. The cost is the same in scalar code on x86-64 and arm64.
//!
//! Coefficient changes can be ramped: [`Biquad::ramp_to`] interpolates the five coefficients
//! linearly, one step per sample. The stable region of `(a1, a2)` is a convex triangle, so a
//! linear path between two stable filters stays stable.

use super::RATE;
use std::f64::consts::PI;

/// Normalised biquad coefficients (`a0 = 1`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coeffs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

/// `(cos w0, sin w0)` for a corner at `f_hz`.
fn omega(f_hz: f64) -> (f64, f64) {
    let w0 = 2.0 * PI * f_hz / RATE;
    (w0.cos(), w0.sin())
}

impl Coeffs {
    /// Passes the signal unchanged.
    pub const IDENTITY: Coeffs = Coeffs {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    /// Divides every coefficient by `a0`.
    fn normalised(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Coeffs {
        Coeffs {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    /// 2nd-order high-pass with corner `f_hz` and quality `q`.
    pub fn highpass(f_hz: f64, q: f64) -> Coeffs {
        let (c, s) = omega(f_hz);
        let alpha = s / (2.0 * q);
        let b = (1.0 + c) / 2.0;
        Self::normalised(b, -(1.0 + c), b, 1.0 + alpha, -2.0 * c, 1.0 - alpha)
    }

    /// 2nd-order low-pass with corner `f_hz` and quality `q`.
    pub fn lowpass(f_hz: f64, q: f64) -> Coeffs {
        let (c, s) = omega(f_hz);
        let alpha = s / (2.0 * q);
        let b = (1.0 - c) / 2.0;
        Self::normalised(b, 1.0 - c, b, 1.0 + alpha, -2.0 * c, 1.0 - alpha)
    }

    /// Peaking EQ: `gain_db` at `f_hz`, bandwidth set by `q`.
    pub fn peaking(f_hz: f64, q: f64, gain_db: f64) -> Coeffs {
        let (c, s) = omega(f_hz);
        let a = 10f64.powf(gain_db / 40.0);
        let alpha = s / (2.0 * q);
        Self::normalised(
            1.0 + alpha * a,
            -2.0 * c,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * c,
            1.0 - alpha / a,
        )
    }

    /// `2 sqrt(A) alpha` of the cookbook shelves with slope S = 1, where
    /// `alpha = sin(w0)/2 * sqrt((A + 1/A)(1/S - 1) + 2) = sin(w0)/sqrt(2)`.
    fn shelf_k(a: f64, s: f64) -> f64 {
        2.0 * a.sqrt() * s * std::f64::consts::FRAC_1_SQRT_2
    }

    /// Low shelf: `gain_db` below `f_hz` (the mid-gain point), slope S = 1.
    pub fn low_shelf(f_hz: f64, gain_db: f64) -> Coeffs {
        let (c, s) = omega(f_hz);
        let a = 10f64.powf(gain_db / 40.0);
        let k = Self::shelf_k(a, s);
        Self::normalised(
            a * ((a + 1.0) - (a - 1.0) * c + k),
            2.0 * a * ((a - 1.0) - (a + 1.0) * c),
            a * ((a + 1.0) - (a - 1.0) * c - k),
            (a + 1.0) + (a - 1.0) * c + k,
            -2.0 * ((a - 1.0) + (a + 1.0) * c),
            (a + 1.0) + (a - 1.0) * c - k,
        )
    }

    /// High shelf: `gain_db` above `f_hz` (the mid-gain point), slope S = 1.
    pub fn high_shelf(f_hz: f64, gain_db: f64) -> Coeffs {
        let (c, s) = omega(f_hz);
        let a = 10f64.powf(gain_db / 40.0);
        let k = Self::shelf_k(a, s);
        Self::normalised(
            a * ((a + 1.0) + (a - 1.0) * c + k),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
            a * ((a + 1.0) + (a - 1.0) * c - k),
            (a + 1.0) - (a - 1.0) * c + k,
            2.0 * ((a - 1.0) - (a + 1.0) * c),
            (a + 1.0) - (a - 1.0) * c - k,
        )
    }
}

/// ITU-R BS.1770 K-weighting at 48 kHz, the published coefficients: `[pre-filter (high shelf),
/// RLB high-pass]`, applied in that order.
pub fn k_weighting() -> [Coeffs; 2] {
    [
        Coeffs {
            b0: 1.535_124_859_586_97,
            b1: -2.691_696_189_406_38,
            b2: 1.198_392_810_852_85,
            a1: -1.690_659_293_182_41,
            a2: 0.732_480_774_215_85,
        },
        Coeffs {
            b0: 1.0,
            b1: -2.0,
            b2: 1.0,
            a1: -1.990_047_454_833_98,
            a2: 0.990_072_250_366_21,
        },
    ]
}

/// One biquad section (transposed direct form II) with optional per-sample coefficient ramps.
#[derive(Clone, Debug)]
pub struct Biquad {
    cur: Coeffs,
    target: Coeffs,
    /// Per-sample increment of each coefficient while ramping.
    step: Coeffs,
    /// Samples left in the ramp; 0 when `cur == target`.
    remaining: u32,
    s1: f64,
    s2: f64,
}

impl Biquad {
    pub fn new(c: Coeffs) -> Self {
        Self {
            cur: c,
            target: c,
            step: Coeffs::IDENTITY,
            remaining: 0,
            s1: 0.0,
            s2: 0.0,
        }
    }

    /// Current coefficients (the ramp position while ramping).
    pub fn coeffs(&self) -> Coeffs {
        self.cur
    }

    /// Switches to `c` at once, cancelling any ramp. The state is kept.
    pub fn set(&mut self, c: Coeffs) {
        self.cur = c;
        self.target = c;
        self.remaining = 0;
    }

    /// Moves linearly from the current coefficients to `c` over `samples` samples; after the
    /// `samples`-th processed sample the coefficients equal `c` exactly. `0` is [`Biquad::set`].
    pub fn ramp_to(&mut self, c: Coeffs, samples: u32) {
        if samples == 0 {
            self.set(c);
            return;
        }
        let n = f64::from(samples);
        self.step = Coeffs {
            b0: (c.b0 - self.cur.b0) / n,
            b1: (c.b1 - self.cur.b1) / n,
            b2: (c.b2 - self.cur.b2) / n,
            a1: (c.a1 - self.cur.a1) / n,
            a2: (c.a2 - self.cur.a2) / n,
        };
        self.target = c;
        self.remaining = samples;
    }

    /// One ramp step; the last one lands exactly on the target.
    fn advance(&mut self) {
        self.remaining -= 1;
        if self.remaining == 0 {
            self.cur = self.target;
        } else {
            self.cur.b0 += self.step.b0;
            self.cur.b1 += self.step.b1;
            self.cur.b2 += self.step.b2;
            self.cur.a1 += self.step.a1;
            self.cur.a2 += self.step.a2;
        }
    }

    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let c = &self.cur;
        let x = f64::from(x);
        let y = c.b0 * x + self.s1;
        self.s1 = c.b1 * x - c.a1 * y + self.s2;
        self.s2 = c.b2 * x - c.a2 * y;
        // Flush decaying state to zero long before it turns subnormal (slow on x86) in silence.
        if self.s1.abs() < TINY && self.s2.abs() < TINY {
            self.s1 = 0.0;
            self.s2 = 0.0;
        }
        y as f32
    }

    /// Filters one sample (advancing the ramp first, if one is running).
    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        if self.remaining > 0 {
            self.advance();
        }
        self.tick(x)
    }

    /// Filters `buf` in place.
    pub fn process_block(&mut self, buf: &mut [f32]) {
        if self.remaining == 0 {
            for s in buf.iter_mut() {
                *s = self.tick(*s);
            }
        } else {
            for s in buf.iter_mut() {
                *s = self.process(*s);
            }
        }
    }

    /// Clears the filter state (the coefficients and any ramp are kept).
    pub fn reset(&mut self) {
        self.s1 = 0.0;
        self.s2 = 0.0;
    }
}

/// State below this (about -400 dBFS) is flushed to zero.
const TINY: f64 = 1e-20;

/// Q of the two sections of a 4th-order Butterworth filter.
const BUTTERWORTH4_Q: [f64; 2] = [0.5412, 1.3066];

/// 4th-order Butterworth high-pass: two 2nd-order high-passes at the same corner.
#[derive(Clone, Debug)]
pub struct Hpf4 {
    sections: [Biquad; 2],
}

impl Hpf4 {
    pub fn new(f_hz: f64) -> Self {
        Self {
            sections: BUTTERWORTH4_Q.map(|q| Biquad::new(Coeffs::highpass(f_hz, q))),
        }
    }

    /// Current coefficients of both sections.
    pub fn coeffs(&self) -> [Coeffs; 2] {
        [self.sections[0].coeffs(), self.sections[1].coeffs()]
    }

    /// Ramps the corner to `f_hz` over `samples` samples.
    pub fn ramp_to(&mut self, f_hz: f64, samples: u32) {
        for (s, q) in self.sections.iter_mut().zip(BUTTERWORTH4_Q) {
            s.ramp_to(Coeffs::highpass(f_hz, q), samples);
        }
    }

    /// Filters `buf` in place.
    pub fn process_block(&mut self, buf: &mut [f32]) {
        for s in &mut self.sections {
            s.process_block(buf);
        }
    }

    /// Clears the state of both sections.
    pub fn reset(&mut self) {
        for s in &mut self.sections {
            s.reset();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::RATE;
    use proptest::prelude::*;

    /// Steady-state gain of `Hpf4` for a sine, in dB.
    fn hpf_gain_db(f: f64) -> f64 {
        let mut hpf = Hpf4::new(80.0);
        let n = (RATE * 2.0) as usize;
        let mut buf: Vec<f32> = (0..n)
            .map(|i| (2.0 * std::f64::consts::PI * f * i as f64 / RATE).sin() as f32 * 0.5)
            .collect();
        hpf.process_block(&mut buf);
        let tail = &buf[n / 2..];
        let ms: f64 = tail.iter().map(|&y| f64::from(y).powi(2)).sum::<f64>() / tail.len() as f64;
        10.0 * (ms / 0.125).log10()
    }

    /// Analytic magnitude response of `c` at `f`, in dB.
    fn response_db(c: Coeffs, f: f64) -> f64 {
        let w = 2.0 * std::f64::consts::PI * f / RATE;
        let (c1, s1, c2, s2) = (w.cos(), w.sin(), (2.0 * w).cos(), (2.0 * w).sin());
        let nr = c.b0 + c.b1 * c1 + c.b2 * c2;
        let ni = -c.b1 * s1 - c.b2 * s2;
        let dr = 1.0 + c.a1 * c1 + c.a2 * c2;
        let di = -c.a1 * s1 - c.a2 * s2;
        10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di)).log10()
    }

    #[test]
    fn hpf_attenuates_hum_and_rumble() {
        let g50 = hpf_gain_db(50.0);
        let g20 = hpf_gain_db(20.0);
        let g1k = hpf_gain_db(1000.0);
        assert!(g50 <= -15.0, "50 Hz: {g50} dB");
        assert!(g20 <= -35.0, "20 Hz: {g20} dB");
        assert!(g1k.abs() <= 0.5, "1 kHz: {g1k} dB");
    }

    #[test]
    fn peaking_and_shelves_hit_their_gain() {
        for gain in [-12.0, -4.0, 3.0, 6.0] {
            let p = response_db(Coeffs::peaking(3000.0, 0.8, gain), 3000.0);
            assert!((p - gain).abs() <= 0.1, "peaking {gain}: {p}");
            let lo = response_db(Coeffs::low_shelf(200.0, gain), 5.0);
            assert!((lo - gain).abs() <= 0.1, "low shelf {gain}: {lo}");
            let hi = response_db(Coeffs::high_shelf(8000.0, gain), 23_500.0);
            assert!((hi - gain).abs() <= 0.1, "high shelf {gain}: {hi}");
        }
        // A simulated peaking filter agrees with the analytic response.
        let mut b = Biquad::new(Coeffs::peaking(1000.0, 1.0, 6.0));
        let n = RATE as usize;
        let mut buf: Vec<f32> = (0..n)
            .map(|i| (2.0 * std::f64::consts::PI * 1000.0 * i as f64 / RATE).sin() as f32 * 0.25)
            .collect();
        b.process_block(&mut buf);
        let tail = &buf[n / 2..];
        let ms: f64 = tail.iter().map(|&y| f64::from(y).powi(2)).sum::<f64>() / tail.len() as f64;
        let g = 10.0 * (ms / (0.25f64.powi(2) / 2.0)).log10();
        assert!((g - 6.0).abs() <= 0.1, "simulated peaking: {g}");
        // 0 dB is the identity.
        for f in [20.0, 200.0, 1000.0, 5000.0, 15_000.0] {
            for c in [
                Coeffs::peaking(1000.0, 1.0, 0.0),
                Coeffs::low_shelf(200.0, 0.0),
                Coeffs::high_shelf(8000.0, 0.0),
                Coeffs::IDENTITY,
            ] {
                let r = response_db(c, f);
                assert!(r.abs() <= 0.01, "{c:?} at {f} Hz: {r}");
            }
        }
    }

    #[test]
    fn lowpass_passes_low_and_cuts_high() {
        let c = Coeffs::lowpass(1000.0, std::f64::consts::FRAC_1_SQRT_2);
        assert!(response_db(c, 50.0).abs() < 0.01);
        assert!((response_db(c, 1000.0) + 3.01).abs() < 0.05);
        assert!(response_db(c, 10_000.0) < -35.0);
    }

    #[test]
    fn k_weighting_matches_bs1770_shape() {
        // Pre-filter: about +4 dB at high frequencies; RLB: high-pass near 38 Hz.
        let [pre, rlb] = k_weighting();
        let hi = response_db(pre, 10_000.0);
        assert!((hi - 4.0).abs() < 0.1, "pre-filter at 10 kHz: {hi}");
        assert!(response_db(pre, 100.0).abs() < 0.1);
        assert!(response_db(rlb, 1000.0).abs() < 0.05);
        assert!(response_db(rlb, 20.0) < -5.0);
    }

    #[test]
    fn ramp_reaches_target_exactly() {
        let from = Coeffs::peaking(300.0, 1.0, -3.0);
        let to = Coeffs::high_shelf(6000.0, 5.0);
        for samples in [1u32, 2, 7, 960] {
            let mut b = Biquad::new(from);
            b.ramp_to(to, samples);
            for _ in 0..samples - 1 {
                b.process(0.1);
                assert_ne!(b.coeffs(), to);
            }
            b.process(0.1);
            assert_eq!(b.coeffs(), to, "after {samples} samples");
            b.process(0.1);
            assert_eq!(b.coeffs(), to);
        }
        let mut b = Biquad::new(from);
        b.ramp_to(to, 0);
        assert_eq!(b.coeffs(), to);
        let mut h = Hpf4::new(80.0);
        h.ramp_to(100.0, 960);
        let mut buf = [0.0f32; 960];
        h.process_block(&mut buf);
        let target = Hpf4::new(100.0);
        assert_eq!(h.coeffs(), target.coeffs());
    }

    #[test]
    fn reset_clears_state() {
        let mut b = Biquad::new(Coeffs::lowpass(100.0, 0.7));
        let mut buf = [1.0f32; 100];
        b.process_block(&mut buf);
        b.reset();
        assert_eq!(b.process(0.0), 0.0);
        b.set(Coeffs::IDENTITY);
        assert_eq!(b.process(0.25), 0.25);
    }

    #[test]
    fn silence_flushes_state_to_zero() {
        // The slowest-decaying section in the crate (the 38 Hz K-weighting high-pass).
        let mut b = Biquad::new(k_weighting()[1]);
        let mut buf = [0.5f32; 480];
        b.process_block(&mut buf);
        let mut silence = [0.0f32; 480];
        for _ in 0..200 {
            silence.fill(0.0);
            b.process_block(&mut silence);
        }
        assert_eq!((b.s1, b.s2), (0.0, 0.0), "state never turns subnormal");
    }

    fn coeffs_strategy() -> impl Strategy<Value = Coeffs> {
        prop_oneof![
            (20.0f64..20_000.0, 0.3f64..8.0, -24.0f64..24.0)
                .prop_map(|(f, q, g)| Coeffs::peaking(f, q, g)),
            (20.0f64..20_000.0, -24.0f64..24.0).prop_map(|(f, g)| Coeffs::low_shelf(f, g)),
            (20.0f64..20_000.0, -24.0f64..24.0).prop_map(|(f, g)| Coeffs::high_shelf(f, g)),
            (20.0f64..20_000.0, 0.3f64..8.0).prop_map(|(f, q)| Coeffs::highpass(f, q)),
        ]
    }

    proptest! {
        #[test]
        fn ramp_stays_stable(
            from in coeffs_strategy(),
            to in coeffs_strategy(),
            samples in 1u32..=960,
            seed in any::<u64>(),
        ) {
            let mut rng = seed | 1;
            let mut noise = move || {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                // 24 random bits to [0, 1), centred to full scale [-1, 1).
                (rng >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0
            };
            let mut b = Biquad::new(from);
            for _ in 0..480 {
                b.process(noise());
            }
            b.ramp_to(to, samples);
            for _ in 0..(samples as usize + 960) {
                let y = b.process(noise());
                prop_assert!(y.is_finite() && y.abs() < 100.0, "y = {}", y);
            }
        }
    }
}
