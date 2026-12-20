//! Biquad filters: RBJ-cookbook coefficients at [`RATE`], the BS.1770 K-weighting pair and a
//! 4th-order Butterworth high-pass.
//!
//! Filters are described by their normalised direct-form [`Coeffs`] but run as trapezoidal
//! state-variable filters (see [`Biquad`]), which stay well behaved while the coefficients move.
//! Coefficients and state are `f64`; the sample in and out stay `f32`. The cost is about the
//! same as a direct form in scalar code on x86-64 and arm64.
//!
//! Coefficient changes can be ramped: [`Biquad::ramp_to`] moves the pole frequency and damping
//! geometrically and the zeros linearly, one step per sample.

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

/// A [`Coeffs`] filter in the parameters of the trapezoidal state-variable filter (Zavalishin's
/// topology-preserving SVF, in Simper's form): `g = tan(w0 / 2)` places the poles, `k = 1 / Q`
/// damps them, and the output mixes the input, band-pass and low-pass as
/// `m0 x + m1 band + m2 low`, which places the zeros. Every stable biquad has one: `g > 0` and
/// `k > 0` exactly when `(a1, a2)` is inside the stability triangle.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Svf {
    g: f64,
    k: f64,
    m0: f64,
    m1: f64,
    m2: f64,
}

impl Svf {
    /// The SVF denominator `(1 + g k + g^2) + 2 (g^2 - 1) z^-1 + (1 - g k + g^2) z^-2` is 4 at
    /// `z = -1` and `4 g^2` at `z = 1`; matching the normalised `c` there and at `z^0 - z^-2`
    /// gives every parameter in closed form.
    fn from_coeffs(c: Coeffs) -> Svf {
        let at_nyquist = 1.0 - c.a1 + c.a2;
        debug_assert!(
            at_nyquist > 0.0 && 1.0 + c.a1 + c.a2 > 0.0 && c.a2 < 1.0,
            "unstable biquad {c:?}"
        );
        let a0 = 4.0 / at_nyquist;
        let g = ((1.0 + c.a1 + c.a2) / at_nyquist).sqrt();
        let k = a0 * (1.0 - c.a2) / (2.0 * g);
        let m0 = a0 * (c.b0 - c.b1 + c.b2) / 4.0;
        let m2 = a0 * (c.b0 + c.b1 + c.b2) / (4.0 * g * g) - m0;
        let m1 = (a0 * (c.b0 - c.b2) - 2.0 * g * k * m0) / (2.0 * g);
        Svf { g, k, m0, m1, m2 }
    }

    /// The normalised direct-form coefficients of this filter.
    fn to_coeffs(self) -> Coeffs {
        let Svf { g, k, m0, m1, m2 } = self;
        let g2 = g * g;
        let a0 = 1.0 + g * k + g2;
        let d2 = 1.0 - g * k + g2;
        Coeffs::normalised(
            m0 * a0 + m1 * g + m2 * g2,
            2.0 * m0 * (g2 - 1.0) + 2.0 * m2 * g2,
            m0 * d2 - m1 * g + m2 * g2,
            a0,
            2.0 * (g2 - 1.0),
            d2,
        )
    }

    /// The three gains of the per-sample update.
    fn gains(self) -> [f64; 3] {
        let h1 = 1.0 / (1.0 + self.g * (self.g + self.k));
        let h2 = self.g * h1;
        [h1, h2, self.g * h2]
    }
}

/// One biquad section with optional per-sample coefficient ramps.
///
/// It runs as a trapezoidal state-variable filter, not in a direct form: both give the same
/// response for fixed coefficients, but a direct form whose coefficients move turns its state
/// into a large transient (a ramp from a resonant high-pass at 8 kHz to a 20 Hz high-pass threw
/// full-scale noise out at 100 times full scale, while every frozen filter on the way stayed
/// below 6). The SVF's two states are integrator outputs whose meaning does not depend on the
/// coefficients, so moving them is benign. State is `f64` (the sample in and out stay `f32`):
/// low-frequency poles (the 38 Hz K-weighting high-pass, the 80 Hz high-pass) sit close to the
/// unit circle, where `f32` state turns rounding into low-frequency noise.
#[derive(Clone, Debug)]
pub struct Biquad {
    /// The coefficients given last (the ramp's end while ramping).
    target_coeffs: Coeffs,
    cur: Svf,
    target: Svf,
    /// `[h1, h2, h3]` of `cur`.
    h: [f64; 3],
    /// Per-sample factors of `g` and `k` and increments of `m0..m2` while ramping.
    g_ratio: f64,
    k_ratio: f64,
    dm: [f64; 3],
    /// Samples left in the ramp; 0 when `cur == target`.
    remaining: u32,
    /// Trapezoidal integrator states (band-pass and low-pass).
    ic1: f64,
    ic2: f64,
}

impl Biquad {
    /// `c` must be stable (every constructor of [`Coeffs`] gives a stable filter).
    pub fn new(c: Coeffs) -> Self {
        let svf = Svf::from_coeffs(c);
        Self {
            target_coeffs: c,
            cur: svf,
            target: svf,
            h: svf.gains(),
            g_ratio: 1.0,
            k_ratio: 1.0,
            dm: [0.0; 3],
            remaining: 0,
            ic1: 0.0,
            ic2: 0.0,
        }
    }

    /// Current coefficients (the ramp position while ramping).
    pub fn coeffs(&self) -> Coeffs {
        if self.remaining == 0 {
            self.target_coeffs
        } else {
            self.cur.to_coeffs()
        }
    }

    /// Switches to `c` at once, cancelling any ramp. The state is kept.
    pub fn set(&mut self, c: Coeffs) {
        let svf = Svf::from_coeffs(c);
        self.target_coeffs = c;
        self.cur = svf;
        self.target = svf;
        self.h = svf.gains();
        self.remaining = 0;
    }

    /// Moves from the current coefficients to `c` over `samples` samples; after the
    /// `samples`-th processed sample the coefficients equal `c` exactly. `0` is [`Biquad::set`].
    ///
    /// The pole frequency (`g`) and damping (`k`) move geometrically, so the sweep is even on a
    /// log-frequency scale and both stay positive (every filter on the way is stable); the
    /// output mix moves linearly.
    pub fn ramp_to(&mut self, c: Coeffs, samples: u32) {
        if samples == 0 {
            self.set(c);
            return;
        }
        let to = Svf::from_coeffs(c);
        let n = f64::from(samples);
        self.g_ratio = (to.g / self.cur.g).powf(1.0 / n);
        self.k_ratio = (to.k / self.cur.k).powf(1.0 / n);
        self.dm = [
            (to.m0 - self.cur.m0) / n,
            (to.m1 - self.cur.m1) / n,
            (to.m2 - self.cur.m2) / n,
        ];
        self.target_coeffs = c;
        self.target = to;
        self.remaining = samples;
    }

    /// One ramp step; the last one lands exactly on the target.
    fn advance(&mut self) {
        self.remaining -= 1;
        if self.remaining == 0 {
            self.cur = self.target;
        } else {
            self.cur.g *= self.g_ratio;
            self.cur.k *= self.k_ratio;
            self.cur.m0 += self.dm[0];
            self.cur.m1 += self.dm[1];
            self.cur.m2 += self.dm[2];
        }
        self.h = self.cur.gains();
    }

    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let x = f64::from(x);
        let [h1, h2, h3] = self.h;
        let v3 = x - self.ic2;
        let band = h1 * self.ic1 + h2 * v3;
        let low = self.ic2 + h2 * self.ic1 + h3 * v3;
        self.ic1 = 2.0 * band - self.ic1;
        self.ic2 = 2.0 * low - self.ic2;
        // Flush decaying state to zero long before it turns subnormal (slow on x86) in silence.
        if self.ic1.abs() < TINY && self.ic2.abs() < TINY {
            self.ic1 = 0.0;
            self.ic2 = 0.0;
        }
        let p = &self.cur;
        (p.m0 * x + p.m1 * band + p.m2 * low) as f32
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
        self.ic1 = 0.0;
        self.ic2 = 0.0;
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
        assert_eq!((b.ic1, b.ic2), (0.0, 0.0), "state never turns subnormal");
    }

    /// Reference transposed direct form II with fixed coefficients.
    fn direct_form(c: Coeffs, x: &[f32]) -> Vec<f64> {
        let (mut s1, mut s2) = (0.0, 0.0);
        x.iter()
            .map(|&x| {
                let x = f64::from(x);
                let y = c.b0 * x + s1;
                s1 = c.b1 * x - c.a1 * y + s2;
                s2 = c.b2 * x - c.a2 * y;
                y
            })
            .collect()
    }

    /// Full-scale white noise, deterministic for a seed.
    fn noise(seed: u64) -> impl FnMut() -> f32 {
        let mut rng = seed | 1;
        move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            // 24 random bits to [0, 1), centred to full scale [-1, 1).
            (rng >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0
        }
    }

    /// Peak output while ramping from `from` to `to` over `samples` samples (after 10 ms of
    /// `from`), and for 20 ms after the ramp, with full-scale noise in.
    fn ramp_peak(from: Coeffs, to: Coeffs, samples: u32, seed: u64) -> f32 {
        let mut noise = noise(seed);
        let mut b = Biquad::new(from);
        for _ in 0..480 {
            b.process(noise());
        }
        b.ramp_to(to, samples);
        let mut peak = 0.0f32;
        for _ in 0..(samples as usize + 960) {
            let y = b.process(noise());
            if !y.is_finite() {
                return f32::INFINITY;
            }
            peak = peak.max(y.abs());
        }
        peak
    }

    #[test]
    fn state_variable_form_matches_direct_form() {
        let filters = [
            Coeffs::IDENTITY,
            Coeffs::highpass(80.0, 0.5412),
            Coeffs::highpass(15_000.0, 8.0),
            Coeffs::lowpass(1000.0, std::f64::consts::FRAC_1_SQRT_2),
            Coeffs::peaking(3000.0, 0.8, -12.0),
            Coeffs::peaking(25.0, 8.0, 24.0),
            Coeffs::low_shelf(20.0, 24.0),
            Coeffs::high_shelf(19_000.0, -24.0),
            k_weighting()[0],
            k_weighting()[1],
            // All-pole resonator (no zeros), like the synthetic voice's formants.
            Coeffs {
                b0: 0.05,
                b1: 0.0,
                b2: 0.0,
                a1: -1.8,
                a2: 0.85,
            },
        ];
        let mut src = noise(7);
        let x: Vec<f32> = (0..4800).map(|_| src()).collect();
        for c in filters {
            let back = Svf::from_coeffs(c).to_coeffs();
            for (a, b) in [
                (c.b0, back.b0),
                (c.b1, back.b1),
                (c.b2, back.b2),
                (c.a1, back.a1),
                (c.a2, back.a2),
            ] {
                assert!((a - b).abs() <= 1e-9, "{c:?} round-trips to {back:?}");
            }
            let want = direct_form(c, &x);
            let mut b = Biquad::new(c);
            for (i, (&x, w)) in x.iter().zip(want).enumerate() {
                let y = f64::from(b.process(x));
                assert!(
                    (y - w).abs() <= 1e-5 * w.abs().max(1.0),
                    "{c:?} sample {i}: {y} vs {w}"
                );
            }
        }
    }

    /// CI failure (Linux, run 50543381486): a ramp from a resonant 8.5 kHz high-pass to a
    /// 20 Hz high-pass. The old direct-form ramp threw full-scale noise out at -100 (and above
    /// 160 for other noise), while no frozen filter on the way passes 6. The same case is in
    /// `proptest-regressions/voice/biquad.txt`.
    #[test]
    fn ramp_into_a_low_high_pass_has_no_transient() {
        let from = Coeffs {
            b0: 0.682_150_728_138_779_9,
            b1: -1.364_301_456_277_559_7,
            b2: 0.682_150_728_138_779_9,
            a1: -0.846_246_415_389_854_5,
            a2: 0.882_356_497_165_264_9,
        };
        let to = Coeffs {
            b0: 0.998_827_246_769_158_1,
            b1: -1.997_654_493_538_316_3,
            b2: 0.998_827_246_769_158_1,
            a1: -1.997_651_070_607_395_6,
            a2: 0.997_657_916_469_237,
        };
        let peak = ramp_peak(from, to, 660, 567_619_177_728_453_912);
        assert!(peak < 8.0, "peak {peak}");
        for seed in 0..200u64 {
            let peak = ramp_peak(from, to, 660, seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            assert!(peak < 8.0, "seed {seed}: peak {peak}");
        }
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

    // Bounds, measured on 200 000 cases of these strategies: the loudest frozen filter (a
    // +24 dB shelf) turns full-scale noise into peaks of about 26. Ramps of 10 ms or more (the
    // voice chain's profile ramps are 20 ms) stayed below 25; shorter ones are close to a jump,
    // which hands one filter's state to another, and reached 51. The old direct-form ramp went
    // past 32 in 0.7 % of the cases, up to 956.
    proptest! {
        #[test]
        fn ramp_stays_stable(
            from in coeffs_strategy(),
            to in coeffs_strategy(),
            samples in 1u32..=960,
            seed in any::<u64>(),
        ) {
            let peak = ramp_peak(from, to, samples, seed);
            prop_assert!(peak < 100.0, "peak {}", peak);
        }

        #[test]
        fn profile_ramps_stay_near_their_filters(
            from in coeffs_strategy(),
            to in coeffs_strategy(),
            samples in 480u32..=960,
            seed in any::<u64>(),
        ) {
            let peak = ramp_peak(from, to, samples, seed);
            prop_assert!(peak < 32.0, "peak {}", peak);
        }
    }
}
