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
}
