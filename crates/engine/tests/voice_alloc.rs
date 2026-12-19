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

/// The MicEvent path (3b): `NetSide` de-duplicating and queueing events into ring A, and the
/// stage applying them between frames, allocates nothing either.
#[test]
fn no_allocation_on_the_mic_event_path() {
    use pcphonic_proto::datagram::{MicEvent, MicHeader, encode_mic, encode_mic_event, event_kind};
    use pcphonic_proto::{CODEC_PCM_I16LE, ModuleId, ModuleOpen};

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
    assert!(p.net.start_stream(&ModuleOpen {
        module: ModuleId::Mic as u8,
        sample_rate: SAMPLE_RATE,
        samples_per_frame: FL as u16,
        codec: CODEC_PCM_I16LE,
    }));
    let pcm = [100i16; FL];
    let frames: Vec<Vec<u8>> = (0..400u32)
        .map(|seq| {
            let h = MicHeader {
                seq,
                capture_time_us: u64::from(seq) * 10_000,
                send_time_us: u64::from(seq) * 10_000 + 100,
                codec: CODEC_PCM_I16LE,
                samples: FL as u16,
            };
            let mut out = vec![0u8; 1500];
            let n = encode_mic(&h, &pcm, &mut out).expect("encode");
            out.truncate(n);
            out
        })
        .collect();
    // One event every 7 frames, cycling through the known kinds and an unknown one.
    let events: Vec<Vec<u8>> = (0..60u16)
        .map(|s| {
            let e = MicEvent {
                event_seq: s,
                capture_time_us: u64::from(s) * 70_000,
                kind: [
                    event_kind::PROXIMITY,
                    event_kind::POSTURE,
                    event_kind::HANDLING,
                    event_kind::OWN_VIBRATION,
                    200,
                ][usize::from(s % 5)],
                value: i16::from(s % 2 == 0),
            };
            let mut out = vec![0u8; 64];
            let n = encode_mic_event(&e, &mut out).expect("encode");
            out.truncate(n);
            out
        })
        .collect();
    let mut out = vec![0i16; FL];
    let info = allocation_counter::measure(|| {
        for (k, dg) in frames.iter().enumerate() {
            let t = k as u64 * 10_000;
            if k % 7 == 0 {
                let ev = &events[(k / 7) % events.len()];
                // The event and its two repeats, before the frame.
                for _ in 0..3 {
                    p.net.on_quic_datagram(ev, t);
                }
            }
            assert_eq!(p.net.on_quic_datagram(dg, t), NetEvent::Audio);
            p.voice.run_once(t + 300);
            p.audio.fill(&mut out, t, 20_000);
        }
    });
    assert_eq!(info.count_total, 0);
    use std::sync::atomic::Ordering::Relaxed;
    assert_eq!(
        p.stats.voice.events.load(Relaxed),
        58,
        "one per event, repeats removed"
    );
    assert_eq!(p.stats.ignored.load(Relaxed), 0);
}

/// The automatic profile (3b): sensor events that switch the profile (Ear, Hand, Table, the
/// leveler's lowered maximum and its ramp) and a handling span that ducks the denoiser
/// allocate nothing either.
#[test]
fn no_allocation_with_automatic_profile_switches() {
    use pcphonic_proto::datagram::posture;
    use pcphonic_proto::datagram::{MicEvent, MicHeader, encode_mic, encode_mic_event, event_kind};
    use pcphonic_proto::{CODEC_PCM_I16LE, ModuleId, ModuleOpen};

    let mut p = receiver_with_voice(
        ReceiverConfig {
            frame_len: FL,
            target_frames: 3,
            capacity_frames: 16,
            correction_interval: 1_000,
        },
        VoiceConfig {
            profile: ProfileId::Far,
            less_delay: false,
            denoise: true,
        },
    );
    p.voice.set_auto(true);
    p.voice.warm_up();
    assert!(p.net.start_stream(&ModuleOpen {
        module: ModuleId::Mic as u8,
        sample_rate: SAMPLE_RATE,
        samples_per_frame: FL as u16,
        codec: CODEC_PCM_I16LE,
    }));
    // The phone moving around, 2.5 s per position, in silence (VAD 0, so every switch is
    // allowed) but for 0.6 s of a close "voice" at the ear (Ear needs one): RNNoise reads a
    // steady 440 Hz tone as speech. Made before the measurement.
    const VOICE_FRAMES: usize = 60;
    let voice: Vec<i16> = (0..VOICE_FRAMES * FL)
        .map(|n| {
            let t = n as f32 / SAMPLE_RATE as f32;
            (3_000.0 * (2.0 * std::f32::consts::PI * 440.0 * t).sin()) as i16
        })
        .collect();
    let silence = [0i16; FL];
    let positions: [&[(u8, i16)]; 4] = [
        &[
            (event_kind::PROXIMITY, 1),
            (event_kind::POSTURE, i16::from(posture::HANDHELD)),
        ],
        &[(event_kind::PROXIMITY, 0)],
        &[(event_kind::POSTURE, i16::from(posture::LYING_STILL))],
        &[(event_kind::HANDLING, 1)],
    ];
    let mut out = vec![0i16; FL];
    let mut event_seq = 0u16;
    // Room for every switch, made before the measurement.
    let mut seen = Vec::with_capacity(8);
    let mut dg = vec![0u8; 1500];
    let mut ev = vec![0u8; 64];
    let info = allocation_counter::measure(|| {
        for seq in 0..1_100u32 {
            let t = u64::from(seq) * 10_000;
            if seq % 250 == 0 {
                let at = (seq / 250) as usize;
                for &(kind, value) in positions.get(at).copied().unwrap_or(&[]) {
                    let e = MicEvent {
                        event_seq,
                        capture_time_us: t,
                        kind,
                        value,
                    };
                    event_seq += 1;
                    let n = encode_mic_event(&e, &mut ev).expect("encode");
                    p.net.on_quic_datagram(&ev[..n], t);
                }
            }
            let h = MicHeader {
                seq,
                capture_time_us: t,
                send_time_us: t + 100,
                codec: CODEC_PCM_I16LE,
                samples: FL as u16,
            };
            let k = seq as usize * FL;
            let pcm = voice.get(k..k + FL).unwrap_or(&silence);
            let n = encode_mic(&h, pcm, &mut dg).expect("encode");
            assert_eq!(p.net.on_quic_datagram(&dg[..n], t), NetEvent::Audio);
            p.voice.run_once(t + 300);
            p.audio.fill(&mut out, t, 20_000);
            if seen.last() != Some(&p.voice.profile()) && seen.len() < seen.capacity() {
                seen.push(p.voice.profile());
            }
        }
    });
    assert_eq!(info.count_total, 0);
    assert_eq!(
        seen,
        [
            ProfileId::Far,
            ProfileId::Ear,
            ProfileId::Hand,
            ProfileId::Table
        ],
        "the switches happened"
    );
}
