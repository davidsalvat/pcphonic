# Game Streaming WS4 — Routing Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A pure-Rust crate `pcphonic-route` that models a session as flows between home devices, measures every
candidate path of each device pair, scores them (delay p95 first, then loss, then battery), picks one path per flow
and switches it live with hysteresis and make-before-break, so that "any screen to any screen over the best path"
(§18) is decided by tested code.

**Architecture:** Five modules, no I/O and no clock reads: `flow` (identities, flows, devices, validation incl. the
controller rule), `measure` (`PathMeter`: a 5 s probe window → `PathStats`), `score` (viability, `Score`,
`best`, `clearly_better`), `selector` (`PathSelector`: one flow's state machine, fed a stats map, emitting
`SelectorOutput`s) and `router` + `plan` (`Router` owns the per-pair meters and the selectors, schedules probes and
bursts; `play_flows`/`diff_flows` build and update a session's flows). Callers (later integration, WS6) do the
sending; this crate only says what to probe, what to carry and when to switch.

**Tech Stack:** Rust 2024, `thiserror` (errors), `proptest` (dev). No other dependency; no `tracing` (the crate never
logs: it returns outputs and the caller logs flow ids and path kinds only).

**Spec:** `docs/superpowers/specs/2026-12-19-game-streaming-design.md` — §18.1 (flows, sources, sinks), §18.3 (path
candidates, measure-then-choose, keep re-probing, hysteresis, make-before-break, controller routing), §12.1 D1/D8
(everything dynamic and pluggable; the phone is not a video relay unless that is best), §16 #13 #14 (direct link,
cable). Master plan: `docs/superpowers/plans/2026-12-19-game-streaming-master.md` (WS4 row, Shared contracts).

## Global Constraints

- Ownership: create files **only** under `crates/route/**`. No edit to any other file (the workspace picks the crate up
  through `members = ["crates/*", …]`; `thiserror` and `proptest` are already in `[workspace.dependencies]`).
- Branch `feat/gs-ws4-route` cut from `main`, one PR, merged by Claude after review and green CI.
- Rust stable, edition 2024, `rust-version` 1.89 (workspace), `clippy -D warnings`, no `unwrap()` outside tests,
  `unsafe` forbidden, `thiserror` for errors, no `anyhow`, `[lints] workspace = true`.
- No platform dependency, no I/O, no clock reads: every time is a `u64` of microseconds on the shared clock, passed in
  (`now_us`, `sent_us`). Every subtraction of times is `saturating_sub` (a clock step backwards never panics).
- `DeviceKey([u8; 32])` = SHA-256 of the device's pinned certificate, defined locally with exactly that name and
  representation (Shared contracts). Its `Debug` is redacted (see Task 1): the crate never exposes key bytes in
  formatted output, holds no address, network name or token.
- English everywhere; no user-facing strings.
- Every numeric rule below has a test asserting the exact number at the boundary (one side passes, the other not).
- Each task ends with `/tests` and `/review-security` (paths include the internet relay and relays through another
  device). Commits: conventional, English, by path (`git add -- <paths> && git commit -m "…" -- <paths>`).
- Test command throughout: `cargo nextest run -p pcphonic-route` (add a filter per step).

## Fixed numbers (my calls, justified; every one is a `pub const` in the module named)

| Const (module) | Value | Why |
|---|---|---|
| `WINDOW_US` (measure) | 5 000 000 | long enough for 20 samples of an alternative at the slow rate (p95 means something), short enough that a path that got worse shows it within one sustain period |
| `MAX_SAMPLES` (measure) | 256 | 5 s of a fed active path at 20 Hz is 100; bound so a flood cannot grow memory |
| `MAX_RTT_US` (measure) | 2 000 000 | a reply later than 2 s is useless for a game: counted as lost |
| `MIN_REPLIES` (score) | 5 | fewest replies in the window before a path is viable |
| `MAX_VIABLE_LOSS_PERMILLE` (score) | 200 | §16 #9 FEC carries 10–20 %; above 20 % even FEC cannot hide it |
| `VIDEO_MIN_KBPS` (flow) | 5 000 | the §16 #10 floor (720p30) needs about 5 Mbps; video flows require a burst result ≥ this; other kinds need no burst |
| `BURST_BYTES` (router) | 125 000 | 1 Mbit: 50 ms at 20 Mbps, cheap enough to repeat |
| `BURST_PERIOD_US` (router) | 30 000 000 | alternatives of a video flow get a burst every 30 s |
| `BURST_VALID_US` (measure) | 60 000 000 | a burst result older than two periods is dropped from `PathStats` |
| `DELAY_BUCKET_US` (score) | 5 000 | delay compared in 5 ms steps so loss and battery can break near-ties (pure lexicographic on µs would never look at loss) |
| `LOSS_BUCKET_PERMILLE` (score) | 10 | loss compared in 1 % steps |
| `VIA_DEVICE_PENALTY_US` (score) | 10 000 | §18.3: the relay's radio receives and resends every packet (half the air time); small probes do not show that under video load. 10 ms is the upper half of §16 #13's 2–20 ms per extra wifi hop, so a relay wins only when it is clearly ≥ 10 ms better than every direct path |
| battery cost (score) | `UsbCable 0`, `SameLan 1`, `PcHotspot 1`, `WifiDirect 2`, `InternetRelay 2`, `ViaDevice 3` | cable charges the phone; Wi‑Fi Direct keeps a second radio group up; the relay uses mobile data or a second link; via-device spends a third device's radio and battery |
| `SWITCH_MARGIN_PERCENT` / `SWITCH_MARGIN_MIN_US` (score) | 20 / 5 000 | §18.3 "win by a margin": the candidate's effective p95 must be lower by ≥ 20 % **and** ≥ 5 ms (5 ms is above wifi p95 noise on a quiet path; 20 % keeps long relay paths from switching on a few ms) |
| `LOSS_MARGIN_PERMILLE` / `LOSS_SLACK_PERMILLE` (score) | 20 / 10 | a loss-driven switch needs ≥ 2 points less loss; a delay-driven switch may not add more than 1 point of loss |
| `SUSTAIN_US` (selector) | 3 000 000 | §18.3 "for a few seconds": clearly better at every poll for 3 s |
| `MIN_DWELL_US` (selector) | 10 000 000 | after any switch completes, no quality switch starts for 10 s: the hysteresis window of the no-flap property |
| `PROBE_FAST_INTERVAL_US` (selector) | 20 000 | Probing: 50 probes/s per candidate, a decision within 0.5 s |
| `PROBING_EARLY_REPLIES` (selector) | 10 | decide before the deadline once every candidate has 10 replies (and a burst, video) |
| `PROBING_DECIDE_US` (selector) | 500 000 | otherwise decide 0.5 s after Probing started, among the viable ones |
| `PROBING_FAST_FOR_US` / `PROBE_STALLED_INTERVAL_US` (selector) | 2 000 000 / 1 000 000 | nothing viable after 2 s (TV off): probe once a second, like `transport::probe`'s fast/slow |
| `PROBE_SLOW_INTERVAL_US` (selector) | 250 000 | §18.3 "re-probed at a low rate": 4 tiny probes/s per alternative (20 per window) |
| `ACTIVE_FEED_INTERVAL_US` (selector, doc contract) | 50 000 | the caller feeds the active path's RTT from receiver reports at least every 50 ms |
| `ACTIVE_DEAD_US` (selector) | 250 000 | 5 missed reports: the active path is dead, fail over at once (no hysteresis) |
| `SWITCH_TIMEOUT_US` (selector) | 1 000 000 | no first frame/packet on the new path within 1 s: abort the switch |
| `FAILED_SWITCH_BACKOFF_US` (selector) | 30 000 000 | a path whose switch was aborted is not a quality candidate for 30 s (still measured) |
| `MAX_DEVICES` / `MAX_PATHS_PER_PAIR` / `MAX_FLOWS` (router) | 16 / 8 / 32 | bounds against a buggy or hostile peer advertising many relays or flows |

## Review Focus

1. The shared clock steps backwards or a sample's `sent_us` is ahead of `now_us` (clock sync correction) → no panic,
   no underflow; a future sample counts as fresh, nothing is evicted wrongly. Tests in Task 2 and Task 4.
2. The active path disappears from the candidates (cable unplugged, hotspot stopped), or the `to` path of a switch
   does → immediate failover / abort; no `Carry` is ever emitted for a path that is not a current candidate. Tests in
   Task 4 and Task 5.
3. A peer advertises many relay candidates, a relay that is the source or sink itself, or absurd RTTs → bounded
   (8 paths per pair, RTT > 2 s = lost, bad relays refused), memory bounded. Tests in Task 2 and Task 6.
4. Both paths die while a switch is in flight → `Stalled` once, fast probing, back to `Active` when one recovers.
   Test in Task 5.
5. The gamepad moves from the phone to the TV, or a device leaves the home (forgotten) mid-session → its flows are
   closed with `Release` of what they carried, a new controller flow starts from the new host, and no path through the
   departed device (`ViaDevice(it)`) remains. Tests in Task 6 and Task 7.

---

### Task 1: Crate, identities and the flow model

**Files:**
- Create: `crates/route/Cargo.toml` (name `pcphonic-route`, description "Flow routing: path measurements, scoring and
  live path switching", workspace package fields, `thiserror.workspace = true`, dev `proptest.workspace = true`,
  `[lints] workspace = true`, `publish = false`)
- Create: `crates/route/src/lib.rs` (crate doc citing §18; `pub mod flow, measure, score, selector, router, plan;`
  added as each task lands; re-exports of the public types)
- Create: `crates/route/src/flow.rs`

**Interfaces:**
- Produces (`flow.rs`):
  - `#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)] pub struct DeviceKey(pub [u8; 32]);` with a manual
    `Debug` printing `DeviceKey(ab12…)` (first two bytes as hex, then `…`): enough to tell devices apart in a test
    failure, never the key.
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)] pub struct PairKey { lo: DeviceKey, hi: DeviceKey }`;
    `PairKey::new(a, b) -> Result<PairKey, RouteError>` (ordered, `a == b` → `SameDevice`); `lo()`, `hi()`,
    `contains(k) -> bool`.
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)] pub struct FlowId(pub u32);`
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)] pub enum FlowKind { Video, Audio, Mic, Controller }`;
    `pub const VIDEO_MIN_KBPS: u32 = 5_000;` `fn min_kbps(self) -> u32` (`Video` → `VIDEO_MIN_KBPS`, others 0).
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)] pub enum PathKind { UsbCable, SameLan, PcHotspot, WifiDirect, InternetRelay, ViaDevice(DeviceKey) }`
    — declaration order **is** the final tie-break order; `fn is_relay_through_device(self) -> bool`.
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum Role { Pc, Phone, Tv }`;
    `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct Device { pub key: DeviceKey, pub role: Role, pub gamepad: bool }`.
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)] pub struct FlowSpec { pub kind: FlowKind, pub source: DeviceKey, pub sink: DeviceKey }`;
    `FlowSpec::validate(&self, devices: &[Device]) -> Result<(), RouteError>`.
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct Flow { pub id: FlowId, pub spec: FlowSpec }`; `fn pair(&self) -> PairKey`.
  - `pub fn path_allowed(kind: FlowKind, spec: &FlowSpec, path: PathKind) -> bool` — `false` for `ViaDevice(r)` when
    `kind == Controller` (§18.3: input goes straight from the device the gamepad is attached to) or when
    `r == spec.source || r == spec.sink`; `true` otherwise.
  - `#[derive(Debug, thiserror::Error, PartialEq, Eq)] pub enum RouteError { SameDevice, UnknownDevice, SinkNotPc,
    ControllerNotFromGamepadHost, BadRelay, TooManyDevices, TooManyPaths, TooManyFlows, UnknownFlow }` (messages
    name the rule, never a key).
- Validation rules (`validate`): source and sink present in `devices` (else `UnknownDevice`), different (`SameDevice`);
  `Mic` and `Controller` sinks have `Role::Pc` (`SinkNotPc`); `Controller` source has `gamepad == true`
  (`ControllerNotFromGamepadHost`). `Video`/`Audio` accept any pair (phone → TV, TV → PC… §18.4).

- [ ] **Step 1: Write the failing tests** (unit, `flow.rs`):
  - `device_key_debug_shows_two_bytes_only`: `format!("{:?}", DeviceKey([0xab; 32])) == "DeviceKey(abab…)"`.
  - `pair_key_is_unordered`: `PairKey::new(a, b) == PairKey::new(b, a)`; `PairKey::new(a, a) == Err(SameDevice)`.
  - `path_kind_order_is_tie_break_order`: `UsbCable < SameLan < PcHotspot < WifiDirect < InternetRelay < ViaDevice(k)`.
  - `controller_must_come_from_gamepad_host`: phone without gamepad → `Err(ControllerNotFromGamepadHost)`; with →
    `Ok`; TV with gamepad → PC `Ok`.
  - `mic_and_controller_sink_must_be_pc`: mic phone → TV → `Err(SinkNotPc)`.
  - `video_any_to_any`: phone → TV, TV → phone, TV → PC, PC → TV all `Ok`; PC → PC `Err(SameDevice)`; unknown
    sink `Err(UnknownDevice)`.
  - `controller_never_via_device`: `path_allowed(Controller, spec, ViaDevice(tv)) == false`, `SameLan` true.
  - `relay_cannot_be_an_endpoint`: `path_allowed(Video, pc→tv, ViaDevice(tv)) == false`, `ViaDevice(phone)` true.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-route flow` — expected: compile failure (crate is empty).
- [ ] **Step 3: Implement** `Cargo.toml`, `lib.rs`, `flow.rs` with the signatures above.
- [ ] **Step 4: Run** the same command — expected: 8 tests pass.
- [ ] **Step 5: `/tests`, `/review-security`, commit** `feat(route): flow model, device keys and the controller rule`.

### Task 2: Path measurements (`PathMeter`)

**Files:**
- Create: `crates/route/src/measure.rs`

**Interfaces:**
- Consumes: nothing from Task 1 but the crate.
- Produces:
  - `pub const WINDOW_US: u64 = 5_000_000; pub const MAX_SAMPLES: usize = 256; pub const MAX_RTT_US: u64 = 2_000_000;
    pub const BURST_VALID_US: u64 = 60_000_000;`
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum ProbeOutcome { Reply { rtt_us: u64 }, Lost }`;
    `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct ProbeSample { pub sent_us: u64, pub outcome: ProbeOutcome }`.
    The caller declares `Lost` (its own timeout); a `Reply` with `rtt_us > MAX_RTT_US` is stored as `Lost`.
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct BurstSample { pub at_us: u64, pub bytes: u64, pub duration_us: u64 }`
    (`duration_us == 0` is ignored).
  - `#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)] pub struct PathStats { pub replies: u32, pub lost: u32,
    pub p95_rtt_us: Option<u64>, pub jitter_us: Option<u64>, pub loss_permille: u16, pub last_reply_us: Option<u64>,
    pub throughput_kbps: Option<u32> }`
  - `pub struct PathMeter` (`VecDeque` capped at `MAX_SAMPLES`, oldest evicted by arrival; last burst):
    `new() -> Self`, `push_probe(&mut self, s: ProbeSample)`, `push_burst(&mut self, b: BurstSample)`,
    `stats(&self, now_us: u64) -> PathStats`.
- Exact definitions (`stats`): a sample is in the window iff `now_us.saturating_sub(sent_us) < WINDOW_US` (a sample
  from the future is in). `p95_rtt_us` = nearest rank: sort the in-window reply RTTs, take index `ceil(0.95·n) − 1`
  (integer: `(95 * n + 99) / 100 - 1`); `None` when `n == 0`. `jitter_us` = mean of `|rtt_i − rtt_{i−1}|` over
  consecutive in-window replies in arrival order, integer division; `None` when fewer than 2 replies.
  `loss_permille = lost * 1000 / (replies + lost)` (0 when both 0). `last_reply_us` = max `sent_us + rtt_us` over
  in-window replies. `throughput_kbps = bytes * 8_000 / duration_us` (saturating to `u32::MAX`) of the last burst, only
  if `now_us.saturating_sub(at_us) < BURST_VALID_US`.

- [ ] **Step 1: Write the failing tests** (unit, `measure.rs`):
  - `p95_of_1_to_100_ms_is_95_ms`: replies 1..=100 ms (shuffled order) → `p95_rtt_us == Some(95_000)`.
  - `p95_of_20_samples_is_the_19th`: replies 1..=20 ms → `Some(19_000)`; one reply of 7 ms → `Some(7_000)`; none → `None`.
  - `jitter_is_mean_abs_step`: RTTs 10, 14, 12, 12 ms → `(4+2+0)/3 = 2_000` µs.
  - `loss_is_permille`: 3 lost, 7 replies → `300`; 1 lost, 2 replies → `333`.
  - `sample_exactly_window_old_is_dropped`: sent at 0; `stats(4_999_999).replies == 1`, `stats(5_000_000).replies == 0`.
  - `future_sample_counts_and_clock_backwards_never_panics`: sent at 10_000_000, `stats(9_000_000).replies == 1`;
    `stats(0)` does not panic.
  - `rtt_over_2s_is_lost`: `Reply { rtt_us: 2_000_001 }` → `lost == 1`; `2_000_000` → `replies == 1`.
  - `meter_keeps_at_most_256_samples`: push 300 in-window samples → `replies + lost == 256`, the first 44 gone.
  - `burst_kbps_and_expiry`: 125_000 B in 50_000 µs at 0 → `Some(20_000)` at `59_999_999`, `None` at `60_000_000`;
    `duration_us == 0` leaves the previous burst in place.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-route measure` — expected: compile failure.
- [ ] **Step 3: Implement** `measure.rs`.
- [ ] **Step 4: Run** the same command — expected: pass.
- [ ] **Step 5: `/tests`, `/review-security`, commit** `feat(route): per-path probe window with p95, jitter, loss and burst throughput`.

### Task 3: Viability, scoring and the switch margin

**Files:**
- Create: `crates/route/src/score.rs`

**Interfaces:**
- Consumes: Task 1 `FlowKind`, `PathKind`, `FlowSpec`, `path_allowed`; Task 2 `PathStats`.
- Produces:
  - Constants from the table: `MIN_REPLIES = 5`, `MAX_VIABLE_LOSS_PERMILLE = 200`,
    `DELAY_BUCKET_US = 5_000`, `LOSS_BUCKET_PERMILLE = 10`, `VIA_DEVICE_PENALTY_US = 10_000`,
    `SWITCH_MARGIN_PERCENT = 20`, `SWITCH_MARGIN_MIN_US = 5_000`, `LOSS_MARGIN_PERMILLE = 20`,
    `LOSS_SLACK_PERMILLE = 10`.
  - `pub fn battery_cost(p: PathKind) -> u8` (table above).
  - `pub fn effective_delay_us(p: PathKind, s: &PathStats) -> Option<u64>` = `p95_rtt_us + (VIA_DEVICE_PENALTY_US if ViaDevice)`.
  - `pub fn viable(kind: FlowKind, s: &PathStats) -> bool` = `replies >= MIN_REPLIES && loss_permille <= 200 &&
    (kind.min_kbps() == 0 || throughput_kbps >= Some(kind.min_kbps()))`.
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)] pub struct Score { pub delay_bucket: u64, pub loss_bucket: u16, pub battery: u8 }`
    (field order = priority; lower is better). `pub fn score(p: PathKind, s: &PathStats) -> Option<Score>`
    (`delay_bucket = effective / 5_000`, `loss_bucket = loss_permille / 10`).
  - `pub fn best<'a>(spec: &FlowSpec, candidates: impl IntoIterator<Item = (PathKind, &'a PathStats)>, skip: impl Fn(PathKind) -> bool) -> Option<PathKind>`
    — keep `path_allowed && viable && !skip(p)`; for `Video`, if any kept path is not `ViaDevice`, drop every
    `ViaDevice` (D8: the phone is not the video relay while a direct path works; "direct" = every kind except
    `ViaDevice`, the internet relay included — my call); then min by `(score, path)`.
  - `pub fn clearly_better(spec: &FlowSpec, cand: (PathKind, &PathStats), active: (PathKind, &PathStats)) -> bool` —
    false unless `cand` is allowed and viable. True when any of:
    (a) **delay:** `e_c + max(5_000, e_a * 20 / 100) <= e_a` and `loss_c <= loss_a + 10`;
    (b) **loss:** `loss_c + 20 <= loss_a` and `e_c <= e_a + 5_000`;
    (c) **battery:** `battery_c < battery_a` and `e_c <= e_a` and `loss_c <= loss_a`;
    (d) **video off a relay:** `spec.kind == Video`, active is `ViaDevice`, cand is not (no margin; D8).
    (`e` = effective delay, `loss` = permille.)

- [ ] **Step 1: Write the failing tests** (unit, `score.rs`), building `PathStats` literals:
  - `viable_needs_five_replies`: 4 replies → false, 5 → true.
  - `viable_loss_limit_is_200_permille`: 200 → true, 201 → false.
  - `video_needs_5_mbps_burst`: `throughput_kbps` `None` → false, `Some(4_999)` → false, `Some(5_000)` → true; Audio
    with `None` → true.
  - `via_device_costs_10ms`: p95 8 ms `ViaDevice` → effective `18_000`.
  - `delay_first_then_loss_then_battery`: A 12 ms/50‰ vs B 17 ms/0‰ → A (bucket 2 < 3); A 11 ms/50‰ vs B 14 ms/0‰
    (both bucket 2) → B (loss bucket 0 < 5); `SameLan` 11 ms/0‰ vs `UsbCable` 13 ms/0‰ → `UsbCable` (battery 0 < 1).
  - `equal_scores_break_by_path_order`: identical stats on `WifiDirect` and `PcHotspot` → `PcHotspot`.
  - `video_never_via_device_when_direct_viable`: `SameLan` 30 ms vs `ViaDevice(phone)` 1 ms → `SameLan`; when
    `SameLan` has 4 replies → `ViaDevice(phone)`; Audio with the first set → `ViaDevice(phone)` (11 ms < 30 ms).
  - `controller_ignores_via_device`: only candidate `ViaDevice(tv)` → `None`.
  - `margin_needs_20_percent_and_5ms`: active 40 ms: cand 32.001 ms → false, 32 ms → true; active 20 ms:
    cand 16 ms → false (4 ms < 5 ms), 15 ms → true.
  - `delay_switch_may_not_add_over_one_point_of_loss`: active 40 ms/0‰, cand 20 ms/11‰ → false, 10‰ → true.
  - `loss_switch_needs_two_points`: active 20 ms/50‰: cand 25 ms/30‰ → true, 25 ms/31‰ → false, 25.001 ms/0‰ → false.
  - `battery_switch_only_when_no_worse`: active `SameLan` 10 ms/0‰, cand `UsbCable` 10 ms/0‰ → true, 10.001 ms → false.
  - `video_leaves_relay_without_margin`: Video, active `ViaDevice(phone)` eff 12 ms, cand `SameLan` 12 ms → true; Audio → false.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-route score` — expected: compile failure.
- [ ] **Step 3: Implement** `score.rs`.
- [ ] **Step 4: Run** the same command — expected: pass.
- [ ] **Step 5: `/tests`, `/review-security`, commit** `feat(route): path viability, delay-first scoring and switch margins`.

### Task 4: `PathSelector` — initial choice, liveness, failover, stall

**Files:**
- Create: `crates/route/src/selector.rs`

**Interfaces:**
- Consumes: Task 1 `Flow`, `PathKind`; Task 2 `PathStats`; Task 3 `best`, `viable`.
- Produces:
  - `pub type StatsMap = std::collections::BTreeMap<PathKind, PathStats>;` — the current candidates of the flow's pair
    and their stats; **a path not in the map is not a candidate** (removal = absence).
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum SelectorState { Probing { since_us: u64, stalled: bool },
    Active { path: PathKind, since_us: u64 }, Switching { from: PathKind, to: PathKind, since_us: u64 } }`
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum SwitchReason { Initial, Better, Failover }`
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum SelectorOutput { Carry(PathKind), Release(PathKind),
    Switched { from: Option<PathKind>, to: PathKind, reason: SwitchReason }, Stalled }`
  - `pub struct PathSelector`: `new(flow: Flow, initial: Option<PathKind>, now_us: u64) -> Self` (initial `Some(p)` →
    `Active` from `now_us`, and the first `poll` emits `Carry(p)`, `Switched { None, p, Initial }`);
    `poll(&mut self, now_us: u64, stats: &StatsMap, out: &mut Vec<SelectorOutput>)`;
    `on_first_arrival(&mut self, path: PathKind, now_us: u64)` (Task 5);
    `probe_interval(&self, path: PathKind, now_us: u64) -> Option<u64>`;
    `wants_burst(&self, path: PathKind, stats: &PathStats) -> bool`;
    `carried(&self) -> impl Iterator<Item = PathKind>` (paths this flow is sending on now);
    `state(&self) -> SelectorState`; `flow(&self) -> &Flow`.
  - Constants: `PROBE_FAST_INTERVAL_US = 20_000`, `PROBING_EARLY_REPLIES = 10`, `PROBING_DECIDE_US = 500_000`,
    `PROBING_FAST_FOR_US = 2_000_000`, `PROBE_STALLED_INTERVAL_US = 1_000_000`, `ACTIVE_FEED_INTERVAL_US = 50_000`
    (doc contract only), `ACTIVE_DEAD_US = 250_000`.
- Rules this task implements:
  - **Probing** decides at the first `poll` where either every candidate has `replies >= 10` (and, for video, a
    `throughput_kbps`), or `now − since ≥ 500_000`; it then takes `best(...)` → `Carry(p)`, `Switched { None, p, Initial }`,
    `Active { p, now }`. No viable path at the 500 ms decision → `Stalled` once (`stalled = true`), keep probing; a later
    viable path → `Active` as above. No candidates at all at 500 ms → also `Stalled`.
  - **Probe interest** in Probing: `20_000` for every candidate until `since + 2_000_000`, then `1_000_000`.
    Bursts in Probing: `wants_burst` is true for video when `throughput_kbps` is `None`.
  - **Liveness:** the active path is dead when it left the map, or `now − max(last_reply_us, active since_us) ≥ 250_000`.
    Dead → `Release(old)`; if `best(... skip old)` is some `q` → `Carry(q)`, `Switched { Some(old), q, Failover }`,
    `Active { q, now }` (no hysteresis, no dwell); none → `Stalled`, `Probing { now, stalled: true }`.

- [ ] **Step 1: Write the failing tests** (unit, `selector.rs`; a test helper `stats(replies, p95_ms, loss, last_reply_us, kbps)`):
  - `initial_path_is_carried_on_first_poll`: `new(flow, Some(SameLan), 0)`, `poll(0)` → `[Carry(SameLan), Switched{None, SameLan, Initial}]`.
  - `probing_asks_20ms_then_1s`: `probe_interval(SameLan, 1_999_999) == Some(20_000)`, at `2_000_000` → `Some(1_000_000)`.
  - `decides_early_when_every_candidate_has_ten_replies`: two candidates with 10 replies at `200_000` → `Active(best)` at `poll(200_000)`.
  - `waits_until_500ms_when_a_candidate_is_short`: A 10 replies, B 3 → `poll(499_999)` stays Probing; `poll(500_000)` → `Active(A)`.
  - `video_probing_waits_for_a_burst`: Video, 10 replies, no burst → `poll(200_000)` stays Probing and `wants_burst == true`.
  - `no_viable_path_stalls_once_then_recovers`: at `500_000` → `[Stalled]`; next polls emit nothing; a viable map at
    `900_000` → `Carry`, `Switched{None, _, Initial}`.
  - `active_dead_after_250ms_fails_over`: Active A from 0, last reply 1_000_000, B viable: `poll(1_249_999)` → `[]`;
    `poll(1_250_000)` → `[Release(A), Carry(B), Switched{Some(A), B, Failover}]`.
  - `fresh_active_is_not_dead_from_old_probe_age`: failover to B whose last reply is 200 ms old → B stays active at
    `+249_999` after the failover.
  - `active_removed_from_candidates_fails_over_at_once`: A missing from the map → same outputs as above at that poll.
  - `failover_with_nothing_viable_stalls`: → `[Release(A), Stalled]`, state `Probing { stalled: true }`.
  - `failover_keeps_video_off_relay`: Video, A dead, `ViaDevice(phone)` 1 ms and `SameLan` 40 ms viable → `Carry(SameLan)`.
  - `clock_backwards_does_not_panic`: `poll(1_000_000)` then `poll(0)` → no panic, no failover.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-route selector` — expected: compile failure.
- [ ] **Step 3: Implement** the Probing and Active parts of `selector.rs` (Switching arrives in Task 5; until then the
  Active branch never starts a quality switch).
- [ ] **Step 4: Run** the same command — expected: pass.
- [ ] **Step 5: `/tests`, `/review-security`, commit** `feat(route): path selector initial choice and failover`.

### Task 5: `PathSelector` — re-probing, hysteresis, make-before-break, no flapping

**Files:**
- Modify: `crates/route/src/selector.rs`
- Create: `crates/route/tests/flapping.rs` (integration test through the public API: `PathMeter` + `PathSelector`)

**Interfaces:**
- Consumes: Task 3 `clearly_better`; Task 4 `PathSelector` and outputs.
- Produces: constants `PROBE_SLOW_INTERVAL_US = 250_000`, `SUSTAIN_US = 3_000_000`, `MIN_DWELL_US = 10_000_000`,
  `SWITCH_TIMEOUT_US = 1_000_000`, `FAILED_SWITCH_BACKOFF_US = 30_000_000`; `on_first_arrival` implemented.
- Rules this task implements:
  - **Re-probe:** while Active/Switching, `probe_interval` is `None` for carried paths (fed by traffic) and
    `Some(250_000)` for every other candidate, backed-off ones included. Video `wants_burst` for an alternative when
    its `throughput_kbps` is `None` (the router enforces the 30 s period).
  - **Hysteresis:** in Active, track `better: Option<(PathKind, since_us)>` = the `best` candidate among those
    `clearly_better` than the active path (skipping backed-off paths). It resets when that candidate changes or stops
    being clearly better at a poll. A switch starts when `now − since ≥ 3_000_000` **and**
    `now − last_switch_done ≥ 10_000_000`, where `last_switch_done` is the time of the last `Initial`, `Better` or
    `Failover` switch. Start → `Carry(to)`, `Switching { from, to, now }`, sustain cleared. Failover ignores both
    sustain and dwell.
  - **Make-before-break:** `on_first_arrival(to, now)` while `Switching` → at the next `poll`: `Release(from)`,
    `Switched { Some(from), to, Better }`, `Active { to, now }`, `last_switch_done = now`. For video the caller reports
    the first complete intra-refreshed frame decoded from the new path (§18.3); for other kinds the first packet.
    `on_first_arrival` for any other path is ignored.
  - **Abort:** `to` left the map or `now − since ≥ 1_000_000` without arrival → `Release(to)`, back to
    `Active { from }` (its `since_us` kept), `to` backed off until `now + 30_000_000`.
  - **Old path dies during the switch** (left the map or dead by the Task 4 rule) → `Release(from)`,
    `Switched { Some(from), to, Failover }`, `Active { to, now }`. **Both** gone/dead → `Release` both, `Stalled`, Probing.

- [ ] **Step 1: Write the failing tests** (unit, `selector.rs`):
  - `alternatives_reprobed_every_250ms`: Active A, candidates A, B → `probe_interval(A) == None`, `(B) == Some(250_000)`.
  - `switches_only_after_3s_clearly_better`: dwell satisfied, B clearly better from `t0` → `poll(t0 + 2_999_999)` `[]`;
    `poll(t0 + 3_000_000)` → `[Carry(B)]`, state `Switching { A, B, .. }`.
  - `sustain_restarts_when_candidate_dips`: B better at `t0`, not at `t0 + 1_000_000`, better again from `t0 + 1_500_000`
    → no switch at `t0 + 3_000_000`, switch at `t0 + 4_500_000`.
  - `no_better_switch_within_10s_of_last_switch`: Initial at 0, B clearly better from 0 → no `Carry(B)` at `9_999_999`;
    `Carry(B)` at `10_000_000`.
  - `make_before_break_keeps_old_until_first_arrival`: during Switching `carried()` yields A and B; after
    `on_first_arrival(B)` and `poll` → `[Release(A), Switched{Some(A), B, Better}]`, `carried()` = B only.
  - `arrival_on_wrong_path_is_ignored`: `on_first_arrival(C)` → still Switching.
  - `switch_times_out_after_1s_and_backs_off_30s`: no arrival → `poll(s + 999_999)` `[]`, `poll(s + 1_000_000)` →
    `[Release(B)]`, Active A; B clearly better again is not started before `s + 1_000_000 + 30_000_000` (+3 s sustain
    may overlap the back-off: assert the next `Carry(B)` is at ≥ `s + 31_000_000`).
  - `to_path_removed_aborts_switch`: B leaves the map → `[Release(B)]`, Active A.
  - `old_path_dying_mid_switch_completes_on_new`: A dead → `[Release(A), Switched{Some(A), B, Failover}]`.
  - `both_paths_dead_mid_switch_stalls`: → `[Release(A), Release(B), Stalled]`; viable C later → `Active(C)`.
  - `video_relay_active_moves_to_direct_after_sustain`: Video on `ViaDevice(phone)` 12 ms, `SameLan` 12 ms viable
    → `Carry(SameLan)` after 3 s (dwell satisfied).
- [ ] **Step 2: Write the property tests** in `crates/route/tests/flapping.rs`. Helper `simulate(paths: &[(PathKind,
  u64 base_us, Vec<u64> noise_us, u16 loss_permille)], duration_us) -> Vec<(u64, SelectorOutput)>`: one `PathMeter`
  per path, 10 ms ticks; a carried path gets a reply every 50 ms, others one per `probe_interval`; RTT =
  `base + noise[i % len]`; the path's i-th sample is `Lost` iff `i * loss / 1000 != (i + 1) * loss / 1000` (spread
  evenly, never two in a row for `loss ≤ 500`, so no path ever dies); `on_first_arrival(to)` 20 ms after every
  `Carry(to)` during Switching; `poll` every tick. Paths are drawn from `SameLan`, `PcHotspot`, `WifiDirect`, `UsbCable`.
  - `proptest! never_more_than_one_better_switch_per_10s`: 2–3 paths, bases from `{5, 8, 12, 20, 35} ms`, noise
    vectors of length 1..64 with values `0..=30_000`, loss `0..=150`, duration 120 s → no `Failover` occurs, and the
    times of consecutive quality-switch starts (a `Carry` with no `Release` in the same poll, after the `Initial`)
    differ by ≥ `10_000_000`.
  - `proptest! equal_paths_with_small_noise_never_switch`: `SameLan` and `PcHotspot` (same battery cost), same base,
    noise `0..=4_000`, loss 0, 120 s → exactly one `Switched` (`Initial`) and no other.
- [ ] **Step 3: Run** `cargo nextest run -p pcphonic-route selector flapping` — expected: the new tests fail.
- [ ] **Step 4: Implement** the Switching state and hysteresis in `selector.rs`.
- [ ] **Step 5: Run** the same command — expected: pass (proptest default 256 cases).
- [ ] **Step 6: `/tests`, `/review-security`, commit** `feat(route): hysteresis and make-before-break path switching`.

### Task 6: `Router` — link book, probe/burst schedule, flow lifecycle, bounds

**Files:**
- Create: `crates/route/src/router.rs`

**Interfaces:**
- Consumes: Tasks 1–5.
- Produces:
  - `pub const MAX_DEVICES: usize = 16; pub const MAX_PATHS_PER_PAIR: usize = 8; pub const MAX_FLOWS: usize = 32;
    pub const BURST_BYTES: u64 = 125_000; pub const BURST_PERIOD_US: u64 = 30_000_000;`
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum CloseReason { Requested, DeviceGone, GamepadGone }`
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum RouterOutput { Probe { pair: PairKey, path: PathKind },
    Burst { pair: PairKey, path: PathKind }, Flow { id: FlowId, out: SelectorOutput },
    Closed { id: FlowId, reason: CloseReason } }`
  - `pub struct Router`: `new() -> Self`;
    `set_devices(&mut self, devices: &[Device], out: &mut Vec<RouterOutput>) -> Result<(), RouteError>`;
    `set_paths(&mut self, a: DeviceKey, b: DeviceKey, paths: &[PathKind]) -> Result<(), RouteError>`;
    `open_flow(&mut self, spec: FlowSpec, now_us: u64) -> Result<(FlowId, Option<PathKind>), RouteError>`;
    `close_flow(&mut self, id: FlowId, out: &mut Vec<RouterOutput>) -> Result<(), RouteError>`;
    `on_probe(&mut self, pair: PairKey, path: PathKind, s: ProbeSample)`; `on_burst(&mut self, pair: PairKey, path: PathKind, b: BurstSample)`;
    `on_first_arrival(&mut self, id: FlowId, path: PathKind, now_us: u64)`;
    `poll(&mut self, now_us: u64, out: &mut Vec<RouterOutput>)`;
    `flows(&self) -> impl Iterator<Item = &Flow>`; `state(&self, id: FlowId) -> Option<SelectorState>`.
- Rules:
  - Meters are per `(PairKey, PathKind)` and shared by every flow of the pair, whatever its direction.
  - `set_paths`: both devices present (`UnknownDevice`); duplicates removed; `ViaDevice(r)` with `r` an endpoint or
    not present → `Err(BadRelay)` (whole call refused); more than 8 distinct → `Err(TooManyPaths)`. Paths no longer
    listed lose their meters.
  - `set_devices`: more than 16 → `Err(TooManyDevices)`, nothing changed. A device gone: every flow touching it →
    `Release` of each carried path then `Closed { DeviceGone }`; its pairs and every `ViaDevice(it)` path in other
    pairs are removed (flows carried on such a path see it leave the map and fail over at the next poll). A
    controller flow whose source has `gamepad == false` now → `Closed { GamepadGone }` the same way.
  - `open_flow`: `validate`, ≤ 32 open (`TooManyFlows`); ids from a counter, never reused in a `Router`; initial path =
    `best(spec, current stats of the pair)` → returned and passed to `PathSelector::new`.
  - `poll`: each selector polls with its pair's `StatsMap` (outputs wrapped in `Flow`), then for each `(pair, path)`
    the probe interval is the minimum over the pair's flows of `probe_interval` (`None` from a flow carrying it wins:
    a path carried by any flow is never probed); a `Probe` is emitted when `now ≥ last_probe + interval` (first one at
    once). A `Burst` is emitted for a path not carrying any video flow when some video flow of the pair
    `wants_burst` and `now ≥ last_burst + 30_000_000` (first one at once). Output order: flows by id, then pairs and
    paths in `Ord` order.

- [ ] **Step 1: Write the failing tests** (unit, `router.rs`):
  - `flows_of_a_pair_share_meters`: video PC→phone and controller phone→PC; a probe on `(pair, SameLan)` changes both selectors' stats.
  - `carried_path_is_never_probed_alternative_every_250ms`: after Active on `SameLan`, polls at 10 ms steps emit
    `Probe{.., UsbCable}` at `t, t+250_000, …` and never `Probe{.., SameLan}`.
  - `probing_flow_probes_every_20ms`: fresh pair, `open_flow` → `Probe` for each path at 0, 20_000, 40_000.
  - `burst_every_30s_for_video_alternatives_only`: video Active on `SameLan` → `Burst{.., WifiDirect}` at `t` and
    `t + 30_000_000`, none at `t + 29_999_999`; an Audio-only pair → no `Burst`.
  - `warm_links_start_active`: meters already viable → `open_flow` returns `Some(SameLan)`, first poll `Carry(SameLan)`.
  - `relay_must_be_a_third_present_device`: `ViaDevice(tv)` on pair (pc, tv) → `Err(BadRelay)`; `ViaDevice(unknown)` →
    `Err(BadRelay)`; 9 distinct paths → `Err(TooManyPaths)`; 8 → `Ok`.
  - `limits_devices_and_flows`: 17 devices → `Err(TooManyDevices)`; 33rd flow → `Err(TooManyFlows)`.
  - `flow_ids_are_never_reused`: open, close, open → ids 0, 1.
  - `forgotten_device_closes_its_flows_and_relays`: TV removed → `Flow{Release(SameLan)}`, `Closed{DeviceGone}` for
    PC→TV video; pair (pc, phone) no longer lists `ViaDevice(tv)`.
  - `gamepad_gone_closes_controller_flow`: phone `gamepad: false` → `Closed{GamepadGone}` after `Release`.
  - `close_flow_releases_what_it_carried`: during Switching → `Release` both paths, then `Closed{Requested}`;
    unknown id → `Err(UnknownFlow)`.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-route router` — expected: compile failure.
- [ ] **Step 3: Implement** `router.rs`.
- [ ] **Step 4: Run** the same command — expected: pass.
- [ ] **Step 5: `/tests`, `/review-security`, commit** `feat(route): router with shared path meters, probe schedule and flow lifecycle`.

### Task 7: Session planner (`play_flows`, `diff_flows`) and end-to-end scenarios

**Files:**
- Create: `crates/route/src/plan.rs`
- Create: `crates/route/tests/sessions.rs`

**Interfaces:**
- Consumes: Task 1 types; Task 6 `Router`.
- Produces:
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct PlayRequest { pub pc: DeviceKey, pub screen: DeviceKey, pub mic_from: Option<DeviceKey> }`
  - `pub fn play_flows(devices: &[Device], req: &PlayRequest) -> Result<Vec<FlowSpec>, RouteError>` — in this order:
    `Video pc→screen`, `Audio pc→screen` (sound goes with the image, §17), one `Controller d→pc` for every device
    `d != pc` with `gamepad` in `DeviceKey` order (a gamepad on the PC itself is local: no flow), then
    `Mic m→pc` if `mic_from = Some(m)`. Errors: `pc` not `Role::Pc` → `SinkNotPc`; `screen == pc` → `SameDevice`;
    every spec passes `validate`.
  - `#[derive(Debug, Default, PartialEq, Eq)] pub struct FlowDiff { pub to_close: Vec<FlowId>, pub to_open: Vec<FlowSpec> }`;
    `pub fn diff_flows(open: &[Flow], wanted: &[FlowSpec]) -> FlowDiff` (match on `(kind, source, sink)`; outputs in
    input order).

- [ ] **Step 1: Write the failing tests**:
  - unit `plan.rs` `play_on_tv_with_phone_gamepad`: PC, TV, phone(gamepad) → exactly
    `[Video pc→tv, Audio pc→tv, Controller phone→pc]`.
  - `play_with_two_gamepads_and_mic`: phone and TV with gamepads, `mic_from = phone` → `[Video, Audio, Controller
    (lower key)→pc, Controller (higher key)→pc, Mic phone→pc]`.
  - `play_on_pc_is_refused`: `screen == pc` → `Err(SameDevice)`; `pc` a phone → `Err(SinkNotPc)`.
  - `diff_moves_controller_with_the_gamepad`: open `[Video, Audio, Controller phone→pc]`, wanted after the gamepad
    moves to the TV → `to_close = [controller id]`, `to_open = [Controller tv→pc]`.
  - `tests/sessions.rs` `pc_to_tv_picks_lan_not_the_phone`: warm meters pair (pc, tv): `SameLan` p95 30 ms,
    `ViaDevice(phone)` p95 1 ms; `open_flow` for the play specs → Video `Some(SameLan)`, Audio
    `Some(ViaDevice(phone))` (11 ms < 30 ms: audio may use the relay; my call, §18.1 routes each flow on its own),
    Controller phone→pc with `UsbCable` 9 ms and `SameLan` 7 ms → `Some(UsbCable)` (same 5 ms bucket, battery 0).
  - `tests/sessions.rs` `lan_dies_mid_game_and_comes_back`: video on `SameLan`, `WifiDirect` alternative viable;
    stop feeding `SameLan` → `Release(SameLan)`, `Carry(WifiDirect)`, `Failover` 250 ms later; `SameLan` returns
    clearly better (≥ 20 % and ≥ 5 ms) → switch back starts no earlier than 10 s after the failover and completes
    only after `on_first_arrival`.
  - `tests/sessions.rs` `gamepad_moves_to_tv_mid_session`: `set_devices` with the gamepad on the TV →
    `Closed{GamepadGone}` for phone→pc, then `diff_flows` + `open_flow` → a TV→pc controller flow that never carries
    on `ViaDevice(_)`.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-route plan sessions` — expected: compile failure.
- [ ] **Step 3: Implement** `plan.rs`; add the re-exports in `lib.rs`.
- [ ] **Step 4: Run** `cargo nextest run -p pcphonic-route` — expected: every test of the crate passes.
- [ ] **Step 5: `/tests`, `/review-security`** (focus: bounds, relay refusal, no key bytes in `Debug`/errors, no
  addresses held), commit `feat(route): session planner and flow diff for pluggable play sessions`.
- [ ] **Step 6: Open the PR** `feat/gs-ws4-route` → `main` (body: what the crate decides, the numbers table, that WS6
  maps `RouterOutput` to `FlowOpen`/`PathReport`/`PathSwitch`); merge after review and green CI.

## Out of scope (other workstreams)

Wire formats `FlowOpen`/`FlowClose`/`PathReport`/`PathSwitch` (WS6); sending probes, bursts and QUIC migration
(transport integration); pairwise trust and consent per flow (WS1, §18.2); the Wi‑Fi Direct permission prompt
(Android app, `/review-permissions`); sub-frame/receiver behaviour that produces the first-arrival signal (WS3 and the
receivers).
