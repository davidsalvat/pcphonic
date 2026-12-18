//! Arrival-spread estimator for the adaptive playout target.
//!
//! Every stored frame has a *lateness* `d = arrival - seq * frame_len` (in output samples,
//! relative to the first frame seen). On a perfectly regular stream `d` is constant; network
//! jitter spreads it out. The spread `max(d) - min(d)` over a recent window is how much later
//! than the earliest frames the latest ones arrive, which is the delay the buffer must cover
//! to play the stream without gaps. It depends only on arrivals, not on what playout does, so
//! raising the target cannot feed back into the estimate.
//!
//! The window is a ring of fixed time blocks: a new extreme counts at once (fast attack) and
//! is forgotten only when its block leaves the window (the hold before the target comes down).
//!
//! Real-time contract: no allocation (the ring is a fixed array), no locks, no logging; every
//! call does work bounded by [`WINDOW_BLOCKS`].

/// Length of one block of the window, in frames (250 ms at 10 ms frames).
pub const BLOCK_FRAMES: u64 = 25;
/// Blocks in the window: 12 x 250 ms = 3 s of memory (the hold after the network calms).
pub const WINDOW_BLOCKS: usize = 12;
/// A lateness this many frames (2 s) away from the reference means the stream restarted or
/// stalled for long: the estimate starts over from this frame.
const JUMP_FRAMES: i64 = 200;

#[derive(Debug, Clone, Copy, Default)]
struct Block {
    /// Block number (`clock / block_len`); a slot whose number is out of the window is stale.
    index: u64,
    used: bool,
    min: i64,
    max: i64,
}

#[derive(Debug)]
pub struct ArrivalSpread {
    frame_len: i64,
    block_len: u64,
    blocks: [Block; WINDOW_BLOCKS],
    /// Latest arrival time seen: the end of the window.
    latest: u64,
    /// `(seq, arrival)` of the frame lateness is measured against.
    reference: Option<(u32, u64)>,
}

impl ArrivalSpread {
    pub fn new(frame_len: usize) -> Self {
        let frame_len = frame_len.max(1);
        Self {
            frame_len: i64::try_from(frame_len).unwrap_or(i64::MAX),
            block_len: BLOCK_FRAMES * frame_len as u64,
            blocks: [Block::default(); WINDOW_BLOCKS],
            latest: 0,
            reference: None,
        }
    }

    /// Forgets everything (new session or stream restart).
    pub fn reset(&mut self) {
        self.blocks = [Block::default(); WINDOW_BLOCKS];
        self.reference = None;
        self.latest = 0;
    }

    /// Records that frame `seq`, accepted by the jitter buffer, arrived at `now` (samples, on
    /// any steady clock). A lateness more than [`JUMP_FRAMES`] away means the stream
    /// restarted: the estimate starts over from this frame.
    pub fn observe(&mut self, seq: u32, now: u64) {
        let d = match self.lateness(seq, now) {
            Some(d) if d.abs() < JUMP_FRAMES * self.frame_len => d,
            _ => {
                self.reset();
                self.reference = Some((seq, now));
                0
            }
        };
        self.record(d, now);
    }

    /// Records a frame that arrived after its turn (the buffer had given up on it). Its
    /// lateness counts, but one far away is a stray datagram and is ignored, never a restart.
    pub fn observe_late(&mut self, seq: u32, now: u64) {
        if let Some(d) = self.lateness(seq, now)
            && d.abs() < JUMP_FRAMES * self.frame_len
        {
            self.record(d, now);
        }
    }

    fn record(&mut self, d: i64, now: u64) {
        self.latest = self.latest.max(now);
        let index = now / self.block_len;
        let slot = &mut self.blocks[(index % WINDOW_BLOCKS as u64) as usize];
        if !slot.used || slot.index != index {
            *slot = Block {
                index,
                used: true,
                min: d,
                max: d,
            };
        } else {
            slot.min = slot.min.min(d);
            slot.max = slot.max.max(d);
        }
    }

    /// Spread of lateness (samples) over the window ending at the latest arrival; 0 with no
    /// data.
    pub fn spread(&self) -> u64 {
        let current = self.latest / self.block_len;
        let oldest = current.saturating_sub(WINDOW_BLOCKS as u64 - 1);
        let mut range: Option<(i64, i64)> = None;
        for b in &self.blocks {
            if !b.used || b.index < oldest || b.index > current {
                continue;
            }
            range = Some(match range {
                None => (b.min, b.max),
                Some((lo, hi)) => (lo.min(b.min), hi.max(b.max)),
            });
        }
        range.map_or(0, |(lo, hi)| hi.abs_diff(lo))
    }

    fn lateness(&self, seq: u32, now: u64) -> Option<i64> {
        let (ref_seq, ref_clock) = self.reference?;
        // Sequence numbers wrap; a signed difference keeps reordering around the wrap right.
        let frames = i64::from(seq.wrapping_sub(ref_seq) as i32);
        let elapsed = i64::try_from(now.wrapping_sub(ref_clock)).ok()?;
        Some(elapsed - frames * self.frame_len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FL: u64 = 480;

    #[test]
    fn regular_stream_has_no_spread() {
        let mut s = ArrivalSpread::new(FL as usize);
        for k in 0..1_000u32 {
            s.observe(k, u64::from(k) * FL);
        }
        assert_eq!(s.spread(), 0);
    }

    #[test]
    fn clumps_spread_by_their_length() {
        let mut s = ArrivalSpread::new(FL as usize);
        // Ten frames land together every 100 ms, when the last of them is sent.
        for c in 0..50u32 {
            let now = u64::from(c * 10 + 9) * FL;
            for k in c * 10..c * 10 + 10 {
                s.observe(k, now);
            }
        }
        assert_eq!(s.spread(), 9 * FL);
    }

    #[test]
    fn a_late_frame_counts_at_once_and_is_forgotten_after_the_window() {
        let mut s = ArrivalSpread::new(FL as usize);
        let window = BLOCK_FRAMES * WINDOW_BLOCKS as u64;
        for k in 0..100u32 {
            // Frame 50 is 40 ms late.
            let late = if k == 50 { 4 * FL } else { 0 };
            s.observe(k, u64::from(k) * FL + late);
        }
        assert_eq!(s.spread(), 4 * FL, "fast attack");
        let mut k = 100u32;
        while u64::from(k) < 50 + window - BLOCK_FRAMES {
            s.observe(k, u64::from(k) * FL);
            k += 1;
        }
        assert_eq!(s.spread(), 4 * FL, "held for the window");
        while u64::from(k) < 50 + window + BLOCK_FRAMES {
            s.observe(k, u64::from(k) * FL);
            k += 1;
        }
        assert_eq!(s.spread(), 0, "released after the window");
    }

    #[test]
    fn wraps_and_restarts_are_not_spread() {
        let mut s = ArrivalSpread::new(FL as usize);
        let base = u32::MAX - 20;
        for k in 0..40u32 {
            s.observe(base.wrapping_add(k), u64::from(k) * FL);
        }
        assert_eq!(s.spread(), 0, "wrap around u32");
        // The phone restarts its counter: a far-away sequence number starts over.
        for k in 0..10u32 {
            s.observe(5_000_000 + k, u64::from(40 + k) * FL);
        }
        assert_eq!(s.spread(), 0);
        s.reset();
        assert_eq!(s.spread(), 0);
    }

    #[test]
    fn late_frames_count_but_a_far_stray_does_not_restart() {
        let mut s = ArrivalSpread::new(FL as usize);
        for k in 0..100u32 {
            s.observe(k, u64::from(k) * FL);
        }
        // Frame 40 again, 60 frames after its time: it was given up on, still lateness.
        s.observe_late(40, 100 * FL);
        assert_eq!(s.spread(), 60 * FL);
        // A stray far behind (an old stream) is ignored, not taken as a restart.
        s.observe_late(5_000_000, 101 * FL);
        assert_eq!(s.spread(), 60 * FL);
    }
}
