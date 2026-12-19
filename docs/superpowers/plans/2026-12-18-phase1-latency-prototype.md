# Phase 1 Latency Prototype Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Stream the phone microphone over wifi (plain UDP) into VB-CABLE on the PC and measure per-stage delay, acoustic end-to-end delay and clock drift.

**Architecture:** All audio lives in Rust on both sides. Platform-free logic (wire format, clock drift, jitter buffer + playout, engine pipelines, stats, chirp detection, UDP link) lives in `crates/`; `apps/desktop` is a headless `cpal`/WASAPI binary; `apps/mobile` is a Kotlin + Compose shell whose foreground service owns a Rust `.so` (AAudio via `ndk`, bindings via UniFFI). Real-time threads talk to the rest only through preallocated `rtrb` rings and atomics.

**Tech Stack:** Rust 2024; `rtrb` 0.4, `cpal` 0.18, `ndk` 0.9 (`audio` feature), `uniffi` 0.33, `socket2`, `clap` 4, `proptest` 1, `tracing`; Android: Kotlin, Jetpack Compose, Gradle (Kotlin DSL), JNA (required by UniFFI Kotlin bindings). Check every library API with context7 before using it (CLAUDE.md).

**Spec:** `docs/superpowers/specs/2026-12-18-phase1-latency-prototype-design.md`

## Global Constraints

- Audio: 48 000 Hz, mono, i16 on the wire; frame = 10 ms (480 samples) by default, 20 ms (960) as an option. `MAX_FRAME_SAMPLES = 960`.
- Wire: little-endian; magic `0x50 0x43`; version `1`; kinds 0 hello, 1 reply, 2 audio, 3 ping, 4 pong, 5 stop; UDP port `47800`; `device_name` ≤ 32 bytes UTF-8; unknown kinds/versions ignored and counted, never fatal.
- Discovery: phone broadcasts hello every 500 ms until a reply. Clock sync: PC pings 10/s for the first 5 s, then 2/s.
- Playout: jitter target 2 frames (CLI option); drift correction drops/duplicates one sample every 1 000 output samples while depth error exceeds half a frame.
- Real time: no allocation, lock, `tracing` call, I/O or blocking syscall inside AAudio/WASAPI callbacks; only `rtrb` rings and atomics cross threads.
- Privacy: never log or write IPs, network names or tokens. The phone's `device_name` may be printed on the PC console only.
- Language: code, identifiers, comments, docs, commits, PR text in English. User-facing Android strings: Spanish in `values-es/strings.xml`, English in default `values/strings.xml`; jargon-free.
- Workspace rules: edition 2024, `clippy -D warnings`, no `unwrap()` outside tests, `unsafe` forbidden in `crates/` (allowed only isolated and commented in `apps/`), `thiserror` in libraries, `anyhow` only in binaries.
- Before each commit: `/tests`; plus `/review-realtime` for callback/ring/jitter/send code, `/review-protocol` for `crates/proto`, `/review-security` for `crates/transport`, `/review-permissions` + `/review-copy` for the Android manifest/strings.

## Review Focus

1. A malformed or truncated datagram from any other device on the LAN (wrong magic, short header, `samples` larger than the payload, non-UTF-8 name) → ignored and counted, never a panic. Test in Task 1.
2. The phone app is stopped and started again (new `session_id`) while the PC keeps running → the PC resets sequence tracking and plays the new stream after the normal buffering, without needing a restart. Test in Task 4.
3. Wifi stall: no frames for 300 ms, then the backlog arrives at once → stale frames are dropped as late, depth returns to target within 1 s, delay does not grow. Test in Task 3.
4. Sequence numbers wrapping past `u32::MAX` in a long session → no gap, loss or reorder glitch. Test in Task 3.
5. VB-CABLE missing, or its format not 48 kHz → the PC exits with a clear message naming the fix and a non-zero code, before opening any stream. Test in Task 6.

---

### Task 1: Phase-1 wire format (`crates/proto`)

**Files:**
- Create: `crates/proto/src/wire.rs`
- Modify: `crates/proto/src/lib.rs`, `crates/proto/Cargo.toml` (dev-dep `proptest`), root `Cargo.toml` (`[workspace.dependencies]` proptest)

**Interfaces:**
- Produces:
  - consts `MAGIC: [u8; 2]`, `WIRE_VERSION: u8 = 1`, `DEFAULT_PORT: u16 = 47800`, `MAX_DEVICE_NAME: usize = 32`, `MAX_FRAME_SAMPLES: usize = 960`, `MAX_DATAGRAM: usize = 1500`, `SAMPLE_RATE: u32 = 48_000`
  - `pub struct AudioHeader { pub seq: u32, pub capture_time_us: u64, pub send_time_us: u64, pub sample_rate: u32, pub samples: u16 }`
  - `pub enum Packet<'a> { Hello { session_id: u64, device_name: &'a str }, Reply { session_id: u64 }, Audio { header: AudioHeader, pcm_le: &'a [u8] }, Ping { id: u32, t0: u64 }, Pong { id: u32, t0: u64, t1: u64, t2: u64 }, Stop { session_id: u64 } }`
  - `pub fn decode(buf: &[u8]) -> Result<Packet<'_>, WireError>` (no allocation; `Audio` borrows the PCM bytes)
  - `pub fn encode(packet: &Packet<'_>, out: &mut [u8]) -> Result<usize, WireError>` (no allocation)
  - `pub fn encode_audio(header: &AudioHeader, samples: &[i16], out: &mut [u8]) -> Result<usize, WireError>`
  - `pub fn pcm_samples(pcm_le: &[u8]) -> impl Iterator<Item = i16> + '_`
  - `#[derive(thiserror::Error)] pub enum WireError { BadMagic, UnsupportedVersion(u8), UnknownKind(u8), Truncated, NameTooLong, NotUtf8, BufferTooSmall, TooManySamples }`
  - Audio frames carry `ModuleId::Mic` as the byte after the common header; decode rejects any other module with `UnknownKind`.

- [ ] **Step 1: Write failing tests** in `wire.rs`:
  - `round_trip_every_kind` (encode then decode equals input for each variant).
  - `proptest! audio_round_trip(seq, times, samples in vec(any::<i16>(), 0..=960))` → decoded header equal, `pcm_samples` equal.
  - `rejects_bad_magic`, `rejects_future_version` (`UnsupportedVersion(2)`), `unknown_kind_is_error_not_panic` (`UnknownKind(9)`).
  - Review Focus 1: `truncated_at_every_length_never_panics` (decode every prefix of a valid audio datagram → `Err(Truncated)` for all shorter prefixes), `samples_field_larger_than_payload_is_truncated`, `non_utf8_name_is_rejected` (`NotUtf8`), `proptest! random_bytes_never_panic(bytes in vec(any::<u8>(), 0..1600))`.
  - `name_longer_than_32_bytes_is_rejected` on encode (`NameTooLong`).
  - `ten_ms_frame_fits_one_datagram`: encoded 480-sample frame length < 1200.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-proto` — expected: compile failure (module missing).
- [ ] **Step 3: Implement `wire.rs`** with manual `to_le_bytes`/`from_le_bytes` over slices; layout exactly as spec §5.2 (common header 4 bytes, then kind body). Export from `lib.rs`.
- [ ] **Step 4: Run** `cargo nextest run -p pcphonic-proto` — expected: all pass.
- [ ] **Step 5: Run `/review-protocol` and `/tests`, then commit** `feat(proto): phase-1 wire format for audio, clock sync and discovery`.

### Task 2: Drift estimator (`crates/sync`)

**Files:**
- Create: `crates/sync/src/drift.rs`
- Modify: `crates/sync/src/lib.rs`

**Interfaces:**
- Produces: `pub struct DriftEstimator`; `DriftEstimator::new(window: usize) -> Self`; `push(&mut self, t_us: i64, value_us: i64)`; `ppm(&self) -> Option<f64>` (least-squares slope × 1e6; `None` with < 2 points or zero time span). Used for system-clock drift (offset over time) and audio-clock drift (sample-time minus wall-time over time).

- [ ] **Step 1: Write failing tests:** `none_with_fewer_than_two_points`; `constant_offset_is_zero_ppm` (|ppm| < 0.01); `recovers_50_ppm_with_noise` (600 points over 600 s, offset = 50e-6·t + uniform noise ±200 µs from a fixed-seed LCG → |ppm − 50| < 2); `window_forgets_old_points` (slope change after `window` points is reflected).
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-sync` — expected: fail to compile.
- [ ] **Step 3: Implement** with a `VecDeque` ring of capacity `window` (allocated in `new`, never grown); compute in `f64` relative to the first point to avoid precision loss.
- [ ] **Step 4: Run** the same command — expected: pass.
- [ ] **Step 5: `/tests`, commit** `feat(sync): least-squares clock drift estimator`.

### Task 3: Fixed-capacity jitter buffer and playout with drift correction (`crates/dsp`)

**Files:**
- Modify: `crates/dsp/src/jitter.rs` (replace the `BTreeMap` implementation; keep `seq_lt` and the existing test intents)
- Create: `crates/dsp/src/playout.rs`
- Modify: `crates/dsp/src/lib.rs`, `crates/dsp/Cargo.toml` (dev-dep `proptest`)

**Interfaces:**
- Produces (jitter):
  - `pub struct JitterBuffer`; `JitterBuffer::new(capacity_frames: usize, frame_len: usize, target_frames: usize) -> Self` (allocates `capacity_frames × frame_len` i16 once)
  - `push(&mut self, seq: u32, samples: &[i16]) -> Push` with `pub enum Push { Stored, Late, Duplicate, TooFarAhead }`
  - `pop_into(&mut self, out: &mut [i16]) -> Pop` with `pub enum Pop { Frame, Missing, Buffering }` (`Missing` writes silence)
  - `depth(&self) -> usize` (frames held from `next_seq`), `reset(&mut self)`, `target(&self) -> usize`
- Produces (playout):
  - `pub struct Playout`; `Playout::new(jitter: JitterBuffer, correction_interval: u32) -> Self`
  - `fill(&mut self, out: &mut [i16]) -> FillReport` with `pub struct FillReport { pub frames_played: u32, pub frames_missing: u32, pub samples_dropped: u32, pub samples_duplicated: u32 }`
  - `jitter_mut(&mut self) -> &mut JitterBuffer`
  - Correction rule: depth error in samples = (frames held × frame_len + unread samples of current frame) − target × frame_len; if error > frame_len/2, skip one input sample every `correction_interval` output samples; if error < −frame_len/2, repeat one.

- [ ] **Step 1: Write failing jitter tests:** `waits_until_target`, `reorders`, `missing_frame_is_reported_once`, `late_frame_is_rejected`, `duplicate_is_rejected`, `too_far_ahead_is_rejected` (seq ≥ next + capacity), Review Focus 4 `wraps_around_u32` (seqs `u32::MAX−2 ..= 2` play in order with no `Missing`), `proptest! any_arrival_order_never_panics_or_repeats` (random permutation with drops; every popped `Frame` seq strictly increasing).
- [ ] **Step 2: Write failing playout tests:** `no_error_is_bit_exact` (output == concatenated input after buffering), `excess_depth_drops_one_sample_per_interval` (depth target+1 frame → exactly `n/1000` drops over `n` samples), `deficit_duplicates`, Review Focus 3 `stall_then_burst_recovers` (feed 10 frames/10 ms, then nothing for 300 ms, then the 30 delayed frames at once plus new ones → frames older than `next_seq` reported `Late`, depth within target ± 1 frame within 100 frames of output, `samples_dropped` bounded).
- [ ] **Step 3: Run** `cargo nextest run -p pcphonic-dsp` — expected: failures.
- [ ] **Step 4: Implement** slots as one `Vec<i16>` plus `Vec<Option<u32>>` seq tags indexed by `seq % capacity`; no allocation after `new`.
- [ ] **Step 5: Run** the same command — expected: pass.
- [ ] **Step 6: `/review-realtime` on `jitter.rs` + `playout.rs`, `/tests`, commit** `feat(dsp): allocation-free jitter buffer and playout with sample-level drift correction`.

### Task 4: Engine pipelines, stats and chirp detection (`crates/engine`, new)

**Files:**
- Create: `crates/engine/Cargo.toml` (deps: `pcphonic-proto`, `pcphonic-sync`, `pcphonic-dsp`, `rtrb`, `thiserror`; dev: `proptest`), `crates/engine/src/{lib.rs,frame.rs,sender.rs,receiver.rs,stats.rs,chirp.rs}`, `crates/engine/tests/end_to_end.rs`
- Modify: root `Cargo.toml` (`rtrb = "0.4"` in workspace deps)

**Interfaces:**
- Consumes: Task 1 `encode_audio`, `decode`, `Packet`, `AudioHeader`; Task 2 `DriftEstimator`; Task 3 `JitterBuffer`, `Playout`, `FillReport`; existing `sync::clock::{ClockSync, Sample}`.
- Produces:
  - `frame.rs`: `#[derive(Clone, Copy)] pub struct Frame { pub seq: u32, pub capture_time_us: u64, pub send_time_us: u64, pub arrival_time_us: u64, pub len: u16, pub samples: [i16; MAX_FRAME_SAMPLES] }`
  - `sender.rs`: `pub fn sender(frame_len: usize, ring_frames: usize) -> (CaptureSide, SendSide)`; `CaptureSide::push_samples(&mut self, samples: &[i16], first_sample_time_us: u64)` (callback-safe: accumulates into whole frames, pushes to ring, counts overruns); `SendSide::next_datagram(&mut self, now_us: u64, out: &mut [u8]) -> Option<usize>`; `SendSide::overruns(&self) -> u64`.
  - `receiver.rs`: `pub fn receiver(cfg: ReceiverConfig) -> (NetSide, AudioSide, Arc<Stats>)` with `pub struct ReceiverConfig { pub frame_len: usize, pub target_frames: usize, pub capacity_frames: usize, pub correction_interval: u32 }`; `NetSide::on_datagram(&mut self, buf: &[u8], arrival_us: u64) -> NetEvent` (`pub enum NetEvent { Audio, Hello { session_id: u64 }, Pong, Stop, Ignored }`; pongs feed `ClockSync` and the system-clock `DriftEstimator` inside this call); `NetSide::make_ping(&mut self, now_us: u64, out: &mut [u8]) -> usize`; `NetSide::clock_offset_us(&self) -> Option<(i64, i64)>`; `NetSide::new_session(&mut self, session_id: u64)` (signals the audio side to reset via an atomic generation counter); `AudioSide::fill(&mut self, out: &mut [i16], device_time_us: u64, output_latency_us: u64)` (callback-safe: drains ring into the playout, records stage latencies into `Stats`).
  - `stats.rs`: `pub struct Histogram` (fixed 5 000 atomic buckets of 100 µs, last bucket = overflow) with `record(&self, us: u64)` and `take(&self) -> Percentiles`; `pub struct Percentiles { pub count: u64, pub p50_us: u64, pub p95_us: u64, pub p99_us: u64, pub max_us: u64 }`; `pub struct Stats` with one `Histogram` per stage (`capture_to_send`, `network`, `jitter_wait`, `output`, `total`) and `AtomicU64` counters `received, lost, late, duplicate, silence_frames, samples_dropped, samples_duplicated, ignored, depth_frames`.
  - `chirp.rs`: `pub fn chirp(sample_rate: u32, f0_hz: f32, f1_hz: f32, duration_ms: u32) -> Vec<f32>` (linear sweep, Hann-windowed); `pub fn detect(reference: &[f32], recording: &[f32], threshold: f32) -> Option<usize>` (index of the peak of normalized cross-correlation if ≥ threshold).
- Stage formulas exactly as spec §6.1; phone time → PC time via the `ClockSync` estimate.

- [ ] **Step 1: Write failing unit tests:** `capture_side_builds_whole_frames_from_odd_bursts` (callback chunks of 192 and 480 samples → frames of exactly 480, capture time of each frame = first sample time + offset); `histogram_percentiles` (1..=1000 ms values → p50 ≈ 500 ms ± 0.1, p99 ≈ 990 ms ± 0.1); `chirp_detected_at_known_delay` (chirp 1–8 kHz, 50 ms, placed at sample 12 345 in 2 s of white noise at −10 dB SNR → `detect` = 12 345 ± 1); `no_chirp_no_detection` (noise only, threshold 0.5 → `None`); Review Focus 2 `new_session_resets_and_replays` (stream A seq 100..200, then `new_session`, stream B seq 0..100 → B plays after buffering, no `Late` storm, `lost` not incremented by the jump).
- [ ] **Step 2: Write failing `tests/end_to_end.rs`:** deterministic simulated network (fixed-seed LCG: base delay 4 ms, uniform jitter 0–6 ms, 1 % loss, occasional reorder) between `SendSide` and `NetSide`, fake clocks with phone clock = PC clock + 3 s and audio clock 40 ppm fast; drive 60 s of 10 ms frames; assert: `lost` ≈ 1 % ± 0.5, network p50 within 1 ms of 7 ms once the clock offset is known (pings simulated over the same network), total = sum of stages for each recorded frame (± 100 µs), `samples_dropped` > 0 and depth stays within target ± 1 frame (drift corrected), `silence_frames` ≤ losses.
- [ ] **Step 3: Run** `cargo nextest run -p pcphonic-engine` — expected: fail to compile.
- [ ] **Step 4: Implement** `frame.rs`, `stats.rs`, `chirp.rs`, `sender.rs`, `receiver.rs` (ring of `Frame` via `rtrb::RingBuffer::new(capacity)`; the receiver `AudioSide` owns the `Playout`).
- [ ] **Step 5: Run** the same command — expected: pass. Also `cargo nextest run --workspace`.
- [ ] **Step 6: `/review-realtime` on `sender.rs`, `receiver.rs` (`AudioSide`), `stats.rs`; `/tests`; commit** `feat(engine): sender/receiver pipelines, latency stats and chirp detection`.

### Task 5: UDP link and discovery (`crates/transport`, new)

**Files:**
- Create: `crates/transport/Cargo.toml` (deps `pcphonic-proto`, `socket2`, `thiserror`), `crates/transport/src/{lib.rs,udp.rs,discovery.rs}`

**Interfaces:**
- Consumes: Task 1 `encode`, `decode`, `Packet::{Hello, Reply}`, `DEFAULT_PORT`.
- Produces:
  - `pub struct UdpLink`; `UdpLink::bind(port: u16) -> Result<Self, TransportError>` (port 0 = ephemeral; sets broadcast on; best-effort DSCP 46 via `set_tos(0xB8)`, failure ignored); `send_to(&self, buf: &[u8], to: SocketAddr) -> Result<(), TransportError>`; `recv(&self, buf: &mut [u8], timeout: Duration) -> Result<Option<(usize, SocketAddr)>, TransportError>`; `try_clone(&self) -> Result<Self, TransportError>` (one socket shared by a receive thread and a send thread).
  - `discovery.rs`: `pub fn find_pc(link: &UdpLink, session_id: u64, device_name: &str, port: u16, every: Duration, give_up: Duration) -> Result<Option<SocketAddr>, TransportError>` (broadcast to `255.255.255.255:port` every `every`; returns the source of the first `Reply` matching `session_id`); `pub fn reply_to_hello(link: &UdpLink, from: SocketAddr, session_id: u64) -> Result<(), TransportError>`.
  - `#[derive(thiserror::Error)] pub enum TransportError { Io(#[from] std::io::Error), Wire(#[from] pcphonic_proto::WireError) }`
  - Phase 2 replaces `UdpLink` with QUIC datagrams behind the same method names.

- [ ] **Step 1: Write failing tests (localhost):** `send_and_receive_on_loopback`; `recv_times_out_with_none`; `find_pc_gets_reply` (a thread answers hellos via `reply_to_hello` on an ephemeral port; `find_pc` targets `127.0.0.1` through a test-only target override `find_pc_at(link, target: SocketAddr, ...)` because broadcast is not testable portably); `ignores_reply_with_other_session`.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-transport` — expected: fail.
- [ ] **Step 3: Implement**; `find_pc` delegates to `find_pc_at` with the broadcast address. Never log addresses.
- [ ] **Step 4: Run** — expected: pass.
- [ ] **Step 5: `/review-security` (unencrypted by design in phase 1: confirm it is documented and nothing else is exposed), `/tests`, commit** `feat(transport): UDP link and LAN discovery for phase 1`.

### Task 6: Headless PC binary (`apps/desktop`)

**Files:**
- Create: `apps/desktop/Cargo.toml` (package `pcphonic-desktop`; deps: engine, transport, proto, sync, `cpal = "0.18"`, `clap` (derive), `anyhow`, `tracing`, `tracing-subscriber`, `ctrlc`, `serde`, `serde_json`), `apps/desktop/src/{main.rs,cli.rs,devices.rs,run.rs,clock.rs,report.rs,measure.rs}`
- Modify: root `Cargo.toml` (`members = ["crates/*", "apps/desktop", "apps/mobile/rust"]`), `.gitignore` (`target/measurements/` is already under `target/`), `deny.toml` (only if a new dependency license needs it; name it in the commit), `.claude/skills/dev-desktop/SKILL.md`, `.claude/skills/measure-latency/SKILL.md`

**Interfaces:**
- Consumes: Task 4 `receiver`, `ReceiverConfig`, `Stats`, `Percentiles`, `chirp`, `detect`; Task 5 `UdpLink`, `reply_to_hello`; Task 2 `DriftEstimator`.
- Produces (CLI): `pcphonic-desktop run [--target-frames 2] [--frame-ms 10] [--out-dir target/measurements]`; `pcphonic-desktop measure acoustic [--runs 20]`; `pcphonic-desktop measure cable [--runs 20]`.
- Produces (pure, testable): `devices.rs`: `pub fn pick<'a>(names: &'a [String], needle: &str) -> Option<&'a str>` (case-insensitive substring); `pub fn check_rate(device: &str, rate: u32) -> Result<(), SetupError>` where `SetupError` displays a one-paragraph fix ("Open Sound settings → More sound settings → CABLE Input → Properties → Advanced → 48000 Hz"); `report.rs`: `pub fn line(p: &Snapshot) -> String`, `pub fn csv_row(p: &Snapshot) -> String`, `pub struct Snapshot` (per-stage `Percentiles`, counters, drift ppm ×3, clock round trip).

- [ ] **Step 1: Write failing tests:** Review Focus 5 `missing_cable_is_a_setup_error` and `cable_at_44100_is_a_setup_error_naming_48000`; `pick_matches_case_insensitive`; `csv_row_has_header_column_count`.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-desktop` — expected: fail.
- [ ] **Step 3: Implement**:
  - `run.rs`: check devices first (exit code 2 with the `SetupError` text); threads: net (blocking `recv` with 100 ms timeout → `NetSide::on_datagram`; on `Hello` → `new_session` + `reply_to_hello`), clock (pings 10/s for 5 s then 2/s via `make_ping`), stats (1 s: `report::line` to stdout, CSV row to file, drift estimators fed); output: `cpal` WASAPI stream on "CABLE Input", smallest supported fixed buffer, mix-format channels/sample type adapted in the callback, `AudioSide::fill` with device time and output latency from the callback timestamp (`playback − callback`). Raise the callback thread to MMCSS "Pro Audio": use `cpal`'s `realtime` feature if 0.18 provides it (check with context7), otherwise an isolated, commented `unsafe` call to `AvSetMmThreadCharacteristicsW` via the `windows` crate on the first callback, outside `crates/`.
  - Ctrl+C: stop streams, print summary, write `<out-dir>/<UTC timestamp>.csv` and `.json`.
  - `measure.rs`: acoustic (default output + input on "CABLE Output"; play `chirp(48000, 1000., 8000., 50)` every 1.5 s, timestamps from cpal callback info, `detect` threshold 0.3, report raw and minus reported speaker latency, median/p95 over `--runs`); cable (output "CABLE Input" → input "CABLE Output").
- [ ] **Step 4: Run** `cargo nextest run -p pcphonic-desktop` and `cargo build -p pcphonic-desktop --release` — expected: pass/build.
- [ ] **Step 5: Manual check without the phone:** `cargo run -p pcphonic-desktop --release -- run` with VB-CABLE missing → exit 2 with the fix text; with VB-CABLE installed → "waiting for phone" line each second. `measure cable --runs 5` prints a median.
- [ ] **Step 6: Update skills:** `dev-desktop` (phase 1: headless binary, how to run), `measure-latency` (phase-1 methods A/B and cable test, output paths). `/review-realtime` on the callback code, `/tests`, commit `feat(desktop): headless receiver into VB-CABLE with per-stage and acoustic measurement`.

### Task 7: Phone Rust engine (`apps/mobile/rust`)

**Files:**
- Create: `apps/mobile/rust/Cargo.toml` (package `pcphonic-mobile`, `crate-type = ["cdylib", "lib"]`; deps engine, transport, proto, `uniffi` 0.33, `thiserror`, `tracing`; `[target.'cfg(target_os = "android")'.dependencies] ndk = { version = "0.9", features = ["audio"] }`, `android_logger`), `apps/mobile/rust/src/{lib.rs,api.rs,capture.rs,session.rs}`, `apps/mobile/rust/uniffi-bindgen.rs` (bin), `apps/mobile/build-rust.ps1`
- Modify: `deny.toml` (add `MPL-2.0` to the allow list — UniFFI's license; mention it in the commit body)

**Interfaces:**
- Consumes: Task 4 `sender`, `CaptureSide`, `SendSide`; Task 5 `UdpLink`, `find_pc`; Task 1 `Packet::{Ping, Pong, Stop}`.
- Produces (UniFFI, called from Kotlin):
  - `#[derive(uniffi::Enum)] pub enum InputPreset { VoiceCommunication, Unprocessed }`
  - `#[derive(uniffi::Record)] pub struct EngineConfig { pub input_preset: InputPreset, pub frame_ms: u8, pub device_name: String }`
  - `#[derive(uniffi::Enum)] pub enum EngineState { Stopped, Searching, Streaming, Failed }`
  - `#[derive(uniffi::Record)] pub struct EngineStats { pub state: EngineState, pub frames_sent: u64, pub overruns: u64, pub exclusive_granted: bool, pub burst_frames: u32, pub timestamp_fallbacks: u64 }`
  - `#[uniffi::export] fn start(config: EngineConfig) -> Result<(), EngineError>`, `fn stop()`, `fn stats() -> EngineStats`
  - `#[derive(uniffi::Error, thiserror::Error)] pub enum EngineError { AlreadyRunning, InvalidConfig, Audio(String), Network(String) }`

- [ ] **Step 1: Write failing host tests** (logic compiled on all targets; AAudio code under `cfg(target_os = "android")`): `rejects_frame_ms_other_than_10_or_20`; `long_name_is_truncated_to_32_bytes_on_char_boundary` (names are truncated, not rejected); `start_twice_is_already_running` (with a host stub capture source); `session_answers_ping_with_pong` (the session loop, given a `Ping` datagram on loopback, sends a `Pong` with `t1`,`t2` from the phone monotonic clock).
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-mobile` — expected: fail.
- [ ] **Step 3: Implement:**
  - `session.rs`: thread that runs `find_pc` (500 ms / never give up until `stop`), then loops: drain `SendSide` → `send_to`; `recv` with 5 ms timeout for pings/stop; on `stop()` sends `Stop`.
  - `capture.rs` (android only): AAudio input via `ndk::audio::AudioStreamBuilder` — 48 kHz, mono, i16, `PerformanceMode::LowLatency`, `SharingMode::Exclusive` requested (report granted mode), input preset from config; data callback → `CaptureSide::push_samples` with the capture time from `AudioStream::timestamp(Clockid::Monotonic)` mapped to the first frame of the burst (fallback: callback time minus burst duration, counted in `timestamp_fallbacks`). No logging in the callback.
  - `api.rs`: global engine in a `std::sync::Mutex<Option<Engine>>` touched only by `start`/`stop`/`stats` (never by the callback).
  - `build-rust.ps1`: `cargo ndk -t arm64-v8a -o ../android/app/src/main/jniLibs build -p pcphonic-mobile --release`, then `cargo run -p pcphonic-mobile --bin uniffi-bindgen -- generate --library <built .so> --language kotlin --out-dir ../android/app/build/generated/uniffi`.
- [ ] **Step 4: Run** `cargo nextest run -p pcphonic-mobile` (host) and `cargo ndk -t arm64-v8a build -p pcphonic-mobile` — expected: pass/build (the second needs the NDK; if the SDK wizard is still not done, stop and tell the user).
- [ ] **Step 5: `/review-realtime` on `capture.rs` and the send loop, `/tests`, commit** `feat(mobile): Rust capture engine with AAudio and UniFFI API`.

### Task 8: Android shell (`apps/mobile/android`) and documentation

**Files:**
- Create: `apps/mobile/android/{settings.gradle.kts,build.gradle.kts,gradle.properties,gradle/libs.versions.toml,gradlew,gradlew.bat,gradle/wrapper/*}`, `apps/mobile/android/app/build.gradle.kts`, `app/src/main/AndroidManifest.xml`, `app/src/main/java/app/pcphonic/{MainActivity.kt,MicService.kt,Engine.kt}`, `app/src/main/res/values/strings.xml`, `app/src/main/res/values-es/strings.xml`
- Modify: `.gitignore` (`apps/mobile/android/**/build/`, `.gradle/`, `local.properties`, `jniLibs/`), `docs/DESIGN.md` §9 + §13, `CLAUDE.md` (Structure, Android stack, where Android strings live), `.claude/skills/dev-android/SKILL.md`, `.claude/skills/review-permissions/SKILL.md`

**Interfaces:**
- Consumes: Task 7 UniFFI Kotlin API (`uniffi.pcphonic_mobile.start/stop/stats`, `EngineConfig`, `InputPreset`, `EngineState`).
- Produces: application id `app.pcphonic`; `minSdk 29` (needed for `WIFI_MODE_FULL_LOW_LATENCY`), `compileSdk`/`targetSdk` = latest stable (check); Gradle task `buildRust` (Exec of `../build-rust.ps1`) that `preBuild` depends on; generated UniFFI dir added as a source dir; dependency `net.java.dev.jna:jna:<latest>@aar`.
- Permissions: `RECORD_AUDIO`, `INTERNET`, `ACCESS_WIFI_STATE`, `WAKE_LOCK`, `FOREGROUND_SERVICE`, `FOREGROUND_SERVICE_MICROPHONE`, `POST_NOTIFICATIONS`; the local-network permission only if the target SDK requires it (check current docs).
- Strings (es / en): `start` "Empezar" / "Start"; `stop` "Parar" / "Stop"; `mic_reason` "Para enviar tu voz al ordenador." / "To send your voice to the computer."; `notif_reason` "Para que puedas ver y parar la conexión desde la barra de arriba." / "So you can see and stop the connection from the top bar."; `searching` "Buscando tu ordenador…" / "Looking for your computer…"; `connected` "Conectado al ordenador" / "Connected to the computer"; `mic_denied` "Sin permiso del micrófono no podemos enviar tu voz." / "Without microphone access we can't send your voice."; `local_network_reason` "Para encontrar tu ordenador en tu wifi." / "To find your computer on your wifi."; `notif_title` "Enviando tu voz al ordenador" / "Sending your voice to the computer".

- [ ] **Step 1: Bootstrap Gradle:** generate the wrapper with Android Studio's bundled Gradle (or the Gradle that `C:\Program Files\Android\Android Studio` ships); if none is usable, stop and ask the user to create an empty "Empty Activity (Compose)" project at `apps/mobile/android` from Android Studio. Versions from context7/current docs.
- [ ] **Step 2: Implement `MicService.kt`:** foreground service type `microphone`, notification channel + `notif_title` + Stop action; on start acquire `WifiLock(WIFI_MODE_FULL_LOW_LATENCY)` then `start(EngineConfig(...))` with `device_name = Build.MODEL`; on stop `stop()`, release lock, `stopSelf()`.
- [ ] **Step 3: Implement `MainActivity.kt`:** Compose screen: one big Start/Stop button, one status line (poll `stats()` every 250 ms while resumed). Start flow: if `RECORD_AUDIO` missing → show `mic_reason` → request → denied shows `mic_denied` with a retry; on Android 13+ request notifications on the first session with `notif_reason` first (denial does not block). Developer menu (long-press on the status line): input preset toggle, 10/20 ms, numbers from `stats()`.
- [ ] **Step 4: Build:** `./gradlew assembleDebug` from `apps/mobile/android` — expected: BUILD SUCCESSFUL, APK under `app/build/outputs/apk/debug/`.
- [ ] **Step 5: Docs:** DESIGN §9 (Android: Kotlin + Compose + Rust `.so`, `crates/engine`), §13 (video decoded with NDK `AMediaCodec` from Rust into a `SurfaceView`); CLAUDE.md structure/stack/strings location; `dev-android` (USB install via `./gradlew installDebug`, `adb logcat -s pcphonic:V`); `review-permissions` (Kotlin activity/service, manifest path).
- [ ] **Step 6: `/review-permissions`, `/review-copy`, `/tests`, commit** `feat(mobile): Kotlin + Compose shell with foreground mic service`.

### Task 9: Measure on real hardware, report, pull request

**Files:**
- Create: `docs/measurements/2026-12-phase1.md`, `docs/measurements/2026-12-18-phase1/*.{csv,json}` (raw files)

- [ ] **Step 1: Preconditions (user):** VB-CABLE installed and both endpoints at 48 kHz; phone with USB debugging (developer phone); PC and phone on the same 5 GHz wifi.
- [ ] **Step 2: Install and run:** `/dev-android` and `/dev-desktop`; confirm audio arrives in "CABLE Output" (Windows "Listen to this device" or Discord's mic test).
- [ ] **Step 3: Protocol (spec §6.5):** method A 5 min per combination (10/20 ms × VoiceCommunication/Unprocessed, same room); method B 20 runs and cable test 20 runs; two rooms away repeat best combination; one 30-min run with the screen off.
- [ ] **Step 4: Write the report:** table of headline number vs 55 ms, per-stage p50/p95/p99, VB-CABLE delay, loss, drift ×3 in ppm, pass/fail per spec §6.4, best input preset, observations; failed numbers with their cause.
- [ ] **Step 5: `/tests`, commit** `docs: phase 1 latency measurements`.
- [ ] **Step 6: Push and PR:** the remote `main` still has the old history; the PR needs the rewritten `main` pushed first (force push, only with the user's explicit OK), then push `feat/phase1-latency-prototype` and open the PR (English title/body, summary of numbers).
