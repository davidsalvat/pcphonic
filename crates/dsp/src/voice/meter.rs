//! Level meters: the input meter (peak, RMS, clips) and a K-weighted loudness meter.
//!
//! [`KMeter`] follows ITU-R BS.1770 for one channel: K-weighting, then mean squares of 100 ms
//! blocks kept in a fixed ring of 30 blocks. Momentary loudness is the last 4 blocks (400 ms),
//! short-term the last 30 (3 s). Until a window fills, the blocks seen so far are averaged.
//! No allocation after [`KMeter::new`], no locks, no logging.

use super::RATE;
use super::biquad::{Biquad, k_weighting};

/// A sample at or above this magnitude counts as clipped (the 16-bit value 32 700).
const CLIP: f32 = 32_700.0 / 32_768.0;
/// Samples per loudness block (100 ms).
const BLOCK: u32 = (RATE / 10.0) as u32;
/// Blocks in the ring: the 3 s short-term window.
const RING: usize = 30;
/// Blocks in the momentary window (400 ms).
const MOMENTARY: usize = 4;
/// Floor of the loudness values, in LUFS.
const LUFS_FLOOR: f32 = -120.0;

/// Pre-chain level of one frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct InputLevel {
    /// Largest magnitude, linear.
    pub peak: f32,
    /// Root mean square, linear.
    pub rms: f32,
    /// Samples at or above 32 700 / 32 768.
    pub clips: u32,
}

/// Peak, RMS and clip count of `x` (all zero for an empty slice).
pub fn input_level(x: &[f32]) -> InputLevel {
    if x.is_empty() {
        return InputLevel::default();
    }
    let mut peak = 0.0f32;
    let mut sum = 0.0f64;
    let mut clips = 0u32;
    for &s in x {
        let a = s.abs();
        peak = peak.max(a);
        sum += f64::from(s) * f64::from(s);
        clips += u32::from(a >= CLIP);
    }
    InputLevel {
        peak,
        rms: (sum / x.len() as f64).sqrt() as f32,
        clips,
    }
}

/// BS.1770 loudness of a mean square: `-0.691 + 10 log10(ms)`, floored at -120 LUFS.
fn lufs(ms: f64) -> f32 {
    if ms > 0.0 {
        ((-0.691 + 10.0 * ms.log10()) as f32).max(LUFS_FLOOR)
    } else {
        LUFS_FLOOR
    }
}

/// K-weighted loudness meter over 100 ms blocks.
#[derive(Clone, Debug)]
pub struct KMeter {
    filters: [Biquad; 2],
    /// Sum of squares of the block in progress.
    acc: f64,
    /// Samples in the block in progress.
    count: u32,
    /// Mean squares of the completed blocks.
    ring: [f64; RING],
    /// Next slot to write.
    head: usize,
    /// Completed blocks in the ring (at most `RING`).
    filled: usize,
}

impl Default for KMeter {
    fn default() -> Self {
        Self::new()
    }
}

impl KMeter {
    pub fn new() -> Self {
        Self {
            filters: k_weighting().map(Biquad::new),
            acc: 0.0,
            count: 0,
            ring: [0.0; RING],
            head: 0,
            filled: 0,
        }
    }

    /// Feeds samples. Returns the loudness of the last 100 ms block this call completed, if any.
    pub fn push(&mut self, x: &[f32]) -> Option<f32> {
        let mut done = None;
        for &s in x {
            let pre = self.filters[0].process(s);
            let y = self.filters[1].process(pre);
            self.acc += f64::from(y) * f64::from(y);
            self.count += 1;
            if self.count == BLOCK {
                let ms = self.acc / f64::from(BLOCK);
                self.ring[self.head] = ms;
                self.head = (self.head + 1) % RING;
                self.filled = (self.filled + 1).min(RING);
                self.acc = 0.0;
                self.count = 0;
                done = Some(lufs(ms));
            }
        }
        done
    }

    /// Loudness of the last `n` completed blocks (of all of them while fewer have completed).
    fn window(&self, n: usize) -> f32 {
        let n = n.min(self.filled);
        if n == 0 {
            return LUFS_FLOOR;
        }
        let sum: f64 = (1..=n)
            .map(|k| self.ring[(self.head + RING - k) % RING])
            .sum();
        lufs(sum / n as f64)
    }

    /// Momentary loudness (last 400 ms), in LUFS.
    pub fn momentary_lufs(&self) -> f32 {
        self.window(MOMENTARY)
    }

    /// Short-term loudness (last 3 s), in LUFS.
    pub fn short_term_lufs(&self) -> f32 {
        self.window(RING)
    }

    /// Forgets every block and the filter state.
    pub fn clear(&mut self) {
        for f in &mut self.filters {
            f.reset();
        }
        self.acc = 0.0;
        self.count = 0;
        self.ring = [0.0; RING];
        self.head = 0;
        self.filled = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::RATE;
    use ebur128::{EbuR128, Mode};

    #[test]
    fn input_level_counts_clips_at_32700() {
        let below = 32_699.0 / 32_768.0;
        let at = 32_700.0 / 32_768.0;
        let l = input_level(&[0.0, below, -below, at, -at, 1.0, -0.5]);
        assert_eq!(l.clips, 3);
        assert_eq!(l.peak, 1.0);
        let ms = (2.0 * below * below + 2.0 * at * at + 1.0 + 0.25) / 7.0;
        assert!((l.rms - ms.sqrt()).abs() < 1e-6);
        let empty = input_level(&[]);
        assert_eq!((empty.peak, empty.rms, empty.clips), (0.0, 0.0, 0));
    }

    /// Paul Kellet's economy pink-noise filter over xorshift white noise, scaled to `rms`.
    fn pink(n: usize, rms: f64) -> Vec<f32> {
        let mut rng: u64 = 0x9E37_79B9_7F4A_7C15;
        let (mut b0, mut b1, mut b2) = (0.0f64, 0.0f64, 0.0f64);
        let raw: Vec<f64> = (0..n)
            .map(|_| {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                let w = (rng >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0;
                b0 = 0.99765 * b0 + w * 0.0990460;
                b1 = 0.96300 * b1 + w * 0.2965164;
                b2 = 0.57000 * b2 + w * 1.0526913;
                b0 + b1 + b2 + w * 0.1848
            })
            .collect();
        let cur = (raw.iter().map(|x| x * x).sum::<f64>() / n as f64).sqrt();
        raw.iter().map(|x| (x * rms / cur) as f32).collect()
    }

    fn sine(n: usize, amp: f64) -> Vec<f32> {
        (0..n)
            .map(|i| (amp * (2.0 * std::f64::consts::PI * 1000.0 * i as f64 / RATE).sin()) as f32)
            .collect()
    }

    fn compare_with_ebur128(signal: &[f32]) {
        let mut ours = KMeter::new();
        let mut oracle = EbuR128::new(1, 48_000, Mode::M | Mode::S).expect("ebur128");
        for (i, chunk) in signal.chunks(4800).enumerate() {
            let block = ours.push(chunk);
            oracle.add_frames_f32(chunk).expect("frames");
            assert!(block.is_some(), "block {i} completes");
            if i >= 3 {
                let m = oracle.loudness_momentary().expect("m");
                let d = f64::from(ours.momentary_lufs()) - m;
                assert!(
                    d.abs() <= 0.5,
                    "momentary at block {i}: ours - ebur128 = {d}"
                );
            }
            if i >= 29 {
                let s = oracle.loudness_shortterm().expect("s");
                let d = f64::from(ours.short_term_lufs()) - s;
                assert!(
                    d.abs() <= 0.5,
                    "short-term at block {i}: ours - ebur128 = {d}"
                );
            }
        }
    }

    #[test]
    fn kmeter_matches_ebur128() {
        let n = 10 * 48_000;
        for dbfs in [-23.0f64, -40.0] {
            let lin = 10f64.powf(dbfs / 20.0);
            compare_with_ebur128(&pink(n, lin));
            compare_with_ebur128(&sine(n, lin));
        }
    }

    #[test]
    fn kmeter_blocks_span_pushes_and_clear_resets() {
        let mut m = KMeter::new();
        assert_eq!(m.momentary_lufs(), -120.0);
        let s = sine(4800, 0.1);
        assert!(m.push(&s[..1000]).is_none());
        let done = m
            .push(&s[1000..])
            .expect("block completes on the 4800th sample");
        assert!(done > -40.0 && done < -10.0, "{done}");
        m.clear();
        assert_eq!(m.momentary_lufs(), -120.0);
        assert_eq!(m.short_term_lufs(), -120.0);
        assert_eq!(m.push(&[0.0; 4800]), Some(-120.0));
    }
}
