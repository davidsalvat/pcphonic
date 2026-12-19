//! The denoiser stage (§5 step 4, §7 rows "Noise removal", "Speech preserved", "Delay" and
//! "VAD on the fixtures"): RNNoise through `DenoiseMix`, on the deterministic fixtures.

mod support;

use pcphonic_dsp::voice::{DenoiseMix, DenoiseMode, Denoiser, FRAME, RnnDenoiser};
use support::*;

/// Denoiser attenuation of the Hand profile, dB.
const HAND_ATTEN_DB: f32 = 25.0;
/// Denoiser delay, samples.
const DELAY: usize = 480;
/// Audio skipped at the start of each measurement while RNNoise's state settles.
const SETTLE: usize = 48_000;

/// Runs `x` through `mix` frame by frame (the tail zero-padded). Returns the output (as long
/// as `x`) and the VAD of every frame.
fn run<D: Denoiser>(mix: &mut DenoiseMix<D>, x: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let mut out = Vec::with_capacity(x.len());
    let mut vads = Vec::new();
    for chunk in x.chunks(FRAME) {
        let mut buf = [0.0f32; FRAME];
        buf[..chunk.len()].copy_from_slice(chunk);
        vads.push(mix.process(&mut buf));
        out.extend_from_slice(&buf[..chunk.len()]);
    }
    (out, vads)
}

fn clean_mix() -> DenoiseMix<RnnDenoiser> {
    DenoiseMix::new(RnnDenoiser::new(), DenoiseMode::Clean, HAND_ATTEN_DB)
}

/// 1.5 s: 0.2 s of silence, a 1 s chirp 500 Hz - 8 kHz at -10 dBFS peak, silence.
fn chirp_signal() -> Vec<f32> {
    let mut x = vec![0.0f32; 72_000];
    let c = chirp(48_000, 500.0, 8_000.0, 0.316);
    x[9_600..9_600 + c.len()].copy_from_slice(&c);
    x
}

#[test]
fn wet_delay_is_480() {
    let x = chirp_signal();
    let mut mix = clean_mix();
    assert_eq!(mix.latency(), DELAY);
    let (y, _) = run(&mut mix, &x);
    let lag = delay_xcorr(&x, &y, 1_000);
    assert!((lag - DELAY as isize).abs() <= 1, "delay {lag}");
}

#[test]
fn less_delay_mode_is_undelayed() {
    let x = chirp_signal();
    let mut mix = DenoiseMix::new(RnnDenoiser::new(), DenoiseMode::LessDelay, HAND_ATTEN_DB);
    assert_eq!(mix.latency(), 0);
    let (y, _) = run(&mut mix, &x);
    let lag = delay_xcorr(&x, &y, 1_000);
    assert!(lag.abs() <= 1, "delay {lag}");
    assert_eq!(x, y, "less-delay passes the input unchanged");
}

#[test]
fn toggle_keeps_delay() {
    let x = chirp_signal();
    let mut mix = clean_mix();
    // Disabled at run time, before the chirp...
    let (_, _) = run(&mut mix, &x[..4_800]);
    mix.set_enabled(false);
    assert_eq!(mix.latency(), DELAY);
    let (y, _) = run(&mut mix, &x[4_800..]);
    let lag = delay_xcorr(&x[4_800..], &y, 1_000);
    assert!((lag - DELAY as isize).abs() <= 1, "disabled: delay {lag}");

    // ...and toggled back on in the middle of it.
    let mut mix = clean_mix();
    let (mut y, _) = run(&mut mix, &x[..28_800]);
    mix.set_enabled(false);
    let (b, _) = run(&mut mix, &x[28_800..43_200]);
    y.extend(b);
    mix.set_enabled(true);
    let (c, _) = run(&mut mix, &x[43_200..]);
    y.extend(c);
    let lag = delay_xcorr(&x, &y, 1_000);
    assert!((lag - DELAY as isize).abs() <= 1, "toggled: delay {lag}");
}

/// Seeds of the noise-removal rows: seed `k` drives the synthetic voice, `100 + k` the noise.
const SEEDS: [u64; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
/// Spec §7 minimums, asserted on the median over [`SEEDS`].
const SPEC_SI_SDR_DB: f32 = 5.0;
const SPEC_REDUCTION_DB: f32 = 20.0;
/// Regression floors, asserted on the minimum over [`SEEDS`]: the measured minimum - 1 dB
/// (spec §7). Measured on the synthetic voice (12 s, -25 dBFS) at 5 dB SNR, x86-64 dev PC,
/// 2026-12-19; per-seed values in the Task 3 report. Minimum (median):
/// - pink: SI-SDR improvement 6.44 (7.51) dB, noise-only reduction 19.40 (20.82) dB;
/// - fan: SI-SDR improvement 7.68 (9.31) dB, noise-only reduction 23.67 (24.19) dB.
const PINK_SI_SDR_FLOOR_DB: f32 = 5.4;
const PINK_REDUCTION_FLOOR_DB: f32 = 18.4;
const FAN_SI_SDR_FLOOR_DB: f32 = 6.6;
const FAN_REDUCTION_FLOOR_DB: f32 = 22.6;

/// SI-SDR improvement and noise-only reduction (dB) of the clean mix on `voice` + `noise` at
/// 5 dB SNR.
fn noise_removal(voice: &Voice, noise: &[f32]) -> (f32, f32) {
    let s = &voice.samples;
    let x = mix_snr(s, noise, 5.0);
    let mut mix = clean_mix();
    let (y, _) = run(&mut mix, &x);
    // The reference is the clean signal delayed by the denoiser's 480 samples.
    let mut reference = vec![0.0f32; DELAY];
    reference.extend_from_slice(&s[..s.len() - DELAY]);
    let si_in = si_sdr_db(&x[SETTLE..], &s[SETTLE..]);
    let si_out = si_sdr_db(&y[SETTLE..], &reference[SETTLE..]);

    // Noise-only stretches: the pause blocks after the settling time, output aligned.
    let (mut e_in, mut e_out) = (0.0f64, 0.0f64);
    for (b, label) in voice.voiced.iter().enumerate() {
        let start = b * BLOCK;
        if *label != Some(false) || start < SETTLE || start + BLOCK + DELAY > y.len() {
            continue;
        }
        e_in += mean_square(&x[start..start + BLOCK]);
        e_out += mean_square(&y[start + DELAY..start + DELAY + BLOCK]);
    }
    assert!(e_in > 0.0, "the fixture has pause blocks");
    let reduction = (10.0 * (e_in / e_out.max(1e-30)).log10()) as f32;
    (si_out - si_in, reduction)
}

/// Median of `v` (mean of the two middle values for an even length).
fn median(v: &[f32]) -> f32 {
    let mut s = v.to_vec();
    s.sort_by(f32::total_cmp);
    let m = s.len() / 2;
    if s.len().is_multiple_of(2) {
        (s[m - 1] + s[m]) / 2.0
    } else {
        s[m]
    }
}

#[test]
fn noise_removal_improves_si_sdr() {
    type NoiseFn = fn(usize, u64) -> Vec<f32>;
    let rows: [(&str, NoiseFn, f32, f32); 2] = [
        ("pink", pink, PINK_SI_SDR_FLOOR_DB, PINK_REDUCTION_FLOOR_DB),
        ("fan", fan, FAN_SI_SDR_FLOOR_DB, FAN_REDUCTION_FLOOR_DB),
    ];
    for (name, make_noise, si_floor, red_floor) in rows {
        let (mut sis, mut reds) = (Vec::new(), Vec::new());
        for seed in SEEDS {
            let mut voice = synth_voice(12.0, seed);
            scale_rms_dbfs(&mut voice.samples, -25.0);
            let noise = make_noise(voice.samples.len(), 100 + seed);
            let (improvement, reduction) = noise_removal(&voice, &noise);
            println!(
                "{name} seed {seed}: SI-SDR improvement {improvement:.2} dB, \
                 noise-only reduction {reduction:.2} dB"
            );
            sis.push(improvement);
            reds.push(reduction);
        }
        let (si_med, red_med) = (median(&sis), median(&reds));
        let si_min = sis.iter().copied().fold(f32::INFINITY, f32::min);
        let red_min = reds.iter().copied().fold(f32::INFINITY, f32::min);
        println!(
            "{name}: SI-SDR improvement median {si_med:.2} min {si_min:.2} dB; \
             noise-only reduction median {red_med:.2} min {red_min:.2} dB"
        );
        assert!(
            si_med >= SPEC_SI_SDR_DB,
            "{name}: median SI-SDR improvement {si_med:.2} dB < {SPEC_SI_SDR_DB} dB"
        );
        assert!(
            red_med >= SPEC_REDUCTION_DB,
            "{name}: median noise-only reduction {red_med:.2} dB < {SPEC_REDUCTION_DB} dB"
        );
        assert!(
            si_min >= si_floor,
            "{name}: minimum SI-SDR improvement {si_min:.2} dB < floor {si_floor} dB"
        );
        assert!(
            red_min >= red_floor,
            "{name}: minimum noise-only reduction {red_min:.2} dB < floor {red_floor} dB"
        );
    }
}

/// `band_db(300, 4000)` of the output minus the input's, delay-aligned, after settling.
fn band_change_db(x: &[f32]) -> f32 {
    let mut mix = clean_mix();
    let (y, _) = run(&mut mix, x);
    let input = &x[SETTLE..x.len() - DELAY];
    let output = &y[SETTLE + DELAY..];
    band_db(output, 300.0, 4_000.0) - band_db(input, 300.0, 4_000.0)
}

#[test]
fn speech_preserved() {
    for level in [-25.0f32, -40.0] {
        let mut voice = synth_voice(10.0, 2);
        scale_rms_dbfs(&mut voice.samples, level);
        let d = band_change_db(&voice.samples);
        println!("synthetic voice at {level} dBFS: 300 Hz-4 kHz change {d:.2} dB");
        assert!(d.abs() <= 2.0, "{level} dBFS: band change {d:.2} dB");
    }
}

#[test]
fn vad_runs_in_every_mode() {
    let mut voice = synth_voice(6.0, 3);
    scale_rms_dbfs(&mut voice.samples, -30.0);
    let n = voice.samples.len();
    let x = mix_snr(&voice.samples, &pink(n, 9), 15.0);

    let (_, clean) = run(&mut clean_mix(), &x);
    let mut disabled = clean_mix();
    disabled.set_enabled(false);
    let (_, off) = run(&mut disabled, &x);
    let mut less = DenoiseMix::new(RnnDenoiser::new(), DenoiseMode::LessDelay, HAND_ATTEN_DB);
    let (_, less) = run(&mut less, &x);

    assert_eq!(clean, off, "VAD with the denoiser disabled");
    assert_eq!(clean, less, "VAD in less-delay mode");
    assert!(clean.iter().all(|v| (0.0..=1.0).contains(v)));
    let max = clean.iter().copied().fold(0.0f32, f32::max);
    let min = clean.iter().copied().fold(1.0f32, f32::min);
    assert!(max > min, "the VAD moves");
}

/// Per-block mean VAD over labelled blocks: (fraction of voiced blocks with mean VAD >= 0.6,
/// fraction of pause blocks with mean VAD <= 0.3).
fn vad_scores(voice: &Voice, vads: &[f32]) -> (f32, f32) {
    let per_block = BLOCK / FRAME;
    let (mut voiced, mut voiced_ok, mut pause, mut pause_ok) = (0, 0, 0, 0);
    for (b, label) in voice.voiced.iter().enumerate() {
        let frames = &vads[(b * per_block).min(vads.len())..((b + 1) * per_block).min(vads.len())];
        if frames.len() < per_block {
            continue;
        }
        let mean = frames.iter().sum::<f32>() / frames.len() as f32;
        match label {
            Some(true) => {
                voiced += 1;
                voiced_ok += usize::from(mean >= 0.6);
            }
            Some(false) => {
                pause += 1;
                pause_ok += usize::from(mean <= 0.3);
            }
            None => {}
        }
    }
    (
        voiced_ok as f32 / voiced.max(1) as f32,
        pause_ok as f32 / pause.max(1) as f32,
    )
}

/// The §7 VAD row on the synthetic voice, denoiser alone (the chain test of Task 4 puts the
/// leveler in front): mean VAD >= 0.6 on >= 80 % of voiced blocks and <= 0.3 on >= 90 % of
/// pause blocks. -33 dBFS is speech at -45 dBFS behind the leveler's +12 dB starting gain,
/// -18 dBFS the converged level; the noisy case adds pink noise at 15 dB SNR.
#[test]
fn vad_on_synthetic_voice() {
    for (level, snr) in [(-33.0f32, None), (-18.0, None), (-33.0, Some(15.0f32))] {
        let mut voice = synth_voice(12.0, 4);
        scale_rms_dbfs(&mut voice.samples, level);
        let x = match snr {
            Some(snr) => mix_snr(&voice.samples, &pink(voice.samples.len(), 11), snr),
            None => voice.samples.clone(),
        };
        let (_, vads) = run(&mut clean_mix(), &x);
        let (voiced, pause) = vad_scores(&voice, &vads);
        println!(
            "synthetic voice at {level} dBFS, SNR {snr:?}: VAD >= 0.6 on {:.0} % of voiced blocks, \
             <= 0.3 on {:.0} % of pause blocks",
            voiced * 100.0,
            pause * 100.0
        );
        assert!(
            voiced >= 0.8,
            "{level} dBFS, SNR {snr:?}: voiced blocks {voiced}"
        );
        assert!(
            pause >= 0.9,
            "{level} dBFS, SNR {snr:?}: pause blocks {pause}"
        );
    }
}

/// The recorded clips (§7: "the recorded clip must pass"). TODO: needs a public-domain/CC0
/// speech clip in `tests/fixtures/` (not yet approved for download); fails when there is none.
#[test]
#[ignore = "recorded clip not yet approved"]
fn recorded_clips() {
    let names = clip_names();
    assert!(
        !names.is_empty(),
        "no recorded speech clip in crates/dsp/tests/fixtures/: add an approved public-domain/CC0 \
         clip (see fixtures/LICENSE.md) before running this test"
    );
    for name in names {
        let mut voice = load_clip(&name);
        scale_rms_dbfs(&mut voice.samples, -25.0);
        let n = voice.samples.len();
        for (noise_name, noise) in [("pink", pink(n, 7)), ("fan", fan(n, 8))] {
            let (improvement, reduction) = noise_removal(&voice, &noise);
            println!(
                "{name} + {noise_name}: SI-SDR improvement {improvement:.2} dB, \
                 noise-only reduction {reduction:.2} dB"
            );
            assert!(improvement >= 5.0, "{name} + {noise_name}: {improvement}");
            assert!(reduction >= 20.0, "{name} + {noise_name}: {reduction}");
        }
        let d = band_change_db(&voice.samples);
        assert!(d.abs() <= 2.0, "{name}: band change {d:.2} dB");

        // VAD row: -45 dBFS speech behind the +12 dB starting gain.
        scale_rms_dbfs(&mut voice.samples, -33.0);
        let (_, vads) = run(&mut clean_mix(), &voice.samples);
        let (voiced, pause) = vad_scores(&voice, &vads);
        println!("{name}: VAD voiced {voiced:.2}, pause {pause:.2}");
        assert!(voiced >= 0.8, "{name}: voiced blocks {voiced}");
        assert!(pause >= 0.9, "{name}: pause blocks {pause}");
    }
}

/// Frames of `voice`'s voiced blocks (after settling) where the clean mix's output for `voice`
/// plus `noise` at `snr_db` falls more than 10 dB below its output for `voice` alone, as a
/// fraction, and how many separate bursts they make.
fn speech_dips(voice: &Voice, noise: &[f32], snr_db: f32) -> (f32, usize) {
    let s = &voice.samples;
    let x = mix_snr(s, noise, snr_db);
    let (clean, _) = run(&mut clean_mix(), s);
    let (noisy, _) = run(&mut clean_mix(), &x);
    let per_block = BLOCK / FRAME;
    let (mut frames, mut dips, mut runs, mut in_run) = (0usize, 0usize, 0usize, false);
    for (b, label) in voice.voiced.iter().enumerate() {
        if *label != Some(true) || b * BLOCK < SETTLE {
            in_run = false;
            continue;
        }
        for f in 0..per_block {
            let at = b * BLOCK + f * FRAME + DELAY;
            if at + FRAME > noisy.len() {
                break;
            }
            frames += 1;
            let down = 10.0
                * (mean_square(&clean[at..at + FRAME])
                    / mean_square(&noisy[at..at + FRAME]).max(1e-30))
                .log10();
            if down > 10.0 {
                dips += 1;
                runs += usize::from(!in_run);
                in_run = true;
            } else {
                in_run = false;
            }
        }
    }
    (dips as f32 / frames.max(1) as f32, runs)
}

/// Device run 2: in a noisy room the chain chopped words (a choppy voice), because RNNoise gates
/// parts of them at a low signal-to-noise ratio. On the synthetic voice in pink noise at 0 dB
/// SNR, the voiced frames more than 10 dB below the same voice denoised without noise, mean
/// over [`SEEDS`]: 2.25 % (33 bursts) without the speech level of §5 step 4, 1.07 % (21) with
/// it (x86-64 dev PC, 2026-12-19). The bound is the measured value + 0.5 points.
#[test]
fn words_stay_whole_at_low_snr() {
    let (mut total, mut runs) = (0.0f32, 0usize);
    for seed in SEEDS {
        let mut voice = synth_voice(12.0, seed);
        scale_rms_dbfs(&mut voice.samples, -25.0);
        let noise = pink(voice.samples.len(), 100 + seed);
        let (dips, r) = speech_dips(&voice, &noise, 0.0);
        total += dips;
        runs += r;
    }
    let mean = 100.0 * total / SEEDS.len() as f32;
    println!("pink at 0 dB SNR: {mean:.2} % of voiced frames > 10 dB down, {runs} bursts");
    assert!(mean <= 1.6, "{mean:.2} % of voiced frames gated");
}
