//! Offline chirp generation and detection for acoustic latency measurements (allocation is fine here).

use std::f64::consts::PI;

/// Linear sweep from `f0_hz` to `f1_hz`, Hann-windowed, amplitude 1.
pub fn chirp(sample_rate: u32, f0_hz: f32, f1_hz: f32, duration_ms: u32) -> Vec<f32> {
    let sr = f64::from(sample_rate);
    let n = (sr * f64::from(duration_ms) / 1000.0).round() as usize;
    if n == 0 {
        return Vec::new();
    }
    let dur = n as f64 / sr;
    let (f0, f1) = (f64::from(f0_hz), f64::from(f1_hz));
    (0..n)
        .map(|i| {
            let t = i as f64 / sr;
            let phase = 2.0 * PI * (f0 * t + (f1 - f0) / (2.0 * dur) * t * t);
            let hann = 0.5 - 0.5 * (2.0 * PI * i as f64 / (n as f64 - 1.0).max(1.0)).cos();
            (phase.sin() * hann) as f32
        })
        .collect()
}

/// Index in `recording` where `reference` starts: the peak of the normalized cross-correlation,
/// if it reaches `threshold` (1.0 = perfect match, ignoring gain and polarity).
pub fn detect(reference: &[f32], recording: &[f32], threshold: f32) -> Option<usize> {
    let m = reference.len();
    if m == 0 || recording.len() < m {
        return None;
    }
    let ref_energy: f64 = reference.iter().map(|&x| f64::from(x).powi(2)).sum();
    if ref_energy == 0.0 {
        return None;
    }
    // Prefix sums of squares give each window's energy in O(1).
    let mut prefix = Vec::with_capacity(recording.len() + 1);
    prefix.push(0.0f64);
    for &x in recording {
        prefix.push(prefix[prefix.len() - 1] + f64::from(x).powi(2));
    }
    let mut best: Option<(usize, f64)> = None;
    for start in 0..=recording.len() - m {
        let window_energy = prefix[start + m] - prefix[start];
        if window_energy <= 0.0 {
            continue;
        }
        let dot: f64 = reference
            .iter()
            .zip(&recording[start..start + m])
            .map(|(&a, &b)| f64::from(a) * f64::from(b))
            .sum();
        let ncc = (dot / (ref_energy * window_energy).sqrt()).abs();
        if best.is_none_or(|(_, b)| ncc > b) {
            best = Some((start, ncc));
        }
    }
    best.filter(|&(_, v)| v >= f64::from(threshold))
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic roughly Gaussian noise with unit variance (sum of 12 uniforms).
    fn noise(len: usize, seed: u64) -> Vec<f32> {
        let mut s = seed;
        let mut next = || {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (s >> 11) as f64 / (1u64 << 53) as f64
        };
        (0..len)
            .map(|_| ((0..12).map(|_| next()).sum::<f64>() - 6.0) as f32)
            .collect()
    }

    #[test]
    fn chirp_detected_at_known_delay() {
        let c = chirp(48_000, 1_000.0, 8_000.0, 50);
        let power = c.iter().map(|x| x * x).sum::<f32>() / c.len() as f32;
        // -10 dB SNR: noise power is ten times the chirp's average power.
        let gain = (power * 10.0).sqrt();
        let mut rec: Vec<f32> = noise(96_000, 7).iter().map(|n| n * gain).collect();
        for (i, s) in c.iter().enumerate() {
            rec[12_345 + i] += s;
        }
        let at = detect(&c, &rec, 0.15).expect("chirp found");
        assert!(at.abs_diff(12_345) <= 1, "found at {at}");
    }

    #[test]
    fn inverted_chirp_detected() {
        let c = chirp(48_000, 1_000.0, 8_000.0, 50);
        let mut rec = vec![0.0f32; 30_000];
        for (i, s) in c.iter().enumerate() {
            rec[7_777 + i] = -s;
        }
        assert_eq!(detect(&c, &rec, 0.9), Some(7_777));
    }

    #[test]
    fn no_chirp_no_detection() {
        let c = chirp(48_000, 1_000.0, 8_000.0, 50);
        assert_eq!(detect(&c, &noise(96_000, 11), 0.5), None);
    }

    #[test]
    fn chirp_has_expected_length_and_tapered_ends() {
        let c = chirp(48_000, 1_000.0, 8_000.0, 50);
        assert_eq!(c.len(), 2_400);
        assert!(c[0].abs() < 1e-3 && c[c.len() - 1].abs() < 1e-3);
    }

    #[test]
    fn short_recording_is_none() {
        let c = chirp(48_000, 1_000.0, 8_000.0, 50);
        assert_eq!(detect(&c, &c[..100], 0.1), None);
    }
}
