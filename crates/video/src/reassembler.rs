//! Receiver side: rebuilds frames from any `k` of their `n` fragments in a fixed ring of slots.
//!
//! **Newest frame wins:** the reassembler never waits for an older frame once a newer one is
//! complete. Older incomplete frames are abandoned (counted lost) at that moment, and fragments
//! of frames at or before the newest delivered one are `Late`. Complete frames reach the decoder
//! in frame order, none skipped (P-frames need their references).

use crate::fec::{FecDecoder, FixedMask};
use crate::{
    AU_LEN_PREFIX, FLAG_KEYFRAME, Fragment, FragmentHeader, FragmentInvalid, MAX_ACCESS_UNIT,
    MAX_DATA_FRAGMENTS, MAX_FRAGMENT_PAYLOAD, MAX_PARITY_FRAGMENTS, data_fragment_count,
    frame_distance, frame_newer,
};

/// Frames held at once: 133 ms of in-flight frames at 60 fps, ≈ 5.7 MB.
pub const REASSEMBLY_SLOTS: usize = 8;
/// An incomplete frame is abandoned this long after its first fragment.
pub const FRAME_TIMEOUT_US: u64 = 100_000;
/// A fragment this many frames away from the newest delivered one may be a new stream (the PC
/// app restarted); a second such fragment confirms it.
pub const RESYNC_FRAMES: u32 = 300;

const S: usize = MAX_FRAGMENT_PAYLOAD;
const SLOT_BYTES: usize = (MAX_DATA_FRAGMENTS + MAX_PARITY_FRAGMENTS) * S;
/// Room for a whole gap of lost frames plus every slot closing at once.
const EVENT_CAP: usize = RESYNC_FRAMES as usize + 2 * REASSEMBLY_SLOTS;
const CLOSED_BITS: usize = 512;
const CLOSED_WORDS: usize = CLOSED_BITS / 64;

/// What happened to one pushed fragment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushOutcome {
    /// Kept; its frame is not complete yet.
    Stored,
    /// This fragment completed its frame (it is now ready).
    Completed,
    /// Already had this fragment.
    Duplicate,
    /// Its frame was abandoned, or is at or before the newest delivered one and no longer held.
    Late,
    /// Its frame was already complete: a surplus fragment (normal for parity when nothing was
    /// lost), counted as received but not needed.
    Unneeded,
    Invalid(FragmentInvalid),
    /// Its header disagrees with the first fragment of the same frame.
    Inconsistent,
    OtherStream,
    /// A new stream was confirmed (the PC app restarted): everything held was dropped and this
    /// fragment kept. The caller must also reset what follows the old stream: the decoder, the
    /// `KeyframeRequester` and `ReportBuilder::reset_stream`.
    Resynced,
}

/// How a frame left the reassembler, for statistics and the keyframe policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameClose {
    Delivered {
        frame_id: u32,
        keyframe: bool,
        recovered: u32,
    },
    Lost {
        frame_id: u32,
    },
}

/// A rebuilt access unit, borrowed from its slot until the next `&mut` call.
#[derive(Debug, Clone, Copy)]
pub struct CompleteFrame<'a> {
    pub frame_id: u32,
    pub capture_time_us: u64,
    pub keyframe: bool,
    pub completed_at_us: u64,
    pub data: &'a [u8],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Empty,
    Filling {
        first_arrival_us: u64,
    },
    Ready,
    /// Delivered or abandoned; still counts stragglers until recycled.
    Closed,
}

struct Slot {
    state: State,
    header: FragmentHeader,
    present: FixedMask,
    /// Length of the last data fragment as received (0 if it never came).
    last_len: usize,
    au_len: usize,
    /// The frame was complete (ready or delivered), not abandoned.
    complete: bool,
    completed_at_us: u64,
    buf: Vec<u8>,
}

impl Slot {
    fn frame_id(&self) -> u32 {
        self.header.frame_id
    }

    fn k(&self) -> usize {
        usize::from(self.header.frag_count)
    }

    fn m(&self) -> usize {
        usize::from(self.header.fec_count)
    }

    fn held(&self) -> bool {
        self.state != State::Empty
    }
}

/// Fixed ring of frame slots plus one FEC decoder for one video stream.
pub struct Reassembler {
    stream_id: u8,
    slots: Vec<Slot>,
    fec: FecDecoder,
    newest_delivered: Option<u32>,
    stray: Option<u32>,
    /// Frames newer than `newest_delivered` already reported lost (bit `id % 512`).
    closed: [u64; CLOSED_WORDS],
    events: [FrameClose; EVENT_CAP],
    ev_head: usize,
    ev_len: usize,
    events_dropped: u32,
    acc_expected: u32,
    acc_received: u32,
}

impl Reassembler {
    /// Allocates the slot buffers and warms up the decoder.
    pub fn new(stream_id: u8) -> Self {
        let slots = (0..REASSEMBLY_SLOTS)
            .map(|_| Slot {
                state: State::Empty,
                header: FragmentHeader {
                    stream_id,
                    frame_id: 0,
                    frag_index: 0,
                    frag_count: 0,
                    fec_count: 0,
                    capture_time_us: 0,
                    flags: 0,
                },
                present: FixedMask::new(),
                last_len: 0,
                au_len: 0,
                complete: false,
                completed_at_us: 0,
                buf: vec![0; SLOT_BYTES],
            })
            .collect();
        Self {
            stream_id,
            slots,
            fec: FecDecoder::new(),
            newest_delivered: None,
            stray: None,
            closed: [0; CLOSED_WORDS],
            events: [FrameClose::Lost { frame_id: 0 }; EVENT_CAP],
            ev_head: 0,
            ev_len: 0,
            events_dropped: 0,
            acc_expected: 0,
            acc_received: 0,
        }
    }

    /// Takes one received fragment.
    pub fn push(&mut self, frag: &Fragment<'_>, now_us: u64) -> PushOutcome {
        if let Err(e) = frag.validate() {
            return PushOutcome::Invalid(e);
        }
        if frag.header.stream_id != self.stream_id {
            return PushOutcome::OtherStream;
        }
        let id = frag.header.frame_id;
        if let Some(i) = self
            .slots
            .iter()
            .position(|s| s.held() && s.frame_id() == id)
        {
            return self.add(i, frag, now_us);
        }
        let mut resynced = false;
        if let Some(newest) = self.newest_delivered
            && !frame_newer(id, newest)
        {
            if frame_distance(id, newest).unsigned_abs() < u64::from(RESYNC_FRAMES) {
                return PushOutcome::Late;
            }
            match self.stray {
                Some(s) if frame_distance(id, s).unsigned_abs() < u64::from(RESYNC_FRAMES) => {
                    self.reset();
                    resynced = true;
                }
                _ => {
                    self.stray = Some(id);
                    return PushOutcome::Late;
                }
            }
        }
        let Some(i) = self.free_slot(id) else {
            return PushOutcome::Late;
        };
        let slot = &mut self.slots[i];
        slot.state = State::Filling {
            first_arrival_us: now_us,
        };
        slot.header = frag.header;
        slot.present.clear();
        slot.last_len = 0;
        slot.au_len = 0;
        slot.complete = false;
        let out = self.add(i, frag, now_us);
        if resynced { PushOutcome::Resynced } else { out }
    }

    /// Abandons incomplete frames whose first fragment is `FRAME_TIMEOUT_US` old.
    pub fn tick(&mut self, now_us: u64) {
        let mut lost = [0usize; REASSEMBLY_SLOTS];
        let mut n = 0;
        for (i, s) in self.slots.iter().enumerate() {
            if let State::Filling { first_arrival_us } = s.state
                && now_us.saturating_sub(first_arrival_us) >= FRAME_TIMEOUT_US
            {
                lost[n] = i;
                n += 1;
            }
        }
        self.abandon(&mut lost[..n]);
    }

    /// The oldest ready frame, if any. Its slice is valid until the next `&mut` call.
    pub fn take_ready(&mut self) -> Option<CompleteFrame<'_>> {
        let mut best: Option<usize> = None;
        for (i, s) in self.slots.iter().enumerate() {
            if s.state == State::Ready
                && best.is_none_or(|b| frame_newer(self.slots[b].frame_id(), s.frame_id()))
            {
                best = Some(i);
            }
        }
        let slot = &mut self.slots[best?];
        slot.state = State::Closed;
        let data = slot.buf.get(AU_LEN_PREFIX..AU_LEN_PREFIX + slot.au_len)?;
        Some(CompleteFrame {
            frame_id: slot.header.frame_id,
            capture_time_us: slot.header.capture_time_us,
            keyframe: slot.header.flags & FLAG_KEYFRAME != 0,
            completed_at_us: slot.completed_at_us,
            data,
        })
    }

    /// Hands out the frame closes since the last call, oldest first.
    pub fn drain_events(&mut self, mut f: impl FnMut(FrameClose)) {
        while self.ev_len > 0 {
            f(self.events[self.ev_head]);
            self.ev_head = (self.ev_head + 1) % EVENT_CAP;
            self.ev_len -= 1;
        }
    }

    /// Frame closes overwritten because the caller did not drain them in time.
    pub fn events_dropped(&self) -> u32 {
        self.events_dropped
    }

    /// Hands out `(expected, received)` fragment counts of the slots recycled since the last
    /// call, summed (stragglers after completion count as received). Not called when nothing
    /// was recycled.
    pub fn fragment_accounting(&mut self, mut f: impl FnMut(u32, u32)) {
        if self.acc_expected > 0 {
            f(self.acc_expected, self.acc_received);
        }
        self.acc_expected = 0;
        self.acc_received = 0;
    }

    /// Drops every held frame (counting their fragments) and forgets the stream position.
    pub fn reset(&mut self) {
        for i in 0..self.slots.len() {
            self.recycle(i);
        }
        self.newest_delivered = None;
        self.stray = None;
        self.closed = [0; CLOSED_WORDS];
    }

    pub fn newest_delivered(&self) -> Option<u32> {
        self.newest_delivered
    }

    /// Slots in use (at most [`REASSEMBLY_SLOTS`]).
    pub fn held_frames(&self) -> usize {
        self.slots.iter().filter(|s| s.held()).count()
    }

    fn add(&mut self, i: usize, frag: &Fragment<'_>, now_us: u64) -> PushOutcome {
        let h = &frag.header;
        let slot = &mut self.slots[i];
        if h.frag_count != slot.header.frag_count
            || h.fec_count != slot.header.fec_count
            || h.capture_time_us != slot.header.capture_time_us
        {
            return PushOutcome::Inconsistent;
        }
        let idx = usize::from(h.frag_index);
        if !slot.present.set(idx) {
            return PushOutcome::Duplicate;
        }
        if !matches!(slot.state, State::Filling { .. }) {
            return if slot.complete {
                PushOutcome::Unneeded
            } else {
                PushOutcome::Late
            };
        }
        let k = slot.k();
        let Some(dst) = slot.buf.get_mut(idx * S..(idx + 1) * S) else {
            return PushOutcome::Late;
        };
        let len = frag.payload.len();
        dst[..len].copy_from_slice(frag.payload);
        dst[len..].fill(0);
        if idx == k - 1 {
            slot.last_len = len;
        }
        if (slot.present.count() as usize) < k {
            return PushOutcome::Stored;
        }
        self.complete(i, now_us)
    }

    fn complete(&mut self, i: usize, now_us: u64) -> PushOutcome {
        let slot = &mut self.slots[i];
        let (k, m) = (slot.k(), slot.m());
        let missing_data = (0..k).filter(|&d| !slot.present.get(d)).count();
        let mut recovered = 0;
        let mut ok = true;
        if missing_data > 0 {
            match slot.buf.get_mut(..(k + m) * S) {
                Some(block) => match self.fec.recover(block, k, m, &slot.present) {
                    Ok(n) => recovered = n,
                    Err(_) => ok = false,
                },
                None => ok = false,
            }
        }
        let mut prefix = [0u8; AU_LEN_PREFIX];
        prefix.copy_from_slice(&slot.buf[..AU_LEN_PREFIX]);
        let au_len = u32::from_le_bytes(prefix) as usize;
        ok = ok
            && (1..=MAX_ACCESS_UNIT).contains(&au_len)
            && data_fragment_count(au_len) == k
            && (slot.last_len == 0 || slot.last_len == AU_LEN_PREFIX + au_len - (k - 1) * S);
        let id = slot.frame_id();
        if !ok {
            slot.state = State::Closed;
            self.event(FrameClose::Lost { frame_id: id });
            return PushOutcome::Stored;
        }
        slot.state = State::Ready;
        slot.complete = true;
        slot.au_len = au_len;
        slot.completed_at_us = now_us;
        let keyframe = slot.header.flags & FLAG_KEYFRAME != 0;
        // Every frame between the newest delivered one and this one is now lost: incomplete
        // ones are abandoned (newest frame wins), and frames that never arrived at all (a burst
        // ate every fragment) are counted here, once each, in frame order. A jump of
        // `RESYNC_FRAMES` or more is a new position, not a loss.
        let mut jumped = self.newest_delivered.is_none();
        if let Some(prev) = self.newest_delivered {
            let gap = frame_distance(id, prev);
            if gap > 0 && gap < i64::from(RESYNC_FRAMES) {
                for step in 1..gap as u32 {
                    let missing = prev.wrapping_add(step);
                    match self
                        .slots
                        .iter()
                        .position(|s| s.held() && s.frame_id() == missing)
                    {
                        Some(j) if matches!(self.slots[j].state, State::Filling { .. }) => {
                            self.abandon(&mut [j]);
                        }
                        Some(_) => {}
                        None if !self.closed_get(missing) => {
                            self.event(FrameClose::Lost { frame_id: missing });
                        }
                        None => {}
                    }
                }
                for step in 1..=gap as u32 {
                    self.closed_clear(prev.wrapping_add(step));
                }
            } else {
                jumped = true;
            }
        }
        // Any other older incomplete frame is abandoned too.
        let mut older = [0usize; REASSEMBLY_SLOTS];
        let mut n = 0;
        for (j, s) in self.slots.iter().enumerate() {
            if matches!(s.state, State::Filling { .. }) && frame_newer(id, s.frame_id()) {
                older[n] = j;
                n += 1;
            }
        }
        self.abandon(&mut older[..n]);
        if jumped {
            // A jump of `RESYNC_FRAMES` or more after a delivered frame is a long blackout:
            // report it as one loss so the keyframe policy asks for a recovery point.
            if self.newest_delivered.is_some() {
                self.event(FrameClose::Lost {
                    frame_id: id.wrapping_sub(1),
                });
            }
            self.closed = [0; CLOSED_WORDS];
        }
        self.event(FrameClose::Delivered {
            frame_id: id,
            keyframe,
            recovered,
        });
        self.newest_delivered = Some(id);
        self.stray = None;
        PushOutcome::Completed
    }

    /// Closes the given slots as lost, emitting events in frame order.
    fn abandon(&mut self, idx: &mut [usize]) {
        // Insertion sort on at most 8 entries: serial-number order is not a total order across
        // the wrap, so no library sort (which may panic on an inconsistent order).
        for a in 1..idx.len() {
            let mut b = a;
            while b > 0
                && frame_newer(
                    self.slots[idx[b - 1]].frame_id(),
                    self.slots[idx[b]].frame_id(),
                )
            {
                idx.swap(b - 1, b);
                b -= 1;
            }
        }
        for &i in idx.iter() {
            self.slots[i].state = State::Closed;
            let frame_id = self.slots[i].frame_id();
            self.event(FrameClose::Lost { frame_id });
        }
    }

    /// A slot for new frame `id`: an empty one, else the oldest closed one, else the oldest
    /// incomplete one (abandoned) unless `id` is older than all of them, else the oldest ready
    /// one (the caller never took it).
    fn free_slot(&mut self, id: u32) -> Option<usize> {
        if let Some(i) = self.slots.iter().position(|s| !s.held()) {
            return Some(i);
        }
        let oldest = |slots: &[Slot], want: fn(State) -> bool| -> Option<usize> {
            let mut best: Option<usize> = None;
            for (i, s) in slots.iter().enumerate() {
                if want(s.state)
                    && best.is_none_or(|b| frame_newer(slots[b].frame_id(), s.frame_id()))
                {
                    best = Some(i);
                }
            }
            best
        };
        if let Some(i) = oldest(&self.slots, |s| s == State::Closed) {
            self.recycle(i);
            return Some(i);
        }
        let live = |s: State| matches!(s, State::Filling { .. } | State::Ready);
        let oldest_live = oldest(&self.slots, live)?;
        if !frame_newer(id, self.slots[oldest_live].frame_id()) {
            return None;
        }
        if let Some(i) = oldest(&self.slots, |s| matches!(s, State::Filling { .. })) {
            self.abandon(&mut [i]);
            self.recycle(i);
            return Some(i);
        }
        // Its `Delivered` already went out, but the decoder will never get it.
        let frame_id = self.slots[oldest_live].frame_id();
        self.event(FrameClose::Lost { frame_id });
        self.recycle(oldest_live);
        Some(oldest_live)
    }

    fn recycle(&mut self, i: usize) {
        let slot = &mut self.slots[i];
        if slot.held() {
            let n = u32::from(slot.header.frag_count) + u32::from(slot.header.fec_count);
            self.acc_expected = self.acc_expected.saturating_add(n);
            self.acc_received = self.acc_received.saturating_add(slot.present.count());
        }
        slot.state = State::Empty;
    }

    /// Bit of frame `id` in the closed window (ids just after the newest delivered frame).
    fn closed_bit(id: u32) -> (usize, u64) {
        let b = id as usize % CLOSED_BITS;
        (b / 64, 1u64 << (b % 64))
    }

    fn closed_get(&self, id: u32) -> bool {
        let (w, b) = Self::closed_bit(id);
        self.closed[w] & b != 0
    }

    fn closed_clear(&mut self, id: u32) {
        let (w, b) = Self::closed_bit(id);
        self.closed[w] &= !b;
    }

    fn event(&mut self, ev: FrameClose) {
        // Remember losses of frames newer than the newest delivered one, so a later completion
        // does not count them again as never arrived.
        if let (FrameClose::Lost { frame_id }, Some(prev)) = (ev, self.newest_delivered) {
            let ahead = frame_distance(frame_id, prev);
            if ahead > 0 && ahead < CLOSED_BITS as i64 {
                let (w, b) = Self::closed_bit(frame_id);
                self.closed[w] |= b;
            }
        }
        if self.ev_len == EVENT_CAP {
            self.ev_head = (self.ev_head + 1) % EVENT_CAP;
            self.ev_len -= 1;
            self.events_dropped = self.events_dropped.saturating_add(1);
        }
        self.events[(self.ev_head + self.ev_len) % EVENT_CAP] = ev;
        self.ev_len += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AccessUnit, FragmentHeader, Fragmenter};

    type Owned = (FragmentHeader, Vec<u8>);

    fn frags(f: &mut Fragmenter, frame_id: u32, len: usize, keyframe: bool, pct: u8) -> Vec<Owned> {
        let data = au_bytes(frame_id, len);
        let au = AccessUnit {
            data: &data,
            frame_id,
            capture_time_us: u64::from(frame_id) * 10,
            keyframe,
        };
        f.fragment(&au, pct)
            .expect("fragment")
            .iter()
            .map(|fr| (fr.header, fr.payload.to_vec()))
            .collect()
    }

    fn au_bytes(frame_id: u32, len: usize) -> Vec<u8> {
        (0..len)
            .map(|i| (i as u32).wrapping_mul(7).wrapping_add(frame_id) as u8)
            .collect()
    }

    fn push(r: &mut Reassembler, o: &Owned, now: u64) -> PushOutcome {
        r.push(
            &Fragment {
                header: o.0,
                payload: &o.1,
            },
            now,
        )
    }

    fn events(r: &mut Reassembler) -> Vec<FrameClose> {
        let mut v = Vec::new();
        r.drain_events(|e| v.push(e));
        v
    }

    fn ready_ids(r: &mut Reassembler) -> Vec<u32> {
        let mut v = Vec::new();
        while let Some(f) = r.take_ready() {
            v.push(f.frame_id);
        }
        v
    }

    #[test]
    fn in_order_frames_deliver_once() {
        let mut f = Fragmenter::new(0);
        let mut r = Reassembler::new(0);
        for id in 1..=10u32 {
            let len = 500 * id as usize + 1;
            let fs = frags(&mut f, id, len, id == 1, 10);
            let mut completed = 0;
            for o in &fs {
                if push(&mut r, o, 0) == PushOutcome::Completed {
                    completed += 1;
                }
            }
            assert_eq!(completed, 1);
            assert_eq!(push(&mut r, &fs[0], 0), PushOutcome::Duplicate);
            assert!(fs.len() > 1);
            let frame = r.take_ready().expect("frame");
            assert_eq!(frame.frame_id, id);
            assert_eq!(frame.data, au_bytes(id, len));
            assert_eq!(frame.capture_time_us, u64::from(id) * 10);
            assert_eq!(frame.keyframe, id == 1);
            assert!(r.take_ready().is_none());
        }
    }

    #[test]
    fn surplus_after_completion_is_unneeded_and_abandoned_is_late() {
        let mut f = Fragmenter::new(0);
        let mut r = Reassembler::new(0);
        let fs = frags(&mut f, 1, 3000, false, 10);
        assert_eq!(push(&mut r, &fs[0], 0), PushOutcome::Stored);
        assert_eq!(push(&mut r, &fs[1], 0), PushOutcome::Stored);
        assert_eq!(push(&mut r, &fs[2], 0), PushOutcome::Completed);
        assert_eq!(push(&mut r, &fs[3], 0), PushOutcome::Unneeded);
        let _ = r.take_ready();
        let gs = frags(&mut f, 2, 3000, false, 10);
        push(&mut r, &gs[0], 0);
        r.tick(FRAME_TIMEOUT_US);
        assert_eq!(push(&mut r, &gs[1], FRAME_TIMEOUT_US), PushOutcome::Late);
        let mut acc = (0, 0);
        r.reset();
        r.fragment_accounting(|e, g| acc = (e, g));
        assert_eq!(acc, (8, 6));
    }

    #[test]
    fn last_data_fragment_lost_still_exact() {
        let mut f = Fragmenter::new(0);
        let mut r = Reassembler::new(0);
        let fs = frags(&mut f, 5, 3000, false, 10);
        for (i, o) in fs.iter().enumerate() {
            if i != 2 {
                push(&mut r, o, 0);
            }
        }
        assert_eq!(r.take_ready().expect("frame").data, au_bytes(5, 3000));
        assert_eq!(
            events(&mut r),
            [FrameClose::Delivered {
                frame_id: 5,
                keyframe: false,
                recovered: 1
            }]
        );
    }

    #[test]
    fn one_more_loss_than_parity_is_lost() {
        let mut f = Fragmenter::new(0);
        let mut r = Reassembler::new(0);
        let fs = frags(&mut f, 1, 10 * 1140 - 4, false, 10);
        assert_eq!((fs[0].0.frag_count, fs[0].0.fec_count), (10, 1));
        for (i, o) in fs.iter().enumerate() {
            if i != 3 && i != 6 {
                push(&mut r, o, 0);
            }
        }
        assert!(r.take_ready().is_none());
        assert!(events(&mut r).is_empty());
        for o in &frags(&mut f, 2, 100, false, 10) {
            push(&mut r, o, 0);
        }
        assert_eq!(
            events(&mut r),
            [
                FrameClose::Lost { frame_id: 1 },
                FrameClose::Delivered {
                    frame_id: 2,
                    keyframe: false,
                    recovered: 0
                }
            ]
        );
    }

    #[test]
    fn newer_complete_abandons_older() {
        let mut f = Fragmenter::new(0);
        let mut r = Reassembler::new(0);
        let one = frags(&mut f, 1, 5000, false, 10);
        push(&mut r, &one[0], 0);
        for o in &frags(&mut f, 2, 5000, false, 10) {
            push(&mut r, o, 0);
        }
        assert_eq!(
            events(&mut r),
            [
                FrameClose::Lost { frame_id: 1 },
                FrameClose::Delivered {
                    frame_id: 2,
                    keyframe: false,
                    recovered: 0
                }
            ]
        );
        assert_eq!(push(&mut r, &one[1], 0), PushOutcome::Late);
        assert_eq!(r.newest_delivered(), Some(2));
    }

    #[test]
    fn wholly_lost_frames_are_counted_once() {
        let mut f = Fragmenter::new(0);
        let mut r = Reassembler::new(0);
        let all = |r: &mut Reassembler, f: &mut Fragmenter, id: u32, now: u64| {
            for o in &frags(f, id, 3000, false, 10) {
                push(r, o, now);
            }
        };
        all(&mut r, &mut f, 1, 0);
        // Frame 2 never arrives at all; frame 3 arrives partly and times out; frame 4 never
        // arrives; frame 5 arrives partly; frame 6 completes.
        let three = frags(&mut f, 3, 3000, false, 10);
        push(&mut r, &three[0], 0);
        r.tick(FRAME_TIMEOUT_US);
        let five = frags(&mut f, 5, 3000, false, 10);
        push(&mut r, &five[0], FRAME_TIMEOUT_US);
        all(&mut r, &mut f, 6, FRAME_TIMEOUT_US);
        let lost = |frame_id| FrameClose::Lost { frame_id };
        let delivered = |frame_id| FrameClose::Delivered {
            frame_id,
            keyframe: false,
            recovered: 0,
        };
        assert_eq!(
            events(&mut r),
            [
                delivered(1),
                lost(3),
                lost(2),
                lost(4),
                lost(5),
                delivered(6)
            ]
        );
        // A jump of RESYNC_FRAMES or more (a long blackout) is reported as one loss, so the
        // keyframe policy still asks for a recovery point.
        let far = 6 + RESYNC_FRAMES + 1;
        all(&mut r, &mut f, far, FRAME_TIMEOUT_US);
        assert_eq!(events(&mut r), [lost(far - 1), delivered(far)]);
    }

    #[test]
    fn ready_frames_come_out_in_order() {
        let mut f = Fragmenter::new(0);
        let mut r = Reassembler::new(0);
        for id in [1u32, 2] {
            for o in &frags(&mut f, id, 100, false, 10) {
                push(&mut r, o, 0);
            }
        }
        assert_eq!(ready_ids(&mut r), [1, 2]);
    }

    #[test]
    fn timeout_is_100_ms() {
        let mut f = Fragmenter::new(0);
        let mut r = Reassembler::new(0);
        let fs = frags(&mut f, 9, 5000, false, 10);
        push(&mut r, &fs[0], 0);
        r.tick(99_999);
        assert!(events(&mut r).is_empty());
        r.tick(100_000);
        assert_eq!(events(&mut r), [FrameClose::Lost { frame_id: 9 }]);
    }

    #[test]
    fn dropped_ready_frame_is_reported_lost() {
        // Nobody takes the ready frames: the ninth new frame drops the oldest ready one, and
        // the decoder must hear it is missing.
        let mut f = Fragmenter::new(0);
        let mut r = Reassembler::new(0);
        for id in 1..=9u32 {
            for o in &frags(&mut f, id, 100, false, 10) {
                push(&mut r, o, 0);
            }
        }
        let ev = events(&mut r);
        assert_eq!(
            ev.last(),
            Some(&FrameClose::Delivered {
                frame_id: 9,
                keyframe: false,
                recovered: 0
            })
        );
        assert!(ev.contains(&FrameClose::Lost { frame_id: 1 }), "{ev:?}");
        assert_eq!(ready_ids(&mut r), (2..=9).collect::<Vec<_>>());
    }

    #[test]
    fn slots_are_bounded_to_8() {
        let mut f = Fragmenter::new(0);
        let mut r = Reassembler::new(0);
        for id in 1..=9u32 {
            let fs = frags(&mut f, id, 5000, false, 10);
            assert_eq!(push(&mut r, &fs[0], 0), PushOutcome::Stored);
            assert!(r.held_frames() <= REASSEMBLY_SLOTS);
        }
        assert_eq!(r.held_frames(), REASSEMBLY_SLOTS);
        assert_eq!(events(&mut r), [FrameClose::Lost { frame_id: 1 }]);
        let mut acc = (0, 0);
        r.fragment_accounting(|e, g| acc = (acc.0 + e, acc.1 + g));
        assert_eq!(acc, (6, 1));
        // Older than all eight held frames, no free slot.
        let zero = frags(&mut f, 0, 5000, false, 10);
        assert_eq!(push(&mut r, &zero[0], 0), PushOutcome::Late);
    }

    #[test]
    fn inconsistent_header_dropped() {
        let mut f = Fragmenter::new(0);
        let mut r = Reassembler::new(0);
        let fs = frags(&mut f, 3, 5000, false, 10);
        push(&mut r, &fs[0], 0);
        for change in 0..3 {
            let mut o = fs[1].clone();
            match change {
                0 => o.0.capture_time_us += 1,
                1 => o.0.fec_count += 1,
                _ => {
                    o.0.frag_count += 1;
                }
            }
            assert_eq!(push(&mut r, &o, 0), PushOutcome::Inconsistent);
        }
        for o in &fs[1..] {
            push(&mut r, o, 0);
        }
        assert_eq!(r.take_ready().expect("frame").data, au_bytes(3, 5000));
    }

    #[test]
    fn other_stream_ignored() {
        let mut f = Fragmenter::new(2);
        let mut r = Reassembler::new(1);
        let fs = frags(&mut f, 3, 100, false, 10);
        assert_eq!(push(&mut r, &fs[0], 0), PushOutcome::OtherStream);
        assert_eq!(r.held_frames(), 0);
    }

    #[test]
    fn invalid_fragment_reported() {
        let mut r = Reassembler::new(0);
        let mut o: Owned = frags(&mut Fragmenter::new(0), 1, 100, false, 10).remove(0);
        o.0.frag_count = 0;
        assert_eq!(
            push(&mut r, &o, 0),
            PushOutcome::Invalid(crate::FragmentInvalid::NoData)
        );
    }

    #[test]
    fn restart_resyncs_on_second_far_fragment() {
        let mut f = Fragmenter::new(0);
        let mut r = Reassembler::new(0);
        for id in 1000..=1010u32 {
            for o in &frags(&mut f, id, 3000, false, 10) {
                push(&mut r, o, 0);
            }
            assert_eq!(ready_ids(&mut r), [id]);
        }
        let mut g = Fragmenter::new(0);
        let zero = frags(&mut g, 0, 3000, true, 10);
        assert_eq!(push(&mut r, &zero[0], 0), PushOutcome::Late);
        assert_eq!(push(&mut r, &zero[1], 0), PushOutcome::Resynced);
        for o in &zero[2..] {
            push(&mut r, o, 0);
        }
        for id in 1..5u32 {
            for o in &frags(&mut g, id, 3000, false, 10) {
                push(&mut r, o, 0);
            }
        }
        assert_eq!(ready_ids(&mut r), [0, 1, 2, 3, 4]);
        assert_eq!(r.take_ready().map(|f| f.frame_id), None);
    }

    #[test]
    fn wrap_delivers_in_order() {
        let mut f = Fragmenter::new(0);
        let mut r = Reassembler::new(0);
        let ids = [u32::MAX - 2, u32::MAX - 1, u32::MAX, 0, 1, 2];
        for id in ids {
            for o in &frags(&mut f, id, 2000, false, 10) {
                let out = push(&mut r, o, 0);
                assert!(
                    !matches!(out, PushOutcome::Late | PushOutcome::Resynced),
                    "{id}: {out:?}"
                );
            }
        }
        assert_eq!(ready_ids(&mut r), ids);
    }

    #[test]
    fn corrupt_length_prefix_is_lost_not_panic() {
        let mut f = Fragmenter::new(0);
        let mut r = Reassembler::new(0);
        let mut fs = frags(&mut f, 4, 3000, false, 10);
        fs[0].1[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        for o in &fs {
            push(&mut r, o, 0);
        }
        assert!(r.take_ready().is_none());
        assert_eq!(events(&mut r), [FrameClose::Lost { frame_id: 4 }]);
    }

    #[test]
    fn trimmed_last_fragment_with_wrong_length_is_lost() {
        let mut f = Fragmenter::new(0);
        let mut r = Reassembler::new(0);
        let mut fs = frags(&mut f, 4, 3000, false, 10);
        fs[2].1.pop();
        for o in &fs {
            push(&mut r, o, 0);
        }
        assert!(r.take_ready().is_none());
        assert_eq!(events(&mut r), [FrameClose::Lost { frame_id: 4 }]);
    }
}
