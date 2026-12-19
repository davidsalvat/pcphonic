//! Compute time of the voice chain per frame (§6 "Chain compute", §7 "Real time"): over 60 s
//! of voice and noise, p99 <= 1 ms and max <= 3 ms per 10 ms frame. Meaningful in a release
//! build only, so it is `#[ignore]`d; `/measure-latency` runs it with
//! `cargo nextest run -p pcphonic-dsp --release --test voice_timing --run-ignored only --no-capture`.

mod support;

use pcphonic_dsp::voice::{ChainReport, FRAME, ProfileId, VoiceChain, VoiceConfig};
use std::time::{Duration, Instant};
use support::*;

#[test]
#[ignore = "timing: release build only"]
fn chain_compute_time() {
    let mut voice = synth_voice(60.0, 1);
    scale_rms_dbfs(&mut voice.samples, -35.0);
    let x = mix_snr(&voice.samples, &pink(voice.samples.len(), 2), 15.0);

    for less_delay in [false, true] {
        let mut chain = VoiceChain::new(VoiceConfig {
            profile: ProfileId::Hand,
            less_delay,
            denoise: true,
        });
        chain.warm_up();
        let mut times: Vec<Duration> = Vec::with_capacity(x.len() / FRAME);
        let mut report = ChainReport::default();
        for chunk in x.as_chunks::<FRAME>().0 {
            let mut buf = *chunk;
            let t = Instant::now();
            chain.process(&mut buf, &mut report);
            times.push(t.elapsed());
            std::hint::black_box(&buf);
        }
        times.sort();
        let at = |q: f64| times[((times.len() as f64 * q) as usize).min(times.len() - 1)];
        let (p50, p99, max) = (at(0.5), at(0.99), times[times.len() - 1]);
        println!(
            "less delay {less_delay}: {} frames, p50 {:.1} us, p99 {:.1} us, max {:.1} us",
            times.len(),
            p50.as_secs_f64() * 1e6,
            p99.as_secs_f64() * 1e6,
            max.as_secs_f64() * 1e6
        );
        assert!(p99 <= Duration::from_millis(1), "p99 {p99:?}");
        assert!(max <= Duration::from_millis(3), "max {max:?}");
    }
}
