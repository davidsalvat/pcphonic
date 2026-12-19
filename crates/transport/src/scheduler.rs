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

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use pcphonic_proto::ModuleId;
use quinn::{Connection, SendDatagramError};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::clock::Clock;
use crate::config::DATAGRAM_SEND_BUFFER;
use crate::congestion::{FLOOR_WINDOW, floor_handle};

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
/// The round trip the video floor covers (transport video readiness design §2): above the 105–130 ms
/// maximum of the D7 wifi clumps.
pub const VIDEO_FLOOR_RTT: Duration = Duration::from_millis(150);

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

    /// Drops every queued fragment (the capacity is kept). Fragments of frames older than the
    /// newest seen stay late.
    pub(crate) fn clear(&mut self) {
        self.q.clear();
    }
}

/// The congestion window floor while video is open at `rate_bps` (clamped): the voice floor
/// ([`FLOOR_WINDOW`]) plus what video puts in flight at its pace over [`VIDEO_FLOOR_RTT`]. While
/// the RTT stays under that, video never fills the voice floor, and quinn's pacer
/// (`1.25 × window / srtt`) never runs below video's pace.
pub fn video_floor(rate_bps: u64) -> u64 {
    let pace = u128::from(clamp_rate(rate_bps)) * u128::from(PACE_PERCENT) / 100 / 8;
    let in_flight = pace * VIDEO_FLOOR_RTT.as_micros() / 1_000_000;
    FLOOR_WINDOW + u64::try_from(in_flight).unwrap_or(u64::MAX)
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

    #[cfg(test)]
    pub(crate) fn depth(&self) -> u64 {
        self.depth
    }

    /// Whole bytes in the bucket.
    #[cfg(test)]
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

/// Why a datagram was not scheduled.
#[derive(Debug, thiserror::Error)]
pub enum ScheduleError {
    #[error("this module is paced: use send_video")]
    Paced,
    #[error("the datagram does not belong to the given module")]
    ModuleMismatch,
    #[error("the datagram is larger than one video slot")]
    TooLarge,
    #[error("the connection is closed")]
    Closed,
    #[error("the datagram could not be sent")]
    Send(#[from] SendDatagramError),
}

/// Counters of one [`Scheduler`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SchedulerStats {
    /// Video fragments waiting in the scheduler now.
    pub video_queued: usize,
    /// Video fragments handed to quinn.
    pub video_sent: u64,
    /// Whole video frames dropped to make room for newer ones.
    pub video_frames_dropped: u64,
    /// Video fragments dropped (of dropped frames, late or over capacity).
    pub video_fragments_dropped: u64,
    /// Video fragments quinn refused (e.g. larger than the path allows now).
    pub video_send_errors: u64,
    /// Pacer decisions taken with video queued (0 while no video is sent).
    pub pacer_wakes: u64,
}

/// State shared by the [`Scheduler`] handle and its pacer task.
struct Shared {
    queue: Mutex<VideoQueue>,
    notify: Notify,
    rate: AtomicU64,
    closed: AtomicBool,
    /// Video is open: the congestion floor is raised to [`video_floor`].
    video_open: AtomicBool,
    video_sent: AtomicU64,
    video_frames_dropped: AtomicU64,
    video_fragments_dropped: AtomicU64,
    video_send_errors: AtomicU64,
    pacer_wakes: AtomicU64,
}

impl Shared {
    /// The queue, even if a panicking holder poisoned the lock (the queue is always consistent
    /// between calls).
    fn queue(&self) -> MutexGuard<'_, VideoQueue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The datagram scheduler of one connection. Immediate modules go straight to quinn on the
/// caller's thread; video is queued and paced so it never sits ahead of them in quinn's queue.
/// A new connection (migration, reconnect) needs a new `Scheduler`.
pub struct Scheduler {
    conn: Connection,
    shared: Arc<Shared>,
    task: JoinHandle<()>,
}

impl Scheduler {
    /// Starts the scheduler (and its pacer task) on `conn`. Must be called inside a tokio
    /// runtime, like [`crate::PhoneSession`].
    pub fn start(conn: Connection, clock: Clock) -> Self {
        let shared = Arc::new(Shared {
            queue: Mutex::new(VideoQueue::new()),
            notify: Notify::new(),
            rate: AtomicU64::new(DEFAULT_VIDEO_RATE_BPS),
            closed: AtomicBool::new(false),
            video_open: AtomicBool::new(false),
            video_sent: AtomicU64::new(0),
            video_frames_dropped: AtomicU64::new(0),
            video_fragments_dropped: AtomicU64::new(0),
            video_send_errors: AtomicU64::new(0),
            pacer_wakes: AtomicU64::new(0),
        });
        let task = tokio::spawn(pacer(conn.clone(), Arc::clone(&shared), clock));
        Self { conn, shared, task }
    }

    /// Sends a datagram of an immediate-tier `module` now, on the caller's thread: exactly
    /// `Connection::send_datagram` after two checks. No lock, no await, no allocation.
    pub fn send_now(&self, module: ModuleId, dg: Bytes) -> Result<(), ScheduleError> {
        if tier(module) != Tier::Immediate {
            return Err(ScheduleError::Paced);
        }
        if dg.first() != Some(&(module as u8)) {
            return Err(ScheduleError::ModuleMismatch);
        }
        Ok(self.conn.send_datagram(dg)?)
    }

    /// Queues one video fragment of frame `frame_id` for pacing. Never blocks on the network;
    /// holds the queue lock for a bounded section (at most [`VIDEO_QUEUE_FRAGMENTS`] pops).
    /// `Ok(false)`: dropped by policy (late fragment, or its frame is over capacity).
    /// For the video producer only: it takes a mutex, so never call it from an audio callback.
    /// Frame ids must keep increasing (wrapping) for the life of this `Scheduler`: fragments of a
    /// frame older than the newest one seen are discarded, so an encoder that restarts its ids
    /// needs a new `Scheduler`.
    /// The first call (and the first after [`Self::close_video`]) opens video: it raises the
    /// connection's congestion floor to [`video_floor`] of the current rate.
    pub fn send_video(&self, frame_id: u32, dg: Bytes) -> Result<bool, ScheduleError> {
        if dg.first() != Some(&(ModuleId::Video as u8)) {
            return Err(ScheduleError::ModuleMismatch);
        }
        if dg.len() > VIDEO_ALLOWANCE {
            return Err(ScheduleError::TooLarge);
        }
        if !self.shared.video_open.swap(true, Ordering::AcqRel) {
            self.sync_floor();
        }
        let pushed = {
            let mut q = self.shared.queue();
            // Checked under the lock: the pacer sets `closed` and empties the queue under it, so
            // nothing can be queued after the pacer is gone.
            if self.shared.closed.load(Ordering::Acquire) {
                return Err(ScheduleError::Closed);
            }
            q.push(frame_id, dg)
        };
        let s = &self.shared;
        s.video_frames_dropped
            .fetch_add(u64::from(pushed.frames_dropped), Ordering::Relaxed);
        s.video_fragments_dropped
            .fetch_add(u64::from(pushed.fragments_dropped), Ordering::Relaxed);
        if pushed.queued {
            s.notify.notify_one();
        }
        Ok(pushed.queued)
    }

    /// Sets the video target bitrate (clamped to [`MIN_VIDEO_RATE_BPS`]..=
    /// [`MAX_VIDEO_RATE_BPS`]); video leaves at [`PACE_PERCENT`] of it. Read by the pacer on its
    /// next step. While video is open it also sets the congestion floor to [`video_floor`] of the
    /// new rate, re-attaching to the connection's controller (a migration to another address
    /// builds a new one). Allocates once (quinn clones its controller): never call it from an
    /// audio callback.
    pub fn set_video_rate(&self, bits_per_second: u64) {
        self.shared
            .rate
            .store(clamp_rate(bits_per_second), Ordering::Relaxed);
        if self.shared.video_open.load(Ordering::Acquire) {
            self.sync_floor();
        }
    }

    /// Closes video: drops the queued fragments and restores the voice-only congestion floor.
    /// The next [`Self::send_video`] opens it again.
    pub fn close_video(&self) {
        self.shared.video_open.store(false, Ordering::Release);
        let dropped = {
            let mut q = self.shared.queue();
            let n = q.len();
            q.clear();
            n
        };
        self.shared
            .video_fragments_dropped
            .fetch_add(dropped as u64, Ordering::Relaxed);
        self.sync_floor();
    }

    /// Sets the connection's video floor from the open state and the rate in force (none with
    /// [`crate::Congestion::Default`]). Called without the queue lock.
    fn sync_floor(&self) {
        let floor = if self.shared.video_open.load(Ordering::Acquire) {
            video_floor(self.shared.rate.load(Ordering::Relaxed))
        } else {
            0
        };
        if let Some(h) = floor_handle(&self.conn) {
            h.set_video_floor(floor);
        }
    }

    /// The video target bitrate in force.
    pub fn video_rate(&self) -> u64 {
        self.shared.rate.load(Ordering::Relaxed)
    }

    pub fn stats(&self) -> SchedulerStats {
        let s = &self.shared;
        SchedulerStats {
            video_queued: s.queue().len(),
            video_sent: s.video_sent.load(Ordering::Relaxed),
            video_frames_dropped: s.video_frames_dropped.load(Ordering::Relaxed),
            video_fragments_dropped: s.video_fragments_dropped.load(Ordering::Relaxed),
            video_send_errors: s.video_send_errors.load(Ordering::Relaxed),
            pacer_wakes: s.pacer_wakes.load(Ordering::Relaxed),
        }
    }
}

impl Drop for Scheduler {
    /// Stops the pacer and restores the voice-only congestion floor.
    fn drop(&mut self) {
        self.task.abort();
        self.shared.video_open.store(false, Ordering::Release);
        self.sync_floor();
    }
}

/// The pacer task: drains the video queue into quinn, one fragment at a time, when quinn's
/// datagram queue has room under [`VIDEO_ALLOWANCE`] and the token bucket allows. Exits when the
/// connection closes. No quinn call is made while the queue lock is held.
async fn pacer(conn: Connection, shared: Arc<Shared>, clock: Clock) {
    let mut core = PacerCore::new(shared.rate.load(Ordering::Relaxed), clock());
    let mut spins = 0u32;
    while conn.close_reason().is_none() {
        // quinn's lock is taken (and released) before ours.
        let used = quic_used(conn.datagram_send_buffer_space());
        let step = {
            let mut q = shared.queue();
            core.bucket.set_rate(shared.rate.load(Ordering::Relaxed));
            core.step(clock(), used, &mut q)
        };
        if step != Step::Idle {
            shared.pacer_wakes.fetch_add(1, Ordering::Relaxed);
        }
        match step {
            Step::Send(dg) => {
                spins = 0;
                match conn.send_datagram(dg) {
                    Ok(()) => {
                        shared.video_sent.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(SendDatagramError::ConnectionLost(_)) => break,
                    Err(_) => {
                        shared.video_send_errors.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            Step::WaitDrain => {
                if spins < DRAIN_SPINS {
                    spins += 1;
                    tokio::task::yield_now().await;
                } else {
                    spins = 0;
                    tokio::select! {
                        () = tokio::time::sleep(DRAIN_BACKOFF) => {}
                        _ = conn.closed() => break,
                    }
                }
            }
            Step::WaitTokens { until_us } => {
                let wait = until_us.saturating_sub(clock());
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_micros(wait)) => {}
                    _ = conn.closed() => break,
                }
                core.bucket.note_lateness(clock().saturating_sub(until_us));
            }
            Step::Idle => {
                tokio::select! {
                    () = shared.notify.notified() => {}
                    _ = conn.closed() => break,
                }
            }
        }
    }
    let left = {
        let mut q = shared.queue();
        shared.closed.store(true, Ordering::Release);
        std::mem::replace(&mut *q, VideoQueue::new())
    };
    // Freed after the lock is released.
    drop(left);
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
    fn video_floor_covers_the_pace_at_a_clumped_rtt_plus_the_voice_floor() {
        // 10 Mbit/s → 12.5 Mbit/s pace = 1 562 500 B/s; × 150 ms = 234 375 B.
        assert_eq!(video_floor(10_000_000), 65_536 + 234_375);
        assert_eq!(video_floor(25_000_000), 65_536 + 585_937);
        // Clamped like the rate itself.
        assert_eq!(video_floor(u64::MAX), video_floor(MAX_VIDEO_RATE_BPS));
        assert_eq!(video_floor(0), video_floor(MIN_VIDEO_RATE_BPS));
        assert!(video_floor(MAX_VIDEO_RATE_BPS) < 1_500_000);
    }

    #[test]
    fn receive_buffer_holds_a_clump_of_video_at_the_highest_pace() {
        // A clump releases what was in flight at once: the receiver must hold it while its reader
        // catches up, or quinn drops the oldest datagrams, Speaker or Mic frames among them.
        let clump = video_floor(MAX_VIDEO_RATE_BPS) - FLOOR_WINDOW;
        assert!(crate::config::DATAGRAM_RECEIVE_BUFFER as u64 >= clump);
        assert!(crate::socket::UDP_RECV_BUFFER as u64 >= clump);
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

    // ---- On a real quinn connection (loopback) ----

    use std::net::SocketAddr;
    use std::time::Instant;

    use crate::clock::monotonic_clock;
    use crate::config::{Congestion, SERVER_NAME, client_config, server_config};
    use crate::congestion::floor_handle;
    use crate::identity::Identity;
    use crate::socket::{bind_udp, make_endpoint};
    use crate::trust::{TrustList, TrustState, TrustedPhone};

    /// A connected phone → PC pair on 127.0.0.1 with the production settings.
    struct Pair {
        /// The phone side: the scheduler sends on it.
        tx: Connection,
        /// The PC side: receives.
        rx: Connection,
        _endpoints: (quinn::Endpoint, quinn::Endpoint),
    }

    async fn loopback() -> Pair {
        let pc = Identity::generate().unwrap();
        let phone = Identity::generate().unwrap();
        let mut list = TrustList::default();
        list.add(TrustedPhone {
            fp: phone.fingerprint(),
            name: "phone".into(),
            paired_at: 1,
            last_seen: 1,
        });
        let trust = Arc::new(TrustState::new(list));
        let sc = server_config(&pc, trust, Congestion::Floor).unwrap();
        let pc_ep = make_endpoint(bind_udp(0).unwrap(), Some(sc)).unwrap();
        let port = pc_ep.local_addr().unwrap().port();
        let (cc, _) = client_config(&phone, pc.fingerprint(), Congestion::Floor).unwrap();
        let phone_ep = make_endpoint(bind_udp(0).unwrap(), None).unwrap();
        let connecting = phone_ep
            .connect_with(cc, SocketAddr::from(([127, 0, 0, 1], port)), SERVER_NAME)
            .unwrap();
        let (tx, rx) = tokio::join!(connecting, async {
            pc_ep.accept().await.unwrap().await.unwrap()
        });
        Pair {
            tx: tx.unwrap(),
            rx,
            _endpoints: (pc_ep, phone_ep),
        }
    }

    /// A full video fragment datagram (header + `pcphonic_video::MAX_FRAGMENT_PAYLOAD`): fits every
    /// path (`tests/video_datagram.rs`).
    fn frag_len(conn: &Connection) -> usize {
        let len = pcphonic_proto::game_datagram::VIDEO_FRAGMENT_HEADER_LEN
            + pcphonic_video::MAX_FRAGMENT_PAYLOAD;
        assert!(len <= conn.max_datagram_size().unwrap());
        len
    }

    /// Fragment `i` of video frame `frame`, `len` bytes.
    fn frag(frame: u32, i: u16, len: usize) -> Bytes {
        let mut v = vec![0u8; len];
        v[0] = ModuleId::Video as u8;
        v[1..5].copy_from_slice(&frame.to_le_bytes());
        v[5..7].copy_from_slice(&i.to_le_bytes());
        Bytes::from(v)
    }

    const MIC_LEN: usize = 985;

    /// A Mic-sized datagram carrying its sequence number and send time.
    fn mic(seq: u32, sent_us: u64) -> Bytes {
        let mut v = vec![0u8; MIC_LEN];
        v[0] = ModuleId::Mic as u8;
        v[1..5].copy_from_slice(&seq.to_le_bytes());
        v[5..13].copy_from_slice(&sent_us.to_le_bytes());
        Bytes::from(v)
    }

    /// Offers frames of 60 fragments every 8 ms (≈ 69 Mbit/s; ≥ 35 Mbit/s even with Windows'
    /// 15.6 ms default timer): always more than any pace the tests set.
    fn spawn_overfeeding_producer(s: Arc<Scheduler>, len: usize) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut f = 0u32;
            loop {
                for i in 0..60 {
                    let _ = s.send_video(f, frag(f, i, len));
                }
                f = f.wrapping_add(1);
                tokio::time::sleep(Duration::from_millis(8)).await;
            }
        })
    }

    /// Every datagram received, with its arrival time on [`monotonic_clock`].
    type Log = Arc<Mutex<Vec<(Bytes, u64)>>>;

    fn spawn_receiver(rx: Connection) -> Log {
        let log = Log::default();
        let l = Arc::clone(&log);
        let clock = monotonic_clock();
        tokio::spawn(async move {
            while let Ok(dg) = rx.read_datagram().await {
                l.lock().unwrap().push((dg, clock()));
            }
        });
        log
    }

    fn count(log: &Log, module: ModuleId) -> usize {
        log.lock()
            .unwrap()
            .iter()
            .filter(|(d, _)| d[0] == module as u8)
            .count()
    }

    fn bytes_of(log: &Log, module: ModuleId) -> usize {
        log.lock()
            .unwrap()
            .iter()
            .filter(|(d, _)| d[0] == module as u8)
            .map(|(d, _)| d.len())
            .sum()
    }

    async fn eventually(within: Duration, mut cond: impl FnMut() -> bool) -> bool {
        let end = Instant::now() + within;
        loop {
            if cond() {
                return true;
            }
            if Instant::now() >= end {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn used(conn: &Connection) -> usize {
        quic_used(conn.datagram_send_buffer_space())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn empty_queue_space_matches_quinn() {
        let p = loopback().await;
        assert_eq!(p.tx.datagram_send_buffer_space(), QUIC_EMPTY_SPACE);
        p.tx.send_datagram(Bytes::from(vec![0u8; 1_000])).unwrap();
        // Pins quinn-proto's accounting: an upgrade that changes it fails here.
        assert_eq!(used(&p.tx), 1_000 + QUIC_ENTRY_OVERHEAD);
    }

    #[tokio::test]
    async fn send_now_refuses_video_and_mislabeled() {
        let p = loopback().await;
        let s = Scheduler::start(p.tx.clone(), monotonic_clock());
        assert!(matches!(
            s.send_now(ModuleId::Video, frag(1, 0, 100)),
            Err(ScheduleError::Paced)
        ));
        assert!(matches!(
            s.send_now(ModuleId::Mic, frag(1, 0, 100)),
            Err(ScheduleError::ModuleMismatch)
        ));
        assert!(matches!(
            s.send_now(ModuleId::Mic, Bytes::new()),
            Err(ScheduleError::ModuleMismatch)
        ));
        assert!(matches!(
            s.send_video(1, mic(0, 0)),
            Err(ScheduleError::ModuleMismatch)
        ));
        assert!(s.send_now(ModuleId::Mic, mic(0, 0)).is_ok());
    }

    #[tokio::test]
    async fn oversized_video_fragment_is_refused_not_stuck() {
        let p = loopback().await;
        let s = Scheduler::start(p.tx.clone(), monotonic_clock());
        assert!(matches!(
            s.send_video(1, frag(1, 0, VIDEO_ALLOWANCE + 1)),
            Err(ScheduleError::TooLarge)
        ));
        let len = frag_len(&p.tx);
        assert!(s.send_video(1, frag(1, 1, len)).unwrap());
        let dg = tokio::time::timeout(Duration::from_secs(2), p.rx.read_datagram())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(dg.len(), len);
        assert_eq!(s.stats().video_sent, 1);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn video_holds_at_most_one_datagram_in_quinn() {
        let p = loopback().await;
        let len = frag_len(&p.tx);
        let log = spawn_receiver(p.rx.clone());
        let s = Scheduler::start(p.tx.clone(), monotonic_clock());
        s.set_video_rate(25_000_000);
        for f in 0..2 {
            for i in 0..60 {
                assert!(s.send_video(f, frag(f, i, len)).unwrap());
            }
        }
        let end = Instant::now() + Duration::from_secs(5);
        while count(&log, ModuleId::Video) < 120 && Instant::now() < end {
            tokio::task::yield_now().await;
            let u = used(&p.tx);
            assert!(
                u <= VIDEO_ALLOWANCE + QUIC_ENTRY_OVERHEAD,
                "quinn holds {u}"
            );
        }
        assert_eq!(count(&log, ModuleId::Video), 120);
        let st = s.stats();
        assert_eq!(st.video_sent, 120);
        assert_eq!(st.video_fragments_dropped, 0);
        assert_eq!(st.video_queued, 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn video_rate_is_paced() {
        let p = loopback().await;
        let len = frag_len(&p.tx);
        let log = spawn_receiver(p.rx.clone());
        let s = Arc::new(Scheduler::start(p.tx.clone(), monotonic_clock()));
        // Pace 20 Mbit/s.
        s.set_video_rate(16_000_000);
        let producer = spawn_overfeeding_producer(Arc::clone(&s), len);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let (b0, t0) = (bytes_of(&log, ModuleId::Video), Instant::now());
        tokio::time::sleep(Duration::from_secs(1)).await;
        let (b1, t1) = (bytes_of(&log, ModuleId::Video), Instant::now());
        producer.abort();
        let mbps = (b1 - b0) as f64 * 8.0 / (t1 - t0).as_secs_f64() / 1e6;
        let probe = Instant::now();
        tokio::time::sleep(Duration::from_millis(1)).await;
        let sleep_1ms = probe.elapsed();
        assert!(
            (18.0..=22.0).contains(&mbps),
            "video at {mbps:.2} Mbit/s (sleep(1 ms) takes {sleep_1ms:?}); stats {:?}",
            s.stats()
        );
    }

    #[tokio::test]
    async fn pacer_exits_when_connection_closes() {
        let p = loopback().await;
        let len = frag_len(&p.tx);
        let s = Scheduler::start(p.tx.clone(), monotonic_clock());
        s.set_video_rate(MIN_VIDEO_RATE_BPS);
        for i in 0..60 {
            s.send_video(1, frag(1, i, len)).unwrap();
        }
        p.rx.close(quinn::VarInt::from_u32(0), b"");
        assert!(eventually(Duration::from_millis(500), || s.task.is_finished()).await);
        assert!(matches!(
            s.send_video(2, frag(2, 0, len)),
            Err(ScheduleError::Closed)
        ));
        let st = s.stats();
        assert_eq!(st.video_queued, 0);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(s.stats().pacer_wakes, st.pacer_wakes);
    }

    #[tokio::test]
    async fn dropping_scheduler_stops_pacer() {
        let p = loopback().await;
        let len = frag_len(&p.tx);
        let s = Scheduler::start(p.tx.clone(), monotonic_clock());
        s.set_video_rate(MIN_VIDEO_RATE_BPS);
        for i in 0..60 {
            s.send_video(1, frag(1, i, len)).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        drop(s);
        tokio::time::sleep(Duration::from_millis(50)).await;
        let sent = p.tx.stats().frame_tx.datagram;
        assert!(sent < 60, "{sent} datagrams sent");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(p.tx.stats().frame_tx.datagram, sent);
        assert!(p.tx.close_reason().is_none());
    }

    #[tokio::test]
    async fn video_floor_rises_only_while_video_is_open() {
        let p = loopback().await;
        let len = frag_len(&p.tx);
        let h = floor_handle(&p.tx).unwrap();
        let s = Scheduler::start(p.tx.clone(), monotonic_clock());
        s.set_video_rate(25_000_000);
        assert_eq!(h.video_floor(), 0, "no video yet");
        s.send_video(1, frag(1, 0, len)).unwrap();
        assert_eq!(h.video_floor(), video_floor(25_000_000));
        s.set_video_rate(10_000_000);
        assert_eq!(h.video_floor(), video_floor(10_000_000));
        assert!(p.tx.congestion_state().window() >= video_floor(10_000_000));

        s.close_video();
        assert_eq!(h.video_floor(), 0);
        assert_eq!(s.stats().video_queued, 0);
        s.set_video_rate(20_000_000);
        assert_eq!(h.video_floor(), 0, "closed: a rate change does not reopen");

        s.send_video(2, frag(2, 0, len)).unwrap();
        assert_eq!(h.video_floor(), video_floor(20_000_000));
        drop(s);
        assert_eq!(h.video_floor(), 0);
    }

    // ---- Acceptance: the Mic guarantee (spec §8) ----

    fn mic_fields(dg: &[u8]) -> (u32, u64) {
        (
            u32::from_le_bytes(dg[1..5].try_into().unwrap()),
            u64::from_le_bytes(dg[5..13].try_into().unwrap()),
        )
    }

    /// The Mic datagrams received: sequence numbers in arrival order and one-way delays (µs).
    fn mic_received(log: &Log) -> (Vec<u32>, Vec<u64>) {
        log.lock()
            .unwrap()
            .iter()
            .filter(|(d, _)| d[0] == ModuleId::Mic as u8)
            .map(|(d, at)| {
                let (seq, sent) = mic_fields(d);
                (seq, at.saturating_sub(sent))
            })
            .unzip()
    }

    /// (p50, p99) of `v`.
    fn p50_p99(mut v: Vec<u64>) -> (u64, u64) {
        v.sort_unstable();
        (v[v.len() / 2], v[v.len() * 99 / 100])
    }

    #[tokio::test(flavor = "current_thread")]
    async fn unscheduled_video_queues_ahead_of_mic() {
        // Control experiment, no scheduler: the hazard the scheduler removes, and proof that
        // the measurement below sees it.
        let p = loopback().await;
        let len = frag_len(&p.tx);
        assert!(len >= 1_100, "path carries only {len} bytes");
        let log = spawn_receiver(p.rx.clone());
        for i in 0..3 {
            p.tx.send_datagram(frag(1, i, len)).unwrap();
        }
        assert_eq!(used(&p.tx), 3 * (len + QUIC_ENTRY_OVERHEAD));
        assert!(used(&p.tx) > VIDEO_ALLOWANCE + QUIC_ENTRY_OVERHEAD);
        // No room for the Mic frame: quinn drops the oldest video, and the Mic frame still has
        // two video datagrams ahead of it.
        p.tx.send_datagram(mic(0, 0)).unwrap();
        assert!(eventually(Duration::from_secs(2), || log.lock().unwrap().len() >= 3).await);
        tokio::time::sleep(Duration::from_millis(50)).await;
        let order: Vec<u8> = log.lock().unwrap().iter().map(|(d, _)| d[0]).collect();
        let (v, m) = (ModuleId::Video as u8, ModuleId::Mic as u8);
        assert_eq!(order, [v, v, m]);
    }

    /// Lowest link rate that carries video at all (spec §5 start value): the slowest a byte
    /// queued ahead of the Mic can drain.
    const SLOWEST_VIDEO_LINK_BPS: usize = 10_000_000;

    /// Mic frames each paired run sends.
    const MIC_FRAMES: u32 = 200;

    /// The one-way delay (µs) of each Mic frame received, indexed by sequence number (`None`:
    /// not received). Checks that the received ones arrived in order.
    fn mic_delays_by_seq(log: &Log) -> Vec<Option<u64>> {
        let (seqs, delays) = mic_received(log);
        assert!(
            seqs.windows(2).all(|w| w[0] < w[1]),
            "out of order: {seqs:?}"
        );
        let mut out = vec![None; MIC_FRAMES as usize];
        for (s, d) in seqs.into_iter().zip(delays) {
            out[s as usize] = Some(d);
        }
        out
    }

    /// Where the datagrams handed to `pair.tx` ended up, once its queue is empty: asserts that
    /// quinn transmitted every one of the `given` (nothing dropped on the sending side), and that
    /// every Mic frame missing at the receiver is one of the datagrams the receiving side lost
    /// (a starved test reader overflowing quinn's receive buffer, or loopback UDP loss: neither
    /// is the sender's doing). Returns how many Mic frames are missing.
    async fn account(name: &str, pair: &Pair, log: &Log, given: impl Fn() -> u64) -> usize {
        // `given` may still be counting the last datagrams handed over; a dropped one never
        // balances, so this ends at the timeout.
        let drained = || used(&pair.tx) == 0 && pair.tx.stats().frame_tx.datagram == given();
        eventually(Duration::from_secs(2), drained).await;
        let sent = pair.tx.stats().frame_tx.datagram;
        assert_eq!(sent, given(), "{name}: the sending side dropped datagrams");
        let complete = || mic_received(log).0.len() == MIC_FRAMES as usize;
        // Waits for the stragglers; a lost frame never comes, so this ends at the timeout.
        eventually(Duration::from_secs(2), complete).await;
        let logged = log.lock().unwrap().len() as u64;
        let missing = MIC_FRAMES as usize - mic_received(log).0.len();
        let lost_by_receiver = sent.saturating_sub(logged);
        assert!(
            missing as u64 <= lost_by_receiver,
            "{name}: {missing} Mic frames missing, but the receiving side lost only \
             {lost_by_receiver} of {sent} datagrams"
        );
        missing
    }

    /// Sends [`MIC_FRAMES`] Mic frames, one every 10 ms, on `alone` (no video) and on `with`
    /// (video saturating its scheduler) at the same instants, the way `MicSender` does
    /// (`send_datagram` on the caller's thread), alternating which goes first. Before each send
    /// on either, checks that quinn has room for the frame without dropping anything; after each
    /// send on `with`, checks quinn's queue against one Mic frame plus one video slot. Returns
    /// the most bytes found queued ahead of a Mic frame on `with`.
    async fn run_mic_paired(alone: &Pair, with: &Pair) -> usize {
        let clock = monotonic_clock();
        let mic_entry = MIC_LEN + QUIC_ENTRY_OVERHEAD;
        let bound = mic_entry + VIDEO_ALLOWANCE + QUIC_ENTRY_OVERHEAD;
        let mut worst_ahead = 0;
        let send_alone = |seq| {
            assert!(alone.tx.datagram_send_buffer_space() >= MIC_LEN);
            alone.tx.send_datagram(mic(seq, clock())).unwrap();
        };
        for seq in 0..MIC_FRAMES {
            let send_with = || {
                // quinn: with this much space, sending cannot drop an older datagram.
                assert!(with.tx.datagram_send_buffer_space() >= MIC_LEN);
                with.tx.send_datagram(mic(seq, clock())).unwrap();
                let u = used(&with.tx);
                assert!(u <= bound, "quinn holds {u} bytes after Mic frame {seq}");
                u.saturating_sub(mic_entry)
            };
            let ahead = if seq % 2 == 0 {
                send_alone(seq);
                send_with()
            } else {
                let a = send_with();
                send_alone(seq);
                a
            };
            worst_ahead = worst_ahead.max(ahead);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        worst_ahead
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mic_waits_behind_at_most_one_video_datagram() {
        let alone = loopback().await;
        let alone_log = spawn_receiver(alone.rx.clone());
        let p = loopback().await;
        let len = frag_len(&p.tx);
        let log = spawn_receiver(p.rx.clone());
        let s = Arc::new(Scheduler::start(p.tx.clone(), monotonic_clock()));
        s.set_video_rate(25_000_000);
        let producer = spawn_overfeeding_producer(Arc::clone(&s), len);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let t0 = Instant::now();
        let worst_ahead = run_mic_paired(&alone, &p).await;
        let secs = t0.elapsed().as_secs_f64() + 0.1;
        producer.abort();
        // Every datagram either side was given left its sender: nothing was dropped to make
        // room, Mic frames included. The pacer drains what it still holds first.
        assert!(eventually(Duration::from_secs(2), || s.stats().video_queued == 0).await);
        let missing = account("alone", &alone, &alone_log, || u64::from(MIC_FRAMES)).await
            + account("with video", &p, &log, || {
                u64::from(MIC_FRAMES) + s.stats().video_sent
            })
            .await;
        let video_mbps = bytes_of(&log, ModuleId::Video) as f64 * 8.0 / secs / 1e6;
        // Per-tick difference: both frames left at the same instant, so a hiccup of the machine
        // (a loaded CI runner) hits both and cancels; what remains is what video adds.
        let (by_seq_alone, by_seq_with) = (mic_delays_by_seq(&alone_log), mic_delays_by_seq(&log));
        let pairs: Vec<(u64, u64)> = by_seq_alone
            .iter()
            .zip(&by_seq_with)
            .filter_map(|(b, l)| Some(((*b)?, (*l)?)))
            .collect();
        // A starved receiver can lose a frame or two; the comparison still needs nearly all.
        assert!(
            pairs.len() >= 190,
            "only {} frames arrived on both",
            pairs.len()
        );
        let mut added: Vec<i64> = pairs.iter().map(|&(b, l)| l as i64 - b as i64).collect();
        added.sort_unstable();
        let added_p50 = added[added.len() / 2];
        let (b, l) = (
            p50_p99(pairs.iter().map(|p| p.0).collect()),
            p50_p99(pairs.iter().map(|p| p.1).collect()),
        );
        eprintln!(
            "Mic delay p50/p99: {} / {} µs alone, {} / {} µs with video; added p50 {added_p50} µs; \
             at most {worst_ahead} bytes ahead; {missing} frames lost by the receivers \
             ({video_mbps:.1} Mbit/s, {:?})",
            b.0,
            b.1,
            l.0,
            l.1,
            s.stats()
        );
        assert!(s.stats().video_sent > 0);
        // Structural (checked after every send above, and here as the §8 delay it implies):
        // what sits ahead of a Mic frame drains in under 1 ms even on the slowest video link.
        assert!(worst_ahead <= VIDEO_ALLOWANCE + QUIC_ENTRY_OVERHEAD);
        assert!(worst_ahead * 8 * 1_000_000 / SLOWEST_VIDEO_LINK_BPS <= 1_000);
        // Timing, measured: video adds under 1 ms to the typical Mic frame.
        assert!(added_p50 <= 1_000, "video adds {added_p50} µs (p50)");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mic_path_unchanged_without_video() {
        let p = loopback().await;
        let log = spawn_receiver(p.rx.clone());
        let s = Scheduler::start(p.tx.clone(), monotonic_clock());
        for seq in 0..500 {
            s.send_now(ModuleId::Mic, mic(seq, 0)).unwrap();
            // Let quinn send it before the next one (no drop-oldest in this test).
            while used(&p.tx) > 0 {
                tokio::task::yield_now().await;
            }
        }
        assert!(eventually(Duration::from_secs(2), || mic_received(&log).0.len() == 500).await);
        assert_eq!(mic_received(&log).0, (0..500).collect::<Vec<_>>());
        assert_eq!(p.tx.stats().frame_tx.datagram, 500);
        let st = s.stats();
        assert_eq!(st.pacer_wakes, 0);
        assert_eq!(st.video_sent, 0);
        assert_eq!(floor_handle(&p.tx).unwrap().video_floor(), 0);
    }
}
