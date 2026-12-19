//! The per-connection datagram scheduler (game streaming spec §7.1, §8, §16 #11).
//!
//! Two tiers, decided by an exhaustive `match` on [`ModuleId`]:
//!
//! - **Immediate** (Gamepad, Control, Mic, Speaker): sent at once on the caller's own thread with
//!   `Connection::send_datagram`, exactly as the Mic is sent today. No queue, no lock, no await.
//! - **Paced** (Video): a bounded queue that one tokio task drains through a token bucket, handing
//!   quinn a video datagram only when quinn's datagram queue holds less than
//!   [`VIDEO_ALLOWANCE`] bytes. quinn's queue is FIFO and drops the *oldest* when full, so keeping
//!   video out of it is the priority mechanism: an immediate datagram always finds room and has at
//!   most [`VIDEO_ALLOWANCE`] bytes of video (one fragment) ahead of it.
//!
//! The queue policy, the token bucket and the pacer decision are synchronous and take the time as
//! an argument; the tokio task is thin glue around them.

// Used by `Scheduler` (added with the pacer); allowed until then.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::time::Duration;

use bytes::Bytes;
use pcphonic_proto::ModuleId;

use crate::config::DATAGRAM_SEND_BUFFER;

/// Most video payload bytes allowed in quinn's datagram queue at once (one fragment).
pub const VIDEO_ALLOWANCE: usize = 1_200;
/// What quinn-proto counts per queued datagram on top of its payload (`size_of::<Datagram>()`,
/// a `Bytes`).
pub const QUIC_ENTRY_OVERHEAD: usize = size_of::<Bytes>();
/// `datagram_send_buffer_space()` of an empty queue.
pub const QUIC_EMPTY_SPACE: usize = DATAGRAM_SEND_BUFFER - QUIC_ENTRY_OVERHEAD;
/// Video fragments the scheduler holds at most (≤ 153 600 bytes).
pub const VIDEO_QUEUE_FRAGMENTS: usize = 128;
/// Video frames the scheduler holds at most: the one being sent and the next one.
pub const VIDEO_QUEUE_FRAMES: usize = 2;
/// Video leaves at this percentage of its target bitrate, so a frame is out in ≤ 80 % of its
/// interval.
pub const PACE_PERCENT: u64 = 125;
/// Video target bitrate before the first `set_video_rate` (spec §5 start value).
pub const DEFAULT_VIDEO_RATE_BPS: u64 = 10_000_000;
/// Lowest accepted video target bitrate (a sanity clamp, not policy).
pub const MIN_VIDEO_RATE_BPS: u64 = 1_000_000;
/// Highest accepted video target bitrate (a sanity clamp, not policy).
pub const MAX_VIDEO_RATE_BPS: u64 = 60_000_000;
/// Shallowest token bucket, in microseconds of pace.
pub const DEPTH_MIN_US: u64 = 2_000;
/// Deepest token bucket, in microseconds of pace (about one frame at 60 fps).
pub const DEPTH_MAX_US: u64 = 16_000;
/// Times the pacer yields to quinn's driver while waiting for its queue to drain before it sleeps.
pub const DRAIN_SPINS: u32 = 4;
/// The pacer's sleep once quinn's queue has not drained after [`DRAIN_SPINS`] yields.
pub const DRAIN_BACKOFF: Duration = Duration::from_millis(1);

/// How a module's datagrams are sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    /// Sent at once on the caller's thread.
    Immediate,
    /// Queued and paced by the scheduler's task.
    Paced,
}

/// The tier of module `m`. Exhaustive on purpose: a new [`ModuleId`] does not compile until
/// someone decides its tier.
pub fn tier(m: ModuleId) -> Tier {
    match m {
        ModuleId::Gamepad | ModuleId::Control | ModuleId::Mic | ModuleId::Speaker => {
            Tier::Immediate
        }
        ModuleId::Video => Tier::Paced,
    }
}

/// Whether frame id `a` comes after `b` (serial-number arithmetic, so `0` follows `u32::MAX`).
pub(crate) fn is_newer(a: u32, b: u32) -> bool {
    let d = a.wrapping_sub(b);
    d != 0 && d < 1 << 31
}

/// What [`VideoQueue::push`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Pushed {
    /// The fragment was queued.
    pub queued: bool,
    /// Whole older frames dropped to make room.
    pub frames_dropped: u32,
    /// Fragments dropped (those frames' fragments, or this one when not queued).
    pub fragments_dropped: u32,
}

/// The bounded video queue: at most [`VIDEO_QUEUE_FRAGMENTS`] fragments of at most
/// [`VIDEO_QUEUE_FRAMES`] frames. The producer sends frames in order, so each frame is a
/// contiguous run and the oldest frame is the run at the front. Never reallocates.
pub(crate) struct VideoQueue {
    q: VecDeque<(u32, Bytes)>,
    /// The newest frame ever pushed (fragments of older frames are late and discarded).
    newest: Option<u32>,
}

impl VideoQueue {
    pub(crate) fn new() -> Self {
        Self {
            q: VecDeque::with_capacity(VIDEO_QUEUE_FRAGMENTS),
            newest: None,
        }
    }

    /// Queues fragment `dg` of frame `frame_id`, dropping the oldest whole frame when a third
    /// frame starts or the queue is full. Bounded: at most [`VIDEO_QUEUE_FRAGMENTS`] pops.
    pub(crate) fn push(&mut self, frame_id: u32, dg: Bytes) -> Pushed {
        let mut out = Pushed::default();
        match self.newest {
            Some(n) if n == frame_id => {}
            Some(n) if !is_newer(frame_id, n) => {
                out.fragments_dropped = 1;
                return out;
            }
            _ => {
                if self.q.front().is_some_and(|(f, _)| Some(*f) != self.newest) {
                    self.drop_front_frame(&mut out);
                }
                self.newest = Some(frame_id);
            }
        }
        while self.q.len() >= VIDEO_QUEUE_FRAGMENTS {
            match self.q.front() {
                Some((f, _)) if *f != frame_id => self.drop_front_frame(&mut out),
                _ => {
                    out.fragments_dropped += 1;
                    return out;
                }
            }
        }
        self.q.push_back((frame_id, dg));
        out.queued = true;
        out
    }

    fn drop_front_frame(&mut self, out: &mut Pushed) {
        let Some(&(oldest, _)) = self.q.front() else {
            return;
        };
        while self.q.front().is_some_and(|(f, _)| *f == oldest) {
            self.q.pop_front();
            out.fragments_dropped += 1;
        }
        out.frames_dropped += 1;
    }

    /// The length of the next fragment to send.
    pub(crate) fn front_len(&self) -> Option<usize> {
        self.q.front().map(|(_, b)| b.len())
    }

    /// Takes the next fragment to send.
    pub(crate) fn pop(&mut self) -> Option<Bytes> {
        self.q.pop_front().map(|(_, b)| b)
    }

    pub(crate) fn len(&self) -> usize {
        self.q.len()
    }

    /// Drops everything queued (the connection is gone).
    pub(crate) fn clear(&mut self) {
        self.q.clear();
    }
}

/// `bits_per_second` clamped to [`MIN_VIDEO_RATE_BPS`]`..=`[`MAX_VIDEO_RATE_BPS`].
pub fn clamp_rate(bits_per_second: u64) -> u64 {
    bits_per_second.clamp(MIN_VIDEO_RATE_BPS, MAX_VIDEO_RATE_BPS)
}

/// Microseconds per second: tokens are kept in bytes × this, so no fraction is lost on refill.
const SCALE: u128 = 1_000_000;

/// The video token bucket, in bytes. It fills at [`PACE_PERCENT`] of the target bitrate and holds
/// at most `depth()` bytes: [`DEPTH_MIN_US`] of pace, deepened up to [`DEPTH_MAX_US`] when the
/// timer wakes the pacer late, and never less than two full datagrams.
pub(crate) struct TokenBucket {
    /// Pace in bytes per second.
    pace: u64,
    /// Tokens in bytes × [`SCALE`].
    tokens: u128,
    /// Depth in bytes.
    depth: u64,
    last_us: u64,
    late_max_us: u64,
}

impl TokenBucket {
    /// A full bucket at `rate_bps` (clamped).
    pub(crate) fn new(rate_bps: u64, now_us: u64) -> Self {
        let mut b = Self {
            pace: 0,
            tokens: 0,
            depth: 0,
            last_us: now_us,
            late_max_us: 0,
        };
        b.set_rate(rate_bps);
        b.tokens = u128::from(b.depth) * SCALE;
        b
    }

    /// Changes the target bitrate (clamped); tokens above the new depth are cut.
    pub(crate) fn set_rate(&mut self, rate_bps: u64) {
        let pace = u128::from(clamp_rate(rate_bps)) * u128::from(PACE_PERCENT) / 100 / 8;
        self.pace = u64::try_from(pace).unwrap_or(u64::MAX);
        self.update_depth();
    }

    fn update_depth(&mut self) {
        let depth_us = self
            .late_max_us
            .saturating_mul(2)
            .clamp(DEPTH_MIN_US, DEPTH_MAX_US);
        let bytes = u128::from(self.pace) * u128::from(depth_us) / SCALE;
        let floor = 2 * VIDEO_ALLOWANCE as u64;
        self.depth = u64::try_from(bytes).unwrap_or(u64::MAX).max(floor);
        self.tokens = self.tokens.min(u128::from(self.depth) * SCALE);
    }

    /// Adds the tokens earned since the last refill. A clock that stands still or goes back
    /// earns nothing.
    pub(crate) fn refill(&mut self, now_us: u64) {
        if now_us <= self.last_us {
            return;
        }
        let earned = u128::from(self.pace) * u128::from(now_us - self.last_us);
        self.last_us = now_us;
        self.tokens = self
            .tokens
            .saturating_add(earned)
            .min(u128::from(self.depth) * SCALE);
    }

    /// Spends `len` bytes if the bucket holds them.
    pub(crate) fn try_take(&mut self, len: usize) -> bool {
        let need = len as u128 * SCALE;
        if self.tokens < need {
            return false;
        }
        self.tokens -= need;
        true
    }

    /// When the bucket will hold `len` bytes (µs, on the clock of the last refill).
    pub(crate) fn ready_at(&self, len: usize) -> u64 {
        let need = len as u128 * SCALE;
        let missing = need.saturating_sub(self.tokens);
        let pace = u128::from(self.pace.max(1));
        let wait = missing.div_ceil(pace);
        self.last_us
            .saturating_add(u64::try_from(wait).unwrap_or(u64::MAX))
    }

    /// Records how late a timer woke the pacer; the depth follows the recent worst case.
    pub(crate) fn note_lateness(&mut self, late_us: u64) {
        self.late_max_us = late_us.max(self.late_max_us - self.late_max_us / 8);
        self.update_depth();
    }

    pub(crate) fn depth(&self) -> u64 {
        self.depth
    }

    /// Whole bytes in the bucket.
    pub(crate) fn tokens(&self) -> u64 {
        u64::try_from(self.tokens / SCALE).unwrap_or(u64::MAX)
    }
}

/// Bytes (payload + per-entry overhead) in quinn's datagram queue, from
/// `Connection::datagram_send_buffer_space()`.
pub(crate) fn quic_used(space: usize) -> usize {
    QUIC_EMPTY_SPACE.saturating_sub(space)
}

/// What the pacer does next.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// Hand this fragment to quinn now.
    Send(Bytes),
    /// quinn's queue is too full for the next fragment: wait for it to drain.
    WaitDrain,
    /// Not enough tokens: wait until this time (µs).
    WaitTokens { until_us: u64 },
    /// Nothing queued.
    Idle,
}

/// The pacer's decision, without I/O or clocks.
pub(crate) struct PacerCore {
    pub(crate) bucket: TokenBucket,
}

impl PacerCore {
    pub(crate) fn new(rate_bps: u64, now_us: u64) -> Self {
        Self {
            bucket: TokenBucket::new(rate_bps, now_us),
        }
    }

    /// The next step at `now_us` with `quic_used` bytes in quinn's datagram queue. The drain
    /// check comes before the tokens, so tokens are never spent on a fragment quinn cannot take.
    pub(crate) fn step(&mut self, now_us: u64, quic_used: usize, q: &mut VideoQueue) -> Step {
        self.bucket.refill(now_us);
        let Some(len) = q.front_len() else {
            return Step::Idle;
        };
        if quic_used.saturating_add(len) > VIDEO_ALLOWANCE {
            return Step::WaitDrain;
        }
        if !self.bucket.try_take(len) {
            return Step::WaitTokens {
                until_us: self.bucket.ready_at(len),
            };
        }
        q.pop().map_or(Step::Idle, Step::Send)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use pcphonic_proto::ModuleId;

    /// A video fragment of `n` bytes (first byte: the Video module).
    fn fragn(n: usize) -> Bytes {
        let mut v = vec![0u8; n];
        v[0] = ModuleId::Video as u8;
        Bytes::from(v)
    }

    #[test]
    fn tiers_follow_priority() {
        assert_eq!(tier(ModuleId::Video), Tier::Paced);
        for m in ModuleId::ALL.into_iter().filter(|m| *m != ModuleId::Video) {
            assert_eq!(tier(m), Tier::Immediate);
            assert!(m.priority() < ModuleId::Video.priority());
        }
    }

    #[test]
    fn queue_is_fifo_within_a_frame() {
        let mut q = VideoQueue::new();
        for n in 1..=3 {
            assert!(q.push(1, fragn(n * 10)).queued);
        }
        assert_eq!(q.len(), 3);
        for n in 1..=3 {
            assert_eq!(q.front_len(), Some(n * 10));
            assert_eq!(q.pop().map(|b| b.len()), Some(n * 10));
        }
        assert_eq!(q.len(), 0);
        assert_eq!(q.pop(), None);
    }

    #[test]
    fn third_frame_drops_the_oldest_whole_frame() {
        let mut q = VideoQueue::new();
        for _ in 0..5 {
            q.push(1, fragn(10));
        }
        for _ in 0..5 {
            q.push(2, fragn(20));
        }
        let p = q.push(3, fragn(30));
        assert_eq!(
            p,
            Pushed {
                queued: true,
                frames_dropped: 1,
                fragments_dropped: 5
            }
        );
        assert_eq!(q.len(), 6);
        assert_eq!(q.front_len(), Some(20));
    }

    #[test]
    fn overflow_drops_older_frame_before_new_fragment() {
        let mut q = VideoQueue::new();
        for _ in 0..100 {
            q.push(1, fragn(10));
        }
        for _ in 0..28 {
            q.push(2, fragn(20));
        }
        assert_eq!(q.len(), VIDEO_QUEUE_FRAGMENTS);
        let p = q.push(2, fragn(20));
        assert_eq!(
            p,
            Pushed {
                queued: true,
                frames_dropped: 1,
                fragments_dropped: 100
            }
        );
        assert_eq!(q.len(), 29);
    }

    #[test]
    fn a_single_frame_over_capacity_is_truncated() {
        let mut q = VideoQueue::new();
        for _ in 0..VIDEO_QUEUE_FRAGMENTS {
            assert!(q.push(1, fragn(10)).queued);
        }
        for _ in 0..2 {
            assert_eq!(
                q.push(1, fragn(10)),
                Pushed {
                    queued: false,
                    frames_dropped: 0,
                    fragments_dropped: 1
                }
            );
        }
        assert_eq!(q.len(), VIDEO_QUEUE_FRAGMENTS);
    }

    #[test]
    fn late_fragment_of_older_frame_is_discarded() {
        let mut q = VideoQueue::new();
        q.push(7, fragn(10));
        q.push(8, fragn(10));
        assert_eq!(
            q.push(7, fragn(10)),
            Pushed {
                queued: false,
                frames_dropped: 0,
                fragments_dropped: 1
            }
        );
        assert_eq!(q.len(), 2);
        // Still discarded once the queue has drained: frame 7 never comes back.
        q.pop();
        q.pop();
        assert!(!q.push(7, fragn(10)).queued);
    }

    #[test]
    fn frame_id_wraparound_counts_as_newer() {
        assert!(is_newer(0, u32::MAX));
        assert!(!is_newer(u32::MAX, 0));
        assert!(!is_newer(5, 5));
        let mut q = VideoQueue::new();
        assert!(q.push(u32::MAX, fragn(10)).queued);
        assert_eq!(
            q.push(0, fragn(10)),
            Pushed {
                queued: true,
                frames_dropped: 0,
                fragments_dropped: 0
            }
        );
        assert_eq!(q.len(), 2);
    }

    /// A bucket at `rate` emptied at t = 0.
    fn empty_bucket(rate: u64) -> TokenBucket {
        let mut b = TokenBucket::new(rate, 0);
        let all = usize::try_from(b.tokens()).unwrap();
        assert!(b.try_take(all));
        assert_eq!(b.tokens(), 0);
        b
    }

    #[test]
    fn pace_rate_is_125_percent_of_target() {
        let mut b = empty_bucket(10_000_000);
        b.refill(1_000);
        assert_eq!(b.tokens(), 1_562);
        // Fractions of a byte are kept, not lost on every refill.
        let mut b = empty_bucket(10_000_000);
        for t in 1..=1_000 {
            b.refill(t);
        }
        assert_eq!(b.tokens(), 1_562);
    }

    #[test]
    fn bucket_starts_full_and_caps_at_depth() {
        let mut b = TokenBucket::new(20_000_000, 0);
        assert_eq!(b.depth(), 6_250);
        assert_eq!(b.tokens(), 6_250);
        b.refill(1_000_000);
        assert_eq!(b.tokens(), 6_250);
    }

    #[test]
    fn depth_never_below_two_datagrams() {
        assert_eq!(TokenBucket::new(1_000_000, 0).depth(), 2_400);
    }

    #[test]
    fn ready_at_is_exact() {
        let b = empty_bucket(10_000_000);
        assert_eq!(b.ready_at(1_200), 768);
        let b = TokenBucket::new(10_000_000, 5);
        assert_eq!(b.ready_at(1_200), 5);
    }

    #[test]
    fn late_wakes_deepen_the_bucket_up_to_one_frame() {
        let mut b = TokenBucket::new(20_000_000, 0);
        b.note_lateness(15_600);
        assert_eq!(b.depth(), 50_000);
        for _ in 0..40 {
            b.note_lateness(0);
        }
        assert_eq!(b.depth(), 6_250);
    }

    #[test]
    fn set_rate_cuts_tokens_to_the_new_depth() {
        let mut b = TokenBucket::new(40_000_000, 0);
        assert_eq!(b.tokens(), 12_500);
        b.set_rate(10_000_000);
        assert_eq!(b.depth(), 3_125);
        assert_eq!(b.tokens(), 3_125);
    }

    #[test]
    fn rate_is_clamped() {
        assert_eq!(clamp_rate(0), MIN_VIDEO_RATE_BPS);
        assert_eq!(clamp_rate(u64::MAX), MAX_VIDEO_RATE_BPS);
        let mut b = TokenBucket::new(u64::MAX, 0);
        b.note_lateness(u64::MAX);
        b.refill(u64::MAX);
        assert_eq!(b.tokens(), b.depth());
        let mut b = TokenBucket::new(0, 0);
        assert!(b.try_take(2_400));
        assert!(b.ready_at(1_200) > 0);
    }

    #[test]
    fn refill_ignores_clock_standing_still() {
        let mut b = empty_bucket(10_000_000);
        b.refill(1_000);
        b.refill(1_000);
        assert_eq!(b.tokens(), 1_562);
        b.refill(500);
        assert_eq!(b.tokens(), 1_562);
        b.refill(1_001);
        assert_eq!(b.tokens(), 1_564);
    }

    #[test]
    fn quic_used_of_empty_and_one_entry() {
        assert_eq!(quic_used(QUIC_EMPTY_SPACE), 0);
        assert_eq!(
            quic_used(QUIC_EMPTY_SPACE - 1_000 - QUIC_ENTRY_OVERHEAD),
            1_032
        );
        assert_eq!(quic_used(usize::MAX), 0);
    }

    fn core(rate: u64) -> PacerCore {
        PacerCore::new(rate, 0)
    }

    #[test]
    fn idle_when_queue_empty() {
        let mut q = VideoQueue::new();
        assert_eq!(core(10_000_000).step(0, 0, &mut q), Step::Idle);
    }

    #[test]
    fn waits_for_drain_when_quinn_holds_a_mic_frame() {
        let mut q = VideoQueue::new();
        q.push(1, fragn(1_150));
        let mut c = core(10_000_000);
        let before = c.bucket.tokens();
        assert_eq!(
            c.step(0, 985 + QUIC_ENTRY_OVERHEAD, &mut q),
            Step::WaitDrain
        );
        // Tokens are not spent on a datagram that cannot be handed to quinn.
        assert_eq!(c.bucket.tokens(), before);
        assert_eq!(q.len(), 1);
    }

    #[test]
    fn sends_when_quinn_empty_and_tokens_available() {
        let mut q = VideoQueue::new();
        q.push(1, fragn(1_150));
        let mut c = core(10_000_000);
        let before = c.bucket.tokens();
        assert_eq!(c.step(0, 0, &mut q), Step::Send(fragn(1_150)));
        assert_eq!(c.bucket.tokens(), before - 1_150);
        assert_eq!(q.len(), 0);
    }

    #[test]
    fn waits_for_tokens_with_exact_deadline() {
        let mut q = VideoQueue::new();
        q.push(1, fragn(1_200));
        let mut c = PacerCore {
            bucket: empty_bucket(10_000_000),
        };
        assert_eq!(c.step(0, 0, &mut q), Step::WaitTokens { until_us: 768 });
        assert_eq!(c.step(768, 0, &mut q), Step::Send(fragn(1_200)));
    }

    #[test]
    fn never_admits_a_second_video_datagram() {
        let mut q = VideoQueue::new();
        q.push(1, fragn(600));
        q.push(1, fragn(600));
        let mut c = core(10_000_000);
        assert_eq!(c.step(0, 0, &mut q), Step::Send(fragn(600)));
        assert_eq!(
            c.step(1, 600 + QUIC_ENTRY_OVERHEAD, &mut q),
            Step::WaitDrain
        );
    }
}
