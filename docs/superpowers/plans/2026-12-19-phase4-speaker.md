# Phase 4 Speaker Mode Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The PC's audio ("Solo Discord" or "Todo") plays on the phone (earpiece, loudspeaker or wired headphones) over the existing QUIC connection as the `Speaker` module, PCM mono 48 kHz in 10 ms frames, p50 ≤ 65 ms on calm wifi, with the platform echo canceller on whenever the phone plays out loud and nothing sent while the PC is silent.

**Architecture:** On the PC, a WASAPI **process loopback** client (include Discord's process tree, or exclude our own) feeds `engine::sender::CaptureSide`; an idle gate and a send thread emit Speaker datagrams (module 2, kind 0) and `SpeakerIdle` (kind 2). On the phone, a new `engine::downlink` (net side → SPSC ring → `JitterBuffer` + `Playout` in the AAudio output callback) plays them and reports play times (`SpeakerReport`, kind 1) that give the PC per-stage delays (method S). Kotlin owns the communication audio mode, the route, focus and the service type; the Mic switches to `VOICE_COMMUNICATION` while the phone plays out loud. `engine::receiver` (the Mic path) is not touched; the only change to the phase-3 Mic path is the voice chain following the mic source (Task 10).

**Tech Stack:** Rust 2024; `windows 0.62` (`Win32_Media_Audio`, `Win32_System_Threading`, `Win32_System_Diagnostics_ToolHelp`, `Win32_System_Com`), `cpal 0.18` (unchanged), `ndk 0.9` audio (`AudioStreamBuilder::{direction, performance_mode, sharing_mode, usage, content_type, session_id}`, `AudioStream::{timestamp, frames_written, x_run_count, set_buffer_size_in_frames}`), `quinn 0.11.12` datagrams, `rtrb`; Android: `AudioManager.setMode/setCommunicationDevice` (API 31+, `isSpeakerphoneOn` on 29–30), `AudioFocusRequest`, `AcousticEchoCanceler`, `PowerManager.PROXIMITY_SCREEN_OFF_WAKE_LOCK`, foreground service types `microphone|mediaPlayback`. Facts checked in the registry sources on 2026-12-19; re-check each with context7/docs.rs before use (CLAUDE.md). Items marked *verify* in the spec are gated in Task 1 (PC) and Task 8 (Android).

**Spec:** `docs/superpowers/specs/2026-12-19-phase4-speaker-design.md` (cited as §n). Read it with this plan.

## Global Constraints

- Start after phase 3 is merged into `main`; branch `feat/phase4-speaker` from `main`. PRs target `main`.
- Rust stable, edition 2024, `clippy -D warnings`, no `unwrap()` outside tests, `unsafe` forbidden in `crates/` (only in `apps/desktop/src/speaker/loopback.rs` and the existing isolated FFI files of `apps/mobile/rust`, each block commented), `thiserror` in libraries, `anyhow` only in binaries, `tracing` (never per frame on an audio, capture or send thread).
- **No sound through the PC's physical speakers**, ever: tests render only into "CABLE Input" or run in-process. The Task 1 spike runs only while Discord is closed (checked by process name); otherwise ask the controller.
- **Sound out loud on the phone only in user-present tasks** (Task 12), at a volume the user picks. Unattended tasks never touch the phone.
- **What the PC plays is personal data**: never written to disk outside `target/measurements/` (git-ignored) and only in Task 12; never committed, attached or logged. Process names are matched in memory, never logged.
- Fixed numbers: 48 000 Hz, 480 samples per frame, PCM i16 mono (`CODEC_PCM_I16LE = 0`), Speaker frame datagram 985 bytes, `CODEC_OPUS = 1` reserved and refused; idle gate −70 dBFS peak, closes after 30 frames, `SpeakerIdle` sent 3 × 10 ms apart; `SpeakerReport` every 10th played frame; playout base target 2 frames, max 14 (existing constants); AAudio buffer 2 bursts, raised one burst per underrun up to 4; Discord re-check every 2 s; loopback stop ≤ 100 ms after the phone's `ModuleState{Speaker, Closed}`; no new control message type (the phone already closes a module with `ModuleState{Closed}`).
- Wire values never reused: `ModuleId::Speaker = 2`; Speaker kinds 0 Frame, 1 SpeakerReport, 2 SpeakerIdle; `source` 0 Discord, 1 everything; `ModuleState.reason` 0 none, 1 Discord not running, 2 Windows too old, 3 capture failed, 4 source unsupported; `MicEvent` kind 4 `MIC_SOURCE` (0 raw, 1 voice communication); `PROTO_MINOR = 2`, `SPEAKER_MIN_MINOR = 2`.
- Real time: no allocation, lock, log or I/O in the AAudio output callback, `DownlinkAudio::fill`, `DownlinkNet::push_datagram`, the PC loopback thread loop, `CaptureSide::push_samples`, `IdleGate::next`, or the send thread loop after start.
- User-facing text: Spanish values in `ui/src/i18n/es.json` and Android `res/values-es/strings.xml`, English default in `res/values/strings.xml`, keys in English, exact sentences from §11. No numbers or jargon outside Advanced. The desktop console is a developer tool (English, numbers allowed).
- Each task ends with `/tests` and the reviews it names: `/review-protocol` (wire), `/review-realtime` (callbacks, rings, send/capture threads), `/review-permissions` (manifest, service), `/review-copy` (strings), `/review-security` (nothing in this phase touches pairing or keys; run it if a task does).

## Review Focus

1. **Discord restarts mid-session** (its root PID changes): the speaker comes back within 2 s with no user action, and "Solo Discord" never silently becomes "Todo". Test in Task 6.
2. **Source switch while playing** ("Solo Discord" ↔ "Todo"): the phone sees idle then a new anchor; no 1 s resync wait, nothing counted as lost. Test in Tasks 4 and 5.
3. **Output stream disconnected on the phone** (headphones unplugged, route change, `AAUDIO_ERROR_DISCONNECTED`): reopened off the callback, playing again within 300 ms, on the earpiece, never the loudspeaker. Tests in Tasks 7 and 8.
4. **Mixed versions** (phase-3 PC with phase-4 phone, and the reverse): no Speaker datagram or Speaker control message is ever sent to the older side; the Mic works exactly as before. Test in Task 5.
5. **Path change or reconnect while playing** (wifi ↔ cable, new connection): no burst of stale audio; frames whose PC capture time is more than 1 s old at arrival are dropped and counted, and the playout re-anchors. Test in Task 4.

---

### Task 1: Gate — process loopback on the development PC (spike, throwaway code)

**Files:**
- Create: `apps/desktop/examples/loopback_spike.rs` (throwaway; deleted in Task 6 once `speaker/loopback.rs` exists)
- Create: `docs/measurements/2026-12-phase4.md` (section "Gate: process loopback")

**Interfaces:**
- Produces: the answers to spec §3.a facts 1–6 and R6 feasibility, recorded in the measurements file; they fix Task 6's format request, timestamp source, restart detection and Task 13's mute decision.

- [ ] **Step 1:** Check Discord is not running (`tasklist` filter on the Discord executables). If it is, stop and ask the controller.
- [ ] **Step 2:** Write the spike: a helper mode renders a −40 dBFS 1 kHz tone into "CABLE Input" through cpal for 5 s; the main mode activates `VAD\Process_Loopback` (`ActivateAudioInterfaceAsync`, `AUDIOCLIENT_ACTIVATION_PARAMS { ActivationType: PROCESS_LOOPBACK, ProcessLoopbackParams { TargetProcessId, INCLUDE_TARGET_PROCESS_TREE } }`), `Initialize(SHARED, LOOPBACK | EVENTCALLBACK | AUTOCONVERTPCM | SRC_DEFAULT_QUALITY, 20 ms, 48 kHz i16 mono)` and prints, per run: format accepted (mono, else retry stereo), packet sizes and intervals, `GetBuffer` QPC positions vs `QueryPerformanceCounter` at read, flags seen, what arrives with nothing playing, tone level found.
- [ ] **Step 3:** Run the four cases and record each: include the helper's PID; exclude an unrelated PID (tone present); exclude the helper's PID (tone absent); helper exits mid-capture (what the client returns).
- [ ] **Step 4:** Mute semantics (fact 5): with the helper rendering to "CABLE Input", save the endpoint's mute state, `IAudioEndpointVolume::SetMute(true)` on "CABLE Input", capture 2 s, restore the saved state, confirm it restored. Record whether the tone was still captured.
- [ ] **Step 5:** Record the Windows build and whether "Listen to this device" for "CABLE Output" can be read (endpoint property store / registry) without admin rights (R6).
- [ ] **Step 6:** Fact 6 (Discord's tree) is left to Task 12 (needs Discord running; user present). Write the gate verdict: PASS (facts 1–5 known, loopback works) or FAIL (switch "Todo" to spec §3.a option B and ask the controller before Task 6).
- [ ] **Step 7: Commit** `docs: record the process loopback gate for phase 4` (the measurements file and the example).

### Task 2: Protocol minor 2 (`crates/proto`) — `/review-protocol`

**Files:**
- Modify: `crates/proto/src/{datagram.rs,control.rs,version.rs,lib.rs}`
- Test: in-file unit tests and proptests; `fuzz/` targets if the crate has them

**Interfaces:**
- Produces:
  - `version.rs`: `PROTO_MINOR: u8 = 2` (doc list gains "2: Speaker module datagrams, `ModuleOpen.source`, `ModuleState.reason`, `MicEvent` kind 4"); `pub const SPEAKER_MIN_MINOR: u8 = 2`; `pub const fn peer_takes_speaker(minor: u8, modules: u32) -> bool` (minor ≥ 2 and bit 2 set).
  - `datagram.rs`: `pub struct FrameHeader { seq, capture_time_us, send_time_us, codec, samples }` with `pub type MicHeader = FrameHeader;` (Mic bytes unchanged); `pub const CODEC_OPUS: u8 = 1`; `pub const KIND_SPEAKER_FRAME: u8 = 0, KIND_SPEAKER_REPORT: u8 = 1, KIND_SPEAKER_IDLE: u8 = 2`; `SPEAKER_REPORT_LEN = 35`, `SPEAKER_IDLE_LEN = 14`; `pub struct SpeakerReport { seq: u32, arrival_time_us: u64, play_time_us: u64, depth_frames: u8, lost: u32, underruns: u32, late: u32 }`; `Datagram` gains `SpeakerFrame { header: FrameHeader, payload: &'a [u8] }`, `SpeakerReport(SpeakerReport)`, `SpeakerIdle { next_seq: u32, send_time_us: u64 }`; `pub fn encode_speaker(h: &FrameHeader, pcm: &[i16], out: &mut [u8]) -> Result<usize, DatagramError>`, `encode_speaker_report(r: &SpeakerReport, out) -> Result<usize, _>`, `encode_speaker_idle(next_seq: u32, send_time_us: u64, out) -> Result<usize, _>`; `event_kind::MIC_SOURCE: u8 = 4` and `pub mod mic_source { RAW = 0, VOICE_COMMUNICATION = 1 }`.
  - `control.rs`: `ModuleOpen` gains `pub source: Option<u8>` (new TLV tag, absent on Mic) and `pub channels: Option<u8>` (new TLV tag, absent = 1; the PC accepts only 1 until Task 15); `pub mod speaker_source { DISCORD = 0, EVERYTHING = 1 }`; `ControlMsg::ModuleState` gains `reason: Option<u8>` (new TLV tag); `pub mod state_reason { NONE = 0, DISCORD_NOT_RUNNING = 1, WINDOWS_TOO_OLD = 2, CAPTURE_FAILED = 3, SOURCE_UNSUPPORTED = 4 }`.

- [ ] **Step 1: Write failing tests:** `speaker_frame_round_trip_is_985_bytes`; `mic_frame_bytes_unchanged` (a golden byte vector captured from the current encoder before the change); `speaker_report_round_trip` and `speaker_report_longer_is_accepted` (36+ bytes decode, extra ignored); `speaker_idle_round_trip`; `speaker_truncated_is_error` for every kind at every length below the minimum; `unknown_speaker_kind_is_unknown` (kind 3); `opus_codec_payload_left_to_codec` (codec 1 decodes with the rest as payload, like the Mic rule); proptest `any_bytes_never_panic` extended to module 2; `module_open_channels_round_trip` (absent = `None`, read as 1); `module_open_source_round_trip` and `module_open_without_source_is_none` (a minor-1 encoded `ModuleOpen` decodes with `source: None`); `phone_closes_speaker_with_module_state_closed` (existing type, module 2); `module_state_reason_round_trip`; `minor1_reader_skips_new_tags` (decode the new `ModuleOpen`/`ModuleState` with the tag-skipping rule, as an older reader would: known fields intact); `peer_takes_speaker_table` ((1, bit set) false, (2, bit clear) false, (2, bit set) true, (255, bit set) true).
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-proto` — expected: failures.
- [ ] **Step 3: Implement** the interfaces above; module docs list every value in the tables of spec §5.
- [ ] **Step 4: Run** `cargo nextest run -p pcphonic-proto` — expected: pass; `cargo clippy --workspace -- -D warnings` clean (callers of `ModuleOpen`/`ModuleState` get `source: None` / `reason: None`).
- [ ] **Step 5: `/review-protocol`, `/tests`, commit** `feat(proto): Speaker module datagrams and control fields (minor 2)`.

### Task 3: Module-generic sender and idle gate (`crates/engine`) — `/review-realtime`

**Files:**
- Modify: `crates/engine/src/sender.rs`, `crates/engine/src/lib.rs`
- Create: `crates/engine/src/idle.rs`

**Interfaces:**
- Consumes: Task 2 `encode_speaker`, `encode_speaker_idle`, `FrameHeader`.
- Produces:
  - `sender.rs`: `SendSide::next_speaker_datagram(&mut self, now_us: u64, out: &mut [u8]) -> Option<usize>` alongside the unchanged `next_mic_datagram`; both use one private `next_frame_datagram(module, ..)`.
  - `idle.rs`: `pub const IDLE_BELOW_PEAK: i16` (−70 dBFS ≈ 10); `pub const IDLE_AFTER_FRAMES: u32 = 30`; `pub const IDLE_REPEATS: u8 = 3`; `#[derive(Debug, PartialEq, Eq)] pub enum GateAction { Send, SendIdle { next_seq: u32 }, Skip }`; `pub struct IdleGate`; `IdleGate::new() -> Self`; `IdleGate::next(&mut self, frame_peak: i16, seq: u32) -> GateAction` (opens at once on a frame above the bound; after 30 frames below, emits `SendIdle` for the next 3 frame slots, then `Skip` until a loud frame; on reopening the caller continues the sequence at `next_seq`); `IdleGate::reset(&mut self)`.
  - A `SendSide` with an `IdleGate`: `next_speaker_datagram` returns the frame or idle datagram per `GateAction` and skips silent frames without consuming a sequence number while idle.

- [ ] **Step 1: Write failing tests:** `mic_datagram_unchanged_after_refactor` (byte-for-byte against Task 2's golden); `speaker_datagram_is_985_bytes_module_2`; `gate_opens_on_first_loud_frame` (no attack delay); `gate_closes_after_30_quiet_frames_with_three_idles`; `gate_quiet_29_frames_stays_open`; `idle_next_seq_matches_first_frame_after_resume`; `no_loopback_data_counts_as_quiet` (zero-length bursts for 30 frame periods → idle); `alloc_free_after_new` (allocation-counter over 10 000 calls of `next` and `next_speaker_datagram`).
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-engine` — expected: failures.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo nextest run -p pcphonic-engine` — expected: pass.
- [ ] **Step 5: `/review-realtime`, `/tests`, commit** `feat(engine): module-generic sender and speaker idle gate`.

### Task 4: Downlink receiver (`crates/engine`) — `/review-realtime`

**Files:**
- Create: `crates/engine/src/downlink.rs`
- Modify: `crates/engine/src/{stats.rs,lib.rs}`

**Interfaces:**
- Consumes: Task 2 `Datagram::{SpeakerFrame, SpeakerIdle}`, `SpeakerReport`; `pcphonic_dsp::{JitterBuffer, Playout}`; `engine::seq::classify`, `engine::frame::Frame`; `pcphonic_sync::DriftEstimator`.
- Produces:
  - `pub struct DownlinkConfig { pub frame_len: usize /*480*/, pub capacity_frames: usize /*32*/, pub base_target_frames: usize /*2*/, pub correction_interval: u32 }` with `Default`.
  - `pub fn downlink(cfg: DownlinkConfig) -> (DownlinkNet, DownlinkAudio, Arc<DownlinkStats>)`.
  - `DownlinkNet::push_datagram(&mut self, dg: &Datagram<'_>, arrival_us: u64, pc_to_phone_offset_us: Option<i64>) -> PushOutcome` (`Stored | Idle | Stale | RingFull | NotSpeaker`); a frame whose capture time mapped to the phone clock is > 1 s older than `arrival_us` is `Stale` (Review Focus 5).
  - `DownlinkAudio::fill(&mut self, out: &mut [i16], now_us: u64)`: drains the ring into the playout, then `Playout::fill`; on an idle marker plays out what it holds, then silence **without** counting underruns or loss, and re-anchors on `next_seq` (calls `Playout::reset` when the held frames are gone); records, for each frame whose first sample enters `out`, `(seq, arrival_us, out_offset_frames)` into a single-slot atomic "latest started frame" for the report.
  - `DownlinkNet::report(&mut self, play_time_us: u64) -> Option<SpeakerReport>`: `Some` once every 10 started frames (counts from the atomics; `play_time_us` is computed by the caller off the callback from `AudioStream::timestamp`).
  - `DownlinkStats`: atomics `frames, idle, stale, ring_full, lost, underruns, late, depth_frames, started_seq, started_arrival_us`, and `drift_ppm` (f32 bits, updated off the callback).

- [ ] **Step 1: Write failing tests:** `in_order_frames_play_after_base_target`; `gap_counts_lost_and_plays_silence`; `idle_marker_is_silence_not_loss` (underruns and lost stay 0); `resume_after_idle_reanchors_without_resync_wait` (first resumed frame plays within base target + 1 frame); `all_idles_lost_still_recovers` (resync rule; gap counted lost); `source_switch_idle_then_new_anchor` (Review Focus 2: seq jumps by 5 000 with an idle in between → nothing lost, playing within 30 ms); `stale_frames_dropped_after_reconnect` (Review Focus 5); `phone_clock_20ppm_slow_no_underrun_60s` and `20ppm_fast_no_growth_60s` (simulated DAC clock, callback bursts of 192 frames); `report_every_10th_started_frame`; `odd_burst_sizes_96_144_192` (output continuous, same sample sequence as 480-sized fills); `alloc_free_fill_and_push` (allocation-counter, 10 000 calls after warm-up).
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-engine downlink` — expected: failures.
- [ ] **Step 3: Implement** (`engine::receiver` unchanged; reuse, don't copy, `seq`/`frame`).
- [ ] **Step 4: Run** `cargo nextest run -p pcphonic-engine -p pcphonic-dsp` — expected: pass.
- [ ] **Step 5: `/review-realtime`, `/tests`, commit** `feat(engine): downlink receiver for the speaker module`.

### Task 5: Transport wiring and in-process end-to-end (`crates/transport`) — `/review-protocol`

**Files:**
- Modify: `crates/transport/src/{server.rs,client.rs}`
- Create: `crates/transport/tests/speaker_e2e.rs`
- Modify: `crates/transport/tests/common/*` (fake loopback source, fake DAC)

**Interfaces:**
- Consumes: Tasks 2–4.
- Produces (spec §6.0: a per-module registry; the existing Mic tests pass unchanged and are run first, before any change, to have the baseline):
  - Server (PC): `pub trait SpeakerHandler: Send + 'static { fn open(&mut self, phone: PhoneId, source: u8, tx: SpeakerTx) -> Result<(), (ModState, Option<u8>)>; fn close(&mut self, phone: PhoneId); fn report(&mut self, phone: PhoneId, r: &SpeakerReport); }`; `pub struct SpeakerTx` (`send(&self, bytes: Bytes) -> Result<(), SendDatagramError>` to that phone's connection only; refuses unless `peer_takes_speaker`); server builder gains `.speaker(handler)`. `PC_MODULES` becomes a runtime `modules()` of the registered handlers (Speaker only when registered; the desktop registers it only if `windows_supports_process_loopback()`). `ModuleOpen`/phone→PC `ModuleState` and datagrams dispatch by module; unregistered → `Unsupported`/dropped as today. The server answers `ModuleOpen{Speaker}`: `Unsupported` when `max_datagram_size() < 985` or rate/frame/codec differ; `Closed`+reason 4 for an unknown source; `Busy` when the phone is not the Mic owner or another phone holds the Speaker; otherwise calls the handler (its `Err` is sent as `ModuleState`), and `Open` when it returns `Ok`. `PcSession::speaker_state(phone, state, reason)` lets the handler send later states (unsolicited `Open` when Discord appears).
  - Client (phone): `PhoneEvent::SpeakerState { state: ModState, reason: Option<u8> }`, `PhoneEvent::SpeakerDatagram { bytes: Bytes, arrival_us: u64 }` (routed off the net task without decoding twice); `PhoneSession::open_speaker(source: u8)`, `close_speaker()`, `send_speaker_report(&SpeakerReport)`; none of them sends to a PC with `!peer_takes_speaker`.

- [ ] **Step 1: Write failing tests** in `speaker_e2e.rs` (real QUIC server and client in one process, fake loopback tone with known capture times, fake DAC +20 ppm, 6 000 frames, Mic running alongside with phase-3 `voice_e2e` settings): `clean_total_p50_within_target_plus_one_frame`; `loss_gaps_1_to_5_counted_and_recovered`; `idle_resume_every_2s_loses_nothing`; `clumped_4_55ms_every_5s_adapts_and_drains` (records p50/p99, asserts no growth after clumps stop within 5 s); `mic_unchanged_with_speaker_on` (mic method A p50/p99 within 0.5 ms of a speaker-off run in the same test); `method_s_stages_sum_to_total` (capture + network + wait/output = total within 0.1 ms); Review Focus 4: `phase3_pc_gets_no_speaker_traffic` (PC `Hello{minor:1}` without bit 2 → phone sends no Speaker `ModuleOpen`/`ModuleState`/report; Mic streams) and `phase3_phone_gets_no_speaker_frames`; `second_phone_gets_busy`; `speaker_needs_the_mic_owner` (a phone without the Mic gets `Busy`); `small_path_refused`; `modules_bit_follows_registration` (no handler → bit 2 clear in `Hello`); `mic_tests_unchanged` (the existing `loopback.rs`/`voice_e2e.rs` suites pass without edits).
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-transport --test speaker_e2e` — expected: failures.
- [ ] **Step 3: Implement** the interfaces.
- [ ] **Step 4: Run** `cargo nextest run -p pcphonic-transport` (release for the timing tests, as `voice_e2e`) — expected: pass; record the clean and clumped figures for Task 11.
- [ ] **Step 5: `/review-protocol`, `/review-realtime` (send path), `/tests`, commit** `feat(transport): speaker module over the QUIC session with an in-process end-to-end test`.

### Task 6: PC loopback capture and the speaker session (`apps/desktop`) — `/review-realtime`

**Files:**
- Create: `apps/desktop/src/speaker/{mod.rs,loopback.rs,target.rs,session.rs}`
- Modify: `apps/desktop/src/{run.rs,cli.rs,report.rs,main.rs}`, `apps/desktop/Cargo.toml` (`windows` features)
- Delete: `apps/desktop/examples/loopback_spike.rs`

**Interfaces:**
- Consumes: Task 1 verdict (format, timestamp source, restart signal); Tasks 3 and 5.
- Produces:
  - `target.rs`: `pub enum Target { IncludeTree(u32), ExcludeTree(u32) }`; `pub trait ProcessFinder { fn discord_root(&self) -> Option<u32>; }` with `ToolhelpFinder` (snapshot, Discord stable/PTB/Canary executables, root = a match whose parent is not a match); `pub fn target_for(source: u8, finder: &dyn ProcessFinder) -> Result<Target, u8 /*state_reason*/>`.
  - `loopback.rs`: `pub struct LoopbackCapture`; `LoopbackCapture::start(target: Target, capture: CaptureSide, waker: Thread) -> Result<Self, LoopbackError>` (spawns `pcphonic-speaker`, MMCSS "Pro Audio"); `stop(self)`; `pub fn windows_supports_process_loopback() -> bool` (build ≥ the Task 1 minimum); counters `packets`, `discontinuities`, `downmix_saturations`, `ended` (target gone).
  - `session.rs`: `pub struct SpeakerSession` implementing Task 5's `SpeakerHandler`: starts/stops/swaps the loopback, runs `pcphonic-speaker-send`, re-checks Discord every 2 s while waiting or after `ended` (Review Focus 1), answers `ModuleState` with reasons, keeps method S stats from reports and `ClockSync`.
  - `cli.rs`: `run --speaker discord|all` (offer the module without a phone UI) and `run --speaker-test pink|chirp|speech` (an in-process test source feeding `CaptureSide` instead of the loopback; renders nothing to any device).
  - `report.rs`/CSV: `speaker_*` fields: frames, idle, stale, lost, underruns, late, depth, drift, and method S p50/p95/p99 per stage.

- [ ] **Step 1: Write failing tests:** `target_for_discord_without_discord_is_reason_1`; `target_for_all_excludes_own_pid`; `fake_finder_root_changes_reactivates_within_2s` (Review Focus 1, with a fake `LoopbackCapture` trait object); `discord_never_falls_back_to_all`; `close_stops_within_100ms`; `windows_too_old_clears_hello_bit` (fake build number); integration test (Windows, ignored by default, run by the builder): `loopback_captures_helper_tone_into_cable_input` (helper renders −40 dBFS into "CABLE Input"; Discord must be closed, else the test skips with a message).
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-desktop` — expected: failures.
- [ ] **Step 3: Implement**; `unsafe` only in `loopback.rs`, each block commented; no log in the capture or send loops.
- [ ] **Step 4: Run** `cargo nextest run -p pcphonic-desktop` and `cargo nextest run -p pcphonic-desktop --run-ignored all loopback_` with Discord closed — expected: pass. Then `run --speaker-test pink` with the fake phone of `transport/tests/common` (or a second `run` instance) shows speaker stats in the console line.
- [ ] **Step 5: `/review-realtime` (loopback thread, send thread), `/tests`, commit** `feat(desktop): capture Discord or all PC audio with process loopback and send it to the phone`.

### Task 7: Phone engine: output, downlink wiring, mic source rule (`apps/mobile/rust`) — `/review-realtime`

**Files:**
- Create: `apps/mobile/rust/src/{playback.rs,speaker.rs}`
- Modify: `apps/mobile/rust/src/{api.rs,net.rs,capture.rs,mic.rs,lib.rs,tests.rs}`

**Interfaces:**
- Consumes: Tasks 2, 4, 5.
- Produces:
  - `playback.rs`: `pub fn open(audio: DownlinkAudio, counters: Arc<PlaybackCounters>) -> Result<PlaybackHandle, PlaybackError>` (Android: ndk `AudioStreamBuilder` output, LowLatency, Exclusive→Shared fallback, I16, 1 channel, 48 000, `usage(VoiceCommunication)`, `content_type(Speech)`, error callback sets a flag only); `PlaybackHandle::{play_time_us(&self) -> Option<u64>, tune(&self), granted(&self) -> PlaybackInfo, close(self)}`; host stub like `capture.rs`. `tune` raises the buffer one burst per new underrun, max 4 bursts, called from the net thread.
  - `speaker.rs`: `pub struct SpeakerControl`: owns `DownlinkNet`, the `PlaybackHandle`, report sending, reopen-on-error off the callback (Review Focus 3: reopened ≤ 300 ms).
  - `capture.rs`: `open(.., preset: InputPreset, device_id: Option<i32>, session: SessionId)` (the existing `InputPreset`; `device_id` pins the built-in mic, spec §3.c); the granted session id is exposed. **Mid-session reopen is new code**: `CaptureMic::switch_preset(&mut self, preset)` closes and reopens on the capture's control path (not the callback, not the net task), and the Mic sequence restarts (existing PC rule).
  - Mic source rule (spec §3.c, owned by Rust): `pub fn mic_preset(base: InputPreset, speaker_playing: bool, route: Route) -> InputPreset` (`VoiceCommunication` iff playing and route ∈ {Earpiece, Loudspeaker}, else `base` = `EngineConfig.input_preset`, which the debug selector still sets); the switch waits for 300 ms without speech (max 2 s, R7) and sends `MicEvent{MIC_SOURCE}` on every (re)open to a PC with minor ≥ 2.
  - UniFFI: `#[uniffi::export] fn set_speaker(source: Option<SpeakerSource>)`, `fn set_route(route: Route)`, `fn set_builtin_mic(device_id: Option<i32>)`, `fn capture_session_id() -> Option<i32>`; `set_speaker` while the mic is not streaming returns `EngineError::MicRequired` (speaker-only is 4b); `enum SpeakerSource { Discord, Everything }`, `enum Route { Earpiece, Loudspeaker, Headphones }`, `EngineState`/`EngineStats` gain `speaker: SpeakerState { Off, Starting, Playing, Idle, Unavailable { reason: u8 } }` and speaker counters (Advanced).

- [ ] **Step 1: Write failing tests** (host, in `tests.rs`): `mic_preset_table` (every route × playing); `source_switch_waits_for_a_pause` (speech flag on → no reopen for up to 2 s, then forced); `mic_source_event_sent_on_reopen_only_to_minor2`; `speaker_state_follows_module_state_and_idle`; `report_sent_every_10th_frame_with_play_time` (host stub play clock); `playback_error_reopens_within_300ms` (stub error flag); `set_speaker_none_closes_module` (sends `ModuleState{Speaker, Closed}`); `speaker_without_mic_is_mic_required`; `preset_switch_10_times_keeps_the_session` (stub capture: 10 switches back and forth, connection and Mic stream stay up, each switch is one sequence restart; guards the device-run-1 disconnect); `builtin_mic_pinned_on_every_reopen`.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-mobile` — expected: failures.
- [ ] **Step 3: Implement**; then `apps/mobile/build-rust.ps1` builds for arm64-v8a.
- [ ] **Step 4: Run** `cargo nextest run -p pcphonic-mobile` and `apps/mobile/build-rust.ps1` — expected: pass, `.so` built.
- [ ] **Step 5: `/review-realtime` (output callback, downlink ring), `/tests`, commit** `feat(mobile): play the computer's audio and switch the mic source while it plays out loud`.

### Task 8: Android service, routing and controls (`apps/mobile/android`) — `/review-permissions`, `/review-copy`

**Files:**
- Create: `apps/mobile/android/app/src/main/java/app/pcphonic/SpeakerRouting.kt`
- Modify: `AndroidManifest.xml`, `MicService.kt`, `MainActivity.kt` (and its Compose screen), `res/values-es/strings.xml`, `res/values/strings.xml`
- Test: `app/src/test/.../SpeakerRoutingTest.kt` (JVM unit tests with a fake audio manager)

**Interfaces:**
- Consumes: Task 7 UniFFI API.
- Produces:
  - Manifest: `FOREGROUND_SERVICE_MEDIA_PLAYBACK`, `MODIFY_AUDIO_SETTINGS` (both install-time, commented like the existing lines); `MicService` `foregroundServiceType="microphone|mediaPlayback"`.
  - `MicService`: `startForeground(id, notification, types)` with exactly the types in use; Wifi lock while either module streams.
  - `SpeakerRouting(audio: AudioPort, power: PowerPort)` with `start(route)`, `setRoute(route)`, `stop()`: `MODE_IN_COMMUNICATION`, `setCommunicationDevice` (API 31+) / `isSpeakerphoneOn` (29–30), focus `AUDIOFOCUS_GAIN`/`USAGE_VOICE_COMMUNICATION` (loss → `set_speaker` pause, gain → resume), headset removal → Earpiece (never Loudspeaker), proximity screen-off lock while Earpiece, Bluetooth devices never chosen; `AcousticEchoCanceler` attached to `capture_session_id()` when available and not already applied; restores `MODE_NORMAL`, clears the device, abandons focus on stop. Calls `set_builtin_mic(id)` with the `TYPE_BUILTIN_MIC` input device (from `getDevices(GET_DEVICES_INPUTS)`) at start and on every device change, and `set_route` on every route change.
  - The speaker choice is enabled only while the mic streams (speaker-only is 4b); with the microphone permission denied it stays at "No".
  - Volume keys (spec §3.e, Q2): while the speaker plays they set the volume (communication mode does this; nothing intercepts them). No volume-key push-to-talk exists yet; when it is built it must be inactive while the speaker plays (noted in `DESIGN.md` §7 by Task 11).
  - Screen: "Oír el ordenador en el móvil" (No / Solo Discord / Todo) and "Sonar por" (Al oído / Altavoz / Auriculares; Automático arrives in Task 13), a speaker icon with the live level, the §11 sentences for each `Unavailable` reason.

- [ ] **Step 1: Verify** with context7/Android docs (record in the commit body): changing foreground service types on a running service, any `mediaPlayback` time limit at targetSdk 37, `MODIFY_AUDIO_SETTINGS` requirement, Bluetooth permission not needed for `availableCommunicationDevices`.
- [ ] **Step 2: Write failing tests** (`SpeakerRoutingTest`): `start_sets_communication_mode_and_device`; `unplug_goes_to_earpiece_never_loudspeaker` (Review Focus 3); `bluetooth_never_selected`; `focus_loss_pauses_and_gain_resumes`; `stop_restores_normal_mode_and_focus`; `proximity_lock_only_on_earpiece`; `api29_uses_speakerphone_flag`.
- [ ] **Step 3: Run** `./gradlew :app:testDebugUnitTest` — expected: failures.
- [ ] **Step 4: Implement**; strings exactly as spec §11 (Spanish), English equivalents in `values/strings.xml`.
- [ ] **Step 5: Run** `./gradlew :app:testDebugUnitTest :app:assembleDebug` — expected: pass. Do not install on the phone (Task 12).
- [ ] **Step 6: `/review-permissions`, `/review-copy`, `/tests`, commit** `feat(android): hear the computer on the phone with earpiece, loudspeaker or headphones`.

### Task 9: Speaker diagnostics (`crates/diagnostics`, `ui/src/i18n/es.json`) — `/new-diagnostic`, `/review-copy`

**Files:**
- Create: `crates/diagnostics/src/checks/{speaker_discord.rs,speaker_windows.rs,speaker_choppy.rs,speaker_twice.rs,mic_listen_repeat.rs}`
- Modify: `crates/diagnostics/src/checks/mod.rs`, `ui/src/i18n/es.json`

**Interfaces:**
- Consumes: `ModuleState.reason` values, `DownlinkStats`, Task 1's R6 and mute findings.
- Produces: checks keyed `speaker_discord_closed`, `speaker_needs_windows_11`, `speaker_capture_failed`, `speaker_choppy` (underruns + lost > 2 % for 5 s; shares the 5 GHz sentence), `speaker_busy`, `speaker_twice` (only if Task 1 fact 5 is negative), `mic_listen_repeat` (only if R6 is readable), each with the exact §11 sentence.

- [ ] **Step 1: Write failing tests** per check: fires on its condition, silent otherwise, the choppy check needs 5 s, not one bad second.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-diagnostics` — expected: failures.
- [ ] **Step 3: Implement** following `/new-diagnostic`.
- [ ] **Step 4: Run** — expected: pass.
- [ ] **Step 5: `/review-copy`, `/tests`, commit** `feat(diagnostics): speaker mode checks`.

### Task 10: PC voice setting per mic source (`crates/engine::voice`, `crates/dsp::voice`) — `/review-realtime`

**Files:**
- Modify: `crates/engine/src/voice.rs` (MicEvent dispatch only), `crates/dsp/src/voice/chain.rs` (per-source leveler state), `crates/engine/src/stats.rs`

**Interfaces:**
- Consumes: Task 2 `event_kind::MIC_SOURCE`, `mic_source::{RAW, VOICE_COMMUNICATION}`.
- Produces: on a `MIC_SOURCE` event the voice stage issues `VoiceCommand::SetSource(MicSource)`; the chain keeps one leveler state per source (switching restores the other source's gain, no ramp from the wrong level) and, for `VoiceCommunication`, runs the existing "less delay" setting (RNNoise as VAD only, leveler, EQ, de-esser, compressor, limiter); `voice_delay_us` follows (1 ms instead of 11 ms). Raw keeps the configured mode. `VoiceStats.source` (u8) for the report. This is the one change to the phase-3 Mic path, limited to event dispatch and chain state; every phase-3 golden test must pass unchanged.

- [ ] **Step 1: Write failing tests:** `mic_source_event_switches_to_less_delay` (delay 48 samples after the event, 528 before; chirp test as phase 3); `switch_back_restores_raw_leveler_gain`; `source_switch_is_click_free` (the phase-3 click rule, ≤ 1.5× the sine's largest step); `alloc_free_with_source_switches`; `unknown_source_value_ignored`.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-dsp -p pcphonic-engine` — expected: failures.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** — expected: pass, phase-3 golden tests untouched.
- [ ] **Step 5: `/review-realtime`, `/tests`, commit** `feat(dsp): follow the phone's mic source in the voice chain`.

### Task 11: Docs and the measure-latency skill

**Files:**
- Modify: `docs/DESIGN.md` (§5 echo row → platform AEC decision, §6 table, §7 push-to-talk on a volume key only while the speaker is off, §11 phase 4 status with 4a/4d/4b/4c, §13 Speaker), `CLAUDE.md` (Structure: downlink, speaker session, playback), `.claude/skills/measure-latency/SKILL.md` (speaker section: method S, `run --speaker`/`--speaker-test`, `speaker_e2e`, device procedures §9.2–9.4), `docs/measurements/2026-12-phase4.md` (in-process figures from Task 5)

- [ ] **Step 1:** Write the changes; every number comes from a test output or the spec.
- [ ] **Step 2:** `/tests`; commit `docs: speaker mode design status, measurement procedure and in-process figures`.

### Task 12: Device run (user present; phone)

**Files:**
- Modify: `docs/measurements/2026-12-phase4.md`

- [ ] **Step 1:** Install with `/dev-android`. Fact 6 of the gate: with the user's Discord open and a voice channel joined by the user, "Solo Discord" plays Discord's sound on the phone; restart Discord → back within 2 s.
- [ ] **Step 2:** Method S, 10 min each, wifi and cable, phone on headphones at low volume: record stages; pass: wifi p50 ≤ 65 ms, p99 ≤ 110 ms on calm wifi; cable p50 ≤ 50 ms (D7-clumped periods reported separately).
- [ ] **Step 3:** §9.2 Mic off/on/off (headphones, `--speaker-test pink`): pass as in spec.
- [ ] **Step 4:** §9.3 echo gate, loudspeaker and earpiece, user's call volume, then double talk: pass/fail per spec. Fail → record it and propose the 4c spec to the controller.
- [ ] **Step 5:** §9.4 acoustic check (method S within 5 ms), D7 interplay, battery (three 30-min runs).
- [ ] **Step 6:** Mic source on the device: switch route earpiece ↔ headphones 10 times during a session (the session and Mic stay up; each switch is one restart); with a wired headset that has a mic, the capture stays on the phone's built-in mic (check the device reported by AAudio) and `UNPROCESSED` is honoured in communication mode.
- [ ] **Step 7 (Q6 ruling, spec §14):** blind comparison, phone in the hand on headphones, quiet and noisy room (`listen prepare`): the voice communication source with its Task 10 setting vs the raw source with the default chain. If raw is ranked first in both rooms, record it and propose the 4c spec to the controller even if Step 4 passed.
- [ ] **Step 7b:** Listening: the user judges earpiece, loudspeaker and headphones on a Discord call; for the voice communication source, a blind A/B (`listen prepare`) of Task 10's "less delay" setting against chain off. Notes and ranking only, no audio kept.
- [ ] **Step 8: Commit** `docs: record the phase 4 device run`.

### Task 13: 4b — Automático routing and not hearing it twice

**Files:**
- Modify: `SpeakerRouting.kt`, `MainActivity` screen, strings; `apps/desktop/src/speaker/session.rs` (+ `speaker/mute.rs` if Task 1 fact 5 is positive)

**Interfaces:**
- Produces: `Route.Automatic` in Kotlin only (the engine still receives the concrete route): headphones if connected, else Earpiece while proximity near, Loudspeaker after 1 s far. PC (only if fact 5 positive): `EndpointMute::engage()`/`release()` on the default render endpoint (never "CABLE Input"), previous state persisted before muting and repaired at the next start; option `mute_pc_while_speaker`, remembered in the PC settings (the last choice wins; the first time it is on), with tests `mute_choice_is_remembered` and `first_time_default_is_on`.

- [ ] **Step 1: Write failing tests:** `automatic_near_is_earpiece_at_once`, `automatic_far_waits_1s`, `automatic_prefers_wired_headphones`, `automatic_never_bluetooth`; PC: `mute_restores_previous_state`, `crash_state_repaired_on_start`, `never_mutes_cable_input`.
- [ ] **Step 2: Run** the JVM and desktop tests — expected: failures.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** — expected: pass; on the device (user present) check the ear ↔ table switch and the screen-off lock.
- [ ] **Step 5: `/review-permissions`, `/review-copy`, `/tests`, commit** `feat: automatic speaker route and muting the computer while the phone plays`.

---

### Task 14: 4b — speaker-only session (mic off or not allowed)

**Files:**
- Modify: `apps/mobile/rust/src/{api.rs,net.rs,mic.rs,tests.rs}`, `crates/transport/src/server.rs`, `MicService.kt`, the screen

**Interfaces:**
- Produces: the engine can run with no capture (`api::start` builds the capture only when the mic is wanted; `EngineState` separates mic and speaker streaming); the PC gives fast clock pings to the Speaker owner when there is no Mic owner, and accepts a Speaker open from a phone that owns no Mic; `set_speaker` no longer returns `MicRequired`; the service starts with only `mediaPlayback`; the mic source rule does nothing while no mic streams.

- [ ] **Step 1: Write failing tests:** `speaker_only_session_needs_no_capture`; `speaker_only_gets_fast_pings`; `mic_denied_speaker_still_offered`; `adding_the_mic_later_switches_the_service_types`.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-mobile -p pcphonic-transport` and the JVM tests — expected: failures.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** — expected: pass.
- [ ] **Step 5: `/review-permissions`, `/review-realtime`, `/tests`, commit** `feat: hear the computer on the phone without sending the mic`.

---

### Task 15: 4d — Opus stereo (right after Task 12; spec §3.b ruling, §3.e) — `/review-protocol`, `/review-realtime`

**Files:**
- Create: `crates/dsp/src/opus.rs` (thin safe wrapper used by both apps), `crates/engine/src/decode.rs`
- Modify: `crates/engine/src/{sender.rs,downlink.rs}`, `apps/desktop/src/speaker/{loopback.rs,session.rs}`, `apps/mobile/rust/src/{playback.rs,speaker.rs}`, `SpeakerRouting.kt`, `Cargo.toml` + `deny.toml` if needed

**Interfaces:**
- Consumes: Tasks 2–8 (the `channels` tag, the frame header, the downlink).
- Produces: `OpusEncoder::new(channels: u8) -> Result<Self, CodecError>` (48 kHz, `RESTRICTED_LOWDELAY`, constrained VBR 256 kbit/s, complexity 10) and `encode(&mut self, pcm: &[i16], out: &mut [u8]) -> Result<usize, CodecError>`; `OpusDecoder::new(out_channels: u8)` with `decode(&mut self, packet: &[u8], out: &mut [i16]) -> Result<usize, _>` and `conceal(&mut self, out: &mut [i16])`; `engine::decode::DecodeStep` between the downlink net ring and the playout ring (gaps of 1–5 frames → `conceal`, ≥ 6 → as today), run on the phone's playback control thread, never the output callback. The PC loopback asks for stereo when the phone opened `channels = 2`. Headphones route: `MODE_NORMAL`, `usage(Media)`, `content_type(Music)`, 2 output channels; earpiece/loudspeaker: decoder with 1 output channel. PCM mono stays as the fallback when either side cannot create the codec.

- [ ] **Step 1: Choose the binding** with context7/docs.rs and the registry (record in the commit body): a maintained crate that builds libopus for `x86_64-pc-windows-msvc` and `aarch64-linux-android` through cargo-ndk without extra system tools, BSD licence passing `cargo deny`. If none does both, build libopus with `cc` in our own `-sys` crate. Ask the controller before adding a git dependency.
- [ ] **Step 2: Write failing tests:** `opus_round_trip_snr` (a 1 kHz + 5 kHz stereo tone: decoded SNR ≥ 30 dB after the 120-sample delay); `opus_algorithmic_delay_is_2_5_ms` (chirp cross-correlation: 120 samples ± 1); `packet_under_400_bytes_at_256k`; `conceal_1_to_5_frames_is_not_silence`; `stereo_to_mono_decoder_downmixes`; `codec_init_failure_falls_back_to_pcm_mono`; `encode_decode_alloc_free_after_new`; in `speaker_e2e.rs`: `opus_stereo_total_within_pcm_total_plus_3ms` and `opus_loss_gaps_concealed`; `mic_unchanged_with_opus_speaker`.
- [ ] **Step 3: Run** `cargo nextest run --workspace` — expected: failures.
- [ ] **Step 4: Implement**; the encoder runs on `pcphonic-speaker-send`, the decoder off the output callback.
- [ ] **Step 5: Run** `cargo nextest run --workspace`, `apps/mobile/build-rust.ps1`, `./gradlew :app:testDebugUnitTest :app:assembleDebug` — expected: pass.
- [ ] **Step 6 (user present):** method S on wifi and cable with Opus (p50 within PCM's + 3 ms), the §9.4 battery run with the speaker playing (within 5 % of Task 12's figure), and a stereo check on headphones (left/right test signal).
- [ ] **Step 7: `/review-protocol`, `/review-realtime`, `/tests`, commit** `feat: stereo speaker audio with Opus`.

### Task 16: 4b — several phones listen (after Task 14; spec §4)

**Files:**
- Modify: `crates/transport/src/server.rs` (speaker listeners), `apps/desktop/src/speaker/session.rs`, `apps/mobile/android/...` (warning), strings

**Interfaces:**
- Consumes: Task 14 (speaker-only sessions), Task 5 `SpeakerHandler`/`SpeakerTx`.
- Produces: the server keeps up to 4 listeners (`MAX_SPEAKER_LISTENERS = 4`), each with its `SpeakerTx`; the session runs at most one loopback client per source and sends each encoded datagram to every listener of that source; a fifth open gets `Busy`; per-phone reports and stats. Phone: when it is not the mic phone and plays on the loudspeaker, it shows once the §11 listener sentence.

- [ ] **Step 1: Write failing tests:** `two_phones_same_source_share_one_capture`; `two_sources_run_two_captures`; `fifth_listener_is_busy`; `listener_leaving_keeps_others_playing`; `per_phone_reports_kept_apart`; `mic_phone_unaffected_by_listeners` (mic method A within 0.5 ms with 3 listeners in `speaker_e2e`); Kotlin: `non_mic_listener_on_loudspeaker_warns_once`.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-transport -p pcphonic-desktop` and the JVM tests — expected: failures.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** — expected: pass.
- [ ] **Step 5: `/review-protocol` (state machine only, no wire change), `/review-copy`, `/tests`, commit** `feat: several phones can hear the computer at once`.

**Execution order:** Tasks 1–12 (4a), then 15 (4d), then 13, 14, 16 (4b). 4c is not in this plan.

---

**Not in this plan:** phase 4c (echo removal that keeps the raw source) gets its own spec only if Task 12 step 4 fails or step 7 ranks the raw source first in both rooms; away-from-home audio belongs to the relay phase.
