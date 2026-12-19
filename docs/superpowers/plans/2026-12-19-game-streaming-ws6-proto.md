# Game Streaming WS6 — Wire Formats Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Define, in `crates/proto`, every network message game streaming needs (session and permissions, administrator
proofs, home trust, video, gamepad, keyboard/mouse, routing and path probes), with encoders, never-panicking decoders,
golden vectors and fuzz coverage, gated by `Hello.minor` so that old PCs and phones keep working.

**Architecture:** Two new files. `crates/proto/src/game_control.rs` holds `GameMsg` (control-stream messages, types
16–41) and reuses the control stream's TLV helpers; `ControlMsg` gains one variant, `Game(GameMsg)`.
`crates/proto/src/game_datagram.rs` holds the new datagram bodies (fixed little-endian layouts, no allocation);
`Datagram` gains one variant per new kind and `datagram::decode` routes to them. `version.rs` gets the gate,
`module.rs` reserves the Input module value. No conversion to or from the WS1–WS4 types (that is the integration
plans' job) and no dependency on those crates.

**Tech Stack:** Rust 2024, `thiserror`, `proptest` (dev). No new dependency.

**Spec:** `docs/superpowers/specs/2026-12-19-game-streaming-design.md` §7 (all), §6.6, §12.1, §14.5, §14.6, §18.2,
§18.3; master plan `docs/superpowers/plans/2026-12-19-game-streaming-master.md` (WS6 row, Shared contracts,
Integration notes); merged PR bodies #7–#12.

## Global Constraints

- Edit only `crates/proto/**`, `fuzz/**` and this plan. Changes are additive: no existing type, field, tag, message
  type or datagram kind changes; no existing struct gains a field (callers outside proto construct `Hello`,
  `ModuleOpen` with struct literals); no enum outside proto's own tests may stop compiling.
- Rust stable, edition 2024, `clippy -D warnings`, no `unwrap()` outside tests, no `unsafe`, `thiserror` errors.
- Decoders never panic, never allocate more than the decoded message, ignore unknown tags, unknown message types
  (`Decoded::Unknown`) and trailing bytes of fixed-size datagrams; datagram decoders never allocate.
- `Debug` never prints names, tokens, nonces, signatures, device keys, addresses or icon bytes.
- All numbers little-endian. Times are `u64` microseconds on the shared clock. Input bits: gamepad `0b001`, touch
  `0b010`, keyboard_mouse `0b100` (shared contract).
- Copy in English; no user-facing strings.

## Decisions (ruled here; self-approved under the user's standing rule of 2026-12-18)

1. **Minor gate.** `GAME_MIN_MINOR = 4`. Minors 2 (phase-4 speaker plan) and 3 (mobile-app plan, control types
   10–12) are already claimed by written, unimplemented plans, so game streaming takes 4 and never sends any new
   message, tag or datagram to a peer whose `Hello.minor < 4`. `PROTO_MINOR` stays 1: it says what a build
   *implements*, and no app handles these messages yet. The integration plan that ships them raises it; minors are
   cumulative, so 2 and 3 must be implemented (or renumbered while still unshipped) first.
2. **Input module.** Value 5 is unused, but adding `ModuleId::Input` breaks `transport::scheduler::tier`'s exhaustive
   match (outside WS6's files). So proto reserves it: `pub const RESERVED_INPUT_MODULE: u8 = 5`, documented on
   `ModuleId`, with a test that no variant takes it. The G4 integration plan adds the variant and its `tier` arm in
   one commit.
3. **Device role** (§14.6 "a role in Hello") travels in a new message `DeviceRole` sent right after `Hello`, because
   `Hello` gains no field (decision 0 above).
4. **Control types start at 16**, leaving 8–15 for the other planned minors.
5. **Proof messages carry no keys.** The phone builds the 121-byte signed message from its own pinned PC key and its
   own key, never from bytes the PC sends. `ProofChallenge` carries id, purpose and nonce only; the response carries
   id and the DER signature (8–72 bytes).
6. **Administrator actions are atomic:** `TvIntroduce`, `AdminSetPolicy`, `AdminForget` each carry the challenge id
   and signature of a fresh `AdminAction` proof, obtained with `AdminChallengeRequest`. The PC keeps no "proof
   waiting for an action" state.
7. **Additions to §7.4:** `PlayStop` (phone ends or cancels), `PlayState::AskingPc` (prompt open on the PC),
   `InputGrant.reason`, and refusal reasons for every WS1 `Refusal` (`not_a_phone`, `unknown_screen`,
   `view_not_allowed`, `locked_out`, `proof_failed`). Away-from-home is never sent by the phone: the PC knows it from
   the path.
8. **Icons** are one `AppIcon` message, at most 3 825 bytes of PNG (15 chunks of 255): the PC must downscale to fit.
   Codec config data: at most 1 020 bytes (4 chunks).
9. **Routing.** The PC routes. `PathArrived` (sink → PC) feeds WS4's `on_first_arrival`. Probes are datagrams on the
   Control module with a nonce echo; RTT is measured by the prober on its own clock. A burst's throughput is reported
   by the far endpoint inside the end-to-end encrypted connection, so a `ViaDevice` relay cannot forge it. The PC
   accepts a `PathReport` only from an endpoint of the pair it describes (integration rule, documented on the type).
10. **Rumble** is a state (current motor levels), repeated by the PC every 100 ms while non-zero; the phone stops
    vibrating after 300 ms without one.
11. **Video fragment size.** Header 22 bytes + 1 150 payload = 1 172 bytes. quinn's datagram limit on a path still at
    the 1 200-byte initial MTU is about 1 162 bytes, so the integration must check `max_datagram_size() ≥ 1172`
    before opening video (as `MIN_MIC_DATAGRAM` does) or shrink WS3's fragment size. Flagged in the PR as a follow-up.

## Message list

### Control stream (`GameMsg`, inside `ControlMsg::Game`), minor ≥ 4

TLV rules as today (`tag u8, len u8, value`). "rep" = repeated tag, accumulating in order. Keys are 32-byte device
keys (SHA-256 of the pinned certificate).

| type | message | direction | tags |
|---|---|---|---|
| 16 | `DeviceRole` | both, after `Hello` | 1 role u8 (`Role`: phone 0, screen 1, car 2, pc 3) |
| 17 | `AppList` | PC → phone | 1 rep: app_id u32 ‖ name UTF-8 ≤ 64 (first 32 kept) |
| 18 | `AppIcon` | PC → phone | 1 app_id u32; 2 rep: PNG chunk (total ≤ 3 825) |
| 19 | `PlayRequest` | phone → PC | 1 app_id u32; 2 want_input u8; 3 screen key [32] (absent = this phone) |
| 20 | `PlayResult` | PC → phone | 1 app_id; 2 granted u8; 3 reason u8 (`PlayReason`) |
| 21 | `PlayState` | PC → phone | 1 app_id; 2 state u8 (running 0, minimized 1, not_in_front 2, ended 3, asking_pc 4) |
| 22 | `PlayStop` | phone → PC | 1 app_id |
| 23 | `InputGrant` | PC → phone | 1 granted u8; 2 reason u8 optional (pc_override 0, reauth_needed 1, policy_changed 2) |
| 24 | `ProofChallenge` | PC → phone | 1 challenge_id u64; 2 purpose u8 (start_session 1, reauth 2, admin_action 3); 3 nonce [32] |
| 25 | `ProofResponse` | phone → PC | 1 challenge_id u64; 2 signature DER 8..=72 |
| 26 | `AdminChallengeRequest` | phone → PC | (none) |
| 27 | `TvIntroduce` | admin phone → PC | 1 challenge_id; 2 signature; 3 key [32]; 4 token [16]; 5 role u8; 6 name ≤ 64 opt; 7 port u16; 8 rep: address (as `Addresses`, first 8 kept) |
| 28 | `AdminSetPolicy` | admin phone → PC | 1 challenge_id; 2 signature; 3 device [32]; 4 app_id u32; 5 view u8 opt (ask 0, yes 1, no 2); 6 input kinds u8 ‖ policy u8 opt (no 0, ask 1, yes 2) |
| 29 | `AdminForget` | admin phone → PC | 1 challenge_id; 2 signature; 3 device [32] |
| 30 | `AdminResult` | PC → phone | 1 action u8 (introduce 0, set_policy 1, forget 2); 2 code u8 (ok 0, proof_failed 1, locked_out 2, unknown_device 3, revoked 4, not_admin 5, bad_request 6) |
| 31 | `HomeAdd` | PC → device | 1 key [32]; 2 role u8; 3 name ≤ 64 opt |
| 32 | `HomeForget` | PC → device | 1 key [32] |
| 33 | `HomeForgetAck` | device → PC | 1 key [32] |
| 34 | `VideoOffer` | sink → PC | 1 rep (≤ 8): codec u8 ‖ max_w u16 ‖ max_h u16 ‖ max_fps u8 ‖ flags u8 (bit0 low latency); 2 screen w u16 ‖ h u16 opt |
| 35 | `VideoConfig` | PC → sink | 1 stream_id u8; 2 codec u8 (h264 0, hevc 1, av1 2); 3 width u16; 4 height u16; 5 fps u8; 6 rep: codec config chunk (total ≤ 1 020) |
| 36 | `KeyframeRequest` | sink → PC | 1 stream_id u8 |
| 37 | `FlowOpen` | PC → device | 1 flow_id u32; 2 kind u8 (video 0, audio 1, mic 2, controller 3); 3 source [32]; 4 sink [32] |
| 38 | `FlowClose` | PC → device | 1 flow_id; 2 reason u8 (requested 0, device_gone 1, gamepad_gone 2) |
| 39 | `PathSwitch` | PC → device | 1 flow_id; 2 op u8 (carry 0, release 1, done 2, stalled 3); 3 path opt; 4 reason u8 opt (initial 0, better 1, failover 2) |
| 40 | `PathArrived` | sink → PC | 1 flow_id; 2 path |
| 41 | `PathReport` | device → PC | 1 peer [32]; 2 rep (≤ 8): flags u8 ‖ replies u16 ‖ lost u16 ‖ loss‰ u16 ‖ p95_rtt_us u32 ‖ jitter_us u32 ‖ kbps u32 ‖ path |

A **path** value is `kind u8` (usb 0, same_lan 1, pc_hotspot 2, wifi_direct 3, internet_relay 4, via_device 5 + relay
key [32]); an unknown kind decodes as `WirePath::Other(kind)` (extra bytes ignored), and a `PathReport` entry with an
unknown kind is skipped. `flags` bits 0/1/2 say p95 / jitter / kbps are present. Unknown enum values decode as
`Other(u8)` everywhere (existing `wire_enum!` pattern).

### Datagrams (`module u8, kind u8, body`), minor ≥ 4

| module | kind | name | body | dir |
|---|---|---|---|---|
| 0 Control | 2 | `PathProbe` | nonce u64, padding ignored | any |
| 0 Control | 3 | `PathEcho` | nonce u64 | reply (never larger than the probe) |
| 0 Control | 4 | `PathBurst` | burst_id u32, index u16, count u16, padding | any |
| 0 Control | 5 | `PathBurstAck` | burst_id u32, received u16, bytes u32, span_us u32 | reply |
| 3 Video | 0 | `VideoFragment` | stream_id u8, frame_id u32, frag_index u16, frag_count u16, fec_count u16, capture_time_us u64, flags u8, payload (≥ 1 byte, rest; frame length in band, WS3) | source → sink |
| 3 Video | 1 | `VideoReport` | stream_id u8, flags u8 (bit0 highest present), report_seq u16, window_us u32, highest_decoded_frame u32, frames_delivered u16, frames_lost u16, fragments expected/received/lost/recovered u32 ×4, arrival_jitter_us u32, delay_min_us u32, delay_max_us u32, decode_time_max_us u32 (50 bytes total) | sink → source |
| 4 Gamepad | 0 | `GamepadState` | seq u32, time_us u64, controller u8, buttons u16, lx ly rx ry i16, lt u8, rt u8 (27 total) | phone/TV → PC |
| 4 Gamepad | 1 | `GamepadRumble` | seq u32, controller u8, large u8, small u8 (9 total) | PC → device |
| 5 Input | 0 | `KeyState` | seq u32, time_us u64, count u8 (≤ 16), count × scan code u16 | phone → PC |
| 5 Input | 1 | `MouseState` | seq u32, time_us u64, buttons u8, rel_x_total i32, rel_y_total i32, wheel_total i32, abs_x u16, abs_y u16 (31 total) | phone → PC |

Every state stream (KeyState, MouseState, GamepadState) is repeated every 100 ms while anything is held or off-neutral
(WS2); abs starts at (32768, 32768); wheel in units of 120 per notch. Scan codes are raw `u16`; the integration turns
them into `ScanCode` and drops the invalid ones.

## Review Focus

1. A minor-1 peer receiving any new type → `Decoded::Unknown`, connection survives (test: decode with today's types
   unknown; a hand-built frame with type 16 decoded by the *existing* path when the game decoder sees an unknown
   tag).
2. A hostile peer sending oversized repeated chunks (icon > 3 825, config > 1 020, 9+ offers/paths) → error or the
   first N kept, never unbounded growth (tests in Tasks 2–3).
3. `KeyState` with count 17 or count larger than the bytes → error, never a panic or a partial read (Task 4).
4. A `ViaDevice` path with a 31-byte key → `BadField`; unknown path kind in a report → entry skipped (Task 3).
5. `Debug` of every message with secrets prints none of them (Task 2–3 tests).

---

### Task 1: Gate, Input reservation, shared TLV helpers

**Files:** Modify `crates/proto/src/version.rs`, `crates/proto/src/module.rs`, `crates/proto/src/control.rs`
(visibility only), `crates/proto/src/lib.rs`.

**Produces:** `version::GAME_MIN_MINOR: u8 = 4`, `version::peer_takes_game(minor: u8) -> bool`,
`module::RESERVED_INPUT_MODULE: u8 = 5`; `pub(crate)` on control's `Fields`, `Field` (and its methods), `tlv`,
`checked_str`, the `wire_enum!` macro (`pub(crate) use`), address encode/decode helpers.

- [ ] Tests: `game_messages_go_only_to_minor_4_and_later` (0,1,2,3 false; 4, 255 true; `PROTO_MINOR` still 1);
      `input_value_5_is_reserved` (`ModuleId::from_wire(5) == None`, no variant equals 5).
- [ ] Implement, run `cargo nextest run -p pcphonic-proto`, commit `feat(proto): reserve game streaming minor 4 and module 5`.

### Task 2: Session, proof, administrator and home messages (types 16–33)

**Files:** Create `crates/proto/src/game_control.rs`; modify `control.rs` (variant `ControlMsg::Game(GameMsg)`,
encode/decode/msg_type/Debug arms, module table docs), `lib.rs` (re-exports).

**Produces:** `pub enum GameMsg { DeviceRole(Role), AppList(Vec<AppEntry>), AppIcon { app_id: u32, png: Vec<u8> },
PlayRequest { app_id: u32, want_input: u8, screen: Option<[u8; 32]> }, PlayResult { app_id, granted: u8, reason:
PlayReason }, PlayState { app_id, state: PlayState }, PlayStop { app_id }, InputGrant { granted: u8, reason:
Option<GrantReason> }, ProofChallenge { challenge_id: u64, purpose: ProofPurpose, nonce: [u8; 32] }, ProofResponse {
challenge_id: u64, signature: Vec<u8> }, AdminChallengeRequest, TvIntroduce(TvIntroduce), AdminSetPolicy(AdminPolicy),
AdminForget { proof: ProofRef, device: [u8; 32] }, AdminResult { action: AdminAction, code: AdminCode }, HomeAdd {
key, role: Role, name: Option<String> }, HomeForget { key }, HomeForgetAck { key }, … }` (Task 3 adds the rest);
`ProofRef { challenge_id: u64, signature: Vec<u8> }`; `pub(crate) fn encode(&GameMsg, &mut Vec<u8>) -> Result<(),
ControlError>`, `pub(crate) fn decode(msg_type: u8, body: &[u8]) -> Result<GameMsg, ControlError>`,
`pub(crate) fn is_game_type(u8) -> bool`, `GameMsg::msg_type(&self) -> u8`. Constants `MAX_APPS = 32`,
`MAX_ICON_BYTES = 3825`, `MIN_SIGNATURE_LEN = 8`, `MAX_SIGNATURE_LEN = 72`.

- [ ] Tests (in `game_control.rs`): proptest `every_game_message_round_trips` (through `encode_frame`/`decode_frame`);
      `icon_over_3825_bytes_is_rejected` (encode and decode); `apps_beyond_32_are_dropped`;
      `signature_length_bounds` (7 and 73 → `BadField`); `play_request_without_screen_is_this_phone`;
      `unknown_reason_and_state_decode_as_other`; `minor1_reader_sees_unknown` (types 16–41 against a decoder with the
      game arm absent is simulated by type 42 → `Unknown`); `debug_hides_secrets` (names, token, nonce, signature,
      keys, addresses, icon bytes absent).
- [ ] Implement; `cargo nextest run -p pcphonic-proto`; `cargo check --workspace --all-targets` (no caller breaks);
      commit `feat(proto): game session, proof and home messages`.

### Task 3: Video and routing control messages (types 34–41)

**Files:** Modify `game_control.rs`, `lib.rs`.

**Produces:** `GameMsg::{VideoOffer { decoders: Vec<DecoderLimits>, screen: Option<(u16, u16)> }, VideoConfig(VideoConfig),
KeyframeRequest { stream_id: u8 }, FlowOpen { flow_id: u32, kind: FlowKind, source: [u8; 32], sink: [u8; 32] },
FlowClose { flow_id, reason: FlowCloseReason }, PathSwitch { flow_id, op: PathOp, path: Option<WirePath>, reason:
Option<SwitchReason> }, PathArrived { flow_id, path: WirePath }, PathReport { peer: [u8; 32], paths: Vec<PathEntry> }}`;
`WirePath`, `PathEntry { path, replies: u16, lost: u16, loss_permille: u16, p95_rtt_us: Option<u32>, jitter_us:
Option<u32>, throughput_kbps: Option<u32> }`; `MAX_DECODERS = 8`, `MAX_CODEC_CONFIG = 1020`, `MAX_REPORT_PATHS = 8`.

- [ ] Tests: round-trip proptest extended; `via_device_needs_a_32_byte_key`; `unknown_path_kind_in_report_is_skipped`;
      `unknown_path_kind_in_switch_is_other`; `codec_config_over_1020_is_rejected`; `offers_beyond_8_are_dropped`;
      `report_absent_stats_are_none`.
- [ ] Implement, test, check workspace, commit `feat(proto): video and routing control messages`.

### Task 4: Datagrams (input, gamepad, video, path probes)

**Files:** Create `crates/proto/src/game_datagram.rs`; modify `datagram.rs` (variants, decode arms, doc table),
`lib.rs`.

**Produces:** structs `KeyState { seq: u32, time_us: u64, len: u8, keys: [u16; 16] }` (+ `new(seq, time, &[u16]) ->
Result<Self, DatagramError>`, `keys() -> &[u16]`), `MouseState`, `GamepadState`, `GamepadRumble`, `VideoFragmentHeader`,
`VideoReport`, `PathBurst`, `PathBurstAck`; `Datagram::{PathProbe { nonce }, PathEcho { nonce }, PathBurst(PathBurst),
PathBurstAck(PathBurstAck), VideoFragment { header, payload: &'a [u8] }, VideoReport(VideoReport),
GamepadState(GamepadState), GamepadRumble(GamepadRumble), KeyState(KeyState), MouseState(MouseState)}`; encoders
`encode_path_probe(nonce, pad_to, out)`, `encode_path_echo`, `encode_path_burst(&PathBurst, pad_to, out)`,
`encode_path_burst_ack`, `encode_video_fragment(&header, payload, out)`, `encode_video_report`,
`encode_gamepad_state`, `encode_gamepad_rumble`, `encode_key_state`, `encode_mouse_state`, each `-> Result<usize,
DatagramError>`; constants `VIDEO_FRAGMENT_HEADER_LEN = 22`, `VIDEO_REPORT_LEN = 50`, `GAMEPAD_STATE_LEN = 27`,
`GAMEPAD_RUMBLE_LEN = 9`, `MOUSE_STATE_LEN = 31`, `MAX_KEYS = 16`; new `DatagramError::{TooManyKeys, EmptyPayload}`.

- [ ] Tests: round-trip proptests for every kind; `truncated_at_every_length` for every kind; `trailing_bytes_ignored`
      (fixed kinds and KeyState); `key_count_17_is_error`; `video_fragment_without_payload_is_error`;
      `probe_padding_ignored_and_echo_is_10_bytes`; `video_kind_2_is_still_unknown`; sizes pinned by the constants.
- [ ] Implement, test, check workspace, commit `feat(proto): game streaming datagrams`.

### Task 5: Golden vectors and fuzzing

**Files:** Modify `crates/proto/tests/vectors/phase2.txt` (append a "Minor 4" block; never edit old lines),
`crates/proto/tests/vectors.rs` (re-encode arms for the new datagrams), `fuzz/fuzz_targets/datagram_decode.rs`
(re-encode every decoded datagram kind and compare with the consumed bytes), new corpus seeds under
`fuzz/corpus/control_decode/` and `fuzz/corpus/datagram_decode/`.

- [ ] Hand-write one vector per new control type and datagram kind from the tables above; run
      `cargo nextest run -p pcphonic-proto --test vectors`.
- [ ] `cargo +nightly fuzz build` if a nightly toolchain is present (else `cargo check` in `fuzz/` with stable is not
      possible; note it); commit `test(proto): minor-4 vectors and fuzz seeds`.

### Task 6: Reviews and merge

- [ ] `/review-protocol`, `/review-security`, `/tests`; fix findings with tests.
- [ ] PR to `main` (body: message list, decisions, follow-ups), CI green, merge (merge commit), never force-push.

## Execution notes (2026-12-19)

- **Datagrams have their own enum.** `crates/engine/src/receiver.rs` matches `Datagram` exhaustively, so new
  `Datagram` variants would break a crate outside WS6. The new kinds decode through
  `game_datagram::decode(buf) -> Result<GameDatagram<'_>, DatagramError>`; `datagram::decode` is unchanged and still
  reports them as `Unknown`. A receiver tries `datagram::decode` first and `game_datagram::decode` on `Unknown`.
  `DatagramError` gains `TooManyKeys` and `EmptyPayload` (no exhaustive match on it exists outside proto).
- `ControlMsg` gains one variant, `Game(GameMsg)`: every match on `ControlMsg` outside proto has a wildcard arm
  (checked with `cargo clippy --workspace --all-targets`).
- Vectors: 10 control and 10 datagram vectors appended to `tests/vectors/phase2.txt` (34 in all).
- Review fixes (independent protocol + security review):
  - Type 42 `PathMeasure { peer, path, kind }`: the PC-side WS4 router orders probes and bursts for pairs it is
    not part of; `HomeAdd` gains an optional `reach` (port + addresses, as `TvIntroduce`).
  - Growable layouts before anything ships: `PathReport` entries are `path_len ‖ path ‖ stats`, `AppList` entries
    `app_id ‖ name_len ‖ name`, and a path value's trailing bytes are ignored for every known kind.
  - A `PathBurst` is at least 16 bytes (its ack's size), so a burst ack never answers with more than it got.
  - `Debug` of `KeyState` prints the key count only; of a video fragment, the payload length only.
  - `tlv()` debug-asserts values ≤ 255 bytes. Integration rules (report/arrived/ack checks, constant-time token
    compare, refusing `ProofPurpose::Other`) are written next to the formats.
