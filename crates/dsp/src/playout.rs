//! Playout: turns the jitter buffer into a continuous sample stream for the audio output
//! callback, absorbing the small clock-rate difference between phone and PC by dropping or
//! repeating one sample every `correction_interval` output samples.
//!
//! Real-time contract: `fill` allocates nothing, takes no locks, logs nothing and does no
//! I/O. Its work is bounded by `out.len()` plus at most `capacity` skipped frames.

use crate::jitter::{JitterBuffer, Pop};

/// What one call to [`Playout::fill`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FillReport {
    /// Frames taken from the jitter buffer and played.
    pub frames_played: u32,
    /// Frames that did not arrive in time and were played as silence.
    pub frames_missing: u32,
    /// Input samples discarded to reduce delay: one-sample corrections plus whole frames
    /// shed when the delay grew far beyond the target (for example after a burst).
    pub samples_dropped: u32,
    /// Output samples repeated to increase delay.
    pub samples_duplicated: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Correction {
    None,
    Drop,
    Repeat,
}

#[derive(Debug)]
pub struct Playout {
    jitter: JitterBuffer,
    /// Frame currently being played.
    current: Vec<i16>,
    /// Next unread sample in `current`; `== current.len()` means a new frame is needed.
    pos: usize,
    /// Applied to the current frame, decided when the frame was taken.
    correction: Correction,
    correction_interval: u32,
    /// Output samples since the last correction opportunity. Persists across calls.
    since_correction: u32,
}

impl Playout {
    pub fn new(jitter: JitterBuffer, correction_interval: u32) -> Self {
        let frame_len = jitter.frame_len();
        Self {
            jitter,
            current: vec![0; frame_len],
            pos: frame_len,
            correction: Correction::None,
            correction_interval: correction_interval.max(1),
            since_correction: 0,
        }
    }

    pub fn jitter_mut(&mut self) -> &mut JitterBuffer {
        &mut self.jitter
    }

    /// Fills `out` completely: audio when available, silence while buffering or missing.
    pub fn fill(&mut self, out: &mut [i16]) -> FillReport {
        let mut report = FillReport::default();
        let mut i = 0;
        while i < out.len() {
            if !self.ensure_frame(&mut report) {
                out[i..].fill(0);
                break;
            }
            self.since_correction += 1;
            let due = self.since_correction >= self.correction_interval;
            if due {
                self.since_correction = 0;
            }
            if due && self.correction == Correction::Drop {
                // Skip one input sample.
                self.pos += 1;
                report.samples_dropped += 1;
                if !self.ensure_frame(&mut report) {
                    out[i..].fill(0);
                    break;
                }
            }
            out[i] = self.current[self.pos];
            if due && self.correction == Correction::Repeat {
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
            Pop::Buffering => {
                self.correction = Correction::None;
                return false;
            }
        }
        self.pos = 0;
        self.correction = self.decide_correction();
        true
    }

    /// When the delay is far above target (for example after a burst), whole frames are
    /// skipped: one-sample corrections would take far too long to catch up.
    fn shed_excess(&mut self, report: &mut FillReport) {
        let keep = self.jitter.target() + 1;
        if self.jitter.depth() <= keep + 1 {
            return;
        }
        while self.jitter.depth() > keep && self.jitter.skip_one() {
            report.samples_dropped += self.current.len() as u32;
        }
    }

    /// Depth error in samples at the start of a frame, compared with half a frame.
    fn decide_correction(&self) -> Correction {
        let fl = self.current.len() as i64;
        let held = self.jitter.depth() as i64;
        let target = self.jitter.target() as i64;
        let error = held * fl + fl - target * fl;
        if error > fl / 2 {
            Correction::Drop
        } else if error < -(fl / 2) {
            Correction::Repeat
        } else {
            Correction::None
        }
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
        for seq in 0..1 {
            p.jitter_mut().push(seq, &ramp(seq));
        }
        let mut out = vec![0i16; FL];
        for seq in 1..40u32 {
            p.jitter_mut().push(seq, &ramp(seq));
            let r = p.fill(&mut out);
            assert_eq!(r.frames_played, 1);
            assert_eq!(r.samples_dropped + r.samples_duplicated, 0);
            got.extend_from_slice(&out);
            expected.extend(ramp(seq - 1));
        }
        assert_eq!(got, expected);
    }

    #[test]
    fn excess_depth_drops_one_sample_per_interval() {
        let mut p = playout(2, 1000);
        for seq in 0..3 {
            p.jitter_mut().push(seq, &ramp(seq));
        }
        let mut out = vec![0i16; FL];
        let mut dropped = 0;
        let frames = 100u32; // 48_000 samples
        for seq in 3..3 + frames {
            p.jitter_mut().push(seq, &ramp(seq));
            let r = p.fill(&mut out);
            assert_eq!(r.samples_duplicated, 0);
            dropped += r.samples_dropped;
        }
        assert_eq!(dropped, 48_000 / 1000);
    }

    #[test]
    fn deficit_duplicates() {
        let mut p = playout(3, 1000);
        // Only one frame ahead of the playhead instead of three.
        p.jitter_mut().push(0, &ramp(0));
        p.jitter_mut().push(1, &ramp(1));
        p.jitter_mut().push(2, &ramp(2));
        let mut out = vec![0i16; FL];
        // Consume two frames without replacing them, then run lockstep at depth 1.
        p.fill(&mut out);
        p.fill(&mut out);
        let mut dup = 0;
        for seq in 3..103u32 {
            p.jitter_mut().push(seq, &ramp(seq));
            let r = p.fill(&mut out);
            assert_eq!(r.samples_dropped, 0);
            assert_eq!(r.frames_missing, 0);
            dup += r.samples_duplicated;
        }
        assert_eq!(dup, 48_000 / 1000);
    }

    #[test]
    fn stall_then_burst_recovers() {
        let target = 3;
        let mut p = playout(target, 100);
        let mut out = vec![0i16; FL];
        let mut seq_in = 0u32;
        // Warm up: 10 frames, one per 10 ms, filling the output in lockstep.
        for _ in 0..10 {
            p.jitter_mut().push(seq_in, &ramp(seq_in));
            seq_in += 1;
            p.fill(&mut out);
        }
        // 300 ms stall: output keeps running, nothing arrives.
        let mut missing = 0;
        for _ in 0..30 {
            missing += p.fill(&mut out).frames_missing;
        }
        assert!(
            missing >= 27,
            "expected silence during the stall, got {missing}"
        );
        // Burst: the 30 delayed frames plus the ones sent meanwhile arrive at once.
        let mut late = 0;
        let burst_end = seq_in + 30 + 10;
        while seq_in < burst_end {
            if p.jitter_mut().push(seq_in, &ramp(seq_in)) == Push::Late {
                late += 1;
            }
            seq_in += 1;
        }
        assert!(late >= 27, "old frames must be reported Late, got {late}");
        // Resume normal pace (one frame in, one out) and check the delay converges.
        let mut dropped = 0;
        for _ in 0..100 {
            p.jitter_mut().push(seq_in, &ramp(seq_in));
            seq_in += 1;
            dropped += p.fill(&mut out).samples_dropped;
        }
        let depth = p.jitter_mut().depth();
        assert!(
            depth.abs_diff(target) <= 1,
            "depth {depth} not within one frame of target {target}"
        );
        // Shedding is bounded by the excess that arrived (10 frames) plus the slow correction.
        assert!(
            dropped <= 10 * FL as u32 + 100 * FL as u32 / 100,
            "dropped {dropped}"
        );
    }
}
