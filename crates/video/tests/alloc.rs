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
