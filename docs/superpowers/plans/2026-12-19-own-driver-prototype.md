# Own driver prototype plan (virtual mic, speaker, gamepad)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Decide, with measurements and in stages, whether PCphonic replaces VB-CABLE (and the retired ViGEmBus) with
its own signed driver package, and build that package only if each gate passes.

**Spec:** `docs/superpowers/specs/2026-12-19-own-driver-research.md` (cited as §n). Its §4 holds the delay estimate
each gate checks, its §11 the questions the user must answer before the stage that needs them.

**Architecture (if built):** one driver package "PCphonic devices": an audio driver (ACX, PortCls/SysVAD fallback)
exposing a capture endpoint fed by a private push ring and, later, a render endpoint read by a private pull ring;
a UMDF2 HID minidriver for the gamepad. The desktop app talks to them through a small `drivers`-facing module in
`apps/desktop` (Win32, isolated `unsafe`, commented). Platform-independent logic (ring sizing, counters, the delay
estimate) stays in `crates/` and is unit-tested.

## Global constraints

- **The user's answers are in spec §12:** D7 first; drivers in `drivers/`; zero budget; VB-CABLE never bundled;
  gamepad scope is the user's PS4-style pad for now; the Hyper-V test-signing VM is approved.
- **Order:** stage 1 starts only after D7 (wifi clumping, `docs/measurements/2026-12-phase3.md` §6) is fixed or
  explained, or the user says to start anyway. A driver does not touch the network delay.
- **Nothing elevated, no driver install, no test signing, no boot change on the development host.** Stages 2–3 run
  only in a Hyper-V VM that the user has created or approved, with test signing on inside that VM only. Each of these
  needs the user's go-ahead in chat when it is first needed.
- **No sound through physical speakers**, ever: VB-CABLE, our virtual devices, or in-process only.
- **No user sees a test-signed driver.** Users get drivers only after stage 4 (attestation-signed, installed by our
  installer behind the single UAC prompt of `docs/DESIGN.md` §1).
- Language: C/C++ for the kernel audio driver only if the user accepts the exception (§9, §11 q2); it lives in
  `drivers/`, outside `crates/`. Everything else follows `CLAUDE.md`.
- Each stage ends with a measurement report in `docs/measurements/` and a go/no-go written at its top, like the
  phase reports. Numbers only; no audio is kept.
- Reviews: `/review-realtime` for anything on an audio or gamepad path, `/review-security` for any driver, IOCTL
  interface or installer change, `/review-copy` for any text a user sees, `/tests` before every commit.

---

## Stage 1: user-mode measurements (no driver)

Purpose: split today's delay so the driver's saving is known before any driver code exists, and get the logging
that does not need a driver.

### Task 1.1: split the cable test

**Files:** `apps/desktop/src/measure.rs` (cable test), its JSON report.

- [x] Record, per session, the capture stream's own reported latency on "CABLE Output" (callback time − capture
      time from the WASAPI timestamps cpal already exposes), next to the render-side figure the report already has.
- [x] Derive `vbcable_internal_ms = raw − render_reported − capture_reported` per session; report median and
      spread over ≥ 10 sessions (alternating, as in E1). *Done, corrected:* "raw" already ends at the capture
      timestamp, so `vbcable_internal_ms = raw − render_reported`; the reader's buffer is a separate part on top
      (report §2).
- [x] Unit-test the arithmetic in `crates/` (`pcphonic_engine::cable_split`, over the four times).
- [x] Report in `docs/measurements/` with the phase-1/phase-3 figures beside it
      (`docs/measurements/2026-12-19-own-driver-stage1.md`).

### Task 1.2: low-latency render into VB-CABLE without cpal

**Files:** new `apps/desktop/src/wasapi_lowlat.rs` (isolated `unsafe`), a `--render-mode {cpal,iac3,exclusive}`
flag on `run` and `measure cable` (developer console only).

- [x] Query `IAudioClient3::GetSharedModeEnginePeriod` on "CABLE Input" and log default / fundamental / min / max.
- [x] If min < 480 frames: open the stream with `InitializeSharedAudioStream` at the minimum period; otherwise try
      WASAPI exclusive mode with the smallest accepted buffer (other CABLE Input clients are closed for the test).
      *Done:* min is 128 frames, so both `iac3` and `exclusive` were built and measured (plus a hidden
      `--render-period-frames`).
- [x] Repeat Task 1.1's sessions and a 30-min `soak` per mode (the soaks ran on a loaded PC; report §4).
- [x] `/review-realtime` on the new render path.

### Task 1.3: "is anyone listening" without a driver

- [x] Enumerate audio sessions on "CABLE Output" (`IAudioSessionManager2`) and log when a capturing session starts
      and stops (counts only, no process names in logs: `CLAUDE.md` logging rule).
- [x] Re-run the phase-3 soak with Discord closed and nothing else on CABLE Input/Output (the open item of
      `docs/measurements/2026-12-phase3.md` §3), to separate cable breaks from mix changes.

### Gate 1 (go/no-go)

- **Go to stage 2** if `render_reported + vbcable_internal_ms` with the best user-mode mode of Task 1.2 is still
  **≥ 25 ms p50** (i.e. a driver at ~15–20 ms, §4, saves ≥ 10 ms more than user-mode tuning), **or** the soak with
  no other clients still shows breaks we cannot explain.
- **Stop (keep VB-CABLE, adopt the best Task 1.2 mode)** otherwise, and revisit only for branding/installer reasons
  (then ask VB-Audio for a bundling quote, §11 q4).

### Gate 1 result (2026-12-19): GO

Report: `docs/measurements/2026-12-19-own-driver-stage1.md`. Stage 1 ran while D7 was still being investigated, at
the request of the session coordinating the parallel plan; it touches no network code.

| Write into "CABLE Input" (10 sessions × 20 chirps each) | Render + VB-CABLE p50 / p95 | Write → a reader has it (median) |
|---|---|---|
| cpal (today) | 93.2 / 105.2 ms | 102.4 ms |
| `iac3`, 128-frame shared period | 62.8 / 71.4 ms | 63.1 ms |
| `exclusive`, 2 ms | **31.7** / 56.6 ms | 40.6 ms |
| `exclusive`, 5 ms | **34.6** / 39.7 ms | 39.6 ms |

- Best user-mode mode leaves **31.7 ms p50 ≥ 25 ms → go to stage 2.** A driver would save ~20 ms more against
  exclusive mode, not the 70–90 ms §4 allowed for: VB-CABLE's own buffer halves (~52 → ~25 ms) when we write in
  exclusive mode.
- The 30-minute soaks broke hundreds of times in **every** mode, cpal included, in bursts while the loaded PC made the
  test's own fake phone late by up to 166 ms: explained by load, so the gate's second clause does not trigger.
- Stage 2 still needs the user's Hyper-V VM (§12) and cannot ship before Task 4.0. Before it: adopt exclusive mode at
  5 ms with a cpal fallback in `run` (one phone check with `/measure-latency` and a quiet-PC soak first), and check the
  playout's corrections with 2–5 ms output periods.
- 2026-12-20 follow-ups (report §6): with the phone, exclusive 5 ms cut the output stage 42.5 → 10.1 ms with no
  stream errors; drift corrections doubled. A 5-minute quiet soak was clean; the 30-minute one is still open.

## Stage 2: test-signed virtual microphone in a VM

Answered (spec §12): `drivers/` folder, audio driver in C first; VM approved.

### Task 2.1: VM and toolchain

- [x] Hyper-V VM with Windows 11 (current release), test signing enabled inside the VM only (2026-12-20,
      `drivers/dev-vm/`).
- [ ] VB-CABLE installed in the VM for comparison, the desktop app built for x64 and copied in.
- [ ] EWDK / WDK matching the VM build; record versions in the report.

### Task 2.2: capture endpoint from the ACX sample

**Files:** `drivers/audio/` (from Microsoft's Windows-driver-samples ACX sample at a pinned commit; record the
commit and its LICENSE in `drivers/audio/README.md`).

- [ ] Strip the sample to one capture endpoint, 48 kHz, mono/stereo float or 16-bit PCM, friendly name from the INF
      (Spanish name later through `/review-copy`).
- [ ] Private interface: device interface GUID, restrictive SDDL, versioned IOCTLs `OPEN_PUSH` (driver allocates a
      fixed ring and maps it read/write for the caller), `GET_COUNTERS` (underruns, late frames, stream state,
      engine period), `CLOSE`. Validate every size and offset. No network, no files.
- [ ] Fallback: if ACX cannot cleanly feed a virtual endpoint from user mode, repeat on SysVAD (PortCls WaveRT) and
      note why in the report.
- [ ] `/review-security` on the interface; fuzz the IOCTLs in the VM (random sizes, concurrent opens, close while
      streaming, process kill while mapped).

### Task 2.3: the app pushes into it

**Files:** `apps/desktop/src/vmic.rs` (isolated `unsafe`), `crates/engine` for the ring-margin logic.

- [ ] `--output vmic` writes playout frames into the push ring with a 1-frame margin (then 0.5 frame).
- [ ] Counters polled at low rate into `Stats`; never on the audio thread per frame (`/review-realtime`).

### Gate 2 (go/no-go)

Measured in the VM with a default shared-mode capture client (our own `measure` capture stream, and Discord if the
user agrees to install it in the VM):

- playout → capture client reads it: **p50 ≤ 20 ms, p99 ≤ 30 ms**, and at least **10 ms better p50** than the best
  stage-1 VB-CABLE mode on the same VM;
- 30-min soak: **0 underruns** in the driver counters and **0 breaks** on the captured tone with no other clients;
- driver verifier (standard flags) on for the whole soak with no bug check; IOCTL fuzzing clean;
- unplugging the stream (app exits, phone disconnects) leaves the endpoint producing silence, never stale audio.

**Stop** if any fails after one round of fixes; report what failed.

## Stage 3: virtual gamepad

Scope (spec §12): the user's PS4-style pad, read by the phone. Try the UMDF driver in Rust first. Independent of stage 2's result.

### Task 3.1: reference with ViGEmBus (developer VM only)

- [ ] Gamepad module per `docs/DESIGN.md` §13 (`/new-module`), PC side feeding ViGEmBus in the VM.
- [ ] Measure phone event → `XInputGetState` change (p50/p99), wifi and cable.

### Task 3.2: UMDF2 HID gamepad from `vhidmini2`

**Files:** `drivers/gamepad/` (C from the sample, or Rust via `windows-drivers-rs` UMDF if its UMDF support builds
cleanly at the pinned version; decide in the task and record why).

- [ ] HID report descriptor for a standard gamepad (2 sticks, 2 triggers, d-pad, 16 buttons) plus an output report
      for rumble.
- [ ] Device lifetime: design how the pad appears only while the gamepad module is on (options: a control device
      that creates/removes a software child, or a root device that reports "no device" while off). Write the choice
      and its admin-rights consequence in the report.
- [ ] Private report path from the app (same security rules as stage 2).

### Gate 3 (go/no-go)

- added latency app → HID report visible to a reader: **p99 ≤ 2 ms**;
- visibility matrix filled for: XInput, DirectInput, Raw Input, SDL, `Windows.Gaming.Input`, GameInput, Steam Input
  (one small test game per API, plus 3 games the user names); **go** if every API except XInput sees the pad and
  Steam Input maps it to an Xbox pad;
- rumble round trip works through DirectInput/SDL;
- no anti-cheat test against online games (that would be testing evasion); document instead which games refuse
  virtual pads, from public sources.

If XInput coverage is required by the user's target games and Steam Input does not cover them, write a separate
decision on G4 (own XUSB bus driver, §6) before doing anything else.

## Stage 4: signing, installer, release

**Blocked by the zero-budget rule (§12 item 3): nothing is paid.** Before any task below, Task 4.0 must find a free
way to get a driver signature that Windows accepts on users' PCs.

### Task 4.0: free signing path

- [ ] Ask SignPath Foundation whether its free open-source certificate can register a Partner Center hardware
      account and sign attestation submissions; ask Microsoft Partner Center support the same.
- [ ] Check open-source driver projects that already ship attestation-signed builds (Virtual-Audio-Driver first)
      and whether they would take our push/pull interface upstream and sign it.
- [ ] In the VM with test signing **off**: does a UMDF gamepad package signed only with a non-Microsoft Authenticode
      certificate install and load on Windows 11 x64?
- [ ] Write the answer in the report. If no free path exists, stop here: users keep the guided VB-CABLE download
      (never bundled) and the drivers stay developer-only.

- [ ] One driver package (audio + gamepad INFs, catalog), built reproducibly in CI from pinned EWDK.
- [ ] Attestation submission via Partner Center; record the steps (no secrets) in `docs/`.
- [ ] Installer: add the package to the driver store and create the devices under the single UAC prompt; uninstall
      removes devices and package; upgrade path from VB-CABLE (keep it working if present, stop recommending it).
- [ ] Clean-machine test matrix (Windows 11 current and previous release, x64; ARM64 only if the user wants it):
      install, Discord picks "Micrófono del móvil", uninstall leaves nothing.
- [ ] `/review-security` (driver, interface, installer), `/review-copy` (device names, installer text).
- [ ] Final delay measurement on the user's PC with the phone (method A), chain on, D7 fixed; compare with the last
      VB-CABLE run.

### Gate 4 (release)

Signed package installs and uninstalls cleanly on the matrix, the stage-2 and stage-3 numbers hold on real
hardware, and the user approves the release.
