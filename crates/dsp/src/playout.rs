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
//! **Adaptive target.** The target starts at the configured (base) depth. Every frame feeds
//! an [`ArrivalSpread`] estimate (how much later than the earliest frames the latest ones
//! arrive over the last 3 s); the target becomes `clamp(round(spread / frame) + 1, base, max)`,
//! so a regular stream keeps the base target and wifi that delivers audio in clumps raises
//! it within the clump that shows it. The raised target is the depth a clump brings (the
//! *peak*): it sets the start depth and the shedding limit, and suspends shedding.
//!
//! While adapting, the steady delay is set by the buffer's *trough* instead of its mean: a
//! `DepthRange` keeps the lowest and highest depth of the last 500 ms, repeats (at the
//! drift-correction rate) only while less than `LOW_WATER_FRAMES` is in hand before a
//! clump, and drains while more than a frame above that and the peak exceeds the target.
//! Steering the mean to a peak-sized target would keep half a clump of needless delay.
//! When the spread leaves the window the target falls back and the excess is drained at
//! 2 % (one sample per `correction_interval / FAST_DRAIN_DIV`), and frames inside a pause
//! are skipped whole (see `QUIET_BELOW_LEVEL`), never silenced. A steady regular stream
//! never leaves the base target, so it behaves exactly as without adaptation.
//!
//! Real-time contract: `push` and `fill` allocate nothing, take no locks, log nothing and do
//! no I/O. `fill`'s work is bounded by `out.len()` plus at most `capacity` skipped frames;
//! `push`'s by the frame length plus the estimator's fixed window.

use crate::jitter::{JitterBuffer, Pop, Push};
use crate::spread::ArrivalSpread;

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

/// Frames of smoothed excess delay (above the shedding limit) that trigger whole-frame
/// shedding.
const SHED_EXCESS_FRAMES: f32 = 2.0;

/// Highest adaptive target, in frames (140 ms at 10 ms frames; also at most half the
/// capacity, so a raised target plus a clump still fits in the window). Clumps longer than
/// this are rarer than the delay they would cost.
const MAX_TARGET_FRAMES: usize = 14;

/// Frames of headroom between the arrival spread and the target (the start depth and
/// shedding limit while adapting). On the base target the mean-depth controller keeps the
/// low point about one frame under the target (see [`REPEAT_MARGIN_DIV`]), so the base
/// already absorbs `base - 1` frames of spread: only spread beyond that raises the target,
/// and a regular stream never does. While adapting, the trough is steered separately (see
/// [`LOW_WATER_FRAMES`]), so this headroom costs no steady delay.
const SPREAD_HEADROOM_FRAMES: usize = 1;

/// While adapting, excess delay is drained `FAST_DRAIN_DIV` times faster than drift
/// correction: one sample every 50 at the usual interval of 1 000, i.e. playback 2 % fast,
/// removing 20 ms of delay per second without silence. Dropping single samples is a crude
/// resampling: 2 % raises the pitch by about a third of a semitone for the few seconds a
/// drain lasts, below what listeners notice on speech without a reference, and it never
/// cuts. Pauses go much faster (see [`QUIET_BELOW_LEVEL`]).
const FAST_DRAIN_DIV: u32 = 20;

/// While adapting, corrections steer the buffer's trough (the lowest depth over the last
/// [`WATER_BLOCKS`] blocks, i.e. what is still in hand just before a clump lands) to this
/// many frames. The target, sized from the arrival spread, is the *peak* a clump brings, so
/// steering the mean to it would keep half a clump of needless delay.
const LOW_WATER_FRAMES: f32 = 1.0;

/// Depth-range blocks: 10 frames (100 ms) each, 5 of them (500 ms, several clump cycles).
const WATER_BLOCK_FRAMES: usize = 10;
const WATER_BLOCKS: usize = 5;

/// While the excess delay is more than two frames, a frame inside a pause is skipped whole:
/// joining two near-silent frames is inaudible and removes 10 ms at once. A frame is quiet
/// when its peak is at least 25 dB under the recent speech level (a follower of played frame
/// peaks with a slow attack, see `SPEECH_LEVEL_ATTACK`, and a 5 s decay), or under the
/// -55 dBFS floor. Relative, so a weak microphone's voice is never taken for a pause; 25 dB
/// keeps soft consonants.
const QUIET_BELOW_LEVEL: f32 = 0.056; // -25 dB
/// Peaks at or under this (-55 dBFS) are always quiet; nothing louder is quiet while the
/// speech level is unknown or very low.
const QUIET_FLOOR: f32 = 58.0;
/// Per-frame decay of the speech level: exp(-1 / 500), a 5 s time constant at 10 ms frames.
const SPEECH_LEVEL_DECAY: f32 = 0.998;
/// Fraction of the gap the speech level may rise per frame. A single 10 ms click at full
/// scale lifts it from silence only to about -26 dBFS (threshold near -51 dBFS), while
/// sustained loud speech reaches 90 % of its level in 45 frames (450 ms).
const SPEECH_LEVEL_ATTACK: f32 = 0.05;

/// Largest absolute sample of a frame.
fn frame_peak(frame: &[i16]) -> f32 {
    f32::from(frame.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0))
}

/// Lowest and highest depth (samples) over the last [`WATER_BLOCKS`] blocks of output.
/// Fixed array: no allocation; O([`WATER_BLOCKS`]) per query or shift, O(1) per sample.
#[derive(Debug)]
struct DepthRange {
    blocks: [(i64, i64); WATER_BLOCKS],
    /// Blocks filled since the last clear (the range is valid once all are).
    filled: usize,
    slot: usize,
    /// Samples left in the current block.
    left: usize,
    block_len: usize,
}

impl DepthRange {
    fn new(frame_len: usize) -> Self {
        Self {
            blocks: [(0, 0); WATER_BLOCKS],
            filled: 0,
            slot: 0,
            left: 0,
            block_len: WATER_BLOCK_FRAMES * frame_len,
        }
    }

    fn clear(&mut self) {
        self.filled = 0;
        self.left = 0;
    }

    fn record(&mut self, depth: i64) {
        if self.left == 0 {
            self.slot = (self.slot + 1) % WATER_BLOCKS;
            self.blocks[self.slot] = (depth, depth);
            self.filled = (self.filled + 1).min(WATER_BLOCKS);
            self.left = self.block_len;
        } else {
            let b = &mut self.blocks[self.slot];
            b.0 = b.0.min(depth);
            b.1 = b.1.max(depth);
        }
        self.left -= 1;
    }

    /// The whole window moved by `delta` samples (a drop, repeat or skipped frame).
    fn shift(&mut self, delta: i64) {
        for b in &mut self.blocks {
            b.0 += delta;
            b.1 += delta;
        }
    }

    /// `(low, high)` once a full window has been seen.
    fn range(&self) -> Option<(i64, i64)> {
        (self.filled == WATER_BLOCKS).then(|| {
            self.blocks
                .iter()
                .fold((i64::MAX, i64::MIN), |(lo, hi), b| {
                    (lo.min(b.0), hi.max(b.1))
                })
        })
    }
}

/// What one call to [`Playout::fill`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FillReport {
    /// Frames taken from the jitter buffer and played.
    pub frames_played: u32,
    /// Frames that did not arrive in time and were played as silence.
    pub frames_missing: u32,
    /// Input samples skipped to reduce delay: one-sample drift correction and draining, plus
    /// whole quiet frames skipped while draining.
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
    /// Whole frames skipped inside a pause while draining excess delay (not silence: the
    /// pause just gets 10 ms shorter). Their samples are also in `samples_dropped`.
    pub frames_skipped_quiet: u32,
}

#[derive(Debug)]
pub struct Playout {
    jitter: JitterBuffer,
    /// Frame currently being played.
    current: Vec<i16>,
    /// Next unread sample in `current`; `== current.len()` means a new frame is needed.
    pos: usize,
    correction_interval: u32,
    /// Interval of the fast drain (see [`FAST_DRAIN_DIV`]).
    drain_interval: u32,
    /// Output samples since the last correction opportunity. Persists across calls.
    since_correction: u32,
    /// Smoothed depth in samples; valid only when `smoothed_ready`.
    smoothed: f32,
    smoothed_ready: bool,
    /// Configured target, in frames: the adaptive target never goes below it.
    base: usize,
    max_target: usize,
    spread: ArrivalSpread,
    /// Depth (samples) above which whole frames are shed. Equals the target in steady state;
    /// follows the actual delay while the target is raised (nothing is shed) and then falls
    /// at the fast-drain rate, so the excess is drained instead of cut.
    limit: f32,
    last_resyncs: u32,
    /// Trough and peak of the depth, steered while adapting.
    water: DepthRange,
    /// Peak-hold of played frame peaks (decaying), the reference for what counts as quiet.
    speech_level: f32,
    /// The frame just played was quiet (a pause may be under way).
    last_quiet: bool,
    /// Set by `fill`: the target is raised or the excess is still draining.
    adapting: bool,
}

impl Playout {
    pub fn new(jitter: JitterBuffer, correction_interval: u32) -> Self {
        let frame_len = jitter.frame_len();
        let base = jitter.target();
        let correction_interval = correction_interval.max(1);
        let last_resyncs = jitter.resyncs();
        let max_target = MAX_TARGET_FRAMES.min(jitter.capacity() / 2).max(base);
        Self {
            current: vec![0; frame_len],
            pos: frame_len,
            correction_interval,
            drain_interval: (correction_interval / FAST_DRAIN_DIV).max(1),
            since_correction: 0,
            smoothed: 0.0,
            smoothed_ready: false,
            base,
            max_target,
            spread: ArrivalSpread::new(frame_len),
            limit: (base * frame_len) as f32,
            last_resyncs,
            water: DepthRange::new(frame_len),
            adapting: false,
            speech_level: 0.0,
            last_quiet: false,
            jitter,
        }
    }

    pub fn jitter_mut(&mut self) -> &mut JitterBuffer {
        &mut self.jitter
    }

    /// Stores a frame and updates the adaptive target from its arrival time. `arrival` is in
    /// samples on any steady clock (only differences within a few seconds matter).
    pub fn push(&mut self, seq: u32, samples: &[i16], arrival: u64) -> Push {
        let result = self.jitter.push(seq, samples);
        let resyncs = self.jitter.resyncs();
        if resyncs != self.last_resyncs {
            // The stream jumped: earlier arrivals say nothing about the new one.
            self.last_resyncs = resyncs;
            self.spread.reset();
        }
        match result {
            Push::Stored => self.spread.observe(seq, arrival),
            // Too late to play, but exactly the lateness the target must learn about.
            Push::Late => self.spread.observe_late(seq, arrival),
            Push::Duplicate | Push::TooFarAhead => return result,
        }
        self.retarget();
        result
    }

    /// Stores a stand-in for a lost frame (the voice stage's concealment) in its `seq` slot.
    /// It plays like a received frame, but it is not an arrival: it has no arrival time of its
    /// own (it was made when a later frame revealed the gap), so the arrival spread and the
    /// adaptive target never see it. Otherwise a gap of `k` frames would look like a frame
    /// `k` periods late and raise the target. No allocation, no lock.
    pub fn push_concealed(&mut self, seq: u32, samples: &[i16]) -> Push {
        let result = self.jitter.push(seq, samples);
        let resyncs = self.jitter.resyncs();
        if resyncs != self.last_resyncs {
            // The stream jumped: earlier arrivals say nothing about the new one.
            self.last_resyncs = resyncs;
            self.spread.reset();
        }
        result
    }

    /// Current (adaptive) target depth in frames.
    pub fn target_frames(&self) -> usize {
        self.jitter.target()
    }

    /// Back to the initial state for a new session: empty buffer, base target, no history.
    pub fn reset(&mut self) {
        self.speech_level = 0.0;
        self.last_quiet = false;
        self.jitter.reset();
        self.spread.reset();
        self.jitter.set_target(self.base);
        self.limit = (self.base * self.current.len()) as f32;
        self.last_resyncs = self.jitter.resyncs();
        self.water.clear();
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
        self.retarget();
        self.update_limit(out.len());
        let target = (self.jitter.target() * self.current.len()) as f32;
        // Raised target, or still draining after it fell: steer the trough, drain fast.
        self.adapting = self.jitter.target() > self.base || self.limit > target;
        let mut i = 0;
        while i < out.len() {
            if !self.ensure_frame(&mut report) {
                out[i..].fill(0);
                report.samples_silent += (out.len() - i) as u32;
                break;
            }
            let depth = self.depth_samples();
            self.smoothed += (depth as f32 - self.smoothed) * SMOOTHING;
            self.water.record(depth as i64);
            self.since_correction += 1;
            let (drop_now, repeat_now) = if self.adapting {
                self.steer_trough(target)
            } else if self.since_correction >= self.correction_interval {
                self.since_correction = 0;
                // The mean of the sawtooth is half a frame below its peak.
                let error = self.smoothed + fl / 2.0 - target;
                (error > fl / 2.0, error < -fl / REPEAT_MARGIN_DIV)
            } else {
                (false, false)
            };
            if drop_now {
                // Skip one input sample.
                self.pos += 1;
                report.samples_dropped += 1;
                self.water.shift(-1);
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
                self.water.shift(1);
            } else {
                self.pos += 1;
            }
            i += 1;
        }
        report
    }

    /// Correction while adapting, from the depth's trough and peak over the last 500 ms (no
    /// sawtooth ripple, so no drop/repeat alternation within a clump cycle). Returns
    /// `(drop, repeat)`.
    ///
    /// - Repeat (drift-correction rate) while the trough is under [`LOW_WATER_FRAMES`]: less
    ///   than a frame in hand when a clump is due.
    /// - Drain fast while the trough is more than a frame above that *and* the peak is more
    ///   than a frame above the target. The peak condition keeps, while the target is still
    ///   raised, the delay a returning clump would need (calm after clumps: trough = peak).
    /// - Otherwise nothing.
    fn steer_trough(&mut self, target: f32) -> (bool, bool) {
        let fl = self.current.len() as f32;
        let Some((low, high)) = self.water.range() else {
            return (false, false);
        };
        let low_water = LOW_WATER_FRAMES * fl;
        if self.since_correction >= self.drain_interval
            && low as f32 > low_water + fl
            && high as f32 > target + fl
        {
            self.since_correction = 0;
            return (true, false);
        }
        if self.since_correction >= self.correction_interval {
            self.since_correction = 0;
            return (false, (low as f32) < low_water);
        }
        (false, false)
    }

    /// While draining a clear excess (trough and peak both two frames above where they
    /// settle), skips the next stored frame whole if it lies inside a pause: the frame just
    /// played, it and the one after it are all quiet. Returns `true` if it did.
    fn skip_quiet_frame(&mut self) -> bool {
        if !self.adapting || !self.last_quiet {
            return false;
        }
        let fl = self.current.len() as f32;
        let target = (self.jitter.target() * self.current.len()) as f32;
        let Some((low, high)) = self.water.range() else {
            return false;
        };
        if (low as f32) <= LOW_WATER_FRAMES * fl + 2.0 * fl || (high as f32) <= target + 2.0 * fl {
            return false;
        }
        let threshold = (self.speech_level * QUIET_BELOW_LEVEL).max(QUIET_FLOOR);
        let quiet = |f: Option<&[i16]>| f.is_some_and(|f| frame_peak(f) <= threshold);
        if quiet(self.jitter.peek(0)) && quiet(self.jitter.peek(1)) && self.jitter.skip_one() {
            self.water.shift(-(self.current.len() as i64));
            self.smoothed = (self.smoothed - fl).max(0.0);
            return true;
        }
        false
    }

    /// Follows the speech level and whether the frame just popped was quiet.
    fn note_played(&mut self, pop: Pop) {
        if pop != Pop::Frame {
            // Concealment silence says nothing about the speaker.
            self.last_quiet = false;
            return;
        }
        let peak = frame_peak(&self.current);
        let decayed = self.speech_level * SPEECH_LEVEL_DECAY;
        let risen = self.speech_level + (peak - self.speech_level) * SPEECH_LEVEL_ATTACK;
        self.speech_level = decayed.max(risen);
        self.last_quiet = peak <= (self.speech_level * QUIET_BELOW_LEVEL).max(QUIET_FLOOR);
    }

    /// Target from the arrival spread: base plus the spread the base does not absorb.
    ///
    /// Applied only while playing: frames queued before the stream starts (a session
    /// starting, the audio thread starting late) land together whatever the wifi does, and
    /// must not hold back the start. They are still recorded, so the first clump counts as
    /// soon as playback begins and is not shed.
    fn retarget(&mut self) {
        if !self.jitter.is_playing() {
            return;
        }
        let fl = self.current.len() as u64;
        let spread = self.spread.spread();
        // Rounded: callback and clock granularity blur arrivals by a fraction of a frame.
        let spread_frames = usize::try_from((spread + fl / 2) / fl).unwrap_or(usize::MAX);
        let target = spread_frames
            .saturating_add(SPREAD_HEADROOM_FRAMES)
            .clamp(self.base, self.max_target);
        self.jitter.set_target(target);
    }

    /// Moves the shedding limit for a callback of `n` samples (see [`Playout::limit`]).
    fn update_limit(&mut self, n: usize) {
        let fl = self.current.len() as f32;
        let floor = (self.jitter.target() * self.current.len()) as f32;
        let ceiling = (self.max_target * self.current.len()) as f32;
        self.limit = if self.jitter.target() > self.base {
            // Raised target: whatever delay the stream needed is kept (up to the maximum).
            let actual = if self.smoothed_ready {
                self.smoothed + fl / 2.0
            } else {
                0.0
            };
            actual.min(ceiling).max(floor)
        } else {
            // One sample per drain interval, the rate the fast drain removes delay at.
            (self.limit - n as f32 / self.drain_interval as f32).max(floor)
        };
    }

    /// Makes sure `current` has an unread sample. Returns `false` while buffering.
    fn ensure_frame(&mut self, report: &mut FillReport) -> bool {
        if self.pos < self.current.len() {
            return true;
        }
        self.shed_excess(report);
        if self.skip_quiet_frame() {
            report.samples_dropped += self.current.len() as u32;
            report.frames_skipped_quiet += 1;
        }
        let pop = self.jitter.pop_into(&mut self.current);
        match pop {
            Pop::Frame => report.frames_played += 1,
            Pop::Missing => report.frames_missing += 1,
            Pop::Underrun => report.frames_underrun += 1,
            Pop::Buffering => {
                self.smoothed_ready = false;
                self.water.clear();
                self.last_quiet = false;
                return false;
            }
        }
        self.note_played(pop);
        self.pos = 0;
        if !self.smoothed_ready {
            // Start from the sawtooth mean of the depth just observed.
            self.smoothed = self.depth_samples() as f32 - self.current.len() as f32 / 2.0;
            self.smoothed_ready = true;
        }
        true
    }

    /// Burst or stall recovery: when the smoothed delay is far above the limit (the target
    /// in steady state), whole stored frames are discarded down to it, because one-sample
    /// corrections would take seconds to catch up. Not part of normal drift correction.
    fn shed_excess(&mut self, report: &mut FillReport) {
        if !self.smoothed_ready {
            return;
        }
        let fl = self.current.len() as f32;
        if self.smoothed + fl / 2.0 - self.limit <= SHED_EXCESS_FRAMES * fl {
            return;
        }
        let keep = (self.limit / fl).ceil() as usize;
        let mut shed = 0u32;
        for _ in 0..self.jitter.capacity() {
            if self.jitter.depth() <= keep {
                break;
            }
            if self.jitter.skip_one() {
                shed += 1;
            }
        }
        report.frames_shed += shed;
        self.water
            .shift(-i64::from(shed) * self.current.len() as i64);
        self.smoothed = (self.smoothed - fl * shed as f32).max(0.0);
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    const FL: usize = 480;

    /// Frame whose samples are a ramp starting at `seq * FL`, so playback order is checkable.
    /// Lifted by 2 000 so no frame looks like a pause (a ramp is not speech).
    fn ramp(seq: u32) -> Vec<i16> {
        (0..FL)
            .map(|i| (2_000 + (seq as usize * FL + i) % 30_000) as i16)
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

    // ---- Adaptive target -------------------------------------------------------------------

    /// Desktop-like playout: capacity 32, base target 2, 1 000-sample correction interval.
    fn desktop() -> Playout {
        Playout::new(JitterBuffer::new(32, FL, 2), 1000)
    }

    /// What happened in one 10 ms period, as the tests look at it.
    #[derive(Debug, Default, Clone, Copy)]
    struct Period {
        /// Frames of silence the listener heard (lost, waiting for a late stream, or shed).
        silence: u32,
        shed: u32,
        repeated: u32,
        skipped: u32,
        target: usize,
        depth: usize,
    }

    /// Runs one callback of one frame per period in `periods`; `arrivals(p)` lists the
    /// sequence numbers that land just before callback `p` (one 10 ms period of the output
    /// clock, which is also the arrival clock here).
    fn simulate(
        p: &mut Playout,
        periods: u32,
        arrivals: impl FnMut(u32) -> Vec<u32>,
    ) -> Vec<Period> {
        simulate_from(p, 0..periods, arrivals)
    }

    fn simulate_from(
        p: &mut Playout,
        periods: std::ops::Range<u32>,
        arrivals: impl FnMut(u32) -> Vec<u32>,
    ) -> Vec<Period> {
        simulate_content(p, periods, arrivals, ramp)
    }

    /// Like [`simulate_from`], with frame `seq` carrying `content(seq)`.
    fn simulate_content(
        p: &mut Playout,
        periods: std::ops::Range<u32>,
        mut arrivals: impl FnMut(u32) -> Vec<u32>,
        content: impl Fn(u32) -> Vec<i16>,
    ) -> Vec<Period> {
        let mut out = vec![0i16; FL];
        let mut started = false;
        let mut trace = Vec::new();
        for period in periods {
            for seq in arrivals(period) {
                assert_eq!(
                    p.push(seq, &content(seq), u64::from(period) * FL as u64),
                    Push::Stored,
                    "seq {seq}"
                );
            }
            let r = p.fill(&mut out);
            started |= r.frames_played > 0;
            let silent_after_start = if started && r.samples_silent > 0 {
                1
            } else {
                0
            };
            trace.push(Period {
                silence: r.frames_missing + r.frames_underrun + r.frames_shed + silent_after_start,
                shed: r.frames_shed,
                repeated: r.samples_duplicated,
                skipped: r.frames_skipped_quiet,
                target: p.target_frames(),
                depth: p.jitter_mut().depth(),
            });
        }
        trace
    }

    /// Calm: one frame every 10 ms. Clumped: the ten frames of each 100 ms land together, when
    /// the last of them is sent (none lost, 100 frames/s on average), as seen on home wifi.
    fn calm(p: u32) -> Vec<u32> {
        vec![p]
    }

    fn clumped(p: u32) -> Vec<u32> {
        if p % 10 == 9 {
            (p - 9..=p).collect()
        } else {
            Vec::new()
        }
    }

    fn silence(trace: &[Period]) -> u32 {
        trace.iter().map(|t| t.silence).sum()
    }

    #[test]
    fn calm_stream_keeps_the_base_target() {
        let mut p = desktop();
        let trace = simulate(&mut p, 2_000, calm);
        assert!(trace.iter().all(|t| t.target == 2), "target left the base");
        assert_eq!(silence(&trace), 0);
        assert!(trace[10..].iter().all(|t| (1..=3).contains(&t.depth)));
    }

    #[test]
    fn clumped_stream_raises_the_target_and_plays_without_cuts() {
        let mut p = desktop();
        // 20 s of clumps.
        let trace = simulate(&mut p, 2_000, clumped);
        // After the first 200 ms nothing is silent and nothing is shed.
        assert_eq!(silence(&trace[20..]), 0, "silence after adapting");
        assert_eq!(trace.iter().map(|t| t.shed).sum::<u32>(), 0, "shed");
        let target = trace.last().unwrap().target;
        assert!((9..=12).contains(&target), "target {target}");
        let peak = trace.iter().map(|t| t.target).max().unwrap();
        assert!(peak <= 12, "peak target {peak}");
    }

    #[test]
    fn calm_after_clumps_returns_to_the_base_target_without_cuts() {
        let mut p = desktop();
        let bursty = simulate(&mut p, 2_000, clumped);
        let calm_trace = simulate_from(&mut p, 2_000..4_000, calm);
        assert_eq!(silence(&bursty[20..]), 0);
        assert_eq!(
            silence(&calm_trace),
            0,
            "the excess is removed without silence"
        );
        // The target is back at base within 3 s of calm (the 3 s window; measured 2.75 s).
        assert!(
            calm_trace[300..].iter().all(|t| t.target == 2),
            "target {:?}",
            calm_trace[300].target
        );
        // The extra delay is gone (depth within a frame of base) within 8 s even with no pause
        // to skip: the 3 s hold, then about 9 frames drained at 20 ms per second.
        assert!(
            calm_trace[800..].iter().all(|t| t.depth <= 3),
            "depth {}",
            calm_trace[800].depth
        );
    }

    #[test]
    fn alternating_clumps_and_calm_do_not_thrash() {
        let mut p = desktop();
        // 60 s: 5 s of clumps, 5 s of calm, repeated.
        let trace = simulate(&mut p, 6_000, |k| {
            if (k / 500) % 2 == 0 {
                clumped(k)
            } else {
                calm(k)
            }
        });
        let total = silence(&trace);
        // A switch to clumps after 5 s of calm finds part of the delay still there (3 s hold,
        // then 2 s draining at 20 ms/s), so it costs about 4 frames (measured 21 in total).
        // That is the price of removing the excess quickly once calm; the old fixed target
        // lost about 60 frames per second instead.
        assert!(total <= 25, "silence {total}");
        assert_eq!(trace.iter().map(|t| t.shed).sum::<u32>(), 0, "shed");
    }

    #[test]
    fn irregular_clumps_play_almost_without_cuts() {
        // Closer to the measured wifi: everything sent so far lands every 90..=120 ms.
        let mut rng = 12_345u32;
        let mut next_release = 9u32;
        let mut sent = 0u32;
        let mut p = desktop();
        let trace = simulate(&mut p, 6_000, |k| {
            if k != next_release {
                return Vec::new();
            }
            rng = rng.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            next_release += 9 + (rng >> 16) % 4;
            let arrivals = (sent..=k).collect();
            sent = k + 1;
            arrivals
        });
        // Measured: 2 frames, while learning the first long gaps.
        assert!(silence(&trace) <= 4, "silence {}", silence(&trace));
        assert_eq!(silence(&trace[500..]), 0, "after the first 5 s");
        assert_eq!(trace.iter().map(|t| t.shed).sum::<u32>(), 0, "shed");
        assert!(trace.iter().all(|t| t.target <= MAX_TARGET_FRAMES));
    }

    #[test]
    fn backlog_before_playback_does_not_delay_the_start() {
        // Frames queued before the first callback land together. Whatever that says about
        // the network, the start must not wait for more than the base target.
        let mut p = Playout::new(JitterBuffer::new(32, FL, 3), 1000);
        for seq in 0..4 {
            assert_eq!(p.push(seq, &ramp(seq), 0), Push::Stored);
        }
        assert_eq!(p.target_frames(), 3);
        let mut out = vec![0i16; FL];
        assert_eq!(p.fill(&mut out).frames_played, 1, "plays at once");
        assert_eq!(out, ramp(0));
    }

    /// Base 3, one frame per period except that every 50th frame is `late` periods late.
    /// Returns the target after 10 s.
    fn target_with_late_frames(late: u32) -> usize {
        let mut p = Playout::new(JitterBuffer::new(32, FL, 3), 1000);
        let delay = |s: u32| if s % 50 == 25 { late } else { 0 };
        let mut out = vec![0i16; FL];
        for period in 0..1_000u32 {
            for seq in period.saturating_sub(late)..=period {
                if seq + delay(seq) == period {
                    // A frame late enough to miss its turn is Late: fine, only targets matter.
                    p.push(seq, &ramp(seq), u64::from(period) * FL as u64);
                }
            }
            p.fill(&mut out);
        }
        p.target_frames()
    }

    #[test]
    fn a_larger_base_absorbs_more_spread() {
        // Base 3 already keeps about two frames in hand: spread up to 2 frames needs nothing
        // more, and more spread needs spread + 1.
        assert_eq!(target_with_late_frames(1), 3);
        assert_eq!(target_with_late_frames(2), 3);
        assert_eq!(target_with_late_frames(4), 5);
        assert_eq!(target_with_late_frames(6), 7);
    }

    /// Clumps of about 11 frames every ~110 ms as on the device: everything sent so far lands
    /// 10 or 11 periods after the previous clump (the frames inside a clump arrive 0..11
    /// periods late).
    fn device_clumps() -> impl FnMut(u32) -> Vec<u32> {
        let mut rng = 777u32;
        let mut next_release = 10u32;
        let mut sent = 0u32;
        move |k| {
            if k != next_release {
                return Vec::new();
            }
            rng = rng.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            next_release += 10 + (rng >> 16) % 2;
            let arrivals = (sent..=k).collect();
            sent = k + 1;
            arrivals
        }
    }

    #[test]
    fn clumps_keep_only_a_frame_or_two_in_hand_and_do_not_creep() {
        let mut p = desktop();
        let trace = simulate(&mut p, 6_000, device_clumps());
        assert_eq!(silence(&trace[100..]), 0, "no cuts once adapted");
        assert_eq!(trace.iter().map(|t| t.shed).sum::<u32>(), 0, "shed");
        // The buffer's trough (frames in hand just before a clump lands) is what delays every
        // frame beyond the clump itself: at most 2 frames, from 30 s to 60 s.
        let worst_trough = trace[3_000..]
            .chunks(22)
            .map(|c| c.iter().map(|t| t.depth).min().unwrap())
            .max()
            .unwrap();
        assert!(worst_trough <= 2, "trough {worst_trough} frames");
        // No creep: the mean depth of the last 10 s is not above that of 20..30 s.
        let mean = |r: &[Period]| r.iter().map(|t| t.depth as f64).sum::<f64>() / r.len() as f64;
        let (early, late) = (mean(&trace[2_000..3_000]), mean(&trace[5_000..6_000]));
        assert!(
            late <= early + 0.5,
            "depth crept from {early:.2} to {late:.2}"
        );
        // Repeats are rare once settled (the old law repeated 48 samples every second).
        let repeats: u32 = trace[5_000..].iter().map(|t| t.repeated).sum();
        assert!(repeats <= 48, "{repeats} repeats in the last 10 s");
    }

    /// Speech-like content: 200 ms of voice, 200 ms of near silence (a pause).
    fn speech(seq: u32) -> Vec<i16> {
        if (seq / 20).is_multiple_of(2) {
            ramp(seq)
        } else {
            vec![50; FL]
        }
    }

    #[test]
    fn pauses_after_clumps_remove_the_excess_quickly_without_silence() {
        let mut p = desktop();
        let clumpy = simulate_content(&mut p, 0..2_000, clumped, speech);
        let calm_trace = simulate_content(&mut p, 2_000..3_000, calm, speech);
        assert_eq!(silence(&clumpy[20..]), 0);
        assert_eq!(silence(&calm_trace), 0, "no silence while draining");
        // The 3 s hold keeps the delay in case clumps come back; after it, pauses are skipped
        // a frame at a time: back to within a frame of base right as the hold ends (measured
        // 2.8 s after calm; with voice only, 5.7 s).
        assert!(
            calm_trace[450..].iter().all(|t| t.depth <= 3),
            "depth {:?}",
            calm_trace[450..].iter().map(|t| t.depth).max()
        );
    }

    /// Voice from a weak microphone: peaks at -45 dBFS (184), with the sequence number in
    /// the samples so every frame differs.
    fn weak_voice(seq: u32) -> Vec<i16> {
        (0..FL)
            .map(|i| {
                if i % 2 == 0 {
                    184
                } else {
                    -((seq % 150) as i16)
                }
            })
            .collect()
    }

    /// The same weak voice with 200 ms pauses at the noise floor (-76 dBFS).
    fn weak_speech(seq: u32) -> Vec<i16> {
        if (seq / 20).is_multiple_of(2) {
            weak_voice(seq)
        } else {
            vec![5; FL]
        }
    }

    fn skipped(trace: &[Period]) -> u32 {
        trace.iter().map(|t| t.skipped).sum()
    }

    #[test]
    fn weak_voice_is_never_skipped_while_draining() {
        let mut p = desktop();
        simulate_content(&mut p, 0..2_000, clumped, weak_voice);
        let calm_trace = simulate_content(&mut p, 2_000..3_000, calm, weak_voice);
        assert_eq!(skipped(&calm_trace), 0, "a quiet voice is still voice");
        assert_eq!(silence(&calm_trace), 0);
    }

    #[test]
    fn pauses_of_weak_speech_are_still_skipped() {
        let mut p = desktop();
        simulate_content(&mut p, 0..2_000, clumped, weak_speech);
        let calm_trace = simulate_content(&mut p, 2_000..3_000, calm, weak_speech);
        assert!(skipped(&calm_trace) > 0, "pauses drain the excess");
        assert_eq!(silence(&calm_trace), 0);
        assert!(calm_trace[450..].iter().all(|t| t.depth <= 3));
    }

    #[test]
    fn a_single_quiet_frame_inside_speech_is_not_skipped() {
        // Loud voice with one near-silent frame every 7 (a stop consonant): never a pause.
        let content = |seq: u32| if seq % 7 == 3 { vec![5; FL] } else { ramp(seq) };
        let mut p = desktop();
        simulate_content(&mut p, 0..2_000, clumped, content);
        let calm_trace = simulate_content(&mut p, 2_000..3_000, calm, content);
        assert_eq!(skipped(&calm_trace), 0);
    }

    #[test]
    fn a_single_click_does_not_make_soft_voice_look_like_a_pause() {
        // A knock at full scale just before the network calms, in voice peaking at -35 dBFS.
        let content = |seq: u32| {
            if seq == 1_990 {
                vec![i16::MAX; FL]
            } else {
                (0..FL)
                    .map(|i| {
                        if i % 2 == 0 {
                            582
                        } else {
                            -((seq % 150) as i16)
                        }
                    })
                    .collect()
            }
        };
        let mut p = desktop();
        simulate_content(&mut p, 0..2_000, clumped, content);
        let calm_trace = simulate_content(&mut p, 2_000..3_000, calm, content);
        assert_eq!(
            skipped(&calm_trace),
            0,
            "soft voice after a click is still voice"
        );
        assert_eq!(silence(&calm_trace), 0);
    }
    // ---- Concealed frames ------------------------------------------------------------------

    /// A calm desktop stream in which every 50th frame starts a gap of `k` lost frames. The
    /// voice stage's stand-ins for the gap arrive with the frame that reveals it, `k` periods
    /// after the first missing slot, through `push_concealed` when `excluded` (else through
    /// `push`, stamped with the revealing frame's arrival). Returns the highest target seen.
    fn peak_target_with_concealment(k: u32, excluded: bool) -> usize {
        let mut p = desktop();
        let mut out = vec![0i16; FL];
        let lost = |seq: u32| seq >= 100 && seq % 50 < k;
        let mut peak = 0;
        for period in 0..2_000u32 {
            let arrival = u64::from(period) * FL as u64;
            if !lost(period) {
                if period >= 100 && period % 50 == k {
                    // The revealing frame: the stand-ins for the gap come with it, first.
                    for seq in period - k..period {
                        if excluded {
                            p.push_concealed(seq, &ramp(seq));
                        } else {
                            p.push(seq, &ramp(seq), arrival);
                        }
                    }
                }
                p.push(period, &ramp(period), arrival);
            }
            p.fill(&mut out);
            peak = peak.max(p.target_frames());
        }
        peak
    }

    #[test]
    fn concealed_frames_do_not_move_the_target() {
        let mut calm_peak = 0;
        let mut p = desktop();
        for t in simulate(&mut p, 2_000, calm) {
            calm_peak = calm_peak.max(t.target);
        }
        for k in 1..=5 {
            assert_eq!(
                peak_target_with_concealment(k, true),
                calm_peak,
                "gap of {k}: concealed frames moved the target"
            );
        }
        // Control: the same stand-ins seen as arrivals (the bug) do raise it.
        assert!(peak_target_with_concealment(3, false) > calm_peak);
    }

    #[test]
    fn concealed_frames_fill_their_slots() {
        let mut p = desktop();
        let mut out = vec![0i16; FL];
        for seq in 0..3u32 {
            assert_eq!(
                p.push(seq, &ramp(seq), u64::from(seq) * FL as u64),
                Push::Stored
            );
        }
        assert_eq!(p.push_concealed(3, &ramp(3)), Push::Stored);
        assert_eq!(p.push(4, &ramp(4), 4 * FL as u64), Push::Stored);
        let mut missing = 0;
        for _ in 0..5 {
            missing += p.fill(&mut out).frames_missing;
        }
        assert_eq!(missing, 0, "a concealed slot plays like a received frame");
        assert_eq!(p.push_concealed(0, &ramp(0)), Push::Late);
    }

    #[test]
    fn reset_returns_to_the_base_target() {
        let mut p = desktop();
        simulate(&mut p, 500, clumped);
        assert!(p.target_frames() > 2);
        p.reset();
        assert_eq!(p.target_frames(), 2);
        assert_eq!(p.jitter_mut().depth(), 0);
    }
}
