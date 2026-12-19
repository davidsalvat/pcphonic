//! CPU cost of the per-frame paths against the spec §8 budget ("Packetize + FEC" 1/3 ms,
//! "FEC wait + reassembly" 1/5 ms, p50/p95). Release only:
//! `cargo nextest run -p pcphonic-video --release --test timing --run-ignored ignored-only`.

use pcphonic_video::{AccessUnit, Fragment, FragmentHeader, Fragmenter, Reassembler};
use std::time::Instant;

const ITERATIONS: usize = 2_000;
/// A 1080p60 frame at 10 Mbps, and a large recovery point.
const SIZES: [usize; 2] = [20_834, 300_000];
const FEC_PCT: u8 = 20;

fn percentiles(mut us: Vec<f64>) -> (f64, f64) {
    us.sort_by(f64::total_cmp);
    (us[us.len() / 2], us[(us.len() * 95).div_ceil(100) - 1])
}

fn au_bytes(len: usize) -> Vec<u8> {
    (0..len as u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect()
}

#[test]
#[ignore = "release-only timing"]
fn packetize_and_fec_budget() {
    let mut f = Fragmenter::new(0);
    for size in SIZES {
        let data = au_bytes(size);
        let mut times = Vec::with_capacity(ITERATIONS);
        for i in 0..ITERATIONS {
            let au = AccessUnit {
                data: &data,
                frame_id: i as u32,
                capture_time_us: 0,
                keyframe: false,
            };
            let start = Instant::now();
            let batch = f.fragment(&au, FEC_PCT).expect("fragment");
            let mut bytes = 0;
            for fr in batch.iter() {
                bytes += fr.payload.len();
            }
            std::hint::black_box(bytes);
            times.push(start.elapsed().as_secs_f64() * 1e6);
        }
        let (p50, p95) = percentiles(times);
        println!("packetize + FEC, {size} B: p50 {p50:.0} µs, p95 {p95:.0} µs");
        assert!(
            p50 <= 1_000.0 && p95 <= 3_000.0,
            "{size} B: p50 {p50:.0} µs, p95 {p95:.0} µs"
        );
    }
}

#[test]
#[ignore = "release-only timing"]
fn reassembly_budget() {
    let mut f = Fragmenter::new(0);
    let mut r = Reassembler::new(0);
    let mut frame_id = 0u32;
    for size in SIZES {
        let data = au_bytes(size);
        let au = AccessUnit {
            data: &data,
            frame_id: 0,
            capture_time_us: 0,
            keyframe: false,
        };
        let batch = f.fragment(&au, FEC_PCT).expect("fragment");
        let m = usize::from(batch.parity_count());
        // The first m data fragments are lost: the most expensive rebuild at this FEC.
        let kept: Vec<(FragmentHeader, Vec<u8>)> = batch
            .iter()
            .skip(m)
            .map(|fr| (fr.header, fr.payload.to_vec()))
            .collect();
        let mut times = Vec::with_capacity(ITERATIONS);
        for _ in 0..ITERATIONS {
            frame_id = frame_id.wrapping_add(1);
            let start = Instant::now();
            for (h, p) in &kept {
                let header = FragmentHeader { frame_id, ..*h };
                r.push(&Fragment { header, payload: p }, 0);
            }
            let frame = r.take_ready().expect("frame");
            std::hint::black_box(frame.data.len());
            times.push(start.elapsed().as_secs_f64() * 1e6);
            r.drain_events(|_| {});
            r.fragment_accounting(|_, _| {});
        }
        let (p50, p95) = percentiles(times);
        println!("FEC rebuild + reassembly, {size} B, {m} lost: p50 {p50:.0} µs, p95 {p95:.0} µs");
        assert!(
            p50 <= 1_000.0 && p95 <= 5_000.0,
            "{size} B: p50 {p50:.0} µs, p95 {p95:.0} µs"
        );
    }
}
