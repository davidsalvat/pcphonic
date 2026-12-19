# Game Streaming WS5 — Datagram Scheduler Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A per-connection scheduler in `crates/transport` that lets video share the QUIC connection without ever
queueing ahead of gamepad, control, Mic or Speaker datagrams, and paces video at a caller-set bitrate.

**Architecture:** Two tiers, decided by an exhaustive `match` on `ModuleId`. The **immediate tier** (Gamepad, Control,
Mic, Speaker) is sent synchronously on the caller's own thread with `Connection::send_datagram`, exactly as the Mic
is sent today: no scheduler queue, no lock, no tokio. The **paced tier** (Video) goes into a bounded queue that one
tokio pacer task drains through a token bucket, and the pacer only hands quinn a video datagram when quinn's datagram
queue holds less than one datagram's worth. Because quinn's queue is FIFO and quinn drops the *oldest* when it is
full, keeping video out of it is the priority mechanism: anything from the immediate tier finds room and has at most
one video datagram ahead of it. The pure parts (queue policy, token bucket, pacer decision) are synchronous and
clock-injected; the tokio task is thin glue.

**Tech Stack:** Rust 2024, quinn 0.11.12 / quinn-proto 0.11.19 (pinned in `Cargo.lock`), tokio (`rt`, `time`,
`sync`, already enabled), `bytes`. No new dependency.

**Spec:** `docs/superpowers/specs/2026-12-19-game-streaming-design.md` §7.1 "Transport impact", §8 (Mic unchanged
within 1 ms with video at full bitrate), §16 #11 (input above video, sent immediately). Background:
`docs/superpowers/specs/2026-12-18-phase2-secure-connection-design.md` §2.a mitigation 2 and §4.6. Index:
`docs/superpowers/plans/2026-12-19-game-streaming-master.md` (WS5).

## Global Constraints

- Ownership: create `crates/transport/src/scheduler.rs`; edit only the module list, module docs and re-exports in
  `crates/transport/src/lib.rs`. Nothing else in `crates/transport` (not `config.rs`, `congestion.rs`, `client.rs`,
  `server.rs`, not `tests/`). All tests of this workstream live in `scheduler.rs`'s `#[cfg(test)] mod tests`.
- Rust stable, edition 2024, `rust-version` 1.89, `clippy -D warnings`, no `unwrap()` outside tests, no `unsafe`,
  `thiserror` errors, `tracing` only (and no logging on the send paths at all).
- Never log names, addresses, tokens, keys, window titles, application paths or datagram contents.
- `ModuleId` priorities (from `crates/proto/src/module.rs`, unchanged): Gamepad 0, Control 1, Mic 2, Speaker 3,
  Video 4. "Video at 10–25 Mbps"; "Start ~10 Mbps … adapt 3–25 Mbps" (§5).
- `DATAGRAM_SEND_BUFFER` stays 4 400 bytes and the congestion controller (`FloorFactory`, 64 KiB floor) is not
  touched (`config.rs`, `congestion.rs` are not ours).
- The existing Mic path (`MicSender::send_frame` → `Connection::send_datagram` on the phone's send thread) is not
  modified and must behave identically.
- No user-facing strings. English in code, comments, tests, commits and PR.
- Branch `feat/gs-ws5-scheduler` cut from `main`; one PR to `main`, merged by Claude after review and green CI.
- Every task ends with `/tests`; the last task also runs `/review-realtime` and `/review-security`.

## Decisions settled in this plan (my call)

1. **Inline for the immediate tier, a tokio task only for video.** `/review-realtime` forbids `.await`, `Mutex`,
   channels and tokio on audio threads, and the phone's Mic send thread already calls `send_datagram` synchronously
   (phase-2 §4.6, accepted there: quinn's internal lock, not a callback). A tokio hop for the Mic would add a wake-up
   (tens of µs to a timer tick) and change the path the latency budget was measured on. Video needs a timer to pace,
   so only video gets a task. `MicSender` keeps calling quinn directly; the scheduler's guarantee does not depend on
   the Mic going through it, because the pacer reads quinn's queue occupancy (which includes Mic bytes).
2. **Per-module queue capacities (exact):** Gamepad 0, Control 0, Mic 0, Speaker 0 (pass-through: the scheduler
   never holds, drops or refuses them for video's sake; quinn's own drop-oldest under a total stall is the existing,
   documented behaviour), Video 128 fragments / 2 frames (≤ 153 600 bytes, since every fragment is ≤ `VIDEO_ALLOWANCE`). Strict priority by `ModuleId::priority`
   is realized as "every lower number is immediate, Video (4) is paced"; among immediate sends the order is arrival
   order, because holding a Speaker frame to wait for a hypothetical gamepad event would only add delay.
3. **The bound:** quinn's datagram queue never holds more than **one** video datagram: the pacer pushes a fragment
   only when `quic_used + len ≤ VIDEO_ALLOWANCE` (1 200 bytes). So a Mic datagram handed to quinn has at most
   1 200 payload bytes (1 232 bytes of quinn queue memory) of video ahead of it, plus the packet already on the wire:
   ≈ 0.1 ms at 100 Mbit/s, ≈ 0.5 ms at 20 Mbit/s, inside §8's 1 ms.
4. **Drain detection without quinn support:** quinn only signals a drain (`DatagramsUnblocked`) to a sender blocked
   on a *full* queue, so the pacer polls `datagram_send_buffer_space()` after `tokio::task::yield_now()` up to
   `DRAIN_SPINS = 4` times, then sleeps `DRAIN_BACKOFF = 1 ms` (that case is congestion back-pressure anyway).
5. **Pacing:** pace rate = 125 % of the target bitrate (a frame leaves in ≤ 80 % of its interval); bucket depth =
   `max(2 × VIDEO_ALLOWANCE, pace × depth_us)`, with `depth_us = clamp(2 × recent timer lateness, 2 000, 16 000)` so
   a coarse OS timer (Windows' default 15.6 ms) costs smoothness, never throughput.
6. **Video frame boundaries come from the caller** (`send_video(frame_id, dg)`), so WS5 does not parse a video
   format WS3/WS6 have not fixed yet. Fragments of frame N all arrive before frame N+1's (WS3's producer contract).
7. **Rate clamp:** `set_video_rate` clamps to 1–60 Mbit/s (sanity, not policy; WS3 enforces 3–25). Default before the
   first call: 10 Mbit/s (§5 start value).
8. **Wiring scope:** `lib.rs` exposes the module and its public types. Handing a `Scheduler` the session's
   `Connection` from `Server`/`PhoneSession` is integration work (G2 plan), since `client.rs`/`server.rs` are not ours.
9. **Refusing mislabeled datagrams:** `send_now` refuses `ModuleId::Video` and any datagram whose first byte is not
   the given module, so nothing can bypass pacing by accident.

## Review Focus

- A video fragment larger than `VIDEO_ALLOWANCE` (e.g. once MTU discovery raises `max_datagram_size` above 1 200)
  would never fit the allowance and would block the queue forever → it must be refused at enqueue
  (`ScheduleError::TooLarge`). Test: `oversized_video_fragment_is_refused_not_stuck` (Task 1/3).
- `frame_id` wrapping from `u32::MAX` to 0 must count as a newer frame, not a stale one. Test:
  `frame_id_wraparound_counts_as_newer` (Task 1).
- A late fragment of a frame already dropped (or older than the newest) must be discarded, not resurrect the frame
  behind newer video. Test: `late_fragment_of_older_frame_is_discarded` (Task 1).
- The connection closing (migration, Bye, idle timeout) while video is queued: the pacer must exit, not spin; later
  `send_video` returns `Closed`. Tests: `pacer_exits_when_connection_closes`, `dropping_scheduler_stops_pacer` (Task 3).
- Rate 0, or `u64::MAX`, or a clock that does not advance: no divide-by-zero, no overflow, no busy loop. Tests:
  `rate_is_clamped`, `refill_ignores_clock_standing_still` (Task 2).

---

## File structure

| File | Responsibility |
|---|---|
| `crates/transport/src/scheduler.rs` (new) | Constants, `Tier`/`tier()`, `VideoQueue` (bounded, drop-oldest-frame), `TokenBucket`, `PacerCore::step` (pure), `Scheduler` (quinn + tokio glue, stats), all tests incl. an in-process quinn loopback helper |
| `crates/transport/src/lib.rs` (modify) | `pub mod scheduler;`, one doc bullet, re-exports |

Constants (all `pub` in `scheduler.rs`):

```rust
pub const VIDEO_ALLOWANCE: usize = 1_200;          // max video payload in quinn's datagram queue
pub const QUIC_ENTRY_OVERHEAD: usize = size_of::<Bytes>(); // quinn-proto counts size_of::<Datagram>() per entry (32)
pub const QUIC_EMPTY_SPACE: usize = DATAGRAM_SEND_BUFFER - QUIC_ENTRY_OVERHEAD; // space() of an empty queue
pub const VIDEO_QUEUE_FRAGMENTS: usize = 128;
pub const VIDEO_QUEUE_FRAMES: usize = 2;           // the frame being sent + the next one
pub const PACE_PERCENT: u64 = 125;
pub const DEFAULT_VIDEO_RATE_BPS: u64 = 10_000_000;
pub const MIN_VIDEO_RATE_BPS: u64 = 1_000_000;
pub const MAX_VIDEO_RATE_BPS: u64 = 60_000_000;
pub const DEPTH_MIN_US: u64 = 2_000;
pub const DEPTH_MAX_US: u64 = 16_000;
pub const DRAIN_SPINS: u32 = 4;
pub const DRAIN_BACKOFF: Duration = Duration::from_millis(1);
```

---

### Task 1: Tiers and the bounded video queue

**Files:**
- Create: `crates/transport/src/scheduler.rs` (constants above, `Tier`, `tier`, `VideoQueue`, unit tests)
- Modify: `crates/transport/src/lib.rs` (`pub mod scheduler;` only, so the file compiles; re-exports in Task 3)

**Interfaces:**
- Consumes: `pcphonic_proto::ModuleId`, `crate::config::DATAGRAM_SEND_BUFFER`.
- Produces:
  - `pub enum Tier { Immediate, Paced }`, `pub fn tier(m: ModuleId) -> Tier` (exhaustive `match`, no `_` arm, so a
    new `ModuleId` variant fails to compile until someone decides its tier).
  - `pub(crate) struct VideoQueue` with `fn new() -> Self` (preallocates `VecDeque::with_capacity(128)`),
    `fn push(&mut self, frame_id: u32, dg: Bytes) -> Pushed`, `fn front_len(&self) -> Option<usize>`,
    `fn pop(&mut self) -> Option<Bytes>`, `fn len(&self) -> usize`.
  - `pub(crate) struct Pushed { pub queued: bool, pub frames_dropped: u32, pub fragments_dropped: u32 }`.
  - `pub(crate) fn is_newer(a: u32, b: u32) -> bool` (serial-number compare: `(a.wrapping_sub(b) as i32) > 0`).

- [ ] **Step 1: Write the failing tests** (in `scheduler.rs` `mod tests`; `frag(n)` = `Bytes` of `n` bytes starting
  with `ModuleId::Video as u8`)

```rust
#[test] fn tiers_follow_priority() {
    assert_eq!(tier(ModuleId::Video), Tier::Paced);
    for m in ModuleId::ALL.into_iter().filter(|m| *m != ModuleId::Video) {
        assert_eq!(tier(m), Tier::Immediate);
        assert!(m.priority() < ModuleId::Video.priority());
    }
}
#[test] fn queue_is_fifo_within_a_frame()      // push 3 frags of frame 1 → pop order 1,2,3; len tracks
#[test] fn third_frame_drops_the_oldest_whole_frame() {
    // frame 1: 5 frags, frame 2: 5 frags, then frame 3's first frag
    // → Pushed { queued: true, frames_dropped: 1, fragments_dropped: 5 }, len() == 6, front is frame 2's first
}
#[test] fn overflow_drops_older_frame_before_new_fragment() {
    // frame 1: 100 frags, frame 2: 28 frags (len 128), frame 2's 29th → frame 1 dropped (100), queued, len 29
}
#[test] fn a_single_frame_over_capacity_is_truncated() {
    // 130 frags of frame 1 → first 128 queued; last 2 return queued: false, fragments_dropped: 1 each, frames_dropped 0
}
#[test] fn late_fragment_of_older_frame_is_discarded() {
    // push frame 7, then frame 8, then a frag of frame 7 → queued: false, fragments_dropped: 1, len unchanged
}
#[test] fn frame_id_wraparound_counts_as_newer() {
    assert!(is_newer(0, u32::MAX)); assert!(!is_newer(u32::MAX, 0));
    // push frame u32::MAX then frame 0 → both queued, no drop
}
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo nextest run -p pcphonic-transport scheduler::`
Expected: FAIL to compile (`tier`, `VideoQueue` not defined).

- [ ] **Step 3: Implement `tier`, `is_newer` and `VideoQueue::push`/`pop`/`front_len` in `scheduler.rs`**

Store `(frame_id, Bytes)` entries; the producer is sequential, so each frame is a contiguous run and "drop the oldest
frame" is "pop front while front.frame_id == oldest". `push` rules, in order:

```text
1. newest is set and !is_newer(frame_id, newest) and frame_id != newest  → discard (late), return
2. is_newer(frame_id, newest) or newest unset:
       if the queue already holds 2 frames (front frame != newest) → drop the front frame
       newest = frame_id
3. while len + 1 > 128:
       if front frame != frame_id → drop the front frame
       else → discard this fragment (truncation), return
4. push_back
```

Never reallocates (capacity 128 preallocated, never exceeded). Work per call is bounded by 128 pops.

- [ ] **Step 4: Run to verify they pass**

Run: `cargo nextest run -p pcphonic-transport scheduler::`
Expected: PASS (7 tests).

- [ ] **Step 5: `/tests`, then commit**

```bash
git add crates/transport/src/scheduler.rs crates/transport/src/lib.rs
git commit -m "feat(transport): add datagram tiers and the bounded video queue"
```

---

### Task 2: Token bucket and the pacer decision

**Files:**
- Modify: `crates/transport/src/scheduler.rs` (`TokenBucket`, `Step`, `PacerCore`, `quic_used`, unit tests)

**Interfaces:**
- Consumes: `VideoQueue` (Task 1).
- Produces:
  - `pub fn clamp_rate(bps: u64) -> u64` (to `MIN_VIDEO_RATE_BPS..=MAX_VIDEO_RATE_BPS`).
  - `pub(crate) struct TokenBucket` with `fn new(rate_bps: u64, now_us: u64) -> Self` (starts full),
    `fn set_rate(&mut self, rate_bps: u64)` (clamps; tokens cut to the new depth), `fn refill(&mut self, now_us: u64)`,
    `fn try_take(&mut self, len: usize) -> bool`, `fn ready_at(&self, len: usize) -> u64`,
    `fn note_lateness(&mut self, late_us: u64)`, `fn depth(&self) -> u64`, `fn tokens(&self) -> u64`.
  - `pub(crate) fn quic_used(space: usize) -> usize` = `QUIC_EMPTY_SPACE.saturating_sub(space)`.
  - `pub(crate) enum Step { Send(Bytes), WaitDrain, WaitTokens { until_us: u64 }, Idle }`.
  - `pub(crate) struct PacerCore { bucket: TokenBucket }` with
    `fn step(&mut self, now_us: u64, quic_used: usize, q: &mut VideoQueue) -> Step`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn pace_rate_is_125_percent_of_target() {
    // rate 10 Mbit/s → 1.5625 bytes/µs; empty the bucket at t=0, refill(1_000) → tokens() == 1_562
}
#[test] fn bucket_starts_full_and_caps_at_depth() {
    // rate 20 Mbit/s, no lateness → depth() == 6_250 (3.125 B/µs × 2 000 µs); refill(1_000_000) → tokens() == 6_250
}
#[test] fn depth_never_below_two_datagrams() { /* rate 1 Mbit/s → depth() == 2_400 */ }
#[test] fn ready_at_is_exact() {
    // rate 10 Mbit/s, bucket emptied at t=0 → ready_at(1_200) == 768 (ceil(1 200 / 1.5625))
}
#[test] fn late_wakes_deepen_the_bucket_up_to_one_frame() {
    // 20 Mbit/s; note_lateness(15_600) → depth() == 50_000 (16 000 µs cap × 3.125)
    // then 40 × note_lateness(0) → depth() == 6_250 again (decay: late_max -= late_max / 8 per note)
}
#[test] fn rate_is_clamped() {
    assert_eq!(clamp_rate(0), 1_000_000); assert_eq!(clamp_rate(u64::MAX), 60_000_000);
    // TokenBucket::new(u64::MAX, 0) then refill(u64::MAX) does not panic (u128 math)
}
#[test] fn refill_ignores_clock_standing_still() { /* refill(t) twice, or t going back → tokens unchanged */ }
#[test] fn quic_used_of_empty_and_one_entry() {
    assert_eq!(quic_used(QUIC_EMPTY_SPACE), 0);
    assert_eq!(quic_used(QUIC_EMPTY_SPACE - 1_000 - QUIC_ENTRY_OVERHEAD), 1_032);
}
#[test] fn idle_when_queue_empty()                       // step(.., 0, empty) == Step::Idle
#[test] fn waits_for_drain_when_quinn_holds_a_mic_frame() // quic_used 1_017 (985 + 32), front 1_150 → WaitDrain
#[test] fn sends_when_quinn_empty_and_tokens_available() // quic_used 0 → Send(frag) and tokens drop by its len
#[test] fn waits_for_tokens_with_exact_deadline()         // empty bucket at t=0, 10 Mbit/s, 1_200 → WaitTokens { until_us: 768 }
#[test] fn never_admits_a_second_video_datagram() {
    // two 600-byte frags; after Send of the first, step(.., quic_used = 632, ..) → WaitDrain
}
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo nextest run -p pcphonic-transport scheduler::`
Expected: FAIL to compile (`TokenBucket`, `PacerCore` not defined).

- [ ] **Step 3: Implement `TokenBucket`, `quic_used` and `PacerCore::step`**

Bucket in bytes, pace = `rate_bps × PACE_PERCENT / 100 / 8` bytes/s, all products in `u128`. `depth_us =
clamp(2 × late_max_us, DEPTH_MIN_US, DEPTH_MAX_US)`; `note_lateness` sets `late_max = max(late, late_max −
late_max / 8)`. `step` order: refill → `Idle` if the queue is empty → `WaitDrain` if `quic_used + front_len >
VIDEO_ALLOWANCE` → `WaitTokens` if `!try_take(front_len)` → `Send(pop)`. Drain is checked before tokens so tokens are
never spent on a datagram that cannot be pushed.

- [ ] **Step 4: Run to verify they pass**

Run: `cargo nextest run -p pcphonic-transport scheduler::`
Expected: PASS.

- [ ] **Step 5: `/tests`, then commit**

```bash
git add crates/transport/src/scheduler.rs
git commit -m "feat(transport): pace video with a token bucket gated on quinn's datagram queue"
```

---

### Task 3: `Scheduler` on a quinn connection, pacer task, lifecycle, wiring

**Files:**
- Modify: `crates/transport/src/scheduler.rs` (`Scheduler`, `ScheduleError`, `SchedulerStats`, pacer task, loopback
  test helper and tests)
- Modify: `crates/transport/src/lib.rs` (doc bullet and re-exports)

**Interfaces:**
- Consumes: Tasks 1–2; `crate::clock::Clock`; `quinn::{Connection, SendDatagramError}`; test-only:
  `Identity::generate`, `TrustState`/`TrustList`/`TrustedPhone`, `server_config`, `client_config`,
  `Congestion::Floor`, `socket::{bind_udp, make_endpoint}`.
- Produces (public, re-exported from `lib.rs`):

```rust
pub struct Scheduler { /* conn, Arc<Shared>, JoinHandle<()> */ }
impl Scheduler {
    /// Must be called inside a tokio runtime (spawns the pacer, like `PhoneSession`).
    pub fn start(conn: quinn::Connection, clock: Clock) -> Self;
    /// Immediate tier: `conn.send_datagram(dg)` on the caller's thread. No lock, no await, no allocation.
    pub fn send_now(&self, module: ModuleId, dg: Bytes) -> Result<(), ScheduleError>;
    /// Paced tier. Never blocks; takes the video-queue lock for a bounded O(128) section.
    pub fn send_video(&self, frame_id: u32, dg: Bytes) -> Result<bool, ScheduleError>; // Ok(false): dropped by policy
    pub fn set_video_rate(&self, bits_per_second: u64); // clamped; read by the pacer on its next step
    pub fn video_rate(&self) -> u64;
    pub fn stats(&self) -> SchedulerStats;
}
impl Drop for Scheduler { /* aborts the pacer task */ }

#[derive(Debug, thiserror::Error)]
pub enum ScheduleError {
    #[error("this module is paced: use send_video")] Paced,
    #[error("the datagram does not belong to the given module")] ModuleMismatch,
    #[error("the datagram is larger than one video slot")] TooLarge,
    #[error("the connection is closed")] Closed,
    #[error("the datagram could not be sent")] Send(#[from] quinn::SendDatagramError),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SchedulerStats {
    pub video_queued: usize, pub video_sent: u64, pub video_frames_dropped: u64,
    pub video_fragments_dropped: u64, pub video_send_errors: u64, pub pacer_wakes: u64,
}
```

`Shared` holds `Mutex<VideoQueue>`, `tokio::sync::Notify`, `AtomicU64` rate, the stats atomics and an
`AtomicBool closed`. Re-export from `lib.rs`: `Scheduler, ScheduleError, SchedulerStats, Tier, tier,
VIDEO_ALLOWANCE` plus a doc bullet: "[`scheduler`]: immediate send for gamepad/control/mic/speaker, paced video that
never queues ahead of them."

- [ ] **Step 1: Write the loopback helper and the failing tests**

Helper (test-only): `async fn loopback() -> Pair` returning both endpoints, the phone-side (client) `Connection` the
scheduler sends on and the PC-side `Connection` that receives; built from fresh identities, a `TrustList` holding the
phone, `server_config`/`client_config` with `Congestion::Floor`, `bind_udp(0)` + `make_endpoint` on `127.0.0.1`.
`fn frag(frame: u32, i: u16, len: usize) -> Bytes` (first byte `ModuleId::Video as u8`, then frame, index);
`fn mic(seq: u32, sent_us: u64) -> Bytes` (985 bytes, first byte `ModuleId::Mic as u8`, then seq and send time).

```rust
#[tokio::test(flavor = "current_thread")]
async fn empty_queue_space_matches_quinn() {
    // fresh connection: conn.datagram_send_buffer_space() == QUIC_EMPTY_SPACE;
    // push one 1_000-byte datagram (no await in between) → quic_used(space) == 1_000 + QUIC_ENTRY_OVERHEAD
    // (pins quinn-proto's accounting: a quinn upgrade that changes it fails here)
}
#[tokio::test] async fn send_now_refuses_video_and_mislabeled() {
    // send_now(Video, frag) → Err(Paced); send_now(Mic, frag) → Err(ModuleMismatch); send_video(1, mic(..)) → Err(ModuleMismatch)
}
#[tokio::test] async fn oversized_video_fragment_is_refused_not_stuck() {
    // send_video(1, 1_201-byte frag) → Err(TooLarge); then a 1_150-byte frag is still delivered
}
#[tokio::test(flavor = "current_thread")]
async fn video_holds_at_most_one_datagram_in_quinn() {
    // rate 25 Mbit/s, enqueue 2 frames × 60 frags of 1_150; for 500 iterations: yield_now().await and
    // assert!(quic_used(conn.datagram_send_buffer_space()) <= VIDEO_ALLOWANCE + QUIC_ENTRY_OVERHEAD);
    // at the end every queued frag (minus policy drops counted in stats) arrived at the receiver
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn video_rate_is_paced() {
    // set_video_rate(16_000_000) (pace 20 Mbit/s); a producer task keeps the queue full (frames of 40 × 1_150 every
    // 8 ms); receiver counts video payload bytes over 1 s after a 200 ms warm-up → 18..=22 Mbit/s
}
#[tokio::test] async fn pacer_exits_when_connection_closes() {
    // enqueue 60 frags, close the receiver's connection; within 500 ms the pacer JoinHandle is finished,
    // send_video → Err(Closed), stats().pacer_wakes stops growing
}
#[tokio::test] async fn dropping_scheduler_stops_pacer() // drop with frags queued; connection stays open, nothing more is sent after 50 ms
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo nextest run -p pcphonic-transport scheduler::`
Expected: FAIL to compile (`Scheduler` not defined).

- [ ] **Step 3: Implement `Scheduler` and the pacer task**

`send_now`: check `tier(module) == Immediate`, first byte == `module as u8`, then `conn.send_datagram(dg)?` — nothing
else on this path. `send_video`: check first byte, `len ≤ VIDEO_ALLOWANCE`, `closed`; lock, `push`, unlock, add stats,
`notify_one()`; dropped `Bytes` are released after the lock is released. Pacer task:

```text
loop {
  used = quic_used(conn.datagram_send_buffer_space())          // quinn's lock, taken before ours
  step = lock(queue) { core.bucket.set_rate(rate); core.step(clock(), used, queue) }
  pacer_wakes += 1
  match step {
    Send(dg)        => spins = 0; conn.send_datagram(dg): Ok → video_sent += 1; TooLarge → video_send_errors += 1;
                       ConnectionLost → break
    WaitDrain       => if spins < DRAIN_SPINS { spins += 1; yield_now } else { spins = 0; select{ sleep(DRAIN_BACKOFF), conn.closed() } }
    WaitTokens{t}   => select{ sleep(t - now), conn.closed() }; core.bucket.note_lateness(clock() - t)
    Idle            => select{ notify.notified(), conn.closed() }
  }
}
closed = true; clear the queue
```

No quinn call is made while the queue lock is held. `Notify` keeps a permit, so a push that lands before the
pacer parks is not lost.

- [ ] **Step 4: Run to verify they pass**

Run: `cargo nextest run -p pcphonic-transport scheduler::`
Expected: PASS. If `video_rate_is_paced` fails only on the Windows dev box, print the measured `tokio::time::sleep(1 ms)`
duration in the failure message and record it in the PR (see Risks); do not widen the tolerance.

- [ ] **Step 5: `/tests`, then commit**

```bash
git add crates/transport/src/scheduler.rs crates/transport/src/lib.rs
git commit -m "feat(transport): add the datagram scheduler with a paced video tier"
```

---

### Task 4: Acceptance — Mic guarantee under saturating video, regression without video, reviews, PR

**Files:**
- Modify: `crates/transport/src/scheduler.rs` (tests only, unless a review finding requires a fix)

**Interfaces:**
- Consumes: `Scheduler`, `quic_used`, the loopback helper (Task 3).
- Produces: nothing new; the PR.

- [ ] **Step 1: Write the acceptance tests**

```rust
#[tokio::test(flavor = "current_thread")]
async fn unscheduled_video_queues_ahead_of_mic() {
    // control experiment, no scheduler: 3 × conn.send_datagram(frag 1_150) with no await →
    // assert_eq!(quic_used(space), 3 * 1_182);  // 3_546 > VIDEO_ALLOWANCE + QUIC_ENTRY_OVERHEAD
    // then conn.send_datagram(mic) → quinn drops the oldest video to make room: the receiver gets exactly
    // 2 video + 1 mic, mic last (2 video datagrams ahead of it; proves the hazard and that the measurement sees it)
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mic_waits_behind_at_most_one_video_datagram() {
    // rate 25 Mbit/s; producer task overfeeds video (2× the pace rate) for the whole test.
    // 200 Mic frames, one every 10 ms, sent with conn.send_datagram (the MicSender path), and right after each send:
    //   assert!(quic_used(conn.datagram_send_buffer_space())
    //           <= (985 + QUIC_ENTRY_OVERHEAD) + (VIDEO_ALLOWANCE + QUIC_ENTRY_OVERHEAD));   // 2_249
    // receiver: all 200 Mic seqs arrive (none dropped by video pressure);
    // one-way delay p99 (send stamp → arrival, same process clock) ≤ baseline p99 + 1_000 µs,
    // baseline = the same 200 frames on a fresh pair with no video; also p50 ≤ baseline p50 + 1_000 µs
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mic_path_unchanged_without_video() {
    // Scheduler started, never given video; 500 Mic frames via send_now(Mic, ..) every 1 ms:
    // receiver gets 500 in order; conn.stats().frame_tx.datagram == 500 (no extra datagrams);
    // stats().pacer_wakes == 0 and video_sent == 0 (the pacer stays parked: no CPU, no interference)
}
```

- [ ] **Step 2: Run them**

Run: `cargo nextest run -p pcphonic-transport scheduler::`
Expected: PASS. A failure here is a design failure: use superpowers:systematic-debugging, do not loosen bounds.

- [ ] **Step 3: Run the existing transport suites unchanged**

Run: `cargo nextest run -p pcphonic-transport`
Expected: PASS, including `loopback`, `voice_e2e`, `netsim`, `compare` with no edits (the Mic path is untouched).

- [ ] **Step 4: `/tests`** — Expected: fmt, clippy `-D warnings`, nextest, deny all green.

- [ ] **Step 5: `/review-realtime`** on `scheduler.rs`. Points to confirm: `send_now` adds nothing to
  `send_datagram`; `send_video`'s lock is bounded (≤ 128 pops), allocation-free (queue preallocated), never held across
  quinn calls or `.await`; `Bytes` dropped outside the lock; no `tracing` on any send path. `/measure-latency` is not
  required (no existing real-time path changed); note in the PR that G2 measures Mic p50/p99 with real video.

- [ ] **Step 6: `/review-security`** on the diff. Points to confirm: memory bounded (128 fragments ≤ 153 600 bytes);
  no logging of contents or addresses; mislabeled datagrams refused; the pacer cannot spin forever (backoff, exits on
  close); no change to TLS, pinning, trust or config.

- [ ] **Step 7: Commit, push, PR to `main`**

```bash
git add crates/transport/src/scheduler.rs
git commit -m "test(transport): prove Mic never waits behind more than one video datagram"
git push -u origin feat/gs-ws5-scheduler
```

PR body (English): what the scheduler guarantees (the bound in Decision 3), the capacities table, the three follow-ups
below, test evidence. Merge to `main` after review and green CI (user's standing rule).

## Follow-ups for the transport owner (not done here)

1. **Congestion window vs. the floor.** The scheduler bounds quinn's *datagram queue*, not the congestion window.
   `FLOOR_WINDOW` (64 KiB) gives ~5 Mbit/s at a 100 ms clumped RTT (its own doc comment), below video's 10 Mbit/s
   start; while video fills the window, Mic packets wait for ACKs, which the pacer cannot see (quinn 0.11 exposes
   `stats().path.cwnd` but not bytes in flight). Options: let `FloorController` publish bytes-in-flight through a
   shared atomic so the pacer keeps a real-time reserve, or raise the floor while video is open. Measure in G2.
2. **Timer resolution on Windows.** tokio sleeps follow the system timer (15.6 ms by default on Windows). The adaptive
   depth keeps throughput but pacing gets bursty; the desktop app should request 1 ms resolution while streaming
   (platform code, outside `crates/`), alongside §16 #17 MMCSS.
3. **Integration hooks.** `PhoneSession`/`Server` must hand the session `Connection` to a `Scheduler` and route
   Speaker/Gamepad/Video sends through it (G2 plan); a new connection (migration, reconnect) gets a new `Scheduler`.
