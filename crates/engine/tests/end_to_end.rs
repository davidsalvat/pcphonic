//! Deterministic 60 s simulation: phone sender -> lossy, jittery network -> PC receiver.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

use pcphonic_engine::{Percentiles, ReceiverConfig, receiver, sender};
use pcphonic_proto::wire::{Packet, SAMPLE_RATE, decode, encode};

const FRAME: usize = 480;
const PHONE_OFFSET_US: u64 = 3_000_000;
const TARGET: usize = 3;
const OUTPUT_LATENCY_US: u64 = 20_000;
const SEND_DELAY_US: u64 = 200;
const RUN_US: u64 = 60_000_000;
const START_US: u64 = 200_000;
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

enum Msg {
    ToPc(Vec<u8>),
    ToPhone(Vec<u8>),
}

fn delay_us(rng: &mut Lcg, allow_reorder: bool) -> u64 {
    let mut d = 4_000.0 + rng.next() * 6_000.0;
    if allow_reorder && rng.next() < 0.03 {
        d += 15_000.0;
    }
    d as u64
}

fn simulate(ppm: f64) -> Outcome {
    let phone_frame_period_us = 10_000.0 / (1.0 + ppm * 1e-6);
    let (mut cap, mut send) = sender(FRAME, 8);
    let (mut net, mut audio, stats) = receiver(ReceiverConfig {
        frame_len: FRAME,
        target_frames: TARGET,
        capacity_frames: 16,
        correction_interval: 1000,
    });
    let mut rng = Lcg(0x5EED);
    let mut inflight: BTreeMap<(u64, u64), Msg> = BTreeMap::new();
    let mut counter = 0u64;

    let (mut next_frame, mut frames_sent) = (START_US as f64, 0u64);
    let mut next_cb = START_US;
    let mut next_ping = 0u64;
    let mut buf = [0u8; 1500];
    let mut out = vec![0i16; FRAME];
    let mut samples_in = vec![0i16; FRAME];
    let mut depth_violations = 0u32;
    let mut depth_checked = 0u32;
    let mut min_depth = u64::MAX;
    let mut max_depth = 0u64;
    let mut cb_count = 0u64;

    let mut t = 0u64;
    while t < START_US + RUN_US {
        // Clock-sync pings from the PC, answered by the phone.
        if t >= next_ping {
            let n = net.make_ping(t, &mut buf);
            let d = delay_us(&mut rng, false);
            counter += 1;
            inflight.insert((t + d, counter), Msg::ToPhone(buf[..n].to_vec()));
            next_ping += 50_000;
        }
        // Phone microphone callback: one frame of audio, then send it.
        if t as f64 >= next_frame && t >= START_US {
            for (i, s) in samples_in.iter_mut().enumerate() {
                *s = ((frames_sent as usize * FRAME + i) % 200) as i16;
            }
            cap.push_samples(&samples_in, t + PHONE_OFFSET_US);
            let send_pc = t + SEND_DELAY_US;
            if let Some(n) = send.next_datagram(send_pc + PHONE_OFFSET_US, &mut buf) {
                let lost = rng.next() < 0.01;
                let d = delay_us(&mut rng, true);
                if !lost {
                    counter += 1;
                    inflight.insert((send_pc + d, counter), Msg::ToPc(buf[..n].to_vec()));
                }
            }
            frames_sent += 1;
            next_frame += phone_frame_period_us;
        }
        // Network deliveries.
        while let Some(entry) = inflight.first_entry() {
            if entry.key().0 > t {
                break;
            }
            let ((at, _), msg) = entry.remove_entry();
            match msg {
                Msg::ToPc(bytes) => {
                    net.on_datagram(&bytes, at);
                }
                Msg::ToPhone(bytes) => {
                    let Ok(Packet::Ping { id, t0 }) = decode(&bytes) else {
                        panic!("phone expects pings")
                    };
                    let t1 = at + PHONE_OFFSET_US;
                    let pong = Packet::Pong {
                        id,
                        t0,
                        t1,
                        t2: t1 + 50,
                    };
                    let n = encode(&pong, &mut buf).expect("pong fits");
                    let d = delay_us(&mut rng, false);
                    counter += 1;
                    inflight.insert((at + 50 + d, counter), Msg::ToPc(buf[..n].to_vec()));
                }
            }
        }
        // PC speaker callback.
        if t >= next_cb {
            audio.fill(&mut out, t, OUTPUT_LATENCY_US);
            cb_count += 1;
            next_cb += 10_000;
            if t > START_US + 5_000_000 {
                let depth = stats.depth_frames.load(Ordering::Relaxed);
                min_depth = min_depth.min(depth);
                max_depth = max_depth.max(depth);
                depth_checked += 1;
                if depth.abs_diff(TARGET as u64) > 1 {
                    depth_violations += 1;
                }
            }
        }
        t += 100;
    }

    let net_p = stats.network.snapshot();
    let tot = stats.total.snapshot();
    let mean = |h: &Percentiles| h.sum_us as f64 / h.count as f64;
    let stage_sum = mean(&stats.capture_to_send.snapshot())
        + mean(&net_p)
        + mean(&stats.jitter_wait.snapshot())
        + mean(&stats.output.snapshot());
    let o = Outcome {
        frames_sent,
        lost: stats.lost.load(Ordering::Relaxed),
        silence: stats.silence_frames.load(Ordering::Relaxed),
        dropped: stats.samples_dropped.load(Ordering::Relaxed),
        duplicated: stats.samples_duplicated.load(Ordering::Relaxed),
        shed: stats.frames_shed.load(Ordering::Relaxed),
        late: stats.late.load(Ordering::Relaxed),
        network_p50_us: net_p.p50_us,
        network_count: net_p.count,
        total_count: tot.count,
        total_mean_us: mean(&tot),
        stage_sum_us: stage_sum,
        depth_violations,
        depth_checked,
        min_depth,
        max_depth,
    };
    println!(
        "ppm {ppm}: {o:?} callbacks {cb_count} total p50 {} drift {:?} ppm offset {:?}",
        tot.p50_us,
        net.clock_drift_ppm(),
        net.clock_offset_us()
    );
    o
}

#[derive(Debug)]
struct Outcome {
    frames_sent: u64,
    lost: u64,
    silence: u64,
    dropped: u64,
    #[allow(dead_code)]
    duplicated: u64,
    shed: u64,
    late: u64,
    network_p50_us: u64,
    network_count: u64,
    total_count: u64,
    total_mean_us: f64,
    stage_sum_us: f64,
    depth_violations: u32,
    depth_checked: u32,
    min_depth: u64,
    max_depth: u64,
}

fn assert_common(o: &Outcome) {
    let loss_pct = o.lost as f64 * 100.0 / o.frames_sent as f64;
    assert!((loss_pct - 1.0).abs() <= 0.5, "loss {loss_pct:.2}%");
    assert!(
        o.network_p50_us.abs_diff(7_000) <= 1_000,
        "network p50 {} us",
        o.network_p50_us
    );
    assert_eq!(o.network_count, o.total_count);
    assert!(
        (o.total_mean_us - o.stage_sum_us).abs() <= 100.0,
        "total {} vs stages {}",
        o.total_mean_us,
        o.stage_sum_us
    );
    assert!(o.silence <= o.lost, "silence {} lost {}", o.silence, o.lost);
    assert_eq!(o.shed, 0);
    // Held-frame depth dips below target+-1 only transiently, while a lost frame (a hole) or a
    // delayed one passes through the buffer.
    assert!(
        o.depth_violations * 100 <= o.depth_checked,
        "{} of {} callbacks outside target +-1",
        o.depth_violations,
        o.depth_checked
    );
    assert_eq!(SAMPLE_RATE, 48_000);
}

/// The brief's scenario: the phone audio clock is 40 ppm fast.
#[test]
fn sixty_seconds_over_a_lossy_jittery_network() {
    let o = simulate(40.0);
    assert_common(&o);
    // 40 ppm is only 115 samples in 60 s, below the half-frame threshold that triggers a drop,
    // so no drop is expected here (see the 500 ppm test); depth must still stay bounded.
    assert!(
        o.min_depth >= 1 && o.max_depth <= TARGET as u64 + 1,
        "{o:?}"
    );
}

/// Same network with a clock error large enough (500 ppm: 30 ms in 60 s) that correction must act.
#[test]
fn drift_is_corrected_and_depth_stays_near_target() {
    let o = simulate(500.0);
    assert_common(&o);
    assert!(o.dropped > 0, "drift corrected: {o:?}");
    assert!(
        o.min_depth >= 1 && o.max_depth <= TARGET as u64 + 1,
        "{o:?}"
    );
    assert!(o.late < 10, "{o:?}");
}
