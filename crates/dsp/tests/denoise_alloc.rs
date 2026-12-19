//! The denoiser allocates nothing after `warm_up` on its thread (§7 "Real time", §10: easyfft
//! fills thread-local FFT scratch on the first call on each thread).
//!
//! A separate test binary: `allocation_counter` replaces the global allocator of every binary
//! that uses it.

use pcphonic_dsp::voice::{DenoiseMix, DenoiseMode, FRAME, RnnDenoiser};
use std::thread;

/// Deterministic low-level noise frame `k` (xorshift), peak `amp`.
fn noise_frame(k: u64, amp: f32) -> [f32; FRAME] {
    let mut s = k.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut f = [0.0f32; FRAME];
    for v in f.iter_mut() {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        *v = amp * ((s >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0);
    }
    f
}

/// The counter is live in this binary: the first call on a fresh thread, without warm-up,
/// allocates (easyfft's thread-local scratch). Guards the zero-allocation test against a
/// counter that counts nothing.
#[test]
fn first_call_without_warm_up_allocates() {
    thread::spawn(|| {
        let mut mix = DenoiseMix::new(RnnDenoiser::new(), DenoiseMode::Clean, 25.0);
        let mut buf = noise_frame(1, 0.1);
        let info = allocation_counter::measure(|| {
            mix.process(&mut buf);
        });
        assert!(info.count_total > 0, "{info:?}");
    })
    .join()
    .expect("test thread");
}

#[test]
fn no_allocation_after_warm_up() {
    thread::spawn(|| {
        for mode in [DenoiseMode::Clean, DenoiseMode::LessDelay] {
            let mut mix = DenoiseMix::new(RnnDenoiser::new(), mode, 25.0);
            mix.warm_up();
            let mut frames: Vec<[f32; FRAME]> = Vec::with_capacity(1_000);
            for k in 0..1_000u64 {
                // Speech-like level, quiet noise and digital silence: both RNNoise paths.
                let amp = match k % 10 {
                    0..=5 => 0.3,
                    6..=8 => 0.001,
                    _ => 0.0,
                };
                frames.push(noise_frame(k + 2, amp));
            }
            let info = allocation_counter::measure(|| {
                for (k, buf) in frames.iter_mut().enumerate() {
                    match k % 100 {
                        10 => mix.set_enabled(false),
                        20 => mix.set_enabled(true),
                        30 => mix.set_atten_db(10.0),
                        40 => mix.set_atten_db(25.0),
                        50 if k % 500 == 50 => mix.reset(),
                        _ => {}
                    }
                    mix.process(buf);
                }
            });
            assert_eq!(info.count_total, 0, "{mode:?}: {info:?}");
            assert!(frames.iter().flatten().all(|s| s.is_finite()));
        }
    })
    .join()
    .expect("test thread");
}
