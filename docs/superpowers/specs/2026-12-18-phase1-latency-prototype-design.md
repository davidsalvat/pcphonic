# Phase 1 — latency prototype: design

Date: 2026-12-18. Status: draft for approval. Scope: phase 1 of `docs/DESIGN.md` §11.

## 1. Intent

Prove, with real numbers, that the voice path fits the budget (~55 ms one way over wifi) **before** investing in
phase 2 (QR, QUIC, encryption). The prototype streams the phone microphone (Xiaomi 14T Pro, HyperOS) over wifi to a
Windows 11 PC, which writes it into VB-CABLE so Discord can use it as a microphone, and it measures:

- the real end-to-end delay, both broken down per stage and acoustically end to end;
- the clock drift between the phone and the PC (system clocks and audio clocks).

It is a developer tool. It is the base the product grows from, so the crates it adds (`crates/transport`,
the shared engine code) must already follow the project rules; the apps are deliberately thin shells.

## 2. Goals, non-goals, anti-goals

**Goals**
- Phone captures 48 kHz mono via AAudio (low-latency performance mode, exclusive sharing when granted) and sends
  10 ms frames of raw PCM over UDP on the local network.
- PC receives, reorders/conceals with a jitter buffer, and plays into the "CABLE Input" device; Discord picks
  "CABLE Output" as its microphone.
- Clock synchronization over the same link (`crates/sync::ClockSync`), continuously.
- Measurement method A (per-stage timestamps), always on, and method B (acoustic test), on demand.
- Drift reported in ppm, three ways (§6.3).
- A 30-minute session must not drift into growing delay or repeated dropouts.
- Phone finds the PC on its own: no typing of IPs (§5.3).

**Non-goals (later phases)**
- Encryption, QR pairing, QUIC, mDNS, reconnection logic beyond "start again" (phase 2).
- Opus, FEC, packet duplication, DSP chain, adaptive resampling with `rubato` (phase 3).
- Speaker module, echo cancellation (phase 4).
- Product UI, i18n beyond the few phone strings, Tauri shell on the PC, installer (phase 5).

**Anti-goals** (failure even if it "works")
- Allocation, locks, logging or I/O on an audio callback thread.
- Audio crossing the Kotlin ↔ Rust boundary.
- Measurements that cannot be reproduced or compared later (every run leaves a file).
- Shortcuts that force rewriting `crates/` in phase 2: the UDP link sits behind the same shape QUIC will fill.

## 3. Decisions already taken (with the user)

| Topic | Decision | Why |
|---|---|---|
| Measuring | Both A (timestamps per stage) and B (acoustic) | A is free and continuous; B is the only honest end-to-end number |
| Transport in phase 1 | Plain UDP, no encryption | QUIC always encrypts; plain UDP is also the baseline to compare QUIC datagrams against in phase 2 (`DESIGN.md` §12) |
| Android shell | **Kotlin + Jetpack Compose** + a Rust `.so`, not Tauri | Mic capture with the screen off needs a foreground service that owns the engine; most Android-only work (service, permissions, Wifi lock, scanner, tiles) is Kotlin anyway; lower startup and memory. UI rendering speed is not the reason |
| Audio location | Entirely in Rust on both sides; Kotlin ↔ Rust carries only commands and low-rate state | AAudio's low-latency (MMAP) path is a C API; avoids any per-frame boundary crossing |
| PC app in phase 1 | Headless Rust binary (`apps/desktop`), no Tauri yet | Phase 1 is about measuring; Tauri wraps the same engine later |
| Future video | Decode with NDK `AMediaCodec` from Rust straight into a `SurfaceView` surface handed over once by Kotlin | Zero copies; Compose does not sit in the video path. Not built now, only kept possible |

## 4. Approaches considered

1. **Tauri 2 on both sides with a Kotlin plugin** (original §9). Rejected for Android: lifecycle tied to the
   activity/webview, three layers (Svelte, Tauri JSON bridge, Kotlin) plus Rust, extra startup and memory.
2. **Pure Rust on Android (GameActivity + wgpu/Vulkan).** Rejected: the hot path never touches the GPU, a render loop
   costs battery, GameActivity still cannot own a foreground service, Play Services scanner/tiles/permissions are
   Java APIs, and a custom toolkit loses accessibility and system font scaling.
3. **Kotlin + Compose shell, Rust engine owned by a foreground service** (chosen).

## 5. Architecture

```
Phone (Kotlin + Compose)                          PC (Rust, headless)
┌──────────────────────────────┐                  ┌──────────────────────────────────────┐
│ MainActivity: Start/Stop,     │                  │ pcphonic-desktop                     │
│ status line, mic permission  │                  │  net thread: UDP recv → SPSC ring    │
│ MicService (foreground, mic) │                  │  clock-sync thread (ping/pong)       │
│  WifiLock LOW_LATENCY        │                  │  WASAPI output callback ("CABLE      │
│  ↓ UniFFI (start/stop/stats) │                  │   Input"): ring → jitter buffer →    │
│ Rust engine (.so)            │   UDP (LAN)      │   samples; stats counters (atomics)  │
│  AAudio callback → SPSC ring ├─────────────────►│  stats thread: per-second report,    │
│  send thread: ring → UDP     │◄─────────────────┤   CSV, final summary                 │
│  clock-sync responder        │  clock sync      │  `measure` subcommands (method B,    │
└──────────────────────────────┘                  │   VB-CABLE loopback)                 │
                                                  └──────────────────────────────────────┘
```

### 5.1 Crates and apps

| Path | Content | Notes |
|---|---|---|
| `crates/proto` | Phase-1 wire format: packet header, audio frame, clock-sync ping/pong, discovery hello/reply. Encode/decode, no I/O | Triggers `/review-protocol`. Versioned header so phase 2 can coexist or reject cleanly |
| `crates/transport` (new) | UDP link: bind, send/recv datagrams, discovery (phone broadcast → PC unicast reply). `std::net`, blocking sockets on dedicated threads, no async runtime | API shaped as "send datagram on module X / receive datagram" so QUIC datagrams replace it in phase 2 |
| `crates/sync` | Existing `ClockSync` + new drift estimator (least-squares slope over time, in ppm) | Pure, testable |
| `crates/dsp` | Jitter buffer reworked to **fixed capacity, preallocated** (slot array indexed by `seq % N`), usable on the output callback; frame drop/duplicate for drift in phase 1 | Current version uses `BTreeMap`, which allocates on insert: not allowed on a real-time thread |
| `crates/engine` (new) | Platform-independent engine pieces shared by both apps: sender and receiver pipelines over a lock-free SPSC ring (`rtrb`), stats (atomic counters + percentiles computed off the real-time thread), acoustic-test signal generation and detection (cross-correlation) | Everything testable lives here (CLAUDE.md rule) |
| `apps/desktop` | Headless binary: audio I/O via `cpal` (WASAPI) with the `realtime` feature (MMCSS), CLI (`run`, `measure acoustic`, `measure cable`), CSV output | `anyhow` allowed (binary) |
| `apps/mobile/android` | Gradle project: Kotlin, Compose, one activity, one foreground service | Jargon-free strings: Spanish in `values-es/strings.xml` (the primary locale), English in the default `values/strings.xml` so other locales never crash. Code, comments and commits in English |
| `apps/mobile/rust` | `cdylib` with the phone engine: AAudio via the `ndk` crate's `audio` module (direct control of performance mode, sharing mode and input preset), UniFFI bindings | Built with `cargo-ndk` for `arm64-v8a` only in phase 1 |

### 5.2 Wire format (phase 1)

All little-endian. Every datagram starts with a common header:

| Field | Size | Meaning |
|---|---|---|
| magic | 2 | `"PC"` (0x50 0x43) — reject anything else silently |
| version | 1 | `1` (phase-1 format) |
| kind | 1 | 0 = discovery hello, 1 = discovery reply, 2 = audio frame, 3 = clock ping, 4 = clock pong, 5 = stop |

Audio frame (kind 2): `module: u8` (= `ModuleId::Mic`), `seq: u32`, `capture_time_us: u64` (phone monotonic clock,
time of the first sample at the microphone as reported by AAudio's timestamp), `send_time_us: u64`,
`sample_rate: u32`, `samples: u16`, then `samples` × `i16` PCM mono. 10 ms at 48 kHz = 480 samples = 960 bytes of
payload, well under one wifi MTU.

> Implementation note: phase 1 uses 10 ms frames only; 20 ms frames are deferred to Opus in phase 3.

Clock ping/pong (kinds 3/4): `id: u32`, `t0`, `t1`, `t2` (`u64` µs) — exactly `crates/sync::clock::Sample`.
The PC initiates 10 pings/s for the first 5 s, then 2/s.

Discovery: the phone broadcasts `hello` (with a random `session_id: u64` and its `device_name` limited to 32 bytes)
to UDP port **47800** on the local broadcast address every 500 ms until it gets a `reply` from a PC, then sends audio
to the replying address. The PC listens on 47800 for both discovery and audio. The phone uses the source address of
the reply; nobody types or logs an IP.

Unknown kinds and versions are ignored (counted, not fatal).

### 5.3 Phone side

- **Start**: tapping "Empezar" → if the mic permission is missing, a one-line explanation
  ("Para enviar tu voz al ordenador.") then the system dialog. Denied → the screen says so and offers to try again.
- Then the activity starts `MicService` (foreground, type `microphone`, notification with a Stop action), which:
  acquires `WifiManager.WifiLock` in `WIFI_MODE_FULL_LOW_LATENCY`, then calls the Rust engine `start(config)`.
- `config`: input preset (`VoiceCommunication` or `Unprocessed`, switchable in a developer menu — risk in
  `DESIGN.md` §12), frame size (10 or 20 ms).
  *Implementation note: phase 1 uses 10 ms only; 20 ms is deferred to Opus in phase 3.*
- Rust engine: AAudio input stream, 48 kHz mono i16, `PerformanceMode::LowLatency`, requested `SharingMode::Exclusive`
  (falls back to shared; the granted mode is reported). Callback copies samples into preallocated frames in an SPSC
  ring together with the capture timestamp, nothing else. A send thread drains the ring, stamps `send_time_us` and
  sends. A small thread answers clock pings.
- Kotlin polls `stats()` 4 times per second while the screen is on to show one status line
  (e.g. "Conectado al ordenador" / "Buscando tu ordenador…"); numbers only in the developer menu.
- **Stop**: notification action or button → `stop()`, release Wifi lock, end service.
- Local network permission (newer Android versions; check the exact version and target SDK with current docs):
  if required, request it right before discovery with
  "Para encontrar tu ordenador en tu wifi." — checked by `/review-permissions`.

### 5.4 PC side

- `pcphonic-desktop run`: binds UDP 47800, answers discovery, runs clock sync, plays into the output device whose name
  contains "CABLE Input" (fails with a clear message if VB-CABLE is missing).
- Network thread: decode → push into SPSC ring (preallocated frames). Never touches audio.
- Output callback (WASAPI shared mode, smallest buffer the device accepts, MMCSS via `cpal`'s `realtime` feature):
  drains the ring into the fixed-capacity jitter buffer, pops frames, writes samples; on a missing frame writes
  silence (phase 1 has no PLC) and counts it. Target depth starts at 2 frames (20 ms) and is a CLI option.
- **Device format** (builder's call, recorded here): the engine works at 48 kHz. At startup the PC checks the mix
  format of "CABLE Input" and "CABLE Output"; if either is not 48 kHz it stops with a clear message explaining how to
  set 48 kHz in Windows sound settings. No sample-rate conversion in phase 1: it would add delay and distort the
  numbers being measured. Channel count and sample type are adapted in the callback (mono i16 → the device's
  channels, i16 → f32), which costs nothing.
- **Drift handling in phase 1** (builder's call): sample-level, not frame-level. While the jitter-buffer depth stays
  above target by more than half a frame, drop one sample every 1 000 output samples; below target, duplicate one.
  That corrects up to ±1 000 ppm and is practically inaudible, unlike dropping or repeating a whole 10 ms frame.
  Count corrected samples. (Proper adaptive resampling with `rubato` remains phase 3.)
- Stats thread: once per second prints one line and appends a CSV row (§6). Ctrl+C prints the summary and writes
  `target/measurements/<timestamp>.csv` + `.json`.

> Implementation note (device testing): on home 5 GHz wifi the phone's frames often arrive in clumps every
> ~100 ms (nothing lost) for stretches of 5–30 s. With a fixed 2-frame target the buffer underran during each gap
> and shed the clump's excess right after, so the audio cut constantly. The target is now adaptive (`crates/dsp`
> `spread.rs` + `playout.rs`): every frame's lateness (arrival time on the PC clock minus its sequence slot) feeds a
> 3 s window of 250 ms blocks, and the target becomes `clamp(round(spread / frame) + 1, base, 14)` (the base, the CLI
> `--target-frames`, already absorbs `base − 1` frames of spread, so a regular stream never leaves it). A raised
> target adds no delay by itself: the underrun wait adds what the late frames needed, and shedding is suspended
> while the target is raised. When the spread leaves the window the target falls back and the excess is drained by
> dropping one sample every 100 (playback 1 % fast, ~10 ms of delay removed per second, no silence). Simulated
> 100 ms clumps play without cuts at target 10 (~+30 ms mean depth); the delay returns to base within ~9 s of calm.
> The per-second line, CSV (`target_frames`, last column) and JSON summary (`target_frames_mean`,
> `target_frames_max`, `target_raised_seconds`) report it.
>
> Correction after the next device run: "a raised target adds no delay by itself" was wrong. The 1/1000 repeat
> path steered the *mean* depth to the peak-sized target and kept about half a clump (~60–70 ms) of needless delay,
> climbing at 1 ms/s. While adapting, corrections now steer the buffer's *trough* (lowest depth over the last
> 500 ms): repeat only while less than 1 frame is in hand before a clump; drain while the trough is above 2 frames
> and the peak above target + 1. The target remains the start depth and shedding limit. The drain is now 2 % (one
> sample per 50, 20 ms/s), and frames quieter than −40 dBFS are skipped whole while the excess exceeds 2 frames.
> Simulated device-like clumps (11 frames every 100–110 ms, 300 s): no silence, trough ≤ 1 frame, flat mean depth.
> Quiet-frame skipping was then made speaker-relative: a frame is skipped only inside a pause (the frame just
> played, it and the next are all quiet), where quiet means ≥ 25 dB under a 5 s peak-hold of the speech level or
> under −55 dBFS, so a weak microphone's voice (e.g. peaks at −45 dBFS) is never cut.

### 5.5 Logs and privacy

`tracing` everywhere off the real-time threads. No IPs, network names or device identifiers in logs or files; the
phone's `device_name` is shown on the PC console only.

## 6. Measurement

### 6.1 Method A — per-stage timestamps (always on)

For every frame the PC computes, using the current `ClockSync` offset to map phone time to PC time:

| Stage | Formula |
|---|---|
| Phone capture → send | `send_time − capture_time` (phone clock only) |
| Network one way | `arrival_time − (send_time + offset)` |
| Jitter-buffer wait | `playout_time − arrival_time` |
| Output to device | latency reported by the WASAPI stream (buffer + device) at playout |
| **Total measured** | sum of the above (= `device_time − capture_time` in PC time) |

Reported per second and for the whole session as p50 / p95 / p99 / max, plus loss %, late frames, silence frames,
drops/repeats, buffer depth, clock-sync round trip (error bound). VB-CABLE's own internal delay is **not** visible
here; method B and the cable test cover it.

### 6.2 Method B — acoustic test (on demand)

`pcphonic-desktop measure acoustic --runs 20`, with the phone streaming and placed next to the PC speaker:

1. Open the default output (PC speakers) and an input stream on "CABLE Output".
2. Play a short linear chirp (e.g. 1–8 kHz, 50 ms) every 1.5 s at the instant `t_play` (WASAPI device timestamp).
3. Detect its arrival in the "CABLE Output" recording by normalized cross-correlation; `t_arrive` from the input
   stream timestamp.
4. Total = `t_arrive − t_play`. This includes speaker output latency and air (~1 ms per 34 cm); report it
   raw and with the speaker's reported output latency subtracted, labelled as an estimate.

`pcphonic-desktop measure cable --runs 20`: play the chirp into "CABLE Input", record "CABLE Output" → VB-CABLE's own
delay, alone.

Results are written to `docs/measurements/<date>-<branch>.json` by the `/measure-latency` skill (which this work
updates: the old text assumed the phase-4 setup with the phone speaker).

### 6.3 Drift

1. **System clocks**: least-squares slope of the `ClockSync` offset over time → ppm.
2. **Phone audio clock vs PC clock**: received sample count vs PC elapsed time → ppm.
3. **Phone audio clock vs VB-CABLE clock** (what actually empties/fills the buffer): trend of jitter-buffer depth and
   the drop/repeat counters → ppm.

### 6.4 What counts as a pass (builder's call)

- **Headline number vs the ~55 ms budget**: method B, median over 20 runs, with the speaker's reported output latency
  subtracted (the delay a listener in Discord would experience from the voice, minus Discord's own part).
  Also reported: method B raw, method A p50/p95/p99, and the VB-CABLE delay from the cable test.
- **30-minute run passes** if: method A p95 at minute 30 is within 5 ms of minute 1 (no growing delay), loss below
  1 %, and no more than one silence frame per minute on average. Sample-level drift corrections are counted but do
  not count as dropouts.
- A failed number does not stop the work: it is recorded with its cause and discussed with the user before phase 2.

### 6.5 Test protocol for the report

Same room as the router, 5 GHz; then two rooms away. 10 ms and 20 ms frames. `VoiceCommunication` and `Unprocessed`.
One 30-minute run with the screen off. Recorded in `docs/measurements/2026-12-phase1.md` with the raw files.

> Implementation note: phase 1 uses 10 ms frames only; the 20 ms runs are deferred to Opus in phase 3.

## 7. Real-time rules applied

- No allocation, lock, log or syscall other than the audio API itself inside AAudio/WASAPI callbacks; all frames
  preallocated; SPSC rings via `rtrb`; counters as atomics; percentiles computed on the stats thread from a
  lock-free histogram.
- `/review-realtime` before each commit that touches these paths.

## 8. Testing

TDD in `crates/`:
- `proto`: encode/decode round trips (property tests with `proptest`), rejection of bad magic/version/length, unknown
  kinds ignored.
- `sync`: drift estimator against synthetic offsets with known ppm and noise.
- `dsp`: fixed-capacity jitter buffer — reorder, loss, late frames, wrap-around, drop/repeat policy; property test
  "any arrival order never panics and never returns a frame twice".
- `engine`: sender → simulated network (delay, jitter, loss, reorder, deterministic seed) → receiver, with a fake
  clock; checks the stage measurements add up; chirp detection on synthetic signals with noise and known delay.
- `transport`: send/receive and discovery on `127.0.0.1`.
- Apps: built and run by hand on the phone and the PC (`/dev-android`, `/dev-desktop`); Kotlin side kept thin enough
  not to need unit tests in phase 1.

## 9. Prerequisites outside the code

- **VB-CABLE is not installed on this PC** (no "CABLE Input/Output" endpoints). The user installs it from
  vb-audio.com (driver install needs their approval in Windows).
- **Android SDK/NDK**: Android Studio's first-run wizard must be completed; then NDK + `ANDROID_HOME`/`NDK_HOME`.
- The phone must allow the developer to install over USB (developer phone only, never a user's).
- Windows will ask once to allow `pcphonic-desktop` through the firewall on first run (developer machine only;
  the product's installer rule is phase 5).

## 10. Documentation changes in this work

- `docs/DESIGN.md` §9: Android shell is Kotlin + Compose + Rust `.so` (not Tauri); new `crates/engine`; §13 note on
  video decoding to a `SurfaceView` from Rust.
- `CLAUDE.md`: structure and the Android stack.
- Skills: `dev-android` (Gradle + cargo-ndk instead of `cargo tauri android dev`), `measure-latency` (phase-1 method),
  `review-permissions` (Kotlin activity/service instead of a Tauri plugin), `dev-desktop` (headless binary in phase 1).

## 11. Left to the builder

Exact crate versions (checked with context7), module/file layout inside each crate, CLI flag names, the chirp
parameters within the stated range, the percentile histogram implementation, Gradle/AGP versions, and the Compose
screen layout (one button + one status line).
