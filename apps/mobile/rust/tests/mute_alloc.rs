//! The capture callback's mute and level path allocates nothing (spec §13.3: "no allocation, an
//! atomic target gain read per frame").
//!
//! A separate test binary: `allocation_counter` replaces the global allocator of every binary
//! that uses it. Its counts are per thread, so everything runs on the test's own thread.

use pcphonic_mobile::mute::{LevelMeter, LocalMute, MicGate, RampState, SCRATCH_SAMPLES};

#[test]
fn ramp_does_not_allocate() {
    let (mute, level) = (LocalMute::new(), LevelMeter::new());
    let mut gate = MicGate::new(&mute, &level);
    let mut ramp = RampState::starting_at(&mute);
    let burst = vec![7_000i16; 2 * SCRATCH_SAMPLES + 100];
    let mut frame = [3_000i16; 480];
    let mut pushed = 0usize;
    let info = allocation_counter::measure(|| {
        for k in 0..200 {
            // Open, ramping down, muted, ramping up: every branch of both paths.
            mute.set(k % 7 < 3);
            gate.process(&burst[..(k * 97) % burst.len()], |s, _| pushed += s.len());
            mute.apply(&mut frame, &mut ramp);
            std::hint::black_box(level.take());
        }
    });
    assert!(pushed > 0);
    assert_eq!(info.count_total, 0, "{info:?}");

    let live = allocation_counter::measure(|| {
        std::hint::black_box(vec![1u8; 64]);
    });
    assert!(live.count_total > 0, "the counter is live in this binary");
}
