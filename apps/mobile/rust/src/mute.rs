//! Phone-side mute and voice level, until the PC owns them (spec §13.3 "Older PC", §13.5).
//!
//! The mic button mutes on the phone: the capture is multiplied by a 10 ms linear ramp down to
//! zero and keeps flowing as silence, so the PC sees a steady stream and hears no click. The
//! button's glow reads [`LevelMeter`], a peak written by the capture callback (after the mute
//! gain, so a muted phone shows no voice) and read without locks.
//!
//! [`MUTE`] and [`LEVEL`] are process-wide: a muted phone stays muted when the microphone is
//! reopened after an automatic reconnection; `start` sets it back to unmuted.
//!
//! Real time: everything the capture callback reaches here ([`MicGate::process`]) is relaxed
//! atomics and a scratch buffer owned by the callback. No allocation, no lock, no logging.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use pcphonic_proto::wire::SAMPLE_RATE;

/// Samples of the mute ramp: 10 ms at the capture rate (480 at 48 kHz).
pub const RAMP_SAMPLES: u32 = SAMPLE_RATE / 100;
/// Samples [`MicGate`] processes at a time; larger bursts are cut into chunks of this size.
/// AAudio bursts are a few ms, so one chunk covers a burst in practice.
pub const SCRATCH_SAMPLES: usize = 2048;

/// The mute the mic button sets (process-wide).
pub static MUTE: LocalMute = LocalMute::new();
/// The voice level the mic button shows (process-wide).
pub static LEVEL: LevelMeter = LevelMeter::new();

/// The mute target, set from any thread and read by the capture callback once per burst.
#[derive(Debug, Default)]
pub struct LocalMute {
    muted: AtomicBool,
}

impl LocalMute {
    pub const fn new() -> Self {
        Self {
            muted: AtomicBool::new(false),
        }
    }

    pub fn set(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    /// Applies the mute to `frame` in place, moving the gain at most one ramp step
    /// (1/[`RAMP_SAMPLES`]) per sample towards the current target. REAL-TIME safe.
    pub fn apply(&self, frame: &mut [i16], state: &mut RampState) {
        let target = if self.is_muted() { 0 } else { RAMP_SAMPLES };
        state.run(frame, target);
    }
}

/// Where the mute ramp is, owned by the audio thread: the gain is `step / RAMP_SAMPLES`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RampState {
    step: u32,
}

impl RampState {
    /// Starts already at `mute`'s target, so a microphone reopened while muted sends no voice.
    pub fn starting_at(mute: &LocalMute) -> Self {
        Self {
            step: if mute.is_muted() { 0 } else { RAMP_SAMPLES },
        }
    }

    /// The current gain, 0..=1.
    pub fn gain(&self) -> f32 {
        self.step as f32 / RAMP_SAMPLES as f32
    }

    fn run(&mut self, frame: &mut [i16], target: u32) {
        if self.step == target {
            // Steady state: untouched when open, silence when muted.
            if target == 0 {
                frame.fill(0);
            }
            return;
        }
        let full = RAMP_SAMPLES as i32;
        for s in frame.iter_mut() {
            if self.step < target {
                self.step += 1;
            } else if self.step > target {
                self.step -= 1;
            }
            // |s * step / full| <= |s|, so it always fits back in an i16.
            *s = (i32::from(*s) * self.step as i32 / full) as i16;
        }
    }
}

/// Peak of the voice since the last read (max-hold), as an absolute sample value.
#[derive(Debug, Default)]
pub struct LevelMeter {
    peak: AtomicU32,
}

impl LevelMeter {
    pub const fn new() -> Self {
        Self {
            peak: AtomicU32::new(0),
        }
    }

    /// Records the loudest sample of `samples`. REAL-TIME safe (one relaxed `fetch_max`).
    pub fn record(&self, samples: &[i16]) {
        let peak = samples
            .iter()
            .map(|s| u32::from(s.unsigned_abs()))
            .max()
            .unwrap_or(0);
        if peak > 0 {
            self.peak.fetch_max(peak, Ordering::Relaxed);
        }
    }

    /// The peak since the last call, 0..=1 (full scale), and starts a new one.
    pub fn take(&self) -> f32 {
        let peak = self.peak.swap(0, Ordering::Relaxed);
        (peak as f32 / 32_768.0).min(1.0)
    }
}

/// The capture callback's view of mute and level: applies [`LocalMute`] with its own ramp and
/// feeds [`LevelMeter`], through a scratch buffer it owns (AAudio's samples are read-only).
pub struct MicGate<'a> {
    mute: &'a LocalMute,
    level: &'a LevelMeter,
    ramp: RampState,
    scratch: [i16; SCRATCH_SAMPLES],
}

impl MicGate<'static> {
    /// The gate on the process-wide [`MUTE`] and [`LEVEL`].
    pub fn global() -> Self {
        Self::new(&MUTE, &LEVEL)
    }
}

impl<'a> MicGate<'a> {
    pub fn new(mute: &'a LocalMute, level: &'a LevelMeter) -> Self {
        Self {
            mute,
            level,
            ramp: RampState::starting_at(mute),
            scratch: [0; SCRATCH_SAMPLES],
        }
    }

    /// Applies mute and level to one burst and hands the result to `push` as
    /// `(samples, offset of their first sample in the burst)`. Open and steady (the usual case),
    /// the burst goes through untouched in one call. REAL-TIME safe.
    pub fn process(&mut self, samples: &[i16], mut push: impl FnMut(&[i16], usize)) {
        if !self.mute.is_muted() && self.ramp.step == RAMP_SAMPLES {
            self.level.record(samples);
            push(samples, 0);
            return;
        }
        for (k, chunk) in samples.chunks(SCRATCH_SAMPLES).enumerate() {
            let out = &mut self.scratch[..chunk.len()];
            out.copy_from_slice(chunk);
            self.mute.apply(out, &mut self.ramp);
            self.level.record(out);
            push(out, k * SCRATCH_SAMPLES);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAMP: usize = RAMP_SAMPLES as usize;

    #[test]
    fn ramp_is_ten_ms() {
        assert_eq!(RAMP_SAMPLES, 480);
    }

    #[test]
    fn ramp_has_no_step_larger_than_1_480th() {
        // 4800 = 10 * 480: the output is exactly 10 * step, so each step is visible.
        let mute = LocalMute::new();
        let mut ramp = RampState::starting_at(&mute);
        let mut out = Vec::new();
        for k in 0..6 {
            mute.set(k % 2 == 0);
            // Switch halfway through a ramp too (k = 2..): 300 samples per block.
            let mut frame = [4_800i16; 300];
            mute.apply(&mut frame, &mut ramp);
            out.extend_from_slice(&frame);
        }
        // It does move: down to 1800 (step 180) in each muted block, back to full in each open one.
        assert_eq!(out.iter().min(), Some(&1_800));
        assert_eq!(out[599], 4_800);
        let mut prev = 4_800i32;
        for &s in &out {
            assert!((i32::from(s) - prev).abs() <= 10, "step {prev} -> {s}");
            prev = i32::from(s);
        }
    }

    #[test]
    fn muted_output_is_silent_after_ramp() {
        let mute = LocalMute::new();
        let mut ramp = RampState::starting_at(&mute);
        mute.set(true);
        let mut frame = [12_000i16; RAMP];
        mute.apply(&mut frame, &mut ramp);
        assert_ne!(frame[0], 0, "the ramp starts near full gain");
        assert_eq!(frame[RAMP - 1], 0, "and reaches zero after 10 ms");
        assert_eq!(ramp.gain(), 0.0);
        for _ in 0..5 {
            let mut frame = [-30_000i16; RAMP];
            mute.apply(&mut frame, &mut ramp);
            assert!(frame.iter().all(|&s| s == 0));
        }
    }

    #[test]
    fn unmute_ramps_back_up() {
        let mute = LocalMute::new();
        mute.set(true);
        let mut ramp = RampState::starting_at(&mute);
        let mut frame = [9_600i16; RAMP];
        mute.apply(&mut frame, &mut ramp);
        assert!(frame.iter().all(|&s| s == 0), "starts muted");
        mute.set(false);
        let mut frame = [9_600i16; RAMP];
        mute.apply(&mut frame, &mut ramp);
        assert_eq!(frame[0], 20, "first step is 1/480 of full gain");
        assert!(
            frame.windows(2).all(|w| w[0] <= w[1]),
            "rises monotonically"
        );
        assert_eq!(frame[RAMP - 1], 9_600, "full gain after 10 ms");
        let mut frame = [9_600i16; RAMP];
        mute.apply(&mut frame, &mut ramp);
        assert!(frame.iter().all(|&s| s == 9_600), "then untouched");
    }

    #[test]
    fn extreme_samples_do_not_overflow() {
        let mute = LocalMute::new();
        let mut ramp = RampState::starting_at(&mute);
        mute.set(true);
        let mut frame = [i16::MIN, i16::MAX].repeat(RAMP);
        mute.apply(&mut frame, &mut ramp);
        assert!(frame[0] < 0 && frame[1] > 0);
    }

    #[test]
    fn level_meter_take_resets() {
        let level = LevelMeter::new();
        assert_eq!(level.take(), 0.0);
        level.record(&[100, -16_384, 200]);
        level.record(&[8_000]);
        assert_eq!(level.take(), 0.5, "max-hold since the last read");
        assert_eq!(level.take(), 0.0, "reset by the read");
        level.record(&[i16::MIN]);
        assert_eq!(level.take(), 1.0);
    }

    #[test]
    fn gate_passes_open_bursts_untouched_in_one_call() {
        let (mute, level) = (LocalMute::new(), LevelMeter::new());
        let mut gate = MicGate::new(&mute, &level);
        let burst: Vec<i16> = (0..5_000).map(|i| (i % 300) as i16).collect();
        let mut calls = Vec::new();
        gate.process(&burst, |s, off| calls.push((s.to_vec(), off)));
        assert_eq!(calls, vec![(burst.clone(), 0)]);
        assert_eq!(level.take(), 299.0 / 32_768.0);
    }

    #[test]
    fn gate_mutes_large_bursts_in_chunks_with_offsets() {
        let (mute, level) = (LocalMute::new(), LevelMeter::new());
        let mut gate = MicGate::new(&mute, &level);
        mute.set(true);
        let burst = vec![1_000i16; 5_000];
        let mut offsets = Vec::new();
        let mut out = Vec::new();
        gate.process(&burst, |s, off| {
            offsets.push(off);
            out.extend_from_slice(s);
        });
        assert_eq!(offsets, vec![0, SCRATCH_SAMPLES, 2 * SCRATCH_SAMPLES]);
        assert_eq!(out.len(), 5_000);
        assert!(out[RAMP..].iter().all(|&s| s == 0));
        // The level is measured after the mute: only the ramp's start shows.
        assert!(level.take() < 1_000.0 / 32_768.0);
        gate.process(&burst, |_, _| {});
        assert_eq!(level.take(), 0.0, "a muted phone shows no voice");
    }

    #[test]
    fn gate_reopened_while_muted_starts_silent() {
        let (mute, level) = (LocalMute::new(), LevelMeter::new());
        mute.set(true);
        let mut gate = MicGate::new(&mute, &level);
        let mut out = Vec::new();
        gate.process(&[5_000i16; 480], |s, _| out.extend_from_slice(s));
        assert!(out.iter().all(|&s| s == 0));
    }
}
