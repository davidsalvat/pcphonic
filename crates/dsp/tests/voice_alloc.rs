//! The whole voice chain allocates nothing after `new` + `warm_up` on its thread (§7 "Real
//! time"), commands and session resets included.
//!
//! A separate test binary: `allocation_counter` replaces the global allocator of every binary
//! that uses it. Its counts are per thread, so everything runs on the test's own thread.

use pcphonic_dsp::voice::{
    ChainReport, FRAME, ProfileId, StageBypass, VoiceChain, VoiceCommand, VoiceConfig,
};
use std::thread;

/// Deterministic noise frame `k` (xorshift), peak `amp`.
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

const PROFILES: [ProfileId; 4] = [
    ProfileId::Ear,
    ProfileId::Hand,
    ProfileId::Table,
    ProfileId::Far,
];

/// The counter is live in this binary: a chain's first frame on a fresh thread, without
/// warm-up, allocates (easyfft's thread-local scratch inside RNNoise).
#[test]
fn first_frame_without_warm_up_allocates() {
    thread::spawn(|| {
        let mut chain = VoiceChain::new(VoiceConfig {
            profile: ProfileId::Hand,
            less_delay: false,
            denoise: true,
        });
        let mut buf = noise_frame(1, 0.1);
        let mut report = ChainReport::default();
        let info = allocation_counter::measure(|| chain.process(&mut buf, &mut report));
        assert!(info.count_total > 0, "{info:?}");
    })
    .join()
    .expect("test thread");
}

#[test]
fn no_allocation_after_warm_up() {
    for less_delay in [false, true] {
        let mut chain = VoiceChain::new(VoiceConfig {
            profile: ProfileId::Hand,
            less_delay,
            denoise: true,
        });
        chain.warm_up();
        let mut frames: Vec<[f32; FRAME]> = (0..1_000u64)
            .map(|k| {
                // Speech-like level, full scale, quiet noise and digital silence.
                let amp = match k % 10 {
                    0..=4 => 0.05,
                    5 => 1.0,
                    6..=8 => 0.001,
                    _ => 0.0,
                };
                noise_frame(k + 2, amp)
            })
            .collect();
        let mut report = ChainReport::default();
        let info = allocation_counter::measure(|| {
            for (k, buf) in frames.iter_mut().enumerate() {
                match k % 50 {
                    3 => chain.command(VoiceCommand::SetProfile(PROFILES[(k / 50) % 4])),
                    11 => chain.command(VoiceCommand::SetBypass(true)),
                    19 => chain.command(VoiceCommand::SetBypass(false)),
                    23 => chain.command(VoiceCommand::SetDenoise(false)),
                    31 => chain.command(VoiceCommand::SetDenoise(true)),
                    37 => chain.set_stage_bypass(StageBypass {
                        hpf: true,
                        eq: true,
                        deesser: true,
                        compressor: true,
                    }),
                    41 => chain.set_stage_bypass(StageBypass::default()),
                    _ => {}
                }
                if k == 300 || k == 700 {
                    chain.reset_session();
                }
                chain.process(buf, &mut report);
            }
        });
        assert_eq!(info.count_total, 0, "less delay {less_delay}: {info:?}");
        assert!(frames.iter().flatten().all(|s| s.is_finite()));
    }
}
