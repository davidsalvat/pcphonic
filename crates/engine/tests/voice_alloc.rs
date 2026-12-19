//! The receiver's real-time paths allocate nothing with the voice stage in place (spec §7
//! "Real time"): `NetSide` pushing into ring A, `VoiceStage::run_once` (commands, concealment,
//! gap resets, restarts, late frames, session markers) and the `AudioSide` callback, after
//! `warm_up` on the same thread.
//!
//! A separate test binary: `allocation_counter` replaces the global allocator of every binary
//! that uses it. Its counts are per thread, so everything runs on the test's own thread.

use pcphonic_dsp::voice::{ProfileId, VoiceCommand, VoiceConfig};
use pcphonic_engine::{NetEvent, ReceiverConfig, receiver_with_voice};
use pcphonic_proto::wire::{AudioHeader, SAMPLE_RATE, encode_audio};

const FL: usize = 480;

fn audio(seq: u32, k: u32) -> Vec<u8> {
    let h = AudioHeader {
        seq,
        capture_time_us: u64::from(seq) * 10_000,
        send_time_us: u64::from(seq) * 10_000 + 100,
        sample_rate: SAMPLE_RATE,
        samples: FL as u16,
    };
    let pcm: Vec<i16> = (0..FL as u32)
        .map(|i| {
            let x = (k * FL as u32 + i).wrapping_mul(2_654_435_761) >> 20;
            (x as i32 - 2_048) as i16 * 4
        })
        .collect();
    let mut out = vec![0u8; 1500];
    let n = encode_audio(&h, &pcm, &mut out).expect("encode");
    out.truncate(n);
    out
}

#[test]
fn no_allocation_in_the_receiver_paths_after_warm_up() {
    let mut p = receiver_with_voice(
        ReceiverConfig {
            frame_len: FL,
            target_frames: 3,
            capacity_frames: 16,
            correction_interval: 1_000,
        },
        VoiceConfig {
            profile: ProfileId::Hand,
            less_delay: false,
            denoise: true,
        },
    );
    p.voice.warm_up();
    // Every case of the sequence rule: in order, gaps of 1..=5 (concealment), a long gap,
    // a late and a duplicate frame, restarts behind and ahead.
    let mut seqs = Vec::new();
    let mut seq = 0u32;
    for k in 0..600u32 {
        match k % 100 {
            10 => seq += 1,
            20 => seq += 3,
            30 => seq += 5,
            40 => seq += 20,
            50 => seqs.push(seq.wrapping_sub(3)),
            60 => seqs.push(seq.wrapping_sub(1)),
            70 => seq = seq.wrapping_sub(500),
            80 => seq = seq.wrapping_add(1_000),
            _ => {}
        }
        seqs.push(seq);
        seq = seq.wrapping_add(1);
    }
    let datagrams: Vec<Vec<u8>> = seqs
        .iter()
        .enumerate()
        .map(|(k, &s)| audio(s, k as u32))
        .collect();
    let mut out = vec![0i16; FL];
    let mut total = 0u64;
    for (chunk, frames) in datagrams.chunks(200).enumerate() {
        // A session marker between chunks (outside the measurement: a new session also
        // rebuilds the network side's clock estimator, which is not on a real-time thread).
        if chunk > 0 {
            p.net.new_session(chunk as u64);
        }
        let base = chunk as u64 * 2_000_000;
        let info = allocation_counter::measure(|| {
            for (k, dg) in frames.iter().enumerate() {
                let t = base + k as u64 * 10_000;
                match k % 40 {
                    5 => p.commands.push(VoiceCommand::SetBypass(true)).ok(),
                    9 => p.commands.push(VoiceCommand::SetBypass(false)).ok(),
                    15 => p
                        .commands
                        .push(VoiceCommand::SetProfile(ProfileId::Far))
                        .ok(),
                    25 => p.commands.push(VoiceCommand::SetDenoise(false)).ok(),
                    31 => p.commands.push(VoiceCommand::SetDenoise(true)).ok(),
                    _ => None,
                };
                assert_eq!(p.net.on_datagram(dg, t), NetEvent::Audio);
                p.voice.run_once(t + 300);
                p.audio.fill(&mut out, t, 20_000);
            }
        });
        total += info.count_total;
    }
    assert_eq!(total, 0);
    let live = allocation_counter::measure(|| {
        std::hint::black_box(vec![1u8; 64]);
    });
    assert!(live.count_total > 0, "the counter is live in this binary");
    let v = &p.stats.voice;
    use std::sync::atomic::Ordering::Relaxed;
    assert!(v.concealed.load(Relaxed) > 0);
    assert!(v.gap_resets.load(Relaxed) > 0);
    assert!(v.late.load(Relaxed) > 0);
    assert!(v.restarts.load(Relaxed) > 0);
}
