//! Clock drift estimation (parts per million) with a sliding-window least-squares fit.
//!
//! Feed it `(time, value)` points where `value` is something that grows linearly
//! with time when two clocks disagree: the clock offset between devices, or the
//! audio sample time minus wall time. The slope of the fit, times 1e6, is the drift in ppm.

use std::collections::VecDeque;

/// Sliding window of `(t_us, value_us)` points and their least-squares slope.
#[derive(Debug, Clone)]
pub struct DriftEstimator {
    window: usize,
    points: VecDeque<(i64, i64)>,
}

impl DriftEstimator {
    /// `window` is the maximum number of points kept (at least 1). Memory is allocated here only.
    pub fn new(window: usize) -> Self {
        let window = window.max(1);
        Self {
            window,
            points: VecDeque::with_capacity(window),
        }
    }

    /// Adds a point, dropping the oldest one when the window is full.
    pub fn push(&mut self, t_us: i64, value_us: i64) {
        if self.points.len() == self.window {
            self.points.pop_front();
        }
        self.points.push_back((t_us, value_us));
    }

    /// Drift in ppm (least-squares slope x 1e6).
    /// `None` with fewer than two points or when all points share the same time.
    pub fn ppm(&self) -> Option<f64> {
        let (t0, v0) = *self.points.front()?;
        let n = self.points.len() as f64;
        if self.points.len() < 2 {
            return None;
        }
        // Relative to the first point to avoid precision loss with large absolute values.
        let (mut sx, mut sy) = (0.0_f64, 0.0_f64);
        for &(t, v) in &self.points {
            sx += (t - t0) as f64;
            sy += (v - v0) as f64;
        }
        let (mx, my) = (sx / n, sy / n);
        let (mut sxx, mut sxy) = (0.0_f64, 0.0_f64);
        for &(t, v) in &self.points {
            let dx = (t - t0) as f64 - mx;
            sxx += dx * dx;
            sxy += dx * ((v - v0) as f64 - my);
        }
        if sxx == 0.0 {
            return None;
        }
        Some(sxy / sxx * 1e6)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tiny fixed-seed LCG so tests are deterministic without an RNG crate.
    struct Lcg(u64);
    impl Lcg {
        /// Uniform in [-1, 1).
        fn next(&mut self) -> f64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((self.0 >> 11) as f64 / (1u64 << 53) as f64) * 2.0 - 1.0
        }
    }

    #[test]
    fn none_with_fewer_than_two_points() {
        let mut d = DriftEstimator::new(10);
        assert_eq!(d.ppm(), None);
        d.push(0, 0);
        assert_eq!(d.ppm(), None);
        d.push(0, 5); // same time: zero span
        assert_eq!(d.ppm(), None);
    }

    #[test]
    fn constant_offset_is_zero_ppm() {
        let mut d = DriftEstimator::new(100);
        for i in 0..50 {
            d.push(i * 1_000_000, 12_345);
        }
        assert!(d.ppm().unwrap().abs() < 0.01);
    }

    #[test]
    fn recovers_50_ppm_with_noise() {
        let mut d = DriftEstimator::new(600);
        let mut rng = Lcg(42);
        for i in 0..600_i64 {
            let t = i * 1_000_000;
            let v = (50e-6 * t as f64 + rng.next() * 200.0) as i64;
            d.push(t, v);
        }
        let ppm = d.ppm().unwrap();
        assert!((ppm - 50.0).abs() < 2.0, "ppm = {ppm}");
    }

    #[test]
    fn window_forgets_old_points() {
        let mut d = DriftEstimator::new(20);
        for i in 0..20_i64 {
            d.push(i * 1_000_000, 0); // flat
        }
        assert!(d.ppm().unwrap().abs() < 0.01);
        for i in 20..40_i64 {
            d.push(i * 1_000_000, (i - 20) * 100); // 100 ppm
        }
        let ppm = d.ppm().unwrap();
        assert!((ppm - 100.0).abs() < 0.01, "ppm = {ppm}");
    }
}
