# Game Streaming WS3 — Video Core Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A platform-free crate `pcphonic-video` that cuts one encoded access unit into datagram-sized fragments plus Reed–Solomon parity, rebuilds it on the receiver from any `k` of `n` fragments (newest frame wins, bounded memory, keyframe requests rate-limited), produces a receiver report every 50 ms, and runs a sender-side delay-first rate controller (bitrate 3–25 Mbps starting at 10, FEC 10–20 %, 1080p60 → 720p60 → 720p30 with hysteresis).

**Architecture:** Pure Rust, no I/O, no clock reads: every time is a `u64` microsecond value on the shared clock passed in by the caller. Sender side: `Fragmenter` (owns a preallocated shard arena and a `FecEncoder`) and `RateController`, `KeyframeGate`. Receiver side: `Reassembler` (fixed ring of 8 frame slots, one `FecDecoder`), `KeyframeRequester`, `ReportBuilder`. The wire encoding of `Fragment` / `VideoReport` is **not** here: WS6 adds it to `crates/proto`; WS3 keeps the fragment as a header struct plus a borrowed payload slice.

**Tech Stack:** Rust 2024; `reed-solomon-simd 3.1.0` (MIT AND BSD-3-Clause; deps `cpufeatures`, `fixedbitset`, `once_cell`, all MIT OR Apache-2.0); dev: `proptest` (workspace), `allocation-counter 0.8.1` (as in `crates/dsp`). API facts checked on docs.rs via context7 on 2026-12-19: `ReedSolomonEncoder::new(original_count, recovery_count, shard_bytes) -> Result<Self, Error>`, `reset(original_count, recovery_count, shard_bytes)`, `add_original_shard(&[u8])`, `encode() -> Result<EncoderResult, Error>`, `EncoderResult::recovery_iter()`; `ReedSolomonDecoder::new/reset` (same arguments), `add_original_shard(index, &[u8])`, `add_recovery_shard(index, &[u8])`, `decode() -> Result<DecoderResult, Error>`, `DecoderResult::restored_original_iter() -> (usize, &[u8])`; `shard_bytes` must be non-zero and **even**; errors `NotEnoughShards`, `Duplicate*ShardIndex`, `Invalid*ShardIndex`, `UnsupportedShardCount`. Re-check with context7 before use (CLAUDE.md).

**Spec:** `docs/superpowers/specs/2026-12-19-game-streaming-design.md` (§5 video pipeline, §7.1 video messages, §8 latency budget, §16 tricks #7 #9 #10). Master plan: `docs/superpowers/plans/2026-12-19-game-streaming-master.md` (WS3).

### Reed–Solomon crate choice

| Crate | Licence | Maintenance | Fit |
|---|---|---|---|
| **`reed-solomon-simd` 3.1.0** (picked) | MIT AND BSD-3-Clause (both on the `deny.toml` allow list) | released 2025-10, ~2.9 M downloads, MSRV 1.82 (≤ our 1.89) | Leopard-RS O(n log n), runtime SIMD (x86-64 AVX2/SSSE3, aarch64 NEON) with a pure-Rust fallback, no `unsafe` needed in our crate, up to 32 768 + 32 768 shards, encoder/decoder `reset` that reuses their work buffers (the hook for allocation-free hot paths) |
| `reed-solomon-erasure` 6.0.0 | MIT | last release 2022-09, no `rust-version` | GF(2^8), max 256 shards total (a 500 KB keyframe needs 615), matrix inversion with an internal cache on reconstruct (allocates), C SIMD behind a feature (needs a C toolchain) |
| `reed-solomon-novelpoly` | Apache-2.0 / MIT | Parity-specific, fewer users | power-of-two shard counts, API built around whole-payload encode returning `Vec`s |
| `raptorq` (fountain) | Apache-2.0 | active | not Reed–Solomon; larger overhead per small block, allocating API |

## Global Constraints

- Branch `feat/gs-ws3-video` cut from `main`, one PR, merged by Claude after review and green CI.
- **Ownership:** only new files under `crates/video/**` (plus the `Cargo.lock` lines that adding the crate produces). Never edit `crates/proto`, `crates/transport` or any other crate. The new crate joins the workspace through the existing `crates/*` glob. Dependencies are declared in `crates/video/Cargo.toml` directly (as `crates/dsp` does for `nnnoiseless`), so the root `Cargo.toml` is untouched.
- Rust stable, edition 2024, `rust-version` 1.89, `clippy -D warnings`, no `unwrap()` outside tests, `unsafe` forbidden (workspace lint), `thiserror` for errors, no `anyhow`, `tracing` only outside hot paths (none planned).
- No platform crates, no I/O, **no clock reads**: every time is `u64` microseconds on the `crates/sync` shared clock, passed in.
- Real time: after `new()` (which allocates and warms up), `Fragmenter::fragment`, `Reassembler::push`/`tick`/`take_ready`, `ReportBuilder::*`, `RateController::*`, `KeyframeRequester::*`, `KeyframeGate::*` never allocate, lock, log or do I/O; proven by `tests/alloc.rs`.
- Fixed numbers (each pinned by a test): `MAX_FRAGMENT_PAYLOAD = 1150` bytes; `AU_LEN_PREFIX = 4`; `MAX_DATA_FRAGMENTS = 512`; `MAX_PARITY_FRAGMENTS = 103`; `MAX_ACCESS_UNIT = 588_796` bytes; FEC 10–20 % (`MIN_FEC_PCT = 10`, `MAX_FEC_PCT = 20`), parity `max(1, ceil(k·pct/100))`; `REASSEMBLY_SLOTS = 8`; `FRAME_TIMEOUT_US = 100_000`; `RESYNC_FRAMES = 300`; `KEYFRAME_MIN_INTERVAL_US = 500_000`; `REPORT_INTERVAL_US = 50_000`; bitrate `3_000_000..=25_000_000` bps, start `10_000_000`; steps `1080p60 → 720p60 → 720p30`.
- Wire-relevant decisions (fragment payload layout, flag meanings) are recorded in the crate docs for WS6 and `/review-protocol`; this plan changes no wire format.
- English everywhere; no user-facing strings (the "bajando la calidad" copy of §16 #10 lives in the apps).
- Each task ends with `/tests`; tasks touching hot paths also `/review-realtime` (all of 2–7).
- Commits: conventional, English, by path (`git add -- crates/video Cargo.lock && git commit -m "…" -- crates/video Cargo.lock`).

### Rulings made in this plan (my call, flagged for the reviewer)

1. **Frame length travels in band.** The RS-coded block of a frame is `[len u32 LE][access unit][zero padding]` cut into `k` shards of 1150 bytes. On the wire every data fragment carries exactly 1150 bytes except the last data fragment, which is trimmed to its real bytes; parity fragments are always 1150. The receiver zero-pads a trimmed last fragment before RS. So §7.1's field list needs no `frame_len` field, and a frame whose last data fragment is lost is still rebuilt exactly.
2. `frag_count` in the header is the **data** count `k`; `fec_count` is the parity count `m`; `frag_index` is `0..k` for data and `k..k+m` for parity. `n = k + m ≤ 615` always fits `u16`; sums are computed in `u32`, and an index `≥ n` is rejected, so no `u16` wrap can occur.
3. Flags: `FLAG_KEYFRAME = 0b01` means **recovery point** (an IDR, or the last frame of an intra-refresh wave after which the picture is whole again); `FLAG_END_OF_FRAME = 0b10` is set on the fragment with the highest index (`n − 1`). The receiver never depends on `END_OF_FRAME`.
4. **Newest frame wins at reassembly means:** the reassembler never waits for an older frame once a newer one is complete — older incomplete frames are abandoned (counted lost) at that moment, and fragments for frames at or before the newest delivered frame are `Late`. Complete frames are handed to the decoder **in frame order, none skipped** (P-frames need their references); dropping already-decoded frames before display is §5 "Present", outside WS3.
5. 8 slots: frames arrive about every 16.7 ms at 60 fps; slots only ever hold frames newer than the newest delivered one, so 8 slots cover 133 ms of in-flight interleaving — more than twice the ~55 ms wifi clumping of [D7] — at a fixed cost of 8 × 615 × 1150 B ≈ 5.7 MB on the phone.
6. Keyframe policy: on the first frame lost beyond repair (or a first frame that is not a recovery point) request at once; while still broken, repeat at most every 500 ms; healed by any complete recovery-point frame newer than the loss. The PC honours at most one forced recovery point per 500 ms (`KeyframeGate`). The sender answers a request by restarting the intra-refresh wave or an IDR (G0 decides which).
7. Report every 50 ms (the low end of §7.1's 50–100 ms: fastest reaction for delay-first control, and the uplink traffic also keeps the phone radio awake, §16 #12).

## Review Focus

1. The PC app restarts mid-session and `frame_id` jumps back to 0 (or anywhere ≥ 300 frames away) → the reassembler resyncs on the second such fragment and delivers the new stream; no permanent `Late` storm. Test in Task 4.
2. `frame_id` wraps `u32::MAX → 0` during a long session → frames keep being delivered in order across the wrap, no resync, no `Late`. Tests in Tasks 1 and 4.
3. A wifi burst eats every fragment of several frames → each lost frame is counted once, exactly one keyframe request goes out immediately and then at most one per 500 ms until a recovery point arrives (not one per lost frame). Test in Task 5.
4. Phone reports are lost, duplicated, reordered or stop altogether → duplicates and older `report_seq` are ignored; after 500 ms with no report the controller treats it as overuse and backs off. Test in Task 7.
5. An access unit larger than 588 796 bytes (keyframe at high bitrate) → `FragmentError::FrameTooLarge`, nothing half-written, the arena still usable for the next frame, and `RateController::on_oversized_frame` cuts the bitrate. Tests in Tasks 3 and 7.

---

### Task 1: Crate, constants, serial numbers, fragment types and validation

**Files:**
- Create: `crates/video/Cargo.toml`, `crates/video/src/{lib.rs,seq.rs,fragment.rs}`

**Interfaces:**
- Produces:
  - `Cargo.toml`: package `pcphonic-video` (workspace version/edition/rust-version/licence, `publish = false`, `[lints] workspace = true`); deps `thiserror.workspace = true`, `reed-solomon-simd = "3.1.0"` (comment: licence and why); dev-deps `proptest.workspace = true`, `allocation-counter = "0.8.1"`.
  - `lib.rs`: crate doc (the rulings above in two short paragraphs, the real-time contract, "no clock reads"); `pub const MAX_FRAGMENT_PAYLOAD: usize = 1150; pub const AU_LEN_PREFIX: usize = 4; pub const MAX_DATA_FRAGMENTS: usize = 512; pub const MAX_PARITY_FRAGMENTS: usize = 103; pub const MAX_ACCESS_UNIT: usize = MAX_DATA_FRAGMENTS * MAX_FRAGMENT_PAYLOAD - AU_LEN_PREFIX;` modules and re-exports.
  - `seq.rs`: `pub fn frame_newer(a: u32, b: u32) -> bool` (RFC 1982: `(a.wrapping_sub(b) as i32) > 0`); `pub fn frame_distance(a: u32, b: u32) -> i64` (signed shortest distance); `pub fn seq16_newer(a: u16, b: u16) -> bool`.
  - `fragment.rs`: `pub const FLAG_KEYFRAME: u8 = 0b01; pub const FLAG_END_OF_FRAME: u8 = 0b10;` `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct FragmentHeader { pub stream_id: u8, pub frame_id: u32, pub frag_index: u16, pub frag_count: u16, pub fec_count: u16, pub capture_time_us: u64, pub flags: u8 }`; `#[derive(Clone, Copy, Debug)] pub struct Fragment<'a> { pub header: FragmentHeader, pub payload: &'a [u8] }`; `#[derive(Clone, Copy, Debug)] pub struct AccessUnit<'a> { pub data: &'a [u8], pub frame_id: u32, pub capture_time_us: u64, pub keyframe: bool }`; `#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)] pub enum FragmentInvalid { NoData, TooManyData, TooManyParity, IndexOutOfRange, PayloadTooLong, WrongPayloadLen, EmptyPayload }`; `impl Fragment<'_> { pub fn validate(&self) -> Result<(), FragmentInvalid>; pub fn is_parity(&self) -> bool; pub fn total(&self) -> u32 }`. Rules: `k == 0` → `NoData`; `k > 512` → `TooManyData`; `m > 103` → `TooManyParity`; `index ≥ k + m` → `IndexOutOfRange`; payload > 1150 → `PayloadTooLong`; payload empty → `EmptyPayload`; a parity or non-last data fragment whose payload ≠ 1150 → `WrongPayloadLen`.

- [ ] **Step 1: Write failing unit tests:** `max_access_unit_is_588_796` (`assert_eq!(MAX_ACCESS_UNIT, 588_796)`; `MAX_FRAGMENT_PAYLOAD % 2 == 0`, the RS even-shard rule); `parity_cap_is_20_pct_of_max_data` (`MAX_PARITY_FRAGMENTS == (512 * 20).div_ceil(100)`); `frame_newer_across_wrap` (`frame_newer(0, u32::MAX)`, `frame_newer(5, u32::MAX - 5)`, `!frame_newer(u32::MAX, 0)`, `!frame_newer(7, 7)`); `frame_distance_signed` (`frame_distance(2, u32::MAX) == 3`, `frame_distance(u32::MAX, 2) == -3`); `seq16_newer_across_wrap` (`seq16_newer(0, 65_535)`); `validate_rules` (one assertion per `FragmentInvalid` variant with the exact boundary: `k = 512` ok and `513` `TooManyData`; `m = 103` ok and `104` `TooManyParity`; `index = k + m − 1` ok and `k + m` `IndexOutOfRange`; payload 1150 ok, 1151 `PayloadTooLong`; last data fragment 1 byte ok; parity 1149 `WrongPayloadLen`); `proptest! validate_never_panics` (any header, payload 0..=1300 bytes).
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-video` — expected: compile failure (items missing).
- [ ] **Step 3: Implement** the three files.
- [ ] **Step 4: Run** the same command — expected: pass. Then `cargo deny check` — expected: pass with no `deny.toml` change (if one is needed, stop and report).
- [ ] **Step 5: `/tests`, commit** `feat(video): video crate with fragment types, validation and wrap-safe frame numbers`.

### Task 2: FEC wrapper and parity rule (`fec.rs`)

**Files:**
- Create: `crates/video/src/fec.rs`, `crates/video/tests/alloc.rs` (first tests; later tasks append)
- Modify: `crates/video/src/lib.rs`

**Interfaces:**
- Consumes: Task 1 constants.
- Produces:
  - `pub const MIN_FEC_PCT: u8 = 10; pub const MAX_FEC_PCT: u8 = 20;` `pub fn parity_count(k: usize, fec_pct: u8) -> usize` (pct clamped to 10..=20; `max(1, ceil(k·pct/100))`, integer math).
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)] pub enum FecError { NotEnoughShards, Unsupported }` (map every crate error; never panic).
  - `pub struct FecEncoder` — wraps one `ReedSolomonEncoder`; `new() -> Self` (built at `(MAX_DATA_FRAGMENTS, MAX_PARITY_FRAGMENTS, MAX_FRAGMENT_PAYLOAD)`, then warm-up encodes at that size **and** at `(1, 1)` so the engine tables (`once_cell`) and both rate paths are initialised); `encode(&mut self, data: &[u8], k: usize, parity_out: &mut [u8]) -> Result<(), FecError>` (`data` is `k × 1150` bytes, `parity_out` is `m × 1150`, `m = parity_out.len() / 1150`; `reset` then add shards then copy `recovery_iter()` into `parity_out`).
  - `pub struct FecDecoder` — wraps one `ReedSolomonDecoder`; `new() -> Self` (same warm-up); `recover(&mut self, block: &mut [u8], k: usize, m: usize, present: &FixedMask) -> Result<u32, FecError>` (`block` is `(k + m) × 1150`, shard `i` at `i × 1150`; adds every present shard, decodes, copies each restored data shard into its place; returns how many data shards were rebuilt).
  - `pub struct FixedMask` (a `[u64; 10]` bitmask, 640 bits ≥ 615): `new()`, `set(i) -> bool` (false if already set), `get(i)`, `count()`, `clear()`.

- [ ] **Step 1: Write failing tests:** `parity_count_exact` (`(1,10)→1`, `(10,10)→1`, `(10,20)→2`, `(11,10)→2`, `(512,10)→52`, `(512,20)→103`, `(20,5)→2` (clamped up to 10 %), `(20,50)→4` (clamped down to 20 %)); `recovers_any_missing_data_up_to_m` (k = 10, m = 2, every pair of missing data shards → exact bytes, return value 2); `not_enough_shards_is_an_error` (k = 10, m = 2, 3 missing → `Err(NotEnoughShards)`, block data shards unchanged); `proptest! any_k_of_n_recovers` (k 1..=64, pct 10..=20, random data, a random subset of exactly k of the n shards present → data identical); `tests/alloc.rs::fec_hot_path_does_not_allocate` (after `new()`, `allocation_counter::measure` around `encode` and `recover` for k ∈ {1, 7, 64, 512} and pct ∈ {10, 20} → `count_total == 0`).
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-video fec alloc` — expected: compile failure.
- [ ] **Step 3: Implement** `fec.rs`. If `fec_hot_path_does_not_allocate` fails because `reset` reallocates when the counts change (the crate switches between its high-rate and low-rate paths), stop and report with the failing `(k, m)`: the fallback to decide on is one encoder/decoder pair per rate path, chosen by the same rule the crate uses — do not add a lock or a pool silently.
- [ ] **Step 4: Run** the same command — expected: pass.
- [ ] **Step 5: `/review-realtime`, `/tests`, commit** `feat(video): Reed-Solomon FEC wrapper with the 10-20 % parity rule`.

### Task 3: `Fragmenter` (sender)

**Files:**
- Create: `crates/video/src/fragmenter.rs`
- Modify: `crates/video/src/lib.rs`, `crates/video/tests/alloc.rs`

**Interfaces:**
- Consumes: Task 1 `AccessUnit`, `Fragment`, `FragmentHeader`, flags, constants; Task 2 `FecEncoder`, `parity_count`.
- Produces:
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)] pub enum FragmentError { Empty, FrameTooLarge { len: usize } }`.
  - `pub fn data_fragment_count(au_len: usize) -> usize` (`ceil((au_len + 4) / 1150)`).
  - `pub struct Fragmenter`; `new(stream_id: u8) -> Self` (arena of `(512 + 103) × 1150` bytes, one `FecEncoder`); `fragment(&mut self, au: &AccessUnit<'_>, fec_pct: u8) -> Result<FragmentBatch<'_>, FragmentError>`.
  - `pub struct FragmentBatch<'a>`: `len(&self) -> usize` (`k + m`), `data_count(&self) -> u16`, `parity_count(&self) -> u16`, `get(&self, i: usize) -> Option<Fragment<'a>>`, `iter(&self) -> impl Iterator<Item = Fragment<'a>>` (data `0..k` then parity, the send order; WS5 paces them).
  - Layout per ruling 1: block = `len u32 LE` + AU + zeros; data fragment payload `= block[i·1150..]` (last one trimmed to `4 + len − (k − 1)·1150` bytes); parity payloads full 1150. Every fragment carries the AU's `frame_id`, `capture_time_us`, `FLAG_KEYFRAME` if `au.keyframe`; `FLAG_END_OF_FRAME` only on index `n − 1`.

- [ ] **Step 1: Write failing tests:** `fragment_counts_at_the_boundary` (`data_fragment_count(1146) == 1`, `(1147) == 2`, `(588_796) == 512`); `layout_and_header` (AU of 3 000 bytes, pct 10: k = 3, m = 1, payload lengths `[1150, 1150, 704, 1150]`, the first 4 bytes of fragment 0 are `3000u32.to_le_bytes()`, every header has the same `frame_id`/`capture_time_us`/`stream_id`, `frag_count == 3`, `fec_count == 1`, indices 0..4, `FLAG_END_OF_FRAME` only on index 3, `FLAG_KEYFRAME` on all when `keyframe`); `every_fragment_validates` (proptest: AU 1..=60 000 bytes, pct 0..=255 → every fragment passes `validate()`, `m == parity_count(k, pct)`); `empty_access_unit_is_an_error` (`Err(Empty)`); **Review Focus 5** `oversized_access_unit_is_rejected_cleanly` (588 797 bytes → `Err(FrameTooLarge { len: 588_797 })`; then a 2 000-byte AU fragments correctly); `tests/alloc.rs::fragment_does_not_allocate` (after `new()`, AUs of 1, 20 000 and 588 796 bytes at pct 10 and 20, iterating the whole batch → 0 allocations).
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-video fragment` — expected: compile failure.
- [ ] **Step 3: Implement** `fragmenter.rs` (zero the padding tail on every call; never trust old arena bytes).
- [ ] **Step 4: Run** `cargo nextest run -p pcphonic-video` — expected: pass.
- [ ] **Step 5: `/review-realtime`, `/tests`, commit** `feat(video): fragmenter with in-band length and Reed-Solomon parity`.

### Task 4: `Reassembler` (receiver)

**Files:**
- Create: `crates/video/src/reassembler.rs`, `crates/video/tests/props.rs`
- Modify: `crates/video/src/lib.rs`, `crates/video/tests/alloc.rs`

**Interfaces:**
- Consumes: Tasks 1–3 (`Fragment`, `validate`, `frame_newer`, `frame_distance`, `FecDecoder`, `FixedMask`; tests use `Fragmenter`).
- Produces:
  - `pub const REASSEMBLY_SLOTS: usize = 8; pub const FRAME_TIMEOUT_US: u64 = 100_000; pub const RESYNC_FRAMES: u32 = 300;`
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum PushOutcome { Stored, Completed, Duplicate, Late, Invalid(FragmentInvalid), Inconsistent, OtherStream, Resynced }`.
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum FrameClose { Delivered { frame_id: u32, keyframe: bool, recovered: u32 }, Lost { frame_id: u32 } }` — events for stats and the keyframe policy, read with `drain_events`.
  - `pub struct CompleteFrame<'a> { pub frame_id: u32, pub capture_time_us: u64, pub keyframe: bool, pub completed_at_us: u64, pub data: &'a [u8] }`.
  - `pub struct Reassembler`; `new(stream_id: u8) -> Self`; `push(&mut self, frag: &Fragment<'_>, now_us: u64) -> PushOutcome`; `tick(&mut self, now_us: u64)` (abandons an incomplete frame whose first fragment is older than `FRAME_TIMEOUT_US` when no newer frame is complete); `take_ready(&mut self) -> Option<CompleteFrame<'_>>` (oldest ready frame first; the slice borrows the slot, valid until the next `&mut` call); `drain_events(&mut self, f: impl FnMut(FrameClose))`; `fragment_accounting(&mut self, f: impl FnMut(u32 /*expected n*/, u32 /*received*/))` called per slot when it is **recycled** (so stragglers after completion still count as received); `reset(&mut self)`; `newest_delivered(&self) -> Option<u32>`.
  - Slot states: `Empty`, `Filling { first_arrival_us }`, `Ready`, `Closed` (delivered or abandoned; still counts stragglers until recycled). Header fields of the first fragment of a frame are kept; a later fragment of the same `frame_id` with a different `frag_count`, `fec_count` or `capture_time_us` → `Inconsistent` (dropped, counted).
  - Rules: `stream_id` ≠ own → `OtherStream`. Frame at or before `newest_delivered` → `Late`, unless `|frame_distance| ≥ RESYNC_FRAMES`: the first such fragment is held as a "stray" (`Late`); a second fragment that is also ≥ 300 away from `newest_delivered` and within 300 of the stray → `reset()` and accept (`Resynced`), as `crates/dsp::JitterBuffer` does. When a frame completes: every slot holding an older incomplete frame is abandoned now (`FrameClose::Lost`, ruling 4) and `newest_delivered` advances. No free slot for a new newer frame → recycle the oldest `Closed` slot, else abandon and recycle the oldest `Filling` one; a frame older than all eight held frames with no free slot → `Late`. Completion with all data present skips RS; otherwise `FecDecoder::recover` once `received ≥ k`. After rebuild, the length prefix must satisfy `data_fragment_count(len) == k`, and a directly received trimmed last fragment must have exactly the trimmed length; otherwise the frame is `Lost` (corrupt), never a panic or an out-of-range slice.

- [ ] **Step 1: Write failing unit tests:** `in_order_frames_deliver_once` (10 AUs, all fragments → 10 `CompleteFrame`s, bytes equal, in order, `Completed` exactly once per frame, `Duplicate` for a re-sent fragment); `last_data_fragment_lost_still_exact` (drop index `k − 1` of a 3 000-byte AU → exact 3 000 bytes, `recovered == 1`); `one_more_loss_than_parity_is_lost` (k = 10, m = 1, drop 2 data → no frame; when the next frame completes, `FrameClose::Lost` for it); `newer_complete_abandons_older` (frame 1 partial, frame 2 complete → events `[Lost{1}, Delivered{2}]`, then a fragment of frame 1 → `Late`); `ready_frames_come_out_in_order` (frames 1 and 2 complete before any `take_ready` → 1 then 2); `timeout_is_100_ms` (frame partial at t = 0: `tick(99_999)` keeps it, `tick(100_000)` → `Lost`); `slots_are_bounded_to_8` (fragments of 9 newer frames all partial → the oldest is abandoned, never more than 8 held); `inconsistent_header_dropped`; `other_stream_ignored`; **Review Focus 1** `restart_resyncs_on_second_far_fragment` (deliver frames 1000..1010, then a new stream from frame 0: first fragment `Late`, second `Resynced`, frames 0.. then deliver); **Review Focus 2** `wrap_delivers_in_order` (frame ids `u32::MAX − 2 ..= 2` → all delivered in that order, no `Late`, no `Resynced`); `corrupt_length_prefix_is_lost_not_panic` (rewrite the prefix of fragment 0 to `u32::MAX` → `Lost`).
- [ ] **Step 2: Write failing `tests/props.rs`:** `proptest! any_k_of_n_rebuilds_the_frame` (AU 1..=150 000 bytes, pct 10..=20, any subset of size ≥ k of the n fragments, in any order, with random duplicates → exactly one `CompleteFrame` with identical bytes, `capture_time_us` and `keyframe`); `proptest! fewer_than_k_never_yields` (subset of size < k → no frame, after `tick(now + 100_000)` one `Lost`); `proptest! no_panic_on_arbitrary_fragments` (sequences of up to 200 arbitrary headers with payloads 0..=1300 bytes, mixed with valid fragments of real frames, random `now_us` non-decreasing → no panic, never more than 8 slots in use, every `take_ready` slice length ≤ `MAX_ACCESS_UNIT`, and the valid frames whose fragments all arrived after the last `Resynced` are delivered intact).
- [ ] **Step 3: Run** `cargo nextest run -p pcphonic-video reassembler props` — expected: compile failure.
- [ ] **Step 4: Implement** `reassembler.rs` (slot buffers `(512 + 103) × 1150` bytes each, allocated in `new()`; one `FecDecoder`; the event queue is a fixed ring of `2 × REASSEMBLY_SLOTS` entries, oldest overwritten and counted if the caller never drains).
- [ ] **Step 5: Add** `tests/alloc.rs::reassembly_does_not_allocate` (after `new()`: push the fragments of 50 frames of 1–300 000 bytes with random losses ≤ m, `tick`, `take_ready`, `drain_events`, `fragment_accounting` → 0 allocations).
- [ ] **Step 6: Run** `cargo nextest run -p pcphonic-video` — expected: pass.
- [ ] **Step 7: `/review-realtime`, `/tests`, commit** `feat(video): bounded reassembler with FEC recovery and newest-frame-wins`.

### Task 5: Keyframe policy (`keyframe.rs`)

**Files:**
- Create: `crates/video/src/keyframe.rs`
- Modify: `crates/video/src/lib.rs`

**Interfaces:**
- Consumes: Task 4 `FrameClose`; Task 1 `frame_newer`.
- Produces:
  - `pub const KEYFRAME_MIN_INTERVAL_US: u64 = 500_000;`
  - `pub struct KeyframeRequester`: `new() -> Self`; `on_close(&mut self, ev: FrameClose, now_us: u64)`; `poll(&mut self, now_us: u64) -> bool` (true = send one `KeyframeRequest` now); `is_broken(&self) -> bool`. Broken when: a `Lost` frame, or the first `Delivered` frame of the stream (or after `reset`) is not a recovery point. Healed by a `Delivered { keyframe: true }` whose `frame_id` is newer than the last loss. `poll` returns true at once on the first break, then at most once per 500 ms while broken; never when healed.
  - `pub struct KeyframeGate` (PC side): `new() -> Self`; `on_request(&mut self, now_us: u64) -> bool` (true = force a recovery point; at most once per 500 ms, extra requests inside the window are absorbed, not queued).
  - `reset(&mut self)` on both.

- [ ] **Step 1: Write failing tests:** **Review Focus 3** `burst_loss_asks_once_then_every_500_ms` (frames 10..=19 all `Lost` at t = 0..150 ms, `poll` every 16 667 µs → exactly one `true` at the first loss; still broken: next `true` at the first poll ≥ +500 000 µs, then again ≥ +1 000 000 µs; then `Delivered{25, keyframe: true}` → no more `true`); `stale_recovery_point_does_not_heal` (`Lost{30}` then `Delivered{29, keyframe: true}` → still broken); `first_frame_not_keyframe_asks` (`Delivered{0, keyframe: false}` → `poll == true`); `healthy_stream_never_asks` (1 000 `Delivered` with a keyframe first → never `true`); `gate_honours_once_per_500_ms` (`on_request` at 0 → true, 499 999 → false, 500 000 → true).
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-video keyframe` — expected: compile failure.
- [ ] **Step 3: Implement** `keyframe.rs`.
- [ ] **Step 4: Run** the same command — expected: pass.
- [ ] **Step 5: `/review-realtime`, `/tests`, commit** `feat(video): rate-limited keyframe requests and sender gate`.

### Task 6: Receiver statistics and `VideoReport` (`stats.rs`)

**Files:**
- Create: `crates/video/src/stats.rs`
- Modify: `crates/video/src/lib.rs`, `crates/video/tests/alloc.rs`

**Interfaces:**
- Consumes: Task 4 `FrameClose`, `CompleteFrame` fields, `fragment_accounting`; Task 1 `frame_newer`.
- Produces:
  - `pub const REPORT_INTERVAL_US: u64 = 50_000;`
  - `#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)] pub struct VideoReport { pub report_seq: u16, pub window_us: u32, pub highest_decoded_frame: Option<u32>, pub frames_delivered: u16, pub frames_lost: u16, pub fragments_expected: u32, pub fragments_received: u32, pub fragments_lost: u32, pub fragments_recovered: u32, pub arrival_jitter_us: u32, pub delay_min_us: u32, pub delay_max_us: u32, pub decode_time_max_us: u32 }` (WS6 encodes it; every field bounded, saturating).
  - `pub struct ReportBuilder`: `new() -> Self`; `on_close(&mut self, ev: FrameClose)`; `on_fragments(&mut self, expected: u32, received: u32)` (from `fragment_accounting`; `lost = expected − received`, saturating); `on_frame_complete(&mut self, capture_time_us: u64, completed_at_us: u64)` (transit `= completed − capture`, saturating at 0; window min/max delay; RFC 3550 jitter `J += (|D| − J) / 16` over consecutive transits, kept across windows); `on_decoded(&mut self, frame_id: u32, decode_time_us: u32)` (highest via `frame_newer`, window max decode time); `poll(&mut self, now_us: u64) -> Option<VideoReport>` (first call opens the window; returns a report when `now − window_start ≥ 50_000`, then clears the window counters, keeps jitter and highest decoded, increments `report_seq` with wrap).

- [ ] **Step 1: Write failing tests:** `reports_every_50_ms` (`poll(0)` → None, `poll(49_999)` → None, `poll(50_000)` → Some with `window_us == 50_000`, next at `100_000`); `jitter_rfc3550_exact` (transits 10 000 then 12 000 µs → `arrival_jitter_us == 125`); `loss_and_recovery_counts` (`on_fragments(12, 10)`, `on_fragments(4, 4)`, `Delivered{recovered: 2}` → expected 16, received 14, lost 2, recovered 2, delivered 1); `window_resets_but_jitter_persists`; `highest_decoded_across_wrap` (`on_decoded(u32::MAX)`, then `on_decoded(1)` → `Some(1)`); `report_seq_wraps` (65 536 reports → back to 0); `delay_saturates_when_clocks_disagree` (`completed < capture` → delay 0, no panic); `tests/alloc.rs::reports_do_not_allocate`.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-video stats` — expected: compile failure.
- [ ] **Step 3: Implement** `stats.rs`.
- [ ] **Step 4: Run** the same command — expected: pass.
- [ ] **Step 5: `/review-realtime`, `/tests`, commit** `feat(video): receiver report every 50 ms with loss, recovery, jitter and delay`.

### Task 7: Delay-first rate controller (`rate.rs`)

**Files:**
- Create: `crates/video/src/rate.rs`
- Modify: `crates/video/src/lib.rs`, `crates/video/tests/alloc.rs`

**Interfaces:**
- Consumes: Task 6 `VideoReport`; Task 2 `MIN_FEC_PCT`, `MAX_FEC_PCT`; Task 1 `seq16_newer`.
- Produces:
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)] pub enum QualityStep { P720p30, P720p60, P1080p60 }` with `fps(self) -> u32`, `height(self) -> u32` (1080/720), `floor_bps(self) -> u32`, `cap_bps(self) -> u32`.
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct RateDecision { pub bitrate_bps: u32, pub fec_pct: u8, pub step: QualityStep }`.
  - `pub struct RateController`: `new(now_us: u64) -> Self` (10 Mbps, 1080p60, 10 %); `limit_step(&mut self, max: QualityStep)` (screen/decoder limits or "save battery"; current step and bitrate clamped at once); `on_report(&mut self, r: &VideoReport, now_us: u64)`; `on_queue(&mut self, queued_bytes: u32, now_us: u64)` (local send-queue depth, sampled just **before** the new frame is queued, so it counts only bytes still waiting from earlier frames); `on_oversized_frame(&mut self, now_us: u64)`; `decide(&mut self, now_us: u64) -> RateDecision` (called once per encoded frame).
  - Constants and rules (all exact, each one tested):
    - `MIN_BITRATE_BPS = 3_000_000`, `MAX_BITRATE_BPS = 25_000_000`, `START_BITRATE_BPS = 10_000_000`.
    - Steps (floor / cap): `P1080p60` 8 / 25 Mbps; `P720p60` 5 / 12 Mbps; `P720p30` 3 / 7 Mbps.
    - `frame_bytes = bitrate / 8 / fps`. **Overuse** when any of: `queued_bytes > frame_bytes` (§16 #10: queue under one frame); queuing delay `report.delay_min_us − baseline > OVERUSE_DELAY_US = 10_000`, where `baseline` = minimum `delay_min_us` over the last 10 s (ring of 10 one-second minima, fixed array); `frames_lost > 0`; `decode_time_max_us > 1_000_000 / fps` in every report of the last 1 s (`DECODE_OVERLOAD_US = 1_000_000`, decoder cannot keep up); no report for `REPORT_TIMEOUT_US = 500_000`; `on_oversized_frame`.
    - Decrease: `bitrate × 0.85` (integer: `× 85 / 100`), at most once per `DECREASE_HOLD_US = 200_000`; **severe** overuse (`queued_bytes > 3 × frame_bytes` or queuing delay > `SEVERE_DELAY_US = 30_000`) → `× 70 / 100` with the same hold.
    - Step down: when a decrease would take the bitrate below the current step's floor, move one step down (keep the new bitrate, clamped to that step's cap); at `P720p30`, clamp at 3 Mbps.
    - Increase: after `INCREASE_HOLD_US = 1_000_000` with no overuse since the last change, `× 105 / 100` once per second, clamped to the step's cap.
    - Step up (hysteresis): when the bitrate has sat at the step's cap for `STEP_UP_CLEAN_US = 5_000_000` with no overuse **and** the last step down was ≥ `STEP_DOWN_DWELL_US = 10_000_000` ago, move one step up (never above `limit_step`), keeping the bitrate (12 Mbps at 1080p60 is above its 8 Mbps floor; 7 Mbps at 720p60 above its 5 Mbps floor — the gap is the hysteresis).
    - FEC: `loss_pm = fragments_lost × 1000 / fragments_expected` (0 when expected is 0); target `min(20, 10 + 2 × ceil(loss_pm / 10))`; rises at once to the target; falls by 1 point per `FEC_DECAY_US = 1_000_000` while the target is lower.
    - Reports with `report_seq` not newer than the last accepted (`seq16_newer`) are ignored.

- [ ] **Step 1: Write failing tests:** `starts_at_10_mbps_1080p60_fec_10` ; `step_table_exact` (floors/caps above, fps 60/60/30); `queue_over_one_frame_backs_off` (10 Mbps at 60 fps → `frame_bytes = 20_833`; `on_queue(20_833)` → no change; `on_queue(20_834)` → 8 500 000); `decrease_hold_200_ms` (overuse every 50 ms for 400 ms → exactly 3 decreases at t = 0, 200 ms, 400 ms); `severe_queue_cuts_30_pct` (`on_queue(3 × 20_833 + 1)` → 7 000 000); `queuing_delay_rule` (baseline 4 000 µs; report `delay_min_us = 14_000` → no change; `14_001` → decrease; `34_001` → severe); `baseline_forgets_after_10_s`; `steps_down_through_720p60_to_720p30` (persistent overuse from 10 Mbps: first bitrate < 8 Mbps comes with `P720p60`, first < 5 Mbps with `P720p30`, never below 3 000 000); `increase_5_pct_per_s_after_1_s_clean`; `step_up_needs_5_s_at_cap_and_10_s_dwell` (from `P720p60` at 12 Mbps: no step up at 4.99 s clean; up at 5 s only if the last step down is ≥ 10 s old); `limit_step_caps_immediately` (`limit_step(P720p30)` at 10 Mbps → `P720p30`, 7 Mbps); `fec_follows_loss` (loss 0 ‰ → 10; 1 ‰ → 12; 10 ‰ → 12; 11 ‰ → 14; 50 ‰ → 20; then loss 0: 19 after 1 s, 18 after 2 s); `decoder_overload_steps_down` (at 60 fps the limit is `1_000_000 / 60 = 16_666`: reports with `decode_time_max_us = 16_666` for 1 s → no change; `16_667` in every report for 1 s → decrease; one report below the limit inside that second → no change); **Review Focus 4** `stale_and_duplicate_reports_ignored` (report seq 5 then 5 then 4 → only the first counts) and `silence_from_phone_backs_off` (last report at 0; `decide(499_999)` unchanged; `decide(500_000)` → 8 500 000; keeps backing off every 200 ms while silent); **Review Focus 5** `oversized_frame_cuts_bitrate`; `tests/alloc.rs::rate_controller_does_not_allocate`.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-video rate` — expected: compile failure.
- [ ] **Step 3: Implement** `rate.rs` (integer arithmetic only; all state in fixed fields).
- [ ] **Step 4: Run** the same command — expected: pass.
- [ ] **Step 5: `/review-realtime`, `/tests`, commit** `feat(video): delay-first rate controller with FEC and resolution steps`.

### Task 8: Lossy-channel loop and timing budget

**Files:**
- Create: `crates/video/tests/{loop_sim.rs,timing.rs}`

**Interfaces:**
- Consumes: everything above. The simulator is test code only: a deterministic channel (seeded) with i.i.d. loss, Gilbert–Elliott bursts, reordering within ±3 fragments, a bottleneck of configurable Mbps feeding a byte queue (its depth is what `on_queue` gets) and a fixed one-way delay.

- [ ] **Step 1: Write failing `tests/loop_sim.rs`:** `clean_link_climbs_to_25_mbps` (bottleneck 30 Mbps, no loss, 60 s of synthetic AUs sized `bitrate/8/fps` (intra refresh, §16 #7: no keyframe bursts) → ≥ 99.9 % of frames delivered, step stays `P1080p60`, FEC 10 %, bitrate reaches 25 Mbps); `two_percent_random_loss_is_absorbed` (2 % i.i.d. fragment loss → FEC rises to ≥ 14 %, ≥ 99 % frames delivered after the first 2 s); `bottleneck_drop_to_6_mbps_keeps_delay` (link falls from 30 to 6 Mbps at t = 10 s → within 1 s the queue stays ≤ one frame in ≥ 95 % of frames, step ends at `P720p60` or lower, frame delay p95 after t = 12 s ≤ baseline + 30 ms); `burst_loss_requests_few_keyframes` (Gilbert–Elliott bursts of 50 ms every 3 s → keyframe requests ≤ one per burst + one per 500 ms of broken time); `restart_mid_stream_recovers` (sender re-created with frame ids from 0 at t = 20 s → delivery resumes within 3 frames of the second new fragment).
- [ ] **Step 2: Write `tests/timing.rs`** (`#[ignore]`, release only, prints p50/p95): `packetize_and_fec_budget` (1080p60 frame of 20 834 bytes and a 300 000-byte recovery point, pct 20, 2 000 iterations: p50 ≤ 1 ms, p95 ≤ 3 ms — §8 "Packetize + FEC"); `reassembly_budget` (same frames with `m` data fragments lost: p50 ≤ 1 ms, p95 ≤ 5 ms — §8 "FEC wait + reassembly", the CPU part).
- [ ] **Step 3: Run** `cargo nextest run -p pcphonic-video --test loop_sim` — expected: pass if Tasks 1–7 are right; a failure is a bug in them: fix it there with a unit test that pins it (superpowers:systematic-debugging), not by loosening the loop thresholds.
- [ ] **Step 4: Run** `cargo nextest run -p pcphonic-video --release --test timing --run-ignored ignored-only` — expected: pass; paste the printed p50/p95 into the commit body.
- [ ] **Step 5: `/review-realtime`, `/tests`, commit** `test(video): lossy-channel loop and packetize/reassembly timing budget`.
