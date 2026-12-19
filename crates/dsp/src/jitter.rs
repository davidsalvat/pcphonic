//! Fixed-capacity jitter buffer: reorders frames that arrive out of order and reports
//! missing ones so the caller can conceal them.
//!
//! Real-time contract: all memory is allocated in [`JitterBuffer::new`]. `push`,
//! `pop_into`, `depth`, `reset` and the other methods never allocate, lock, log or do I/O,
//! and their work is bounded by `frame_len` (or by the capacity for `reset`).
//!
//! Frames live in a ring of `capacity` slots indexed by `seq % capacity`. A frame is
//! accepted only when its sequence number lies in `[next_seq, next_seq + capacity)`, which
//! guarantees that two live frames never share a slot.

/// While playing, a frame this many frames (1 s at 10 ms) behind or ahead of the playhead
/// means the stream restarted: the buffer re-anchors on it and goes back to buffering.
const RESYNC_FRAMES: u32 = 100;

/// Result of [`JitterBuffer::push`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Push {
    /// The frame was stored.
    Stored,
    /// The frame is older than the next one to play (already played or given up as missing).
    Late,
    /// A frame with this sequence number is already stored.
    Duplicate,
    /// The sequence number is `capacity` or more frames ahead of the next one to play.
    TooFarAhead,
}

/// Result of [`JitterBuffer::pop_into`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pop {
    /// The next frame was copied into the output.
    Frame,
    /// The expected frame is lost: a newer frame is already held (a gap), or the stream has
    /// been in underrun longer than the window allows. The output is silence, and the
    /// sequence number is skipped so the gap is reported exactly once.
    Missing,
    /// Nothing is held at all: the stream is merely late (a wifi stall). The output is
    /// silence and the sequence number is NOT skipped, so the late frame still plays when it
    /// arrives; the delay grows by one frame, which drift correction or shedding removes.
    /// Skipping here would put the playhead ahead of every arriving frame (a `Late` storm).
    Underrun,
    /// Still filling up to the target depth. The output is silence.
    Buffering,
}

#[derive(Debug)]
pub struct JitterBuffer {
    /// `capacity * frame_len` samples, slot `i` at `i * frame_len`.
    slots: Vec<i16>,
    /// Sequence number stored in each slot, `None` if the slot is free.
    tags: Vec<Option<u32>>,
    capacity: u32,
    frame_len: usize,
    target: usize,
    /// Next sequence number to play. Meaningful only when `anchored`.
    next_seq: u32,
    /// Highest sequence number stored since anchoring (used only while buffering).
    highest: u32,
    /// Frames currently stored (all of them lie in `[next_seq, next_seq + capacity)`).
    held: usize,
    anchored: bool,
    playing: bool,
    /// First far-away frame seen while playing, waiting for a second one to confirm a restart.
    stray: Option<u32>,
    /// Consecutive rejected frames while playing, with no stored frame in between.
    rejected: u32,
    /// Times a playing stream was re-anchored because it jumped (restart, long stall).
    resyncs: u32,
    /// Consecutive [`Pop::Underrun`]s since a frame last played.
    waited: u32,
    /// Most consecutive underruns before the playhead gives up and skips: the stall's frames
    /// plus the target depth must still fit in the window when they finally arrive.
    max_wait: u32,
}

impl JitterBuffer {
    /// Allocates the whole buffer. `target_frames` is clamped to `1..=capacity_frames`.
    pub fn new(capacity_frames: usize, frame_len: usize, target_frames: usize) -> Self {
        let capacity_frames = capacity_frames.max(1);
        let frame_len = frame_len.max(1);
        let target = target_frames.clamp(1, capacity_frames);
        // Two frames of slack for jitter on top of the target.
        let max_wait = capacity_frames.saturating_sub(target + 2);
        Self {
            slots: vec![0; capacity_frames * frame_len],
            tags: vec![None; capacity_frames],
            capacity: u32::try_from(capacity_frames).unwrap_or(u32::MAX),
            frame_len,
            target,
            next_seq: 0,
            highest: 0,
            held: 0,
            anchored: false,
            playing: false,
            stray: None,
            rejected: 0,
            resyncs: 0,
            waited: 0,
            max_wait: u32::try_from(max_wait).unwrap_or(u32::MAX),
        }
    }

    /// Frames held from `next_seq` onwards.
    pub fn depth(&self) -> usize {
        self.held
    }

    pub fn target(&self) -> usize {
        self.target
    }

    /// Changes the depth to reach before playing (used by the adaptive target). Clamped to
    /// `1..=capacity`. The underrun wait keeps the bound computed for the initial target.
    pub fn set_target(&mut self, target_frames: usize) {
        self.target = target_frames.clamp(1, self.capacity as usize);
    }

    /// `true` once the target was first reached, until the next reset or re-anchor.
    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn capacity(&self) -> usize {
        self.capacity as usize
    }

    pub fn frame_len(&self) -> usize {
        self.frame_len
    }

    /// Number of times a playing stream had to be re-anchored (monotonic, wraps).
    pub fn resyncs(&self) -> u32 {
        self.resyncs
    }

    /// Returns to the initial buffering state (used when a new phone session starts).
    /// Work is bounded by the capacity.
    pub fn reset(&mut self) {
        self.tags.fill(None);
        self.held = 0;
        self.anchored = false;
        self.playing = false;
        self.stray = None;
        self.rejected = 0;
        self.waited = 0;
    }

    /// Stores a frame. `samples.len()` must equal `frame_len`; a mismatch trips a
    /// `debug_assert` and in release the frame is truncated or zero-padded (never a panic).
    pub fn push(&mut self, seq: u32, samples: &[i16]) -> Push {
        if !self.anchored {
            self.anchored = true;
            self.next_seq = seq;
            self.highest = seq;
        } else if seq_lt(seq, self.next_seq) {
            if self.playing {
                // Slightly behind: a late frame. Far behind: the sender may have restarted,
                // but a single stray datagram must not wipe the buffer.
                let far = self.next_seq.wrapping_sub(seq) >= RESYNC_FRAMES;
                if !(far && self.confirm_stray(seq)) && !self.reject(far) {
                    return Push::Late;
                }
                self.reanchor(seq);
            } else if self.highest.wrapping_sub(seq) >= self.capacity {
                // While buffering, an out-of-order earlier frame moves the start back as
                // long as everything stored fits in the window; otherwise the anchor was bad.
                self.reanchor(seq);
            } else {
                self.next_seq = seq;
            }
        } else if seq.wrapping_sub(self.next_seq) >= self.capacity {
            if self.playing {
                let far = seq.wrapping_sub(self.next_seq) >= RESYNC_FRAMES;
                if !(far && self.confirm_stray(seq)) && !self.reject(far) {
                    return Push::TooFarAhead;
                }
            }
            self.reanchor(seq);
        }
        self.stray = None;
        self.rejected = 0;

        let slot = self.slot_of(seq);
        if self.tags[slot] == Some(seq) {
            return Push::Duplicate;
        }
        debug_assert_eq!(samples.len(), self.frame_len, "frame length mismatch");
        let dst = &mut self.slots[slot * self.frame_len..(slot + 1) * self.frame_len];
        let n = samples.len().min(dst.len());
        dst[..n].copy_from_slice(&samples[..n]);
        dst[n..].fill(0);
        self.tags[slot] = Some(seq);
        self.held += 1;
        if seq_lt(self.highest, seq) {
            self.highest = seq;
        }
        Push::Stored
    }

    /// Writes the next frame (or silence) into `out`. `out.len()` must equal `frame_len`;
    /// a mismatch trips a `debug_assert` and in release the output is truncated or
    /// zero-padded (never a panic).
    pub fn pop_into(&mut self, out: &mut [i16]) -> Pop {
        debug_assert_eq!(out.len(), self.frame_len, "output length mismatch");
        if !self.playing {
            if !self.anchored || self.held < self.target {
                out.fill(0);
                return Pop::Buffering;
            }
            self.playing = true;
        }
        let seq = self.next_seq;
        let slot = self.slot_of(seq);
        if self.tags[slot] == Some(seq) {
            self.next_seq = seq.wrapping_add(1);
            let src = &self.slots[slot * self.frame_len..(slot + 1) * self.frame_len];
            let n = src.len().min(out.len());
            out[..n].copy_from_slice(&src[..n]);
            out[n..].fill(0);
            self.tags[slot] = None;
            self.held -= 1;
            self.waited = 0;
            Pop::Frame
        } else if self.held == 0 && self.waited < self.max_wait {
            out.fill(0);
            self.waited += 1;
            Pop::Underrun
        } else {
            self.next_seq = seq.wrapping_add(1);
            out.fill(0);
            Pop::Missing
        }
    }

    /// The next frame to play, if it is already stored (and playback has started).
    pub fn peek_next(&self) -> Option<&[i16]> {
        self.peek(0)
    }

    /// The stored frame `ahead` frames after the next one to play, if it is stored (and
    /// playback has started).
    pub fn peek(&self, ahead: u32) -> Option<&[i16]> {
        if !self.playing || ahead >= self.capacity {
            return None;
        }
        let seq = self.next_seq.wrapping_add(ahead);
        let slot = self.slot_of(seq);
        (self.tags[slot] == Some(seq))
            .then(|| &self.slots[slot * self.frame_len..(slot + 1) * self.frame_len])
    }

    /// Advances past the oldest expected sequence number without playing it, discarding
    /// the frame if one is stored. Used to shed excess delay. Returns `true` only when a
    /// stored frame was actually discarded; does nothing (returns `false`) when not playing.
    pub fn skip_one(&mut self) -> bool {
        if !self.playing {
            return false;
        }
        let seq = self.next_seq;
        let slot = self.slot_of(seq);
        self.next_seq = seq.wrapping_add(1);
        if self.tags[slot] == Some(seq) {
            self.tags[slot] = None;
            self.held -= 1;
            true
        } else {
            false
        }
    }

    /// Counts a rejected frame (Late or TooFarAhead) while playing. A near rejection clears
    /// the pending stray. Returns `true` once `RESYNC_FRAMES` rejections in a row show the
    /// stream moved by a jump too small to look far away (the playhead moves at stream rate,
    /// so such a jump would otherwise never be recovered).
    fn reject(&mut self, far: bool) -> bool {
        if !far {
            self.stray = None;
        }
        self.rejected = self.rejected.saturating_add(1);
        self.rejected >= RESYNC_FRAMES
    }

    /// Records a far-away frame seen while playing. Returns `true` when it confirms the
    /// previous one (both within a few frames of each other), meaning the stream moved.
    fn confirm_stray(&mut self, seq: u32) -> bool {
        match self.stray {
            Some(first) if (first.wrapping_sub(seq) as i32).unsigned_abs() <= 4 => true,
            _ => {
                self.stray = Some(seq);
                false
            }
        }
    }

    /// Drops everything stored and starts buffering again from `seq`. Bounded by capacity.
    fn reanchor(&mut self, seq: u32) {
        if self.playing {
            self.resyncs = self.resyncs.wrapping_add(1);
        }
        self.tags.fill(None);
        self.held = 0;
        self.playing = false;
        self.stray = None;
        self.rejected = 0;
        self.waited = 0;
        self.anchored = true;
        self.next_seq = seq;
        self.highest = seq;
    }

    fn slot_of(&self, seq: u32) -> usize {
        (seq % self.capacity) as usize
    }
}

/// `a < b` in circular sequence-number arithmetic.
fn seq_lt(a: u32, b: u32) -> bool {
    a != b && b.wrapping_sub(a) < u32::MAX / 2
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const FL: usize = 4;

    fn frame(tag: i16) -> [i16; FL] {
        [tag; FL]
    }

    fn pop(jb: &mut JitterBuffer) -> (Pop, [i16; FL]) {
        let mut out = [7; FL];
        let r = jb.pop_into(&mut out);
        (r, out)
    }

    #[test]
    fn waits_until_target() {
        let mut jb = JitterBuffer::new(8, FL, 2);
        assert_eq!(jb.push(10, &frame(1)), Push::Stored);
        assert_eq!(pop(&mut jb), (Pop::Buffering, [0; FL]));
        assert_eq!(jb.push(11, &frame(2)), Push::Stored);
        assert_eq!(pop(&mut jb), (Pop::Frame, frame(1)));
        assert_eq!(pop(&mut jb), (Pop::Frame, frame(2)));
    }

    #[test]
    fn reorders() {
        let mut jb = JitterBuffer::new(8, FL, 3);
        jb.push(2, &frame(3));
        jb.push(0, &frame(1));
        jb.push(1, &frame(2));
        assert_eq!(pop(&mut jb), (Pop::Frame, frame(1)));
        assert_eq!(pop(&mut jb), (Pop::Frame, frame(2)));
        assert_eq!(pop(&mut jb), (Pop::Frame, frame(3)));
    }

    #[test]
    fn missing_frame_is_reported_once() {
        let mut jb = JitterBuffer::new(8, FL, 2);
        jb.push(0, &frame(1));
        jb.push(2, &frame(3));
        assert_eq!(pop(&mut jb), (Pop::Frame, frame(1)));
        assert_eq!(pop(&mut jb), (Pop::Missing, [0; FL]));
        assert_eq!(pop(&mut jb), (Pop::Frame, frame(3)));
    }

    #[test]
    fn underrun_waits_instead_of_skipping() {
        let mut jb = JitterBuffer::new(8, FL, 1);
        jb.push(0, &frame(1));
        assert_eq!(pop(&mut jb), (Pop::Frame, frame(1)));
        // Nothing newer is held: the stream is late, not lost. Silence, and seq 1 stays next.
        assert_eq!(pop(&mut jb), (Pop::Underrun, [0; FL]));
        assert_eq!(pop(&mut jb), (Pop::Underrun, [0; FL]));
        assert_eq!(jb.push(1, &frame(2)), Push::Stored);
        assert_eq!(jb.push(2, &frame(3)), Push::Stored);
        assert_eq!(pop(&mut jb), (Pop::Frame, frame(2)));
        assert_eq!(pop(&mut jb), (Pop::Frame, frame(3)));
    }

    #[test]
    fn gap_after_underrun_is_missing_once() {
        let mut jb = JitterBuffer::new(8, FL, 1);
        jb.push(0, &frame(1));
        assert_eq!(pop(&mut jb).0, Pop::Frame);
        assert_eq!(pop(&mut jb).0, Pop::Underrun);
        // Seq 1 never comes but seq 2 does: a real loss, skipped once.
        assert_eq!(jb.push(2, &frame(3)), Push::Stored);
        assert_eq!(pop(&mut jb), (Pop::Missing, [0; FL]));
        assert_eq!(pop(&mut jb), (Pop::Frame, frame(3)));
        assert_eq!(jb.push(1, &frame(2)), Push::Late);
    }

    #[test]
    fn long_underrun_gives_up_waiting() {
        // Capacity 8, target 1: waits at most 8 - 1 - 2 = 5 periods, then advances.
        let mut jb = JitterBuffer::new(8, FL, 1);
        jb.push(0, &frame(1));
        assert_eq!(pop(&mut jb).0, Pop::Frame);
        for _ in 0..5 {
            assert_eq!(pop(&mut jb).0, Pop::Underrun);
        }
        assert_eq!(pop(&mut jb).0, Pop::Missing); // seq 1 given up
        assert_eq!(pop(&mut jb).0, Pop::Missing); // seq 2 given up
        assert_eq!(jb.push(2, &frame(3)), Push::Late);
        // The stream comes back: everything after the playhead fits in the window again.
        assert_eq!(jb.push(3, &frame(4)), Push::Stored);
        assert_eq!(pop(&mut jb), (Pop::Frame, frame(4)));
        // A frame played: the next underrun waits again.
        assert_eq!(pop(&mut jb).0, Pop::Underrun);
    }

    #[test]
    fn late_frame_is_rejected() {
        let mut jb = JitterBuffer::new(8, FL, 1);
        jb.push(5, &frame(1));
        assert_eq!(pop(&mut jb).0, Pop::Frame);
        assert_eq!(jb.push(4, &frame(9)), Push::Late);
        assert_eq!(jb.push(5, &frame(9)), Push::Late);
        assert_eq!(jb.push(6, &frame(2)), Push::Stored);
    }

    #[test]
    fn duplicate_is_rejected() {
        let mut jb = JitterBuffer::new(8, FL, 2);
        assert_eq!(jb.push(3, &frame(1)), Push::Stored);
        assert_eq!(jb.push(3, &frame(9)), Push::Duplicate);
        assert_eq!(jb.depth(), 1);
    }

    #[test]
    fn too_far_ahead_is_rejected() {
        let mut jb = JitterBuffer::new(4, FL, 1);
        jb.push(0, &frame(1));
        assert_eq!(pop(&mut jb).0, Pop::Frame); // now playing, next is 1
        assert_eq!(jb.push(4, &frame(2)), Push::Stored);
        assert_eq!(jb.push(5, &frame(3)), Push::TooFarAhead);
        assert_eq!(pop(&mut jb).0, Pop::Missing); // seq 1
        // The window moved by one frame, so seq 5 now fits.
        assert_eq!(jb.push(5, &frame(3)), Push::Stored);
    }

    #[test]
    fn wraps_around_u32() {
        let mut jb = JitterBuffer::new(8, FL, 3);
        let seqs: Vec<u32> = (0..6).map(|i| (u32::MAX - 2).wrapping_add(i)).collect();
        // Arrive out of order.
        for &i in &[2usize, 0, 1, 5, 3, 4] {
            assert_eq!(jb.push(seqs[i], &frame(i as i16)), Push::Stored);
        }
        for i in 0..6 {
            assert_eq!(pop(&mut jb), (Pop::Frame, frame(i)));
        }
    }

    #[test]
    fn earlier_frame_while_buffering_moves_the_start_back() {
        let mut jb = JitterBuffer::new(8, FL, 2);
        jb.push(11, &frame(2));
        jb.push(10, &frame(1));
        assert_eq!(pop(&mut jb), (Pop::Frame, frame(1)));
    }

    #[test]
    fn bad_anchor_while_buffering_is_replaced() {
        let mut jb = JitterBuffer::new(8, FL, 2);
        assert_eq!(jb.push(100, &frame(1)), Push::Stored);
        // Far ahead of the anchor: the first frame was bogus, so re-anchor on this one.
        assert_eq!(jb.push(5000, &frame(2)), Push::Stored);
        assert_eq!(jb.push(5001, &frame(3)), Push::Stored);
        assert_eq!(pop(&mut jb), (Pop::Frame, frame(2)));
        assert_eq!(pop(&mut jb), (Pop::Frame, frame(3)));
        // Far behind the anchor while buffering also re-anchors.
        let mut jb = JitterBuffer::new(8, FL, 2);
        assert_eq!(jb.push(5000, &frame(1)), Push::Stored);
        assert_eq!(jb.push(100, &frame(2)), Push::Stored);
        assert_eq!(jb.depth(), 1);
    }

    #[test]
    fn resumed_old_counter_while_playing_resyncs() {
        let mut jb = JitterBuffer::new(8, FL, 1);
        jb.push(5000, &frame(1));
        assert_eq!(pop(&mut jb).0, Pop::Frame);
        // Slightly behind or ahead keeps the old behaviour.
        assert_eq!(jb.push(4990, &frame(9)), Push::Late);
        assert_eq!(jb.push(5050, &frame(9)), Push::TooFarAhead);
        // A single stray datagram a second or more away is ignored and playback continues.
        assert_eq!(jb.push(10, &frame(2)), Push::Late);
        assert_eq!(jb.push(5001, &frame(4)), Push::Stored);
        assert_eq!(pop(&mut jb), (Pop::Frame, frame(4)));
        // Two consistent far frames mean the stream restarted.
        assert_eq!(jb.push(10, &frame(2)), Push::Late);
        assert_eq!(jb.push(11, &frame(3)), Push::Stored);
        assert_eq!(jb.depth(), 1);
        assert_eq!(pop(&mut jb), (Pop::Frame, frame(3)));
        assert_eq!(jb.push(9000, &frame(5)), Push::TooFarAhead);
        assert_eq!(jb.push(9001, &frame(6)), Push::Stored);
    }

    #[test]
    fn counter_jump_while_playing_recovers_after_resync_frames() {
        for jump in [-50i64, -99, 50] {
            let mut jb = JitterBuffer::new(8, FL, 1);
            let mut seq = 5000u32;
            jb.push(seq, &frame(1));
            // Normal playback.
            for _ in 0..5 {
                assert_eq!(pop(&mut jb).0, Pop::Frame);
                seq += 1;
                jb.push(seq, &frame(1));
            }
            // The sender restarts its counter by `jump`; one frame per period from there,
            // and the playhead waits a few periods (underrun), then advances at stream rate.
            let mut sender = (i64::from(seq) + jump) as u32;
            let mut recovered_after = None;
            for period in 0..(RESYNC_FRAMES + 2) {
                jb.push(sender, &frame(2));
                sender += 1;
                if pop(&mut jb).0 == Pop::Frame && recovered_after.is_none() {
                    recovered_after = Some(period);
                }
            }
            assert!(recovered_after.is_some(), "jump {jump} never recovered");
            // Playback continues afterwards.
            jb.push(sender, &frame(2));
            sender += 1;
            jb.push(sender, &frame(2));
            assert_eq!(pop(&mut jb).0, Pop::Frame, "jump {jump}");
        }
    }

    #[test]
    fn separated_strays_do_not_confirm_each_other() {
        let mut jb = JitterBuffer::new(8, FL, 1);
        jb.push(5000, &frame(1));
        assert_eq!(pop(&mut jb).0, Pop::Frame);
        assert_eq!(jb.push(9000, &frame(2)), Push::TooFarAhead);
        // A near late frame in between clears the pending stray.
        assert_eq!(jb.push(4990, &frame(3)), Push::Late);
        assert_eq!(jb.push(9001, &frame(2)), Push::TooFarAhead);
        assert_eq!(jb.depth(), 0);
    }

    #[test]
    fn inconsistent_far_frames_do_not_resync() {
        let mut jb = JitterBuffer::new(8, FL, 1);
        jb.push(5000, &frame(1));
        assert_eq!(pop(&mut jb).0, Pop::Frame);
        assert_eq!(jb.push(9000, &frame(2)), Push::TooFarAhead);
        assert_eq!(jb.push(20, &frame(3)), Push::Late);
        assert_eq!(jb.push(9000, &frame(2)), Push::TooFarAhead);
        // A normal frame in between clears the pending stray.
        assert_eq!(jb.push(5001, &frame(4)), Push::Stored);
        assert_eq!(jb.push(9001, &frame(2)), Push::TooFarAhead);
        assert_eq!(pop(&mut jb), (Pop::Frame, frame(4)));
    }

    #[test]
    fn skip_one_reports_only_stored_frames() {
        let mut jb = JitterBuffer::new(8, FL, 1);
        assert!(!jb.skip_one(), "not playing");
        jb.push(0, &frame(1));
        jb.push(2, &frame(3));
        assert_eq!(pop(&mut jb).0, Pop::Frame);
        assert!(!jb.skip_one(), "empty slot");
        assert!(jb.skip_one());
        assert_eq!(jb.depth(), 0);
    }

    #[test]
    fn peek_next_shows_the_next_stored_frame_only() {
        let mut jb = JitterBuffer::new(8, FL, 1);
        jb.push(0, &frame(1));
        assert_eq!(jb.peek_next(), None, "not playing yet");
        jb.push(2, &frame(3));
        assert_eq!(pop(&mut jb).0, Pop::Frame);
        assert_eq!(jb.peek_next(), None, "seq 1 is missing");
        assert_eq!(pop(&mut jb).0, Pop::Missing);
        assert_eq!(jb.peek_next(), Some(&frame(3)[..]));
        jb.push(4, &frame(5));
        assert_eq!(jb.peek(1), None, "seq 3 not stored");
        assert_eq!(jb.peek(2), Some(&frame(5)[..]));
    }
    #[test]
    fn reset_returns_to_buffering() {
        let mut jb = JitterBuffer::new(8, FL, 1);
        jb.push(0, &frame(1));
        assert_eq!(pop(&mut jb).0, Pop::Frame);
        jb.reset();
        assert_eq!(jb.depth(), 0);
        assert_eq!(pop(&mut jb).0, Pop::Buffering);
        // A new session may restart the numbering.
        assert_eq!(jb.push(0, &frame(5)), Push::Stored);
        assert_eq!(pop(&mut jb), (Pop::Frame, frame(5)));
    }

    proptest! {
        #[test]
        fn any_arrival_order_never_panics_or_repeats(
            base in any::<u32>(),
            ops in proptest::collection::vec((any::<bool>(), 0u8..48), 0..200),
        ) {
            let mut jb = JitterBuffer::new(16, 2, 3);
            let mut last: Option<i16> = None;
            // Offsets stay near the playhead (one more per pop), so the 100-frame resync
            // never triggers and played offsets must strictly increase.
            let mut pops = 0u32;
            for (do_pop, off) in ops {
                if do_pop {
                    pops += 1;
                    let mut out = [0i16; 2];
                    if jb.pop_into(&mut out) == Pop::Frame {
                        if let Some(prev) = last {
                            prop_assert!(out[0] > prev, "{} then {}", prev, out[0]);
                        }
                        last = Some(out[0]);
                    }
                } else {
                    let abs = pops + u32::from(off);
                    jb.push(base.wrapping_add(abs), &[abs as i16, 0]);
                }
                prop_assert!(jb.depth() <= 16);
            }
        }
    }
}
