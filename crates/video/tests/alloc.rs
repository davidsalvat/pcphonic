//! The hot paths allocate nothing after `new()`.
//!
//! A separate test binary: `allocation_counter` replaces the global allocator of every binary
//! that uses it. Its counts are per thread, so everything runs on the test's own thread.

use pcphonic_video::MAX_FRAGMENT_PAYLOAD as S;
use pcphonic_video::fec::{FecDecoder, FecEncoder, FixedMask, parity_count};

#[test]
fn fec_hot_path_does_not_allocate() {
    let mut enc = FecEncoder::new();
    let mut dec = FecDecoder::new();
    let max = 512 + 103;
    let data = vec![0x5Au8; 512 * S];
    let mut block = vec![0u8; max * S];
    for k in [1usize, 7, 64, 512] {
        for pct in [10u8, 20] {
            let m = parity_count(k, pct);
            let mut present = FixedMask::new();
            for i in 1..k + m {
                present.set(i);
            }
            let info = allocation_counter::measure(|| {
                let (d, p) = block.split_at_mut(k * S);
                d.copy_from_slice(&data[..k * S]);
                enc.encode(d, k, &mut p[..m * S]).expect("encode");
                dec.recover(&mut block[..(k + m) * S], k, m, &present)
                    .expect("recover");
            });
            assert_eq!(info.count_total, 0, "k = {k}, pct = {pct}");
        }
    }
}

/// The counter is live in this binary: building a coder allocates.
#[test]
fn counter_sees_allocations() {
    let info = allocation_counter::measure(|| {
        let _ = std::hint::black_box(FecEncoder::new());
    });
    assert!(info.count_total > 0);
}

#[test]
fn fragment_does_not_allocate() {
    use pcphonic_video::{AccessUnit, Fragmenter};
    let mut f = Fragmenter::new(0);
    let data = vec![0x33u8; 583_676];
    for len in [1usize, 20_000, 583_676] {
        for pct in [10u8, 20] {
            let au = AccessUnit {
                data: &data[..len],
                frame_id: 1,
                capture_time_us: 2,
                keyframe: true,
            };
            let info = allocation_counter::measure(|| {
                let batch = f.fragment(&au, pct).expect("fragment");
                let mut bytes = 0usize;
                for fr in batch.iter() {
                    bytes += fr.payload.len();
                }
                std::hint::black_box(bytes);
            });
            assert_eq!(info.count_total, 0, "len = {len}, pct = {pct}");
        }
    }
}

#[test]
fn reassembly_does_not_allocate() {
    use pcphonic_video::{AccessUnit, Fragment, Fragmenter, Reassembler};
    let mut f = Fragmenter::new(0);
    let mut r = Reassembler::new(0);
    let data: Vec<u8> = (0..300_000u32).map(|i| (i % 253) as u8).collect();
    let mut s = 0x1234_5678_9abc_def1u64;
    let mut now = 0u64;
    for id in 0..50u32 {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        let len = 1 + (s % 300_000) as usize;
        let au = AccessUnit {
            data: &data[..len],
            frame_id: id,
            capture_time_us: now,
            keyframe: id == 0,
        };
        // Fragment outside the measurement (the sender side has its own test).
        let batch = f.fragment(&au, 20).expect("fragment");
        let m = usize::from(batch.parity_count());
        let n = batch.len();
        let headers: Vec<_> = batch.iter().map(|fr| fr.header).collect();
        let payloads: Vec<&[u8]> = batch.iter().map(|fr| fr.payload).collect();
        let drop_from = (s >> 32) as usize % n;
        let drops = (s >> 16) as usize % (m + 1);
        now += 16_667;
        let info = allocation_counter::measure(|| {
            for i in 0..n {
                if i >= drop_from && i < drop_from + drops {
                    continue;
                }
                r.push(
                    &Fragment {
                        header: headers[i],
                        payload: payloads[i],
                    },
                    now,
                );
            }
            r.tick(now);
            while let Some(frame) = r.take_ready() {
                std::hint::black_box(frame.data.len());
            }
            r.drain_events(|e| {
                std::hint::black_box(e);
            });
            r.fragment_accounting(|e, g| {
                std::hint::black_box((e, g));
            });
        });
        assert_eq!(info.count_total, 0, "frame {id}");
    }
}

#[test]
fn keyframe_policy_does_not_allocate() {
    use pcphonic_video::{FrameClose, KeyframeGate, KeyframeRequester};
    let mut k = KeyframeRequester::new();
    let mut g = KeyframeGate::new();
    let info = allocation_counter::measure(|| {
        for id in 0..2_000u32 {
            let t = u64::from(id) * 16_667;
            let ev = if id % 97 == 5 {
                FrameClose::Lost { frame_id: id }
            } else {
                FrameClose::Delivered {
                    frame_id: id,
                    keyframe: id % 300 == 0,
                    recovered: 0,
                }
            };
            k.on_close(ev, t);
            if k.poll(t) {
                std::hint::black_box(g.on_request(t));
            }
        }
        k.reset();
        g.reset();
    });
    assert_eq!(info.count_total, 0);
}

#[test]
fn reports_do_not_allocate() {
    use pcphonic_video::{FrameClose, ReportBuilder};
    let mut b = ReportBuilder::new();
    let info = allocation_counter::measure(|| {
        for id in 0..5_000u32 {
            let t = u64::from(id) * 16_667;
            b.on_close(FrameClose::Delivered {
                frame_id: id,
                keyframe: false,
                recovered: id % 3,
            });
            b.on_fragments(20, 19);
            b.on_frame_complete(t, t + 9_000 + u64::from(id % 7) * 300);
            b.on_decoded(id, 3_000);
            std::hint::black_box(b.poll(t));
        }
    });
    assert_eq!(info.count_total, 0);
}

#[test]
fn rate_controller_does_not_allocate() {
    use pcphonic_video::{QualityStep, RateController, VideoReport};
    let mut c = RateController::new(0);
    let info = allocation_counter::measure(|| {
        for i in 0..3_000u64 {
            let t = i * 16_667;
            if i % 3 == 0 {
                let r = VideoReport {
                    report_seq: (i / 3) as u16,
                    window_us: 50_000,
                    frames_delivered: 3,
                    frames_lost: u16::from(i % 300 == 0),
                    fragments_expected: 60,
                    fragments_received: 59,
                    fragments_lost: 1,
                    delay_min_us: 5_000 + (i % 40) as u32 * 500,
                    decode_time_max_us: 8_000,
                    ..VideoReport::default()
                };
                c.on_report(&r, t);
            }
            c.on_queue((i % 50) as u32 * 1_000, t);
            if i == 1_000 {
                c.limit_step(QualityStep::P720p60);
                c.on_oversized_frame(t);
            }
            std::hint::black_box(c.decide(t));
        }
    });
    assert_eq!(info.count_total, 0);
}
