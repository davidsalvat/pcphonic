//! Playout: turns the jitter buffer into a continuous sample stream for the audio output
//! callback, absorbing the small clock-rate difference between phone and PC by dropping or
//! repeating one sample every `correction_interval` output samples.
//!
//! The delay (depth) is measured continuously in samples as
//! `held * frame_len + unread samples of the current frame`. Because frames arrive a whole
//! frame at a time this value is a sawtooth, so it is smoothed with an exponential moving
//! average before being compared with the target. The sawtooth's mean sits half a frame
//! below its peak, which the comparison compensates for.
//!
//! Real-time contract: `fill` allocates nothing, takes no locks, logs nothing and does no
//! I/O. Its work is bounded by `out.len()` plus at most `capacity` skipped frames.

use crate::jitter::{JitterBuffer, Pop};

/// Smoothing factor of the depth average per output sample (time constant ~8192 samples,
/// about 170 ms at 48 kHz).
const SMOOTHING: f32 = 1.0 / 8192.0;

/// Repeats start when the smoothed depth is more than `frame_len / 128` (3.75 samples at
/// 480) below target. The depth is a sawtooth of peak-to-peak `frame_len`; a first-order
/// average with time constant `1 / SMOOTHING` leaves a ripple of roughly
/// `frame_len^2 / (2 * tau)` peak-to-peak (about 14 samples at 480 and 8192). A zero margin
/// makes the nominal lockstep case dither; a large one leaves the sawtooth low point under
/// one frame and the buffer runs dry. The value was found with the slow-sender tests
/// (a 7-sample margin already left missing frames at target 2).
///
/// Consequence: a slow phone clock pins the controller at this low edge, so the low point
/// of the sawtooth is about `target - 1` frames. Noisy wifi therefore needs a higher target
/// than the minimum that keeps a perfectly regular stream gap-free.
const REPEAT_MARGIN_DIV: f32 = 128.0;

/// Frames of smoothed excess delay (above target) that trigger whole-frame shedding.
const SHED_EXCESS_FRAMES: f32 = 2.0;

/// What one call to [`Playout::fill`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FillReport {
    /// Frames taken from the jitter buffer and played.
    pub frames_played: u32,
    /// Frames that did not arrive in time and were played as silence.
    pub frames_missing: u32,
    /// Input samples skipped by the one-sample drift correction (to reduce delay).
    pub samples_dropped: u32,
    /// Output samples repeated by the one-sample drift correction (to increase delay).
    pub samples_duplicated: u32,
    /// Whole stored frames discarded to recover from a burst or stall.
    pub frames_shed: u32,
    /// Frames played as silence because nothing had arrived yet (the stream is late, not
    /// lost): the playhead waits instead of skipping, so the delay grows by one frame.
    pub frames_underrun: u32,
    /// Output samples that were silence because the buffer was still filling (not drift or loss).
    pub samples_silent: u32,
}

#[derive(Debug)]
pub struct Playout {
    jitter: JitterBuffer,
    /// Frame currently being played.
    current: Vec<i16>,
    /// Next unread sample in `current`; `== current.len()` means a new frame is needed.
    pos: usize,
    correction_interval: u32,
    /// Output samples since the last correction opportunity. Persists across calls.
    since_correction: u32,
    /// Smoothed depth in samples; valid only when `smoothed_ready`.
    smoothed: f32,
    smoothed_ready: bool,
}

impl Playout {
    pub fn new(jitter: JitterBuffer, correction_interval: u32) -> Self {
        let frame_len = jitter.frame_len();
        Self {
            jitter,
            current: vec![0; frame_len],
            pos: frame_len,
            correction_interval: correction_interval.max(1),
            since_correction: 0,
            smoothed: 0.0,
            smoothed_ready: false,
        }
    }

    pub fn jitter_mut(&mut self) -> &mut JitterBuffer {
        &mut self.jitter
    }

    /// Current delay in samples: stored frames plus the unread part of the current frame.
    pub fn depth_samples(&self) -> usize {
        self.jitter.depth() * self.current.len() + (self.current.len() - self.pos)
    }

    /// Fills `out` completely: audio when available, silence while buffering, missing or in
    /// underrun.
    pub fn fill(&mut self, out: &mut [i16]) -> FillReport {
        let mut report = FillReport::default();
        let fl = self.current.len() as f32;
        let target = (self.jitter.target() * self.current.len()) as f32;
        let mut i = 0;
        while i < out.len() {
            if !self.ensure_frame(&mut report) {
                out[i..].fill(0);
                report.samples_silent += (out.len() - i) as u32;
                break;
            }
            self.smoothed += (self.depth_samples() as f32 - self.smoothed) * SMOOTHING;
            self.since_correction += 1;
            let due = self.since_correction >= self.correction_interval;
            let mut drop_now = false;
            let mut repeat_now = false;
            if due {
                self.since_correction = 0;
                // The mean of the sawtooth is half a frame below its peak.
                let error = self.smoothed + fl / 2.0 - target;
                drop_now = error > fl / 2.0;
                repeat_now = error < -fl / REPEAT_MARGIN_DIV;
            }
            if drop_now {
                // Skip one input sample.
                self.pos += 1;
                report.samples_dropped += 1;
                if !self.ensure_frame(&mut report) {
                    out[i..].fill(0);
                    report.samples_silent += (out.len() - i) as u32;
                    break;
                }
            }
            out[i] = self.current[self.pos];
            if repeat_now {
                // Emit this sample again on the next output slot.
                report.samples_duplicated += 1;
            } else {
                self.pos += 1;
            }
            i += 1;
        }
        report
    }

    /// Makes sure `current` has an unread sample. Returns `false` while buffering.
    fn ensure_frame(&mut self, report: &mut FillReport) -> bool {
        if self.pos < self.current.len() {
            return true;
        }
        self.shed_excess(report);
        match self.jitter.pop_into(&mut self.current) {
            Pop::Frame => report.frames_played += 1,
            Pop::Missing => report.frames_missing += 1,
            Pop::Underrun => report.frames_underrun += 1,
            Pop::Buffering => {
                self.smoothed_ready = false;
                return false;
            }
        }
        self.pos = 0;
        if !self.smoothed_ready {
            // Start from the sawtooth mean of the depth just observed.
            self.smoothed = self.depth_samples() as f32 - self.current.len() as f32 / 2.0;
            self.smoothed_ready = true;
        }
        true
    }

    /// Burst or stall recovery: when the smoothed delay is far above target, whole stored
    /// frames are discarded down to the target, because one-sample corrections would take
    /// seconds to catch up. Not part of normal drift correction.
    fn shed_excess(&mut self, report: &mut FillReport) {
        if !self.smoothed_ready {
            return;
        }
        let fl = self.current.len() as f32;
        let target = (self.jitter.target() * self.current.len()) as f32;
        if self.smoothed + fl / 2.0 - target <= SHED_EXCESS_FRAMES * fl {
            return;
        }
        let mut shed = 0u32;
        for _ in 0..self.jitter.capacity() {
            if self.jitter.depth() <= self.jitter.target() {
                break;
            }
            if self.jitter.skip_one() {
                shed += 1;
            }
        }
        report.frames_shed += shed;
        self.smoothed = (self.smoothed - fl * shed as f32).max(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jitter::Push;

    const FL: usize = 480;

    /// Frame whose samples are a ramp starting at `seq * FL`, so playback order is checkable.
    fn ramp(seq: u32) -> Vec<i16> {
        (0..FL)
            .map(|i| ((seq as usize * FL + i) % 30000) as i16)
            .collect()
    }

    fn playout(target: usize, interval: u32) -> Playout {
        Playout::new(JitterBuffer::new(16, FL, target), interval)
    }

    #[test]
    fn no_error_is_bit_exact() {
        let mut p = playout(2, 1000);
        let mut expected = Vec::new();
        let mut got = Vec::new();
        // Lockstep: nominal depth is `target` frames before each fill.
        p.jitter_mut().push(0, &ramp(0));
        let mut out = vec![0i16; FL];
        for seq in 1..100u32 {
            p.jitter_mut().push(seq, &ramp(seq));
            let r = p.fill(&mut out);
            assert_eq!(r.frames_played, 1);
            assert_eq!(r.samples_dropped + r.samples_duplicated + r.frames_shed, 0);
            got.extend_from_slice(&out);
            expected.extend(ramp(seq - 1));
        }
        assert_eq!(got, expected);
    }

    #[test]
    fn excess_depth_drops_one_sample_per_interval() {
        let mut p = playout(2, 1000);
        // Depth is target + 1 frame before every fill.
        for seq in 0..2 {
            p.jitter_mut().push(seq, &ramp(seq));
        }
        let mut out = vec![0i16; FL];
        let mut dropped = 0;
        for seq in 2..102u32 {
            p.jitter_mut().push(seq, &ramp(seq));
            let r = p.fill(&mut out);
            assert_eq!(r.samples_duplicated + r.frames_shed, 0);
            dropped += r.samples_dropped;
        }
        assert_eq!(dropped, 48_000 / 1000);
    }

    /// Feeds one frame per 480 output samples and consumes with callbacks of 441 samples.
    /// Returns (total samples dropped, mean depth error over the last `measure` samples).
    fn run_441(p: &mut Playout, preload: u32, total: usize, measure: usize) -> (u32, f32) {
        for seq in 0..preload {
            p.jitter_mut().push(seq, &ramp(seq));
        }
        let mut next_seq = preload;
        let mut out = vec![0i16; 441];
        let (mut produced, mut dropped) = (0usize, 0u32);
        let (mut sum, mut n) = (0f64, 0u32);
        while produced < total {
            while next_seq as usize * FL <= produced + (preload as usize - 1) * FL {
                p.jitter_mut().push(next_seq, &ramp(next_seq));
                next_seq += 1;
            }
            let r = p.fill(&mut out);
            assert_eq!(r.frames_missing, 0);
            dropped += r.samples_dropped;
            produced += out.len();
            if produced + measure >= total {
                sum += (p.depth_samples() + FL / 2) as f64 - (p.jitter_mut().target() * FL) as f64;
                n += 1;
            }
        }
        (dropped, (sum / f64::from(n)) as f32)
    }

    #[test]
    fn excess_depth_converges_with_441_sample_callbacks() {
        let mut p = playout(2, 1000);
        // Start one frame above target; 240 drops (240_000 samples) bring it to the band edge.
        let (dropped, error) = run_441(&mut p, 3, 480_000, 48_000);
        assert!((50..=320).contains(&dropped), "dropped {dropped}");
        // Mean depth error is within half a frame (plus measurement slack).
        assert!(error.abs() <= FL as f32 / 2.0 + 100.0, "error {error}");
    }

    /// Sender whose frame period is `480 * (1 + ppm / 1e6)` output samples, consumed with
    /// callbacks of `cb` samples; arrivals are drained at the start of each callback.
    /// Returns (frames missing after the first played frame, max depth in frames).
    fn run_sender(ppm: f64, cb: usize, target: usize, total: usize) -> (u32, usize) {
        let mut p = playout(target, 1000);
        let period = FL as f64 * (1.0 + ppm / 1e6);
        let mut out = vec![0i16; cb];
        let (mut next_seq, mut produced) = (0u32, 0usize);
        let (mut started, mut missing, mut max_depth) = (false, 0u32, 0usize);
        while produced < total {
            while f64::from(next_seq) * period <= produced as f64 {
                p.jitter_mut().push(next_seq, &ramp(next_seq));
                next_seq += 1;
            }
            let r = p.fill(&mut out);
            started |= r.frames_played > 0;
            if started {
                missing += r.frames_missing;
                max_depth = max_depth.max(p.jitter_mut().depth());
            }
            produced += cb;
        }
        (missing, max_depth)
    }

    #[test]
    fn slow_sender_300ppm_480_callbacks_never_goes_silent() {
        // About ten simulated minutes at 48 kHz.
        let (missing, _) = run_sender(300.0, 480, 2, 48_000 * 600);
        assert_eq!(missing, 0);
        let (missing, _) = run_sender(300.0, 480, 3, 48_000 * 600);
        assert_eq!(missing, 0);
    }

    #[test]
    fn slow_sender_other_callback_sizes_never_go_silent() {
        for cb in [441, 160] {
            for ppm in [50.0, 300.0] {
                let (missing, _) = run_sender(ppm, cb, 2, 48_000 * 120);
                assert_eq!(missing, 0, "cb {cb} ppm {ppm}");
            }
        }
    }

    #[test]
    fn fast_sender_300ppm_keeps_depth_bounded_and_never_goes_silent() {
        for target in [2, 3] {
            let (missing, max_depth) = run_sender(-300.0, 480, target, 48_000 * 600);
            assert_eq!(missing, 0);
            assert!(max_depth <= target + 3, "max depth {max_depth}");
        }
    }

    #[test]
    fn single_stray_far_datagram_does_not_interrupt_playback() {
        let mut p = playout(2, 1000);
        p.jitter_mut().push(0, &ramp(0));
        let mut out = vec![0i16; FL];
        for seq in 1..20u32 {
            p.jitter_mut().push(seq, &ramp(seq));
            if seq == 10 {
                assert_eq!(p.jitter_mut().push(50_000, &ramp(0)), Push::TooFarAhead);
            }
            let r = p.fill(&mut out);
            assert_eq!((r.frames_played, r.frames_missing), (1, 0));
            assert_eq!(out, ramp(seq - 1));
        }
    }

    #[test]
    fn deficit_duplicates() {
        let mut p = playout(3, 1000);
        for seq in 0..3 {
            p.jitter_mut().push(seq, &ramp(seq));
        }
        let mut out = vec![0i16; FL];
        // Consume two frames without replacing them, then run lockstep at depth 2.
        p.fill(&mut out);
        p.fill(&mut out);
        let mut dup = 0;
        for seq in 3..103u32 {
            p.jitter_mut().push(seq, &ramp(seq));
            let r = p.fill(&mut out);
            assert_eq!(r.samples_dropped + r.frames_shed, 0);
            assert_eq!(r.frames_missing, 0);
            dup += r.samples_duplicated;
        }
        // One per 1000 samples once the smoothed depth has settled (a few intervals).
        assert!((44..=48).contains(&dup), "dup {dup}");
    }

    /// Exactly 100 frames/s with one 40 ms arrival stall: frames 50..54 are delayed and land
    /// together with frame 54; none is lost. Returns (late, missing, underrun, shed, played,
    /// periods with silence after the stall, final depth).
    fn run_stall_40ms(target: usize) -> (u32, u32, u32, u32, u32, u32, usize) {
        let mut p = playout(target, 1000);
        let mut out = vec![0i16; FL];
        let (mut late, mut missing, mut underrun, mut shed, mut played) = (0, 0, 0, 0, 0);
        let mut silent_after = 0;
        let mut last_played: Option<i16> = None;
        for period in 0..1_000u32 {
            let arrivals: Vec<u32> = match period {
                50..=53 => Vec::new(),
                54 => (50..=54).collect(),
                _ => vec![period],
            };
            for seq in arrivals {
                match p.jitter_mut().push(seq, &ramp(seq)) {
                    Push::Stored => {}
                    Push::Late => late += 1,
                    other => panic!("seq {seq}: {other:?}"),
                }
            }
            let r = p.fill(&mut out);
            missing += r.frames_missing;
            underrun += r.frames_underrun;
            shed += r.frames_shed;
            played += r.frames_played;
            if period > 60 && (r.frames_underrun > 0 || r.frames_missing > 0) {
                silent_after += 1;
            }
            if r.frames_played > 0 && r.frames_underrun == 0 {
                // Ramps only increase within the stream (modulo 30 000), so a frame played
                // twice or out of order shows as a step back that is not a wrap.
                if let Some(prev) = last_played
                    && out[0] < prev
                {
                    assert!(
                        prev - out[0] > 20_000,
                        "order broken: {prev} then {}",
                        out[0]
                    );
                }
                last_played = Some(out[FL - 1]);
            }
        }
        let depth = p.jitter_mut().depth();
        (late, missing, underrun, shed, played, silent_after, depth)
    }

    #[test]
    fn stall_of_40ms_without_loss_causes_no_late_or_lost_frames() {
        for target in [2, 4] {
            let (late, missing, underrun, shed, played, silent_after, depth) =
                run_stall_40ms(target);
            assert_eq!(late, 0, "target {target}: late frames after the stall");
            assert_eq!(missing, 0, "target {target}: nothing was lost");
            // Silence only while frames were held back (at most the 4 delayed periods).
            assert!(
                (1..=4).contains(&underrun),
                "target {target}: underrun {underrun}"
            );
            assert_eq!(silent_after, 0, "target {target}: silence after the stall");
            // Every frame is played or shed (the stall's extra delay), none twice.
            let held = depth as u32;
            assert_eq!(
                played + shed + held,
                1_000,
                "target {target}: played {played} shed {shed} held {held}"
            );
            assert!(
                depth.abs_diff(target) <= 1,
                "target {target}: depth {depth} back near target"
            );
        }
    }

    #[test]
    fn stall_then_burst_recovers() {
        let target = 3;
        let mut p = playout(target, 1000);
        let mut out = vec![0i16; FL];
        let mut seq_in = 0u32;
        // Warm up: frames arrive one per 10 ms and the output runs in lockstep.
        for _ in 0..10 {
            p.jitter_mut().push(seq_in, &ramp(seq_in));
            seq_in += 1;
            p.fill(&mut out);
        }
        // 300 ms stall: output keeps running, nothing arrives. The playhead first waits
        // (underrun: the delay grows) and gives up only once the window would overflow
        // (capacity 16 - target 3 - 2 = 11 periods); the frames it gave up on are lost.
        let (mut silent, mut underrun, mut missing) = (0, 0, 0);
        for _ in 0..30 {
            let r = p.fill(&mut out);
            silent += r.frames_missing + r.frames_underrun;
            underrun += r.frames_underrun;
            missing += r.frames_missing;
        }
        assert!(
            silent >= 27,
            "expected silence during the stall, got {silent}"
        );
        assert_eq!(underrun, 11, "bounded wait");
        // Burst: the 30 delayed frames plus the ones sent meanwhile arrive at once.
        let (mut late, mut too_far) = (0, 0);
        let burst_end = seq_in + 30 + 10;
        while seq_in < burst_end {
            match p.jitter_mut().push(seq_in, &ramp(seq_in)) {
                Push::Late => late += 1,
                Push::TooFarAhead => too_far += 1,
                _ => {}
            }
            seq_in += 1;
        }
        // Only the frames given up on are late; the waited-for ones fill the window.
        assert_eq!(late, missing, "late {late} missing {missing}");
        // Only the frames sent beyond the stall itself can overflow the window.
        assert!(too_far <= 10, "too far {too_far}");
        // Resume normal pace (one frame in, one out) and check the delay converges.
        let (mut shed, mut drift, mut late_after) = (0, 0, 0);
        for _ in 0..100 {
            if p.jitter_mut().push(seq_in, &ramp(seq_in)) == Push::Late {
                late_after += 1;
            }
            seq_in += 1;
            let r = p.fill(&mut out);
            shed += r.frames_shed;
            drift += r.samples_dropped;
        }
        assert_eq!(late_after, 0, "no late storm after the burst");
        let depth = p.jitter_mut().depth();
        assert!(
            depth.abs_diff(target) <= 1,
            "depth {depth} not within one frame of target {target}"
        );
        assert!(shed >= 1, "the burst must be shed");
        assert!(shed <= 10, "shed {shed}");
        // One-sample corrections stay at the configured rate: at most 1 per 1000 samples.
        assert!(drift <= 48, "drift {drift}");
    }
}
