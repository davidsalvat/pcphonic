//! Test fixtures and measurements shared by the dsp test binaries (`mod support;`).
//!
//! Everything is deterministic: the synthetic voice and the noises come from a seeded xorshift
//! generator, so a test measures the same numbers on every run. Samples are `f32` on [-1, 1]
//! at 48 kHz. Measurements accumulate in `f64`.

// Each test binary uses a different subset of these helpers.
#![allow(dead_code)]

use pcphonic_dsp::voice::{Biquad, Coeffs, RATE};
use std::f64::consts::PI;
use std::path::PathBuf;

/// Samples per label block (100 ms).
pub const BLOCK: usize = 4_800;

/// A test voice and its per-block labels.
pub struct Voice {
    pub samples: Vec<f32>,
    /// One entry per 100 ms block: `Some(true)` voiced, `Some(false)` pause, `None` excluded
    /// (a block that mixes both, or is too quiet to call).
    pub voiced: Vec<Option<bool>>,
}

/// xorshift64 with a splitmix64-scrambled seed.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        Self(if z == 0 { 1 } else { z })
    }

    fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// Uniform on [0, 1).
    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Uniform on [-1, 1).
    pub fn bipolar(&mut self) -> f64 {
        self.unit() * 2.0 - 1.0
    }

    /// Uniform on [lo, hi).
    pub fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }
}

fn secs_to_samples(secs: f64) -> usize {
    (secs * RATE).round() as usize
}

/// Klatt resonator (all-pole, unity gain at DC) at `f_hz` with bandwidth `bw_hz`.
fn resonator(f_hz: f64, bw_hz: f64) -> Coeffs {
    let t = 1.0 / RATE;
    let c = -(-2.0 * PI * bw_hz * t).exp();
    let b = 2.0 * (-PI * bw_hz * t).exp() * (2.0 * PI * f_hz * t).cos();
    Coeffs {
        b0: 1.0 - b - c,
        b1: 0.0,
        b2: 0.0,
        a1: -b,
        a2: -c,
    }
}

/// Vowel formants (F1, F2, F3), Hz (Peterson and Barney, adult male averages).
const VOWELS: [[f64; 3]; 5] = [
    [730.0, 1090.0, 2440.0],
    [270.0, 2290.0, 3010.0],
    [300.0, 870.0, 2240.0],
    [530.0, 1840.0, 2480.0],
    [570.0, 840.0, 2410.0],
];
const FORMANT_BW: [f64; 3] = [80.0, 100.0, 140.0];

/// A deterministic synthetic voice of `secs` seconds at about -20 dBFS RMS.
///
/// A Rosenberg glottal pulse train (pitch 90-220 Hz: a base per phrase, a slow intonation
/// contour and 1 % per-period jitter, 3 % shimmer, a little aspiration noise), differentiated
/// (lip radiation), through three cascaded formant resonators (one vowel per syllable, ramped
/// over 10 ms), times syllable envelopes (120-280 ms, 25 ms attack, 40 ms release, 20-60 ms
/// gaps), in phrases of 3-6 syllables separated by 400-900 ms pauses. It starts with a 500 ms
/// pause.
///
/// Labels: a block is voiced when at least 80 % of its samples have an envelope above 0.05,
/// and a pause when the envelope is 0 on all of it.
pub fn synth_voice(secs: f32, seed: u64) -> Voice {
    let n = secs_to_samples(f64::from(secs));
    let mut rng = Rng::new(seed);

    // Envelope and per-sample vowel index from the syllable schedule.
    let mut env = vec![0.0f64; n];
    let mut vowel_at = vec![0usize; n];
    let mut base_f0 = vec![150.0f64; n];
    let mut t = secs_to_samples(0.5);
    let attack = secs_to_samples(0.025);
    let release = secs_to_samples(0.040);
    'phrases: while t < n {
        let syllables = 3 + (rng.unit() * 4.0) as usize;
        let f0 = rng.range(100.0, 190.0);
        for _ in 0..syllables {
            let len = secs_to_samples(rng.range(0.12, 0.28));
            let vowel = (rng.unit() * VOWELS.len() as f64) as usize % VOWELS.len();
            for i in 0..len {
                let at = t + i;
                if at >= n {
                    break 'phrases;
                }
                let e = if i < attack {
                    0.5 * (1.0 - (PI * i as f64 / attack as f64).cos())
                } else if i + release > len {
                    let k = (len - i) as f64 / release as f64;
                    0.5 * (1.0 - (PI * k).cos())
                } else {
                    1.0
                };
                env[at] = e;
                vowel_at[at] = vowel;
                base_f0[at] = f0;
            }
            t += len + secs_to_samples(rng.range(0.02, 0.06));
        }
        t += secs_to_samples(rng.range(0.4, 0.9));
    }

    // Glottal source.
    let mut source = vec![0.0f64; n];
    let mut phase_len = 0usize;
    let mut pos = 0usize;
    let mut amp = 1.0;
    let mut prev = 0.0;
    for i in 0..n {
        if pos >= phase_len {
            let contour = 1.0 + 0.08 * (2.0 * PI * 0.7 * i as f64 / RATE).sin();
            let f0 = (base_f0[i] * contour * (1.0 + 0.01 * rng.bipolar())).clamp(90.0, 220.0);
            phase_len = (RATE / f0).round() as usize;
            pos = 0;
            amp = 1.0 + 0.03 * rng.bipolar();
        }
        let tp = 0.40 * phase_len as f64;
        let tn = 0.16 * phase_len as f64;
        let p = pos as f64;
        let g = if p < tp {
            0.5 * (1.0 - (PI * p / tp).cos())
        } else if p < tp + tn {
            (PI * (p - tp) / (2.0 * tn)).cos()
        } else {
            0.0
        };
        let g = amp * g + 0.02 * rng.bipolar();
        source[i] = g - prev;
        prev = g;
        pos += 1;
    }

    // Formants, one vowel per syllable.
    let ramp = secs_to_samples(0.010) as u32;
    let mut formants: Vec<Biquad> = (0..3)
        .map(|k| Biquad::new(resonator(VOWELS[0][k], FORMANT_BW[k])))
        .collect();
    let mut current = 0usize;
    let mut out = vec![0.0f32; n];
    for i in 0..n {
        if vowel_at[i] != current && env[i] > 0.0 {
            current = vowel_at[i];
            for (k, f) in formants.iter_mut().enumerate() {
                f.ramp_to(resonator(VOWELS[current][k], FORMANT_BW[k]), ramp);
            }
        }
        let mut s = source[i] as f32;
        for f in formants.iter_mut() {
            s = f.process(s);
        }
        out[i] = (f64::from(s) * env[i]) as f32;
    }
    scale_rms_dbfs(&mut out, -20.0);

    let voiced = out
        .chunks(BLOCK)
        .zip(env.chunks(BLOCK))
        .map(|(_, e)| {
            let on = e.iter().filter(|&&v| v > 0.05).count();
            if e.iter().all(|&v| v == 0.0) {
                Some(false)
            } else if on * 10 >= e.len() * 8 {
                Some(true)
            } else {
                None
            }
        })
        .collect();
    Voice {
        samples: out,
        voiced,
    }
}

/// Normalises `x` to an RMS of 0.1 (-20 dBFS).
fn normalised(mut x: Vec<f32>) -> Vec<f32> {
    scale_rms_dbfs(&mut x, -20.0);
    x
}

/// Pink noise (Paul Kellet's economy filter over white noise), -20 dBFS RMS.
pub fn pink(n: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let (mut b0, mut b1, mut b2) = (0.0f64, 0.0f64, 0.0f64);
    normalised(
        (0..n)
            .map(|_| {
                let w = rng.bipolar();
                b0 = 0.99765 * b0 + w * 0.099_046_0;
                b1 = 0.96300 * b1 + w * 0.296_516_4;
                b2 = 0.57000 * b2 + w * 1.052_691_3;
                (b0 + b1 + b2 + w * 0.1848) as f32
            })
            .collect(),
    )
}

/// Brown noise, a stand-in for a fan: white noise through a leaky integrator (corner about
/// 15 Hz, so it cannot drift), -20 dBFS RMS.
pub fn fan(n: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let mut y = 0.0f64;
    normalised(
        (0..n)
            .map(|_| {
                y = 0.998 * y + rng.bipolar();
                y as f32
            })
            .collect(),
    )
}

/// Mains hum: 50 Hz and its harmonics up to 250 Hz, -20 dBFS RMS.
pub fn hum(n: usize) -> Vec<f32> {
    const PARTIALS: [f64; 5] = [1.0, 0.5, 0.3, 0.2, 0.1];
    normalised(
        (0..n)
            .map(|i| {
                let t = i as f64 / RATE;
                PARTIALS
                    .iter()
                    .enumerate()
                    .map(|(k, a)| a * (2.0 * PI * 50.0 * (k + 1) as f64 * t).sin())
                    .sum::<f64>() as f32
            })
            .collect(),
    )
}

/// Keyboard-like clicks: a 1 ms-decay white-noise burst every 80-250 ms, peaks 0.3-0.6.
/// Not normalised (the RMS of sparse clicks says little).
pub fn clicks(n: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let mut out = vec![0.0f32; n];
    let burst = secs_to_samples(0.005);
    let tau = 0.001 * RATE;
    let mut t = secs_to_samples(rng.range(0.08, 0.25));
    while t < n {
        let peak = rng.range(0.3, 0.6);
        for i in 0..burst.min(n - t) {
            out[t + i] = (peak * (-(i as f64) / tau).exp() * rng.bipolar()) as f32;
        }
        t += secs_to_samples(rng.range(0.08, 0.25));
    }
    out
}

/// Mean square of `x` (0 for an empty slice).
pub fn mean_square(x: &[f32]) -> f64 {
    if x.is_empty() {
        return 0.0;
    }
    x.iter().map(|&s| f64::from(s) * f64::from(s)).sum::<f64>() / x.len() as f64
}

/// RMS of `x` in dBFS (floored at -200).
pub fn rms_dbfs(x: &[f32]) -> f64 {
    10.0 * mean_square(x).max(1e-20).log10()
}

/// Scales `x` so its RMS is `db` dBFS (silence stays silent).
pub fn scale_rms_dbfs(x: &mut [f32], db: f32) {
    let ms = mean_square(x);
    if ms <= 0.0 {
        return;
    }
    let k = 10f64.powf(f64::from(db) / 20.0) / ms.sqrt();
    for s in x.iter_mut() {
        *s = (f64::from(*s) * k) as f32;
    }
}

/// `speech + noise`, with `noise` scaled so the power ratio over the whole of `speech` is
/// `snr_db`. `noise` must be at least as long as `speech`.
pub fn mix_snr(speech: &[f32], noise: &[f32], snr_db: f32) -> Vec<f32> {
    assert!(noise.len() >= speech.len(), "noise shorter than speech");
    let noise = &noise[..speech.len()];
    let ps = mean_square(speech);
    let pn = mean_square(noise).max(1e-30);
    let k = (ps / pn / 10f64.powf(f64::from(snr_db) / 10.0)).sqrt();
    speech
        .iter()
        .zip(noise)
        .map(|(&s, &v)| (f64::from(s) + k * f64::from(v)) as f32)
        .collect()
}

/// Scale-invariant signal-to-distortion ratio of `est` against `reference`, dB.
pub fn si_sdr_db(est: &[f32], reference: &[f32]) -> f32 {
    assert_eq!(est.len(), reference.len(), "si_sdr_db: lengths differ");
    let dot: f64 = est
        .iter()
        .zip(reference)
        .map(|(&e, &r)| f64::from(e) * f64::from(r))
        .sum();
    let rr: f64 = reference.iter().map(|&r| f64::from(r).powi(2)).sum();
    let alpha = dot / rr.max(1e-30);
    let (mut target, mut err) = (0.0f64, 0.0f64);
    for (&e, &r) in est.iter().zip(reference) {
        let t = alpha * f64::from(r);
        target += t * t;
        err += (f64::from(e) - t).powi(2);
    }
    (10.0 * (target.max(1e-30) / err.max(1e-30)).log10()) as f32
}

/// THD+N of `x` around a sine at `f_hz`, percent: the RMS left after removing the best-fit sine
/// at `f_hz` (and DC), over the RMS of that sine.
pub fn thd_n_pct(x: &[f32], f_hz: f32) -> f32 {
    let w = 2.0 * PI * f64::from(f_hz) / RATE;
    // Least squares on [sin, cos, 1].
    let (mut ss, mut cc, mut sc, mut s1, mut c1, mut n1) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    let (mut xs, mut xc, mut x1) = (0.0, 0.0, 0.0);
    for (i, &v) in x.iter().enumerate() {
        let (s, c) = (w * i as f64).sin_cos();
        let v = f64::from(v);
        ss += s * s;
        cc += c * c;
        sc += s * c;
        s1 += s;
        c1 += c;
        n1 += 1.0;
        xs += v * s;
        xc += v * c;
        x1 += v;
    }
    let [a, b, d] = solve3([[ss, sc, s1], [sc, cc, c1], [s1, c1, n1]], [xs, xc, x1]);
    let mut resid = 0.0;
    for (i, &v) in x.iter().enumerate() {
        let (s, c) = (w * i as f64).sin_cos();
        resid += (f64::from(v) - a * s - b * c - d).powi(2);
    }
    let sine_ms = (a * a + b * b) / 2.0;
    let resid_ms = resid / x.len().max(1) as f64;
    (100.0 * (resid_ms / sine_ms.max(1e-30)).sqrt()) as f32
}

/// Solves a 3x3 linear system by Cramer's rule.
fn solve3(m: [[f64; 3]; 3], r: [f64; 3]) -> [f64; 3] {
    let det = |m: [[f64; 3]; 3]| {
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    };
    let d = det(m);
    let mut out = [0.0; 3];
    for (k, o) in out.iter_mut().enumerate() {
        let mut mk = m;
        for row in 0..3 {
            mk[row][k] = r[row];
        }
        *o = det(mk) / d;
    }
    out
}

/// The lag (samples, `y` behind `reference` when positive) in `[-max_lag, max_lag]` that
/// maximises the cross-correlation `sum reference[i] * y[i + lag]`.
pub fn delay_xcorr(reference: &[f32], y: &[f32], max_lag: usize) -> isize {
    let max_lag = max_lag as isize;
    let mut best = (f64::NEG_INFINITY, 0isize);
    for lag in -max_lag..=max_lag {
        let mut acc = 0.0f64;
        for (i, &r) in reference.iter().enumerate() {
            let j = i as isize + lag;
            if j >= 0 && (j as usize) < y.len() {
                acc += f64::from(r) * f64::from(y[j as usize]);
            }
        }
        if acc > best.0 {
            best = (acc, lag);
        }
    }
    best.1
}

/// Level of `x` in the band `[lo_hz, hi_hz]`, dB (mean square through a 4th-order Butterworth
/// high-pass at `lo_hz` and a 4th-order Butterworth low-pass at `hi_hz`).
pub fn band_db(x: &[f32], lo_hz: f32, hi_hz: f32) -> f32 {
    const Q: [f64; 2] = [0.5412, 1.3066];
    let mut filters = [
        Biquad::new(Coeffs::highpass(f64::from(lo_hz), Q[0])),
        Biquad::new(Coeffs::highpass(f64::from(lo_hz), Q[1])),
        Biquad::new(Coeffs::lowpass(f64::from(hi_hz), Q[0])),
        Biquad::new(Coeffs::lowpass(f64::from(hi_hz), Q[1])),
    ];
    let mut y = x.to_vec();
    for f in filters.iter_mut() {
        f.process_block(&mut y);
    }
    rms_dbfs(&y) as f32
}

/// Largest sample-to-sample step of `x`.
pub fn max_step(x: &[f32]) -> f32 {
    x.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

/// A linear chirp from `f0` to `f1` Hz over `n` samples with peak `amp`, raised-cosine faded
/// over 5 ms at both ends.
pub fn chirp(n: usize, f0: f64, f1: f64, amp: f32) -> Vec<f32> {
    let dur = n as f64 / RATE;
    let fade = secs_to_samples(0.005).min(n / 2).max(1);
    (0..n)
        .map(|i| {
            let t = i as f64 / RATE;
            let phase = 2.0 * PI * (f0 * t + (f1 - f0) * t * t / (2.0 * dur));
            let edge = i.min(n - 1 - i);
            let g = if edge < fade {
                0.5 * (1.0 - (PI * edge as f64 / fade as f64).cos())
            } else {
                1.0
            };
            (f64::from(amp) * g * phase.sin()) as f32
        })
        .collect()
}

/// Path of a fixture file under `crates/dsp/tests/fixtures/`.
pub fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

/// The recorded speech clips present in the fixtures folder (`*.wav`), sorted by name.
pub fn clip_names() -> Vec<String> {
    let Ok(dir) = std::fs::read_dir(fixture_path("")) else {
        return Vec::new();
    };
    let mut names: Vec<String> = dir
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.to_ascii_lowercase().ends_with(".wav"))
        .collect();
    names.sort();
    names
}

/// Loads a 48 kHz mono WAV fixture (16-bit integer or 32-bit float) and labels it from the
/// clean clip itself: a 100 ms block within 20 dB of the clip's 95th-percentile block RMS is
/// voiced, one more than 40 dB below it is a pause, anything in between is excluded.
pub fn load_clip(name: &str) -> Voice {
    let path = fixture_path(name);
    let mut reader = hound::WavReader::open(&path)
        .unwrap_or_else(|e| panic!("open fixture {}: {e}", path.display()));
    let spec = reader.spec();
    assert_eq!(spec.sample_rate, 48_000, "{name}: fixtures are 48 kHz");
    assert_eq!(spec.channels, 1, "{name}: fixtures are mono");
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Int => {
            assert_eq!(
                spec.bits_per_sample, 16,
                "{name}: integer fixtures are 16-bit"
            );
            reader
                .samples::<i16>()
                .map(|s| f32::from(s.expect("sample")) / 32_768.0)
                .collect()
        }
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .map(|s| s.expect("sample"))
            .collect(),
    };
    let blocks: Vec<f64> = samples.chunks(BLOCK).map(rms_dbfs).collect();
    let mut sorted = blocks.clone();
    sorted.sort_by(f64::total_cmp);
    let p95 = sorted[((sorted.len() as f64 * 0.95) as usize).min(sorted.len() - 1)];
    let voiced = blocks
        .iter()
        .map(|&b| {
            if b >= p95 - 20.0 {
                Some(true)
            } else if b < p95 - 40.0 {
                Some(false)
            } else {
                None
            }
        })
        .collect();
    Voice { samples, voiced }
}

/// Integrated loudness (BS.1770 with gating) of `x`, LUFS, from the `ebur128` crate.
pub fn ebur128_integrated(x: &[f32]) -> f64 {
    let mut m = ebur128::EbuR128::new(1, 48_000, ebur128::Mode::I).expect("ebur128");
    m.add_frames_f32(x).expect("frames");
    m.loudness_global().expect("global loudness")
}

/// Short-term loudness (3 s window) of `x` after each 100 ms block, LUFS, from `ebur128`.
pub fn ebur128_short_term(x: &[f32]) -> Vec<f64> {
    let mut m = ebur128::EbuR128::new(1, 48_000, ebur128::Mode::S).expect("ebur128");
    x.chunks(BLOCK)
        .map(|c| {
            m.add_frames_f32(c).expect("frames");
            m.loudness_shortterm().expect("short-term loudness")
        })
        .collect()
}
