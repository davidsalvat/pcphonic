# Phase 3 Voice Quality Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A voice chain on the PC (high-pass, leveler gain, RNNoise, EQ, de-esser, compressor, limiter) between "frame received" and "frame queued for playout", so Discord gets speech at about −18 LUFS, never above −1 dBFS, without background noise, for a stated +11 ms (clean) or +1 ms ("less delay"); then (3b) phone sensor events that pick the profile and a listening test that picks the mic source.

**Architecture:** `crates/dsp::voice` holds the allocation-free blocks, `VoiceChain`, profiles and (3b) the automatic profile, tested with golden tests that need no phone, person or speaker. `crates/engine::voice::VoiceStage` sits between two `rtrb` rings (`NetSide` → ring A → stage → ring B → `AudioSide`), owns the shared sequence rule (`engine::seq`) and the in-stage concealment, and publishes atomics in `Stats`. `apps/desktop` runs the stage on a dedicated `pcphonic-voice` thread, adds `--voice`/`--less-delay`, the console key and the offline `voice-file` command. 3b adds the `MicEvent` datagram (Mic kind 1), the Kotlin sensor reducer and the debug-only mic-source switch.

**Tech Stack:** Rust 2024; `nnnoiseless 0.5.2` (`default-features = false`), `hound 3.5.1`, `audio_thread_priority 0.35` (the version cpal's `realtime` feature already pulls), dev-only `ebur128 0.1.11` and `allocation-counter 0.8.1`; Android: `SensorManager` (proximity, accelerometer), `AudioManager.PROPERTY_SUPPORT_AUDIO_SOURCE_UNPROCESSED`. Facts checked in the registry sources on 2026-12-19: `DenoiseState::new() -> Box<DenoiseState<'static>>`, `process_frame(&mut self, output: &mut [f32], input: &[f32]) -> f32` (VAD), `FRAME_SIZE = 480`; `allocation_counter::measure(|| ..) -> AllocationInfo { count_total, .. }` (thread-local); `ebur128::EbuR128::new(channels, rate, Mode)`; `audio_thread_priority::promote_current_thread_to_real_time(frames, rate)`. Re-check each with context7/docs.rs before use (CLAUDE.md).

**Spec:** `docs/superpowers/specs/2026-12-19-phase3-voice-quality-design.md` (cited below as §n). Read it with this plan; its §7 table is the source of every pass criterion quoted here.

## Global Constraints

- Branch `feat/phase3-voice-quality` (already checked out). No new branch.
- Rust stable, edition 2024, `clippy -D warnings`, no `unwrap()` outside tests, `unsafe` forbidden in `crates/`, `thiserror` in libraries, `anyhow` only in binaries, logging with `tracing` (never on the audio or voice thread per frame).
- **No sound through the PC's physical speakers**, in any test, step or measurement: in-process, or VB-CABLE ("CABLE Input"/"CABLE Output") only. `measure acoustic` is not run in this phase.
- **Recordings of the user's voice are personal data:** they live only under `target/measurements/` (git-ignored), are never committed, attached, logged or summarised beyond numbers. Committed fixtures are synthetic or public-domain/CC0, with a licence note in `crates/dsp/tests/fixtures/LICENSE.md`.
- **Downloading a file needs the user's go-ahead in chat** (file name, source, size), asked by the controller. This applies to the recorded speech clip (Task 3).
- Real time (anti-goal §1): no allocation, lock, log or I/O on the cpal callback, nor in `VoiceStage::run_once` / `VoiceChain::process` / `VoiceChain::command` / `VoiceChain::reset_session` after `new()` + `warm_up()`. The denoiser runs on exactly one thread (easyfft's thread-local scratch) and is warmed up there.
- Fixed numbers: frame 480 samples at 48 kHz; denoiser algorithmic delay exactly 480 samples; limiter lookahead exactly 48 samples; ceiling −1.0 dBFS sample peak; leveler target −18 LUFS, clamp [−10, profile max] dB, start +12 dB, slew +3/−10 dB/s (+12 dB/s for the first 2 s of speech), VAD gate 0.6, absolute gate −70 LUFS, window 3 s of 100 ms blocks; coefficient ramps 20 ms; compare crossfade 10 ms linear equal-gain; concealment for gaps of 1..=5 frames; `RESTART_BEHIND_FRAMES = 100`, `RESTART_AHEAD_FRAMES = 300`.
- Every output sample ≤ −1.0 dBFS + 0.05 dB; no NaN/inf leaves the chain; the `i16` saturation counter stays 0.
- Wire values never reused: `ProfileId` (`Ear 0, Hand 1, Table 2, Far 3`), `MicEvent` kinds (0 proximity, 1 posture, 2 handling, 3 own vibration). No new `ModuleId`.
- User-facing text: Spanish values in `ui/src/i18n/es.json` (keys in English) and Android `res/values-es/strings.xml` + English default in `res/values/strings.xml`. No numbers, "dB", "LUFS" or "noise suppression" in normal text. The desktop console is a developer tool: English, numbers allowed.
- Each task ends with `/tests` (fmt, clippy, nextest, deny) and the reviews it names: `/review-realtime` (chain, stage, rings, voice thread, audio callback), `/review-protocol` (any wire change), `/review-copy` (strings), `/review-permissions` (Android manifest/activity/service). A new dependency licence → `cargo deny check`; name any `deny.toml` change in the commit body.
- Commits: conventional, English, by path (`git add -- <paths> && git commit -m "…" -- <paths>`).
- Task 14 is the only one that needs the user and the phone; 1–13 run unattended (Task 3 waits only for the download go-ahead).

## Review Focus

1. The voice thread stalls (PC under load) and ring A fills → overflow is counted in `voice_ring_full`, nothing blocks the network thread, and when the stage wakes it drains the backlog in one `run_once` and the stream keeps playing (no permanent silence, no `ring_full` storm). Test in Task 5.
2. The phone sends digital silence for minutes (muted mic) and then speech → every `ChainReport`/`Stats` value stays finite (dB values floored at −120, never NaN/−inf), the leveler gain does not move during the silence, and speech is levelled normally afterwards. Test in Task 4.
3. Many commands land in one frame (key held, profile flipped back and forth faster than the 20 ms ramp) → the last command wins, no step exceeds the click bound, filters stay stable. Test in Task 4.
4. `voice-file` gets a WAV that is not 48 kHz mono 16-bit (44.1 kHz, stereo, 24-bit, 32-bit float, empty) → stereo/float/24-bit are converted (mixdown, scaling), a rate other than 48 kHz or an empty file is refused with a message naming the problem, never a panic or a silent wrong-speed output. Test in Task 6.
5. The developer hammers `c` faster than the stage reads commands → a full command queue drops the command and says so on the console; the console thread never blocks and the audio is unaffected. Test in Task 6.

---

### Task 1: Biquads, high-pass, meters (`crates/dsp::voice`)

**Files:**
- Create: `crates/dsp/src/voice/{mod.rs,biquad.rs,meter.rs}`
- Modify: `crates/dsp/src/lib.rs` (`pub mod voice`; doc line now names the voice chain), `crates/dsp/Cargo.toml` (dev: `ebur128 = "0.1.11"`)

**Interfaces:**
- Produces:
  - `voice/mod.rs`: `pub const FRAME: usize = 480`; `pub const RATE: f64 = 48_000.0`; `pub fn db_to_lin(db: f32) -> f32`; `pub fn lin_to_db(x: f32) -> f32` (floor −120 dB for `x ≤ 1e-6`, never NaN/−inf).
  - `biquad.rs`: `#[derive(Clone, Copy, Debug, PartialEq)] pub struct Coeffs { pub b0: f64, pub b1: f64, pub b2: f64, pub a1: f64, pub a2: f64 }` with `Coeffs::IDENTITY`, RBJ-cookbook constructors at `RATE`: `highpass(f_hz, q)`, `lowpass(f_hz, q)`, `peaking(f_hz, q, gain_db)`, `low_shelf(f_hz, gain_db)`, `high_shelf(f_hz, gain_db)` (shelves with slope S = 1); `pub fn k_weighting() -> [Coeffs; 2]` (BS.1770 pre-filter and RLB high-pass, the published 48 kHz coefficients). `pub struct Biquad` (transposed direct form II, state `f32`, coefficients `f64`): `new(c: Coeffs)`, `set(&mut self, c)` (immediate), `ramp_to(&mut self, c, samples: u32)` (per-sample linear interpolation of the five coefficients), `process(&mut self, x: f32) -> f32`, `process_block(&mut self, buf: &mut [f32])`, `reset()`. `pub struct Hpf4` (4th-order Butterworth = two high-passes, Q 0.5412 and 1.3066): `new(f_hz)`, `ramp_to(f_hz, samples)`, `process_block`, `reset`.
  - `meter.rs`: `#[derive(Clone, Copy, Debug, Default)] pub struct InputLevel { pub peak: f32, pub rms: f32, pub clips: u32 }`; `pub fn input_level(x: &[f32]) -> InputLevel` (clip = `|s| ≥ 32_700/32_768`); `pub struct KMeter` (K-weighting + 100 ms block mean squares in a fixed 30-block ring): `new()`, `push(&mut self, x: &[f32]) -> Option<f32>` (the LUFS of a 100 ms block when one completes), `momentary_lufs(&self) -> f32` (last 4 blocks), `short_term_lufs(&self) -> f32` (30 blocks), `clear()`. LUFS = −0.691 + 10·log10(mean square), floored at −120.

- [ ] **Step 1: Write failing tests** (unit, in each file): `hpf_attenuates_hum_and_rumble` (steady-state sine gain of `Hpf4::new(80.0)`: 50 Hz ≤ −15 dB, 20 Hz ≤ −35 dB, 1 kHz within ±0.5 dB); `peaking_and_shelves_hit_their_gain` (gain at the centre/plateau within ±0.1 dB of the requested value; 0 dB gives `IDENTITY`-equivalent response within 0.01 dB); `proptest! ramp_stays_stable` (random pairs of valid `peaking`/`low_shelf`/`high_shelf`/`highpass` coefficients, ramp lengths 1..=960, full-scale noise in → every output finite and |y| < 100); `ramp_reaches_target_exactly` (after `samples` steps `cur == target`); `input_level_counts_clips_at_32700`; `lin_to_db_floor_is_finite` (0.0, 1e-9 → −120.0); `kmeter_matches_ebur128` (pink noise and a 1 kHz sine at −23 and −40 dBFS, 10 s: `momentary_lufs` and `short_term_lufs` within **0.5 LU** of `ebur128` `Mode::M | Mode::S` at the same instants).
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-dsp voice` — expected: compile failure.
- [ ] **Step 3: Implement** the three files. No allocation after `new()` (fixed arrays only).
- [ ] **Step 4: Run** the same command — expected: pass.
- [ ] **Step 5: `/review-realtime`, `/tests`, commit** `feat(dsp): biquads, 4th-order high-pass and loudness meters for the voice chain`.

### Task 2: Leveler, de-esser, compressor, limiter (`crates/dsp::voice`)

**Files:**
- Create: `crates/dsp/src/voice/{leveler.rs,deesser.rs,compressor.rs,limiter.rs}`
- Modify: `crates/dsp/src/voice/mod.rs`

**Interfaces:**
- Consumes: Task 1 `Biquad`, `Coeffs`, `KMeter`, `db_to_lin`, `lin_to_db`, `FRAME`.
- Produces:
  - `leveler.rs`: `pub struct Leveler`; `Leveler::new(max_db: f32)`; `gain_db(&self) -> f32`; `apply(&mut self, buf: &mut [f32])` (per-sample linear ramp from the previous frame's gain to the current one — step 3 of §5); `measure(&mut self, post: &[f32], vad: f32)` (K-meter of the post-RNNoise frame; on each completed 100 ms block, the block counts when its mean VAD ≥ 0.6 and its loudness ≥ −70 LUFS; loudness = energy mean of the counted blocks in the 3 s window; the gain moves toward `g + (−18 − loudness)` at most +3 dB/s up (+12 dB/s during the first 2 s of counted speech since the last `clear_window`) and −10 dB/s down, i.e. per 10 ms frame; no counted block → hold); `peak_guard(&mut self, post_gain_peak: f32)` (`> 1.0` → the gain drops 1 dB for the next frame, no hold); `set_max_db(&mut self, max_db)` (clamp is `[−10, max_db]`); `clear_window(&mut self)` (session marker: window and fast phase restart, gain kept). Starting gain +12 dB.
  - `deesser.rs`: `pub struct DeEsser`; `new(max_db: f32)`; `set_max_db`; `process(&mut self, buf: &mut [f32]) -> f32` (largest gain reduction in the frame, dB); `reset()`. Exactly §5 step 7: band = 2nd-order HP 5 kHz → 2nd-order LP 10 kHz; mean-square envelopes of band and full signal, attack 1 ms, release 60 ms; R = E_band/E_full; T = −6 dB; gate E_band ≥ −45 dBFS; GR = clamp(2·(R_dB − T), 0, max); GR smoothed attack 1 ms / release 60 ms; y = x + (g − 1)·HP₅ₖ(x).
  - `compressor.rs`: `pub struct Compressor`; `new()`; `process(&mut self, buf: &mut [f32]) -> f32` (largest GR, dB); `reset()`. Feed-forward, log-domain peak detector, attack 5 ms, release 80 ms, threshold −22 dBFS, ratio 2.5:1, soft knee 6 dB, make-up +2 dB, no lookahead.
  - `limiter.rs`: `pub const LOOKAHEAD: usize = 48`; `pub const CEILING_DB: f32 = -1.0`; `pub struct Limiter`; `new()`; `process(&mut self, buf: &mut [f32]) -> f32` (largest GR, dB; output delayed by exactly 48 samples); `reset()`. Required gain per sample r = min(1, ceiling/|x|); the applied gain at the delayed sample is never above the minimum r over the 48-sample window (sliding minimum over a fixed `[_; 64]` monotonic queue), reached by a linear 48-sample attack; release 50 ms one-pole. Non-finite input samples are treated as 0.

- [ ] **Step 1: Write failing tests:** leveler — `holds_without_counted_blocks` (10 s of VAD 0.0 at any level → gain unchanged), `rises_at_most_3_db_per_s` and `fast_phase_rises_12_db_per_s_for_2_s` (quiet speech-like noise with VAD 1.0; gain after 1 s and 3 s within the slew bound), `falls_at_most_10_db_per_s`, `clamped_to_minus_10_and_max`, `peak_guard_drops_1_db_next_frame`, `clear_window_keeps_gain_and_restarts_fast_phase`; de-esser — `full_reduction_when_band_dominates` (5–10 kHz noise at −12 dBFS: GR reaches 8 dB within 3 ms), `voiced_band_ratio_gives_no_reduction` (200 Hz harmonic-rich signal: GR ≤ 0.5 dB), `quiet_sibilant_below_gate_untouched` (band at −50 dBFS → GR 0); compressor — `static_curve_matches_spec` (steady sine at −40, −22, −10 dBFS: output level = input + 2 dB below the knee, ratio 2.5 above it, within 0.3 dB), `attack_and_release_times` (63 % of the step within 5 ms ± 1 ms and 80 ms ± 10 ms); limiter — `delay_is_exactly_48` (impulse below ceiling), `proptest! ceiling_holds` (random noise, full-scale square, impulse trains, DC steps, values up to ±64.0 → every output |y| ≤ `db_to_lin(-1.0 + 0.05)`, all finite), `below_ceiling_is_transparent` (−20 dBFS sine → GR 0, output = input delayed).
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-dsp voice` — expected: failures.
- [ ] **Step 3: Implement** the four files (no allocation after `new()`).
- [ ] **Step 4: Run** the same command — expected: pass.
- [ ] **Step 5: `/review-realtime`, `/tests`, commit** `feat(dsp): leveler, de-esser, compressor and look-ahead limiter`.

### Task 3: Denoiser and test fixtures (`crates/dsp::voice`)

**Precondition:** the controller asks the user for the go-ahead to download one or two public-domain/CC0 speech clips (≤ 10 s each; name, source URL and size in the question). Without it, Steps 1–6 still run with the synthetic voice, the recorded-clip assertions are written but `#[ignore = "recorded clip not yet approved"]`, and the task report says so; the VAD row stays open until the clip exists (§7: the recorded clip must pass).

**Files:**
- Create: `crates/dsp/src/voice/denoise.rs`; `crates/dsp/tests/support/mod.rs`; `crates/dsp/tests/denoise.rs`; `crates/dsp/tests/fixtures/{LICENSE.md,<clip>.wav}`
- Modify: `crates/dsp/Cargo.toml` (`nnnoiseless = { version = "0.5.2", default-features = false }`; dev: `hound = "3.5.1"`), `crates/dsp/src/voice/mod.rs`

**Interfaces:**
- Consumes: Task 1 `FRAME`, `db_to_lin`, `Biquad`.
- Produces:
  - `denoise.rs`: `pub trait Denoiser: Send { fn process(&mut self, out: &mut [f32; FRAME], input: &[f32; FRAME]) -> f32; fn reset(&mut self); }` (input/output on [−1, 1]; returns the VAD probability of the current input frame; delay exactly 480 samples); `pub struct RnnDenoiser` (`Box<DenoiseState<'static>>` + fixed scratch; scales ×32 768 in, ÷32 768 out; `reset` = `*state = DenoiseState::default()` in place, checked allocation-free in Task 4); `RnnDenoiser::new() -> Self`. `pub struct DelayLine<const N: usize>` (fixed array): `new()`, `process(&mut self, buf: &mut [f32])` (in place), `reset()`. `#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum DenoiseMode { Clean, LessDelay }`. `pub struct DenoiseMix<D: Denoiser>`: `new(d: D, mode: DenoiseMode, atten_db: f32)`; `process(&mut self, buf: &mut [f32; FRAME]) -> f32` (VAD; RNNoise always runs; Clean + enabled: out = wet + a·dry₄₈₀ with a = `db_to_lin(-atten_db)`; Clean + disabled: out = dry₄₈₀; LessDelay: out = undelayed input); `dry(&self) -> &[f32; FRAME]` (the delay-matched dry frame of the last call, for "Original"); `set_enabled(&mut self, on: bool)` (10 ms linear crossfade between the two Clean outputs; no effect in LessDelay); `set_atten_db(&mut self, db)` (ramped over 20 ms); `latency(&self) -> usize` (480 or 0); `reset()`.
  - `tests/support/mod.rs` (shared by every dsp test binary with `mod support;`): `synth_voice(secs: f32, seed: u64) -> Voice` with `pub struct Voice { pub samples: Vec<f32>, pub voiced: Vec<Option<bool>> }` (one entry per 100 ms block: `Some(true)` voiced, `Some(false)` pause, `None` excluded); glottal pulse train with jittered pitch 90–220 Hz through 3 formant resonators (our `Biquad`), syllable envelopes and pauses; `pink(n, seed)`, `fan(n, seed)` (brown), `hum(n)` (50 Hz + harmonics), `clicks(n, seed)`; `scale_rms_dbfs(x: &mut [f32], db)`; `mix_snr(speech, noise, snr_db) -> Vec<f32>`; `si_sdr_db(est, reference) -> f32`; `thd_n_pct(x, f_hz) -> f32`; `delay_xcorr(reference, y, max_lag) -> isize`; `band_db(x, lo_hz, hi_hz) -> f32`; `max_step(x) -> f32`; `load_clip(name) -> Voice` (WAV via `hound`; labels from the clean clip itself: block RMS within 20 dB of the clip's 95th-percentile block → voiced, below 40 dB under it → pause, otherwise excluded); `ebur128_integrated(x) -> f64`, `ebur128_short_term(x) -> Vec<f64>`.

- [ ] **Step 1: Fixtures:** with the go-ahead, download the clip(s), convert to 48 kHz mono 16-bit WAV ≤ 10 s with an installed tool (ffmpeg if present), commit them with `LICENSE.md` (source URL, licence, conversion command). Synthetic generators need no file.
- [ ] **Step 2: Write failing `tests/denoise.rs`:** `wet_delay_is_480` (chirp 500 Hz–8 kHz through `DenoiseMix` Clean: `delay_xcorr` = 480 ± 1); `less_delay_mode_is_undelayed` (= 0 ± 1); `toggle_keeps_delay` (denoiser disabled at run time: still 480 ± 1); `noise_removal_improves_si_sdr` (synthetic voice and each recorded clip + `pink` and `fan` at 5 dB SNR, Clean with the Hand attenuation 25 dB: SI-SDR improvement **≥ 5 dB** against the clean signal delayed by 480; noise-only stretches reduced **≥ 20 dB**; the test prints the measured values; the builder then sets the regression floor constant to measured − 1 dB, with a comment); `speech_preserved` (clean synthetic voice and clips: `band_db(300, 4000)` of output within **±2 dB** of the input after delay alignment); `vad_runs_in_every_mode` (same VAD sequence in Clean, disabled and LessDelay).
- [ ] **Step 3: Run** `cargo nextest run -p pcphonic-dsp --test denoise` — expected: compile failure.
- [ ] **Step 4: Implement** `denoise.rs` and `support/mod.rs`.
- [ ] **Step 5: Run** the same command, then `cargo deny check` — expected: pass; no `deny.toml` change (nnnoiseless BSD-3-Clause, easyfft/rustfft/realfft MIT OR Apache-2.0); if one is needed, stop and report.
- [ ] **Step 6: `/review-realtime`, `/tests`, commit** `feat(dsp): RNNoise denoiser with attenuation floor and delay-matched dry path`.

### Task 4: `VoiceChain`, profiles, commands and golden tests (`crates/dsp::voice`)

**Files:**
- Create: `crates/dsp/src/voice/{profiles.rs,chain.rs}`, `crates/dsp/tests/{voice_golden.rs,voice_alloc.rs,voice_timing.rs}`
- Modify: `crates/dsp/src/voice/mod.rs`, `crates/dsp/src/lib.rs` (re-exports), `crates/dsp/Cargo.toml` (dev: `allocation-counter = "0.8.1"`)

**Interfaces:**
- Consumes: Tasks 1–3 everything.
- Produces:
  - `profiles.rs`: `#[derive(Clone, Copy, PartialEq, Eq, Debug)] #[repr(u8)] pub enum ProfileId { Ear = 0, Hand = 1, Table = 2, Far = 3 }` with `from_u8(u8) -> Option<Self>`; `#[derive(Clone, Copy, PartialEq, Debug)] pub struct VoiceProfile { pub hpf_hz: f32, pub low_shelf_db: f32, pub mud_hz: f32, pub mud_db: f32, pub presence_hz: f32, pub presence_db: f32, pub air_db: f32, pub denoise_atten_db: f32, pub leveler_max_db: f32, pub deesser_max_db: f32 }`; `pub const EAR, HAND, TABLE, FAR: VoiceProfile` with the §4 table values; fixed shapes `LOW_SHELF_HZ = 200.0`, `MUD_Q = 1.0`, `PRESENCE_Q = 0.8`, `AIR_HZ = 10_000.0`; `pub fn profile(id: ProfileId) -> VoiceProfile`; `pub const FLAT: VoiceProfile` (Hand with every EQ gain 0, for tests).
  - `chain.rs`: `#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub struct VoiceConfig { pub profile: ProfileId, pub less_delay: bool, pub denoise: bool }`; `#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum VoiceCommand { SetProfile(ProfileId), SetBypass(bool), SetDenoise(bool) }` (`SetBypass(true)` = "Original"); `#[derive(Clone, Copy, Debug, Default)] pub struct StageBypass { pub hpf: bool, pub eq: bool, pub deesser: bool, pub compressor: bool }` (tests and Advanced); `#[derive(Clone, Copy, Debug, Default)] pub struct ChainReport { pub input: InputLevel, pub vad: f32, pub gain_db: f32, pub deesser_gr_db: f32, pub comp_gr_db: f32, pub limiter_gr_db: f32, pub out_short_term_lufs: f32, pub bypassed: bool }` (all finite); `pub struct VoiceChain<D: Denoiser = RnnDenoiser>`: `VoiceChain::new(cfg) -> VoiceChain<RnnDenoiser>`, `with_denoiser(cfg, d: D) -> Self`, `with_profile_values(cfg, p: VoiceProfile) -> Self` (tests), `warm_up(&mut self)` (≥ 10 frames of low-level noise through every stage, then `reset_session` and the gain back to +12 dB), `process(&mut self, buf: &mut [f32; FRAME], report: &mut ChainReport)`, `command(&mut self, c: VoiceCommand)` (applied at the next frame boundary; profile → coefficient/parameter ramps of 20 ms; bypass and denoise → 10 ms linear equal-gain crossfades), `set_stage_bypass(&mut self, b: StageBypass)`, `reset_session(&mut self)` (every stateful stage reset, leveler `clear_window`, gain kept), `latency_samples(&self) -> usize` (528 clean, 48 less delay); `pub fn to_i16(x: &[f32], out: &mut [i16]) -> u32` (round, saturate, returns saturations); `pub fn from_i16(x: &[i16], out: &mut [f32])`.
  - Order inside `process` (§5): input level → HPF → leveler `apply` + `peak_guard` → `DenoiseMix` → leveler `measure(vad)` → EQ (low shelf, mud, presence, air) → de-esser → compressor → crossfade chain ↔ Original (`DenoiseMix::dry()` after the gain) → limiter → `KMeter` of the output.

- [ ] **Step 1: Write failing `tests/voice_golden.rs`** — one test per §7 row, criteria verbatim; "voice" = the synthetic voice and every recorded clip unless a row says otherwise:
  - `vad_on_fixtures`: speech at −45 dBFS through the chain (leveler in front): mean VAD ≥ 0.6 on ≥ 80 % of voiced blocks and ≤ 0.3 on ≥ 90 % of pause blocks. The recorded clip must pass. If the synthetic voice fails, the test prints it and the rows marked *VAD-dependent* below run on the recorded clip only (§7 ruling 3).
  - `level_quiet_phone` (*VAD-dependent*): speech looped to 30 s at −45, −35, −25 dBFS RMS → `ebur128_integrated` of the output from 3 s on = **−18 ± 2 LUFS**, in Clean and in less-delay.
  - `leveler_loop` (*VAD-dependent*): −45 → −20 → −45 dBFS speech, 10 s each: short-term ≤ −15 LUFS throughout; the gain's direction changes at most twice in any 5 s.
  - `proptest! ceiling` (random, full-scale square, impulse trains, DC steps, extremes; every profile and mode, with and without Original): every sample ≤ −1.0 dBFS + 0.05 dB, all finite, `to_i16` saturations = 0.
  - `no_breathing` (*VAD-dependent*): speech then 10 s of pink noise at −50 dBFS → gain rises ≤ 1 dB.
  - `silence_out`: digital silence → output ≤ −90 dBFS. **Review Focus 2** `muted_minutes_then_speech`: 120 s of zeros then speech → every `ChainReport` field finite each frame, gain unchanged during the zeros, `level_quiet_phone` criterion met on the speech.
  - `hum_and_rumble`: FLAT profile, denoiser off: 50 Hz ≥ 15 dB down, 20 Hz ≥ 35 dB down, 1 kHz within ±0.5 dB.
  - `distortion` (denoiser off): 1 kHz at −20 dBFS → THD+N ≤ 1 %; at −3 dBFS → ≤ 3 %.
  - `delay`: chirp 500 Hz–8 kHz, HPF and EQ bypassed: **528 ± 1** Clean, **48 ± 1** less-delay, 528 ± 1 with the denoiser toggled at run time; FLAT profile (HPF on, EQ 0): **528 +0/+8**.
  - `deesser`: synthetic sibilant burst (5–10 kHz noise, −12 dBFS, 120 ms) in the synthetic voice: GR ≥ 6 dB within 3 ms of onset, ≤ 0.5 dB within 150 ms after it ends; voiced synthetic speech without bursts: GR ≤ 0.5 dB on ≥ 99 % of frames; recorded clip: mean GR ≤ 1.5 dB.
  - `compare`: toggling Original on full-scale input keeps the ceiling; on the noise-free recorded clip Original's short-term loudness is within ±1.5 LU of Clean.
  - `clicks`: 440 Hz sine; profile switch, bypass toggle and denoiser toggle each: largest sample-to-sample step ≤ 1.5× the sine's own largest step. **Review Focus 3** `command_burst`: 20 alternating `SetProfile(Ear)/SetProfile(Far)` plus 7 `SetBypass` toggles in one frame → same click bound, output finite, final state = last command.
  - `less_delay_ignores_denoise_toggle`: `SetDenoise(false)` in less-delay changes no output sample.
- [ ] **Step 2: Write failing `tests/voice_alloc.rs`:** `no_allocation_after_warm_up` — on the test thread: `new`, `warm_up`, then `allocation_counter::measure` around 1 000 `process` calls with commands of every kind and two `reset_session` calls → `count_total == 0`. And `tests/voice_timing.rs`: `#[ignore]` `chain_compute_time` — 60 s of voice + noise in release: per-frame p99 ≤ 1 ms and max ≤ 3 ms; prints both.
- [ ] **Step 3: Run** `cargo nextest run -p pcphonic-dsp` — expected: compile failure.
- [ ] **Step 4: Implement** `profiles.rs` and `chain.rs`. Profile numbers may be fine-tuned within ±3 dB after listening to Task 6 `voice-file` output (§11); the golden criteria never change.
- [ ] **Step 5: Run** `cargo nextest run -p pcphonic-dsp` and `cargo nextest run -p pcphonic-dsp --release --test voice_timing --run-ignored only --no-capture` — expected: pass; note the timing numbers for Task 9.
- [ ] **Step 6: `/review-realtime`, `/tests`, commit** `feat(dsp): voice chain with profiles, compare crossfade and golden tests`.

### Task 5: Voice stage, shared sequence rule and stats (`crates/engine`)

**Files:**
- Create: `crates/engine/src/{seq.rs,voice.rs}`
- Modify: `crates/engine/src/{frame.rs,receiver.rs,stats.rs,lib.rs}`

**Interfaces:**
- Consumes: Task 4 `VoiceChain`, `VoiceConfig`, `VoiceCommand`, `ChainReport`, `to_i16`, `from_i16`, `FRAME`.
- Produces:
  - `seq.rs`: `pub const RESTART_BEHIND_FRAMES: i32 = 100`; `pub const RESTART_AHEAD_FRAMES: i32 = 300`; `pub const MAX_CONCEAL_FRAMES: u32 = 5`; `#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum SeqClass { InOrder, Gap(u32), LongGap, Restart, Late }`; `pub fn classify(seq: u32, expected: u32) -> SeqClass` with `d = seq.wrapping_sub(expected) as i32`: 0 → `InOrder`; 1..=5 → `Gap(d)`; 6..300 → `LongGap`; ≥ 300 or ≤ −100 → `Restart`; −99..=−1 → `Late`. `receiver.rs` drops its two constants and `track_span` uses `classify(seq, highest.wrapping_add(1))` (late → unchanged; restart → re-anchor; otherwise extend). The behind bound moves by one frame (99 behind the highest now restarts); the existing `stream_frames_follow_the_highest_sequence_number` test must still pass.
  - `frame.rs`: `Frame` gains `pub concealed: bool` (`false` in `empty()`).
  - `stats.rs`: `pub struct SmallHistogram` (128 buckets of 25 µs, last bucket = overflow, plus max; `record(us)`, `take() -> Percentiles`); `#[derive(Debug, Default)] pub struct VoiceStats` with `f32`-as-bits `AtomicU32` fields `in_peak` (linear, max since last read via `fetch_max` on the bits), `in_rms_dbfs`, `vad`, `gain_db`, `deesser_gr_db`, `comp_gr_db`, `limiter_gr_db`, `out_lufs_s`, `speech_rms_dbfs_1s` (input RMS over the frames with VAD ≥ 0.6 in the last 100 frames, NaN when none), `speech_clip_ratio_1s`; `AtomicU64` counters `in_clips`, `bypassed`, `short`, `late`, `concealed`, `gap_resets`, `restarts`, `ring_full`, `saturated`, `delay_us`; `process: SmallHistogram`; `wake: Histogram`; `Stats` gains `pub voice: VoiceStats`.
  - `voice.rs`: `pub struct VoiceWaker(OnceLock<Thread>)` with `new()`, `set(&self, t: Thread)`, `wake(&self)` (no-op while empty); `pub struct VoiceStage`; `VoiceStage::warm_up(&mut self)`; `run_once(&mut self, now_us: u64) -> usize` (drains the command queue, then ring A; per real frame: `classify` against `expected` and act exactly as the §2.b table — process / k concealment frames then process / `reset_session` + process / `reset_session` + re-anchor + process / drop and count; session marker (`len == 0`) → `reset_session`, `expected = None`, marker forwarded; `0 < len < 480` → forwarded unchanged and counted in `short`; ring B full → `Stats::ring_full`; per frame records `process` time and `wake` = `now_us − arrival_time_us` (saturating); publishes `ChainReport` into `VoiceStats`). Concealment frame j of k: last raw input frame × linear fade from 1 − (j−1)/2 to 1 − j/2 (zeros from j = 3), seq = expected + j − 1, capture/send times = last accepted + 10 ms × j, arrival = the revealing frame's, `concealed = true`. Real frames keep seq and timestamps untouched.
  - `receiver.rs`: `pub struct ReceiverParts { pub net: NetSide, pub voice: VoiceStage, pub audio: AudioSide, pub stats: Arc<Stats>, pub commands: Producer<VoiceCommand>, pub waker: Arc<VoiceWaker> }`; `pub fn receiver_with_voice(cfg: ReceiverConfig, voice: VoiceConfig) -> ReceiverParts` (ring A and ring B each `capacity_frames`; command queue 16; `stats.voice.delay_us` = `latency_samples` in µs). `receiver(cfg)` keeps its signature and behaviour (`voice: None`). With voice, `NetSide` counts ring-A overflow in `voice.ring_full` and calls `waker.wake()` after each push. `AudioSide::ingest`: a `concealed` frame adds 1 to `lost` and records no stage timings; method A `total` adds `voice.delay_us`.

- [ ] **Step 1: Write failing tests:** `seq::classify_table` (every boundary: −100, −99, −1, 0, 1, 5, 6, 299, 300, and across `u32` wrap); in `voice.rs` (real chain, fake time), one per §2.b row and the §7 "Stage in the engine" row: `in_order_frames_pass_with_their_timestamps`; `gap_of_1_3_5_pushes_k_concealed_frames` (consecutive seqs, `concealed`, `voice.concealed == k`; through a real `AudioSide`: `lost` += k and `silence_frames` unchanged); `gap_of_6_resets_and_pushes_as_is` (`gap_resets == 1`); `late_and_duplicate_dropped` (`voice.late`); `restart_behind_and_ahead_reanchors_and_keeps_playing` (≥ 100 behind, ≥ 300 ahead, across wrap; `restarts`; the next in-order frame is processed); `session_marker_resets_and_clears_expected`; `short_frame_forwarded_and_counted`; `concealment_content` (speech with one frame removed vs uninterrupted, both through the stage, sample-aligned: |Δ| ≤ −40 dB relative to the speech peak outside the 2 frames after the gap, and no step there larger than the speech's own largest step; the test prints the largest |Δ| outside the window); **Review Focus 1** `ring_a_overflow_counts_and_recovers` (push capacity + 10 frames without `run_once` → `voice.ring_full == 10`, `ring_full` unchanged; one `run_once` drains everything; the next 100 in-order frames all reach ring B); `waker_unparks_after_push` (a thread parked with `park_timeout(5 s)` wakes in < 100 ms after a push); `receiver_without_voice_is_unchanged` (existing receiver tests pass untouched); `total_includes_voice_delay`.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-engine` — expected: failures.
- [ ] **Step 3: Implement** the files above.
- [ ] **Step 4: Run** `cargo nextest run -p pcphonic-engine -p pcphonic-dsp` — expected: pass.
- [ ] **Step 5: `/review-realtime` (stage, rings, waker, `AudioSide` changes), `/tests`, commit** `feat(engine): voice stage between network and playout with in-stage concealment`.

### Task 6: Desktop voice thread, flags, console key and `voice-file` (`apps/desktop`)

**Files:**
- Create: `apps/desktop/src/{voice.rs,voice_file.rs}`
- Modify: `apps/desktop/Cargo.toml` (`hound = "3.5.1"`, `audio_thread_priority = "0.35"`, `pcphonic-dsp`), `apps/desktop/src/{cli.rs,main.rs,net.rs,run.rs,report.rs}`, `.claude/skills/dev-desktop/SKILL.md`

**Interfaces:**
- Consumes: Task 5 `receiver_with_voice`, `ReceiverParts`, `VoiceStage`, `VoiceWaker`, `VoiceStats`; Task 4 `VoiceChain`, `VoiceConfig`, `VoiceCommand`, `ProfileId`, `to_i16`.
- Produces:
  - `cli.rs`: `#[derive(ValueEnum)] pub enum VoiceArg { Ear, Hand, Table, Far, Off }`; `RunArgs` gains `--voice <ear|hand|table|far|off>` (default `hand`) and `--less-delay`; `pub fn voice_config(args: &RunArgs) -> Option<VoiceConfig>` (`Off` → `None`); `Command::VoiceFile(VoiceFileArgs { input: PathBuf, output: PathBuf, voice: VoiceArg /* Off refused */, less_delay: bool, no_denoise: bool })`.
  - `voice.rs`: `pub fn spawn_voice_thread(stage: VoiceStage, waker: Arc<VoiceWaker>, clock: PcClock, stop: Arc<AtomicBool>) -> anyhow::Result<JoinHandle<()>>` (thread `pcphonic-voice`: `waker.set(thread::current())`, `warm_up`, `promote_current_thread_to_real_time(480, 48_000)` — failure printed once, not fatal; loop `run_once(clock.now_us())` then `park_timeout(5 ms)` until `stop`); `#[derive(Debug, PartialEq, Eq)] pub enum KeyAction { ToggleOriginal }`; `pub fn parse_key(line: &str) -> Option<KeyAction>` (`c`, trimmed, case-insensitive); `pub fn spawn_console_keys(commands: Producer<VoiceCommand>) -> anyhow::Result<()>` (line-based stdin reader thread, detached: `c⏎` toggles and prints `Original` / `Clean voice`; a full queue prints `busy, try again` and drops the command); `fn send(commands: &mut Producer<VoiceCommand>, c: VoiceCommand) -> bool`.
  - `voice_file.rs`: `pub fn run(args: &VoiceFileArgs) -> anyhow::Result<()>`; `pub fn read_mono_48k(path: &Path) -> anyhow::Result<Vec<f32>>` (16/24/32-bit int or 32-bit float; stereo mixed down; rate ≠ 48 000 → error "… is <rate> Hz; convert it to 48 000 Hz first"; zero samples → error); `pub fn process(input: &[f32], cfg: VoiceConfig) -> (Vec<f32>, FileSummary)` (frames of 480, last one zero-padded, 528/48 trailing zero samples flushed so the tail is kept; uses `VoiceChain` exactly as the stage does); `FileSummary { frames, max_proc_us, mean_gain_db, saturations }` printed in English; output 16-bit mono 48 kHz WAV. Never plays audio.
  - `net.rs`/`run.rs`: `run_quic` uses `receiver_with_voice` when `voice_config` is `Some`, spawns the voice thread before the server and the console-key thread when stdin is a terminal; `run_legacy` stays without the stage. `report.rs`: `Snapshot` gains the `VoiceStats` values; `CSV_HEADER` appends, in this order, `voice_in_peak_dbfs,voice_in_rms_dbfs,voice_in_clips,voice_vad,voice_gain_db,voice_deess_gr_db,voice_comp_gr_db,voice_lim_gr_db,voice_out_lufs_s,voice_proc_p99_us,voice_proc_max_us,voice_wake_p99_us,voice_bypassed,voice_short,voice_late,voice_concealed,voice_gap_resets,voice_restarts,voice_ring_full,voice_saturated,voice_delay_us` (empty cells with `--voice off`); the session JSON gains `"voice": { "profile", "less_delay", "delay_us", "proc_p99_worst_us", "proc_max_us", "wake_p99_worst_us", "concealed", "late", "gap_resets", "restarts", "ring_full", "saturated" }`. The per-second console line adds `voice gain <x> dB` only.

- [ ] **Step 1: Write failing tests:** `cli` — `voice_defaults_to_hand`, `voice_off_gives_none`, `less_delay_parses`, `voice_file_refuses_off`; `voice` — `parse_key_accepts_c_only`; **Review Focus 5** `full_queue_drops_without_blocking` (queue of 16 filled, the 17th `send` returns `false` at once); `voice_file` — `round_trip_keeps_length_and_tail` (1.37 s sine in → output length = input + 528 samples, no sample above −1 dBFS), **Review Focus 4** `stereo_float_and_24_bit_are_converted` and `wrong_rate_and_empty_are_refused` (temp WAVs written with `hound`: 44.1 kHz → error naming 44 100; 0 samples → error; stereo 16-bit, mono 24-bit and mono f32 → `Ok`, mixdown checked); `report` — `csv_row_has_header_column_count` (existing test, new columns), `voice_columns_empty_without_voice`.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-desktop` — expected: failures.
- [ ] **Step 3: Implement**; `cargo build -p pcphonic-desktop --release`.
- [ ] **Step 4: Run** the tests — expected: pass. Manual check, no phone, nothing audible: `cargo run -p pcphonic-desktop --release -- voice-file crates/dsp/tests/fixtures/<clip>.wav target/measurements/voice-file-check.wav` prints the summary and writes the file (listened to only if the user chooses, on their own device).
- [ ] **Step 5: Update `dev-desktop`** (flags, `c⏎`, `voice-file`, CSV columns). `/review-realtime` (voice thread, waker, priority), `/tests`, commit `feat(desktop): voice thread, voice flags, compare key and offline voice-file`.

### Task 7: Voice diagnostics and Spanish strings (`crates/diagnostics`, `ui`, `apps/desktop`)

**Files:**
- Create: `crates/diagnostics/src/checks/{voice_quiet.rs,voice_clipping.rs}`
- Modify: `crates/diagnostics/src/{lib.rs,checks/mod.rs}`, `ui/src/i18n/es.json`, `apps/desktop/src/{net.rs,run.rs,report.rs}`, `docs/DESIGN.md` §8 (two rows)

**Interfaces:**
- Consumes: Task 5 `VoiceStats::{speech_rms_dbfs_1s, speech_clip_ratio_1s}`.
- Produces:
  - `Context` gains `voice_quiet_secs: Option<u32>` and `voice_clipping_secs: Option<u32>` (seconds of speech in a row, `None` when no Mic stream). `voice_quiet` (`QUIET_SECS = 10`, id `voice_quiet`, `diagnostics.voice_quiet.message`, no fix); `voice_clipping` (`CLIPPING_SECS = 5`, id `voice_clipping`, `diagnostics.voice_clipping.message`, no fix). Registry: appended after `virtual_mic`.
  - Desktop: `pub fn next_streak(streak: u32, second: Option<bool>) -> u32` (`None` = no speech that second → unchanged; `Some(false)` → 0; `Some(true)` → +1). Quiet second = `speech_rms_dbfs_1s < −45`; clipping second = `speech_clip_ratio_1s > 0.001`. The stats loop runs `run_all` each second and prints each problem id once per streak (`Voice check: voice_quiet`); the session JSON lists the ids seen.
  - `es.json`: the §9 strings exactly — `voice.clean` "Voz limpia", `voice.original` "Original", `voice.compare` "Comparar", `voice.profile.{ear,hand,table,far,auto}` "Pegado a la oreja" / "En la mano" / "Sobre la mesa" / "Lejos" / "Automático", `voice.denoise` "Quitar ruido de fondo", `voice.less_delay` "Menos retraso (quita menos ruido)", `diagnostics.voice_quiet.message` "Tu voz llega muy baja. Acerca el móvil a la boca o quítale la funda si tapa el micrófono.", `diagnostics.voice_clipping.message` "Tu voz llega saturada. Aleja un poco el móvil o habla un poco más bajo." (§9's `diag.` keys follow the existing `diagnostics.<id>.message` pattern).

- [ ] **Step 1: Write failing tests:** `voice_quiet_after_10_s` (9 → `Ok`, 10 → `Problem`, `None` → `Unknown`); `voice_clipping_after_5_s`; `registry_order` (updated list ending `…, "virtual_mic_missing", "voice_quiet", "voice_clipping"`); desktop `streak_ignores_seconds_without_speech`; `es_json_has_every_voice_key` (parse the file, every key above present and non-empty).
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-diagnostics -p pcphonic-desktop` — expected: failures.
- [ ] **Step 3: Implement**; add the two rows to DESIGN §8 ("Tu voz llega muy baja…", "Tu voz llega saturada…").
- [ ] **Step 4: Run** the same command — expected: pass.
- [ ] **Step 5: `/review-copy`, `/tests`, commit** `feat(diagnostics): voice too quiet and voice clipping checks`.

### Task 8: End-to-end test over in-process QUIC (`crates/transport` tests)

**Files:**
- Create: `crates/transport/tests/voice_e2e.rs`
- Modify: `crates/transport/Cargo.toml` (dev: `pcphonic-engine`, `pcphonic-dsp`)

**Interfaces:**
- Consumes: `tests/common/mod.rs` (`server_options`, `client_options`, `trusted`), Task 5 `receiver`/`receiver_with_voice`, `VoiceStage`, `Stats`; `engine::chirp::{chirp, detect}`; the phase-2 sender pattern of `tests/compare.rs` (absolute-deadline 10 ms sends).
- Produces: `#[ignore]` test `voice_chain_on_vs_off` — the PC `Server` with a test `MicSink` wrapping `NetSide::on_quic_datagram`; a fake phone `PhoneEndpoint` sending 60 s of synthetic voice with a 50 ms 500 Hz–8 kHz chirp every 2 s, 480-sample PCM frames every 10 ms; a voice thread running `run_once` (chain on); a 10 ms ticker thread calling `AudioSide::fill` and keeping the output with the PC time of each sample. Run twice: `voice: None` and `VoiceConfig { profile: Hand, less_delay: false, denoise: true }`. Prints and writes `target/measurements/phase3-e2e.json`.

- [ ] **Step 1: Write the test** with these assertions: method A `total` p50 (on − off) ≤ 12 ms and p99 (on − off) ≤ 14 ms; `lost`, `silence_frames`, `frames_shed` per minute equal within ±1 (concealed frames count as lost); chirp positions found with `detect` at the playout output: mean (on − off) = `voice.delay_us` ± 1 ms; `voice.wake` p99 ≤ 1 ms; `voice.process` p99 ≤ 1 ms and max ≤ 3 ms (release).
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-transport --release --test voice_e2e --run-ignored only --no-capture` — expected: pass, ≈ 2 min. If the wake-up p99 fails, apply the §2.b fallback (stage in the receive task on a dedicated single-thread runtime) as a new TDD sub-task before continuing.
- [ ] **Step 3: `/review-realtime`, `/tests`, commit** `test(transport): voice chain on/off end-to-end over in-process QUIC`.

### Task 9: Experiment E1, measurements and docs

**Files:**
- Create: `apps/desktop/src/soak.rs`, `docs/measurements/2026-12-phase3.md`, raw JSON under `docs/measurements/2026-12-19-phase3/`
- Modify: `apps/desktop/src/{cli.rs,main.rs,run.rs,devices.rs,measure.rs}`, `docs/DESIGN.md` (§5 chain and noise table, §6 metadata, §11 phase 3 status), `.claude/skills/measure-latency/SKILL.md`, `.claude/skills/debug-audio/SKILL.md` (voice stats and `voice-file`), `CLAUDE.md` (structure: `crates/dsp` voice chain, engine voice stage, desktop voice thread)

**Interfaces:**
- Consumes: Task 6 output path, Task 8 results, Task 4 timing.
- Produces:
  - Hidden flag `--output-frames <n>` on `run`, `measure cable` and `soak` → `cpal::BufferSize::Fixed(n)` instead of `low_latency_config`'s choice (`devices::config_with_frames(cfg, Option<u32>) -> StreamConfig`).
  - Hidden command `soak --minutes <m> [--output-frames <n>]`: the real `Renderer` into "CABLE Input" fed in-process (a fake phone pushing a 440 Hz sine through `NetSide` every 10 ms on the PC clock, clock offset set to 0), while "CABLE Output" is recorded and scanned for discontinuities (sample step > 1.5× the sine's largest step = one underrun). Prints and writes `{ output_frames, ring_frames, output_latency_p50_us, p99_us, health_errors, silence_frames, discontinuities }`. Never touches the physical speakers or the VB-CABLE driver settings.

- [ ] **Step 1: Write failing tests:** `output_frames_flag_is_hidden_and_parses`; `soak::count_discontinuities` (a synthetic sine with 3 inserted gaps → 3; clean sine → 0).
- [ ] **Step 2: Implement**, run `cargo nextest run -p pcphonic-desktop` — expected: pass.
- [ ] **Step 3: E1 runs** (nothing else using VB-CABLE): `measure cable --runs 20` with default and `--output-frames 240`; `soak --minutes 30` with each. Adopt 240 (new default in `low_latency_config`) only if it saves ≥ 5 ms with zero extra underruns (discontinuities, health errors and silence frames all equal); otherwise record why not. Smaller rings are tried only if 240 is adopted.
- [ ] **Step 4: Measurements file:** §6 table filled with the measured figures (Task 4 timing, Task 8 on/off deltas and chirp delay, wake-up p99, E1), the golden-test values that set regression floors (Task 3), and each criterion pass/fail. Numbers only, no audio.
- [ ] **Step 5: Docs:** DESIGN §5 — chain order of spec §5 (gain early, limiter last, "Original" through the limiter), RNNoise as the default denoiser with DF3 as a later "strong" candidate; §6 — sensor events travel as `MicEvent` (Mic kind 1); `measure-latency` — phase-3 steps: `voice_timing` and `voice_e2e` commands, `--voice off` for A/B, `voice_delay_us` included in method A's total, E1 `soak`; `debug-audio` — the voice CSV columns and `voice-file`; CLAUDE.md structure lines.
- [ ] **Step 6: `/review-realtime` (soak renderer), `/tests`, commit** `docs: phase 3a measurements, experiment E1 and design updates`.

### Task 10: `MicEvent` datagram and event path (`crates/proto`, `crates/engine`, `crates/transport`) — 3b, unattended

**Files:**
- Modify: `crates/proto/src/{datagram.rs,version.rs}`, `crates/proto/tests/vectors/phase2.txt` (append only), `fuzz/corpus/datagram_decode/` (seed), `crates/engine/src/{receiver.rs,voice.rs}`, `crates/transport/src/client.rs`

**Interfaces:**
- Produces:
  - `datagram.rs`: `KIND_MIC_EVENT: u8 = 1`; `#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub struct MicEvent { pub event_seq: u16, pub capture_time_us: u64, pub kind: u8, pub value: i16 }` (body 13 bytes, little-endian like the Mic frame); `Datagram::MicEvent(MicEvent)`; `pub fn encode_mic_event(e: &MicEvent, out: &mut [u8]) -> Result<usize, DatagramError>`; `pub mod event_kind { PROXIMITY = 0, POSTURE = 1, HANDLING = 2, OWN_VIBRATION = 3 }` (never reused; unknown kinds decode fine and are ignored by the consumer).
  - `version.rs`: `PROTO_MINOR` 0 → 1. **Gate:** the phone sends `MicEvent` only when the PC's `Hello.minor ≥ 1` (a PC that decodes kind 1); `PhoneSession::pc_minor(&self) -> u8`.
  - engine: ring A carries `pub enum VoiceItem { Frame(Frame), Event(MicEvent) }`; `NetSide` de-duplicates by `event_seq` (last 16 seen) before the ring; without voice, events are dropped uncounted; `VoiceStage` keeps the latest state per kind for Task 11 (`pub struct SensorState { near: Option<bool>, posture: Option<u8>, handling: bool, vibrating: bool }`, `fn sensor_state(&self) -> SensorState`).

- [ ] **Step 1: Write failing tests:** `mic_event_round_trip` (proptest); `mic_event_vector` (new line `dg_mic_event …` appended, decodes and re-encodes); `unknown_event_kind_decodes`; `truncated_mic_event_is_error`; engine `repeated_event_delivered_once`, `event_reaches_stage_before_next_frame`, `events_without_voice_are_not_counted_ignored`; transport loopback `pc_minor_is_reported`.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-proto -p pcphonic-engine -p pcphonic-transport` — expected: failures.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same command — expected: pass.
- [ ] **Step 5: `/review-protocol` (kind 1, minor bump and gate, vectors), `/review-realtime`, `/tests`, commit** `feat(proto): MicEvent datagram for phone sensor events`.

### Task 11: Automatic profile and handling ducking (`crates/dsp::voice::auto`, `crates/engine`) — 3b, unattended

**Files:**
- Create: `crates/dsp/src/voice/auto.rs`
- Modify: `crates/dsp/src/voice/{mod.rs,chain.rs}`, `crates/engine/src/voice.rs`, `apps/desktop/src/{cli.rs,voice.rs}` (`--voice auto`, now the default)

**Interfaces:**
- Consumes: Task 10 `SensorState`; Task 4 `VoiceCommand`, `ProfileId`.
- Produces: `pub struct AutoProfile`; `new()`; `update(&mut self, s: &SensorState, vad: f32, speech_rms_dbfs: f32, now_frames: u64) -> Option<ProfileId>` (rules of §8 3b.3: near + still → Ear; handheld → Hand; lying still + far → Table; Table + speech level < −45 dBFS for 5 s → Far; a change needs 2 s of the new condition and is applied only while VAD < 0.3); `user_override(&mut self)` (automatic choice off until `reset_session`); `VoiceCommand::SetAuto(bool)`; `VoiceChain::set_extra_atten_db(&mut self, db: f32)` (handling: +10 dB denoiser attenuation during the span plus 100 ms, ramped). `VoiceStage` runs `AutoProfile` per frame and applies its result as `SetProfile`; a `SetProfile` from the console counts as the user's choice.

- [ ] **Step 1: Write failing tests:** `near_and_still_is_ear`, `handheld_is_hand`, `lying_far_is_table`, `table_and_quiet_5_s_is_far`, `hysteresis_2_s`, `never_switches_during_speech`, `user_choice_wins_until_session_end`, `handling_adds_10_db_plus_100_ms`, and in the stage `auto_switch_is_click_free` (Task 4 click bound).
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-dsp -p pcphonic-engine` — expected: failures.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same command — expected: pass.
- [ ] **Step 5: `/review-realtime`, `/tests`, commit** `feat(dsp): automatic voice profile from phone sensors`.

### Task 12: Phone sensors and mic-source switch (`apps/mobile`) — 3b, unattended code

**Files:**
- Create: `apps/mobile/android/app/src/main/java/app/pcphonic/Sensors.kt`, `apps/mobile/android/app/src/test/java/app/pcphonic/SensorsTest.kt`
- Modify: `apps/mobile/rust/src/{api.rs,net.rs,sendloop.rs,capture.rs,tests.rs}`, `MicService.kt`, `MainActivity.kt`, `Engine.kt`, `res/values/strings.xml`, `res/values-es/strings.xml`

**Interfaces:**
- Consumes: Task 10 `MicEvent`, `encode_mic_event`, `PhoneSession::pc_minor`.
- Produces:
  - UniFFI `sensor_event(kind: u8, value: i16, time_us: u64)` (low-rate state; queued to the send thread; each event sent before the next Mic frame and repeated in the next two `MicEvent` datagrams with the same `event_seq`; nothing sent when `pc_minor < 1` or no connection).
  - `InputPreset` gains `VoiceRecognition` (AAudio `VoiceRecognition`); value order unchanged.
  - `Sensors.kt`: pure `class PostureReducer` (`fun onAccel(x, y, z, tNs): List<SensorEvent>` → posture 0 handheld / 1 lying still / 2 moving and handling start/end; thresholds as named constants with one-line reasons) and the Android wrapper registering proximity "on change" and the accelerometer at `SENSOR_DELAY_GAME` with batching while `MicService` streams; no permission, no `HIGH_SAMPLING_RATE_SENSORS`.
  - Debug-only mic-source selector on the main screen (`BuildConfig.DEBUG`): `UNPROCESSED` when `AudioManager.getProperty(PROPERTY_SUPPORT_AUDIO_SOURCE_UNPROCESSED) == "true"`, else `VOICE_RECOGNITION`, or `VOICE_COMMUNICATION`; passed to `start()`. Strings `mic_source_testing` "Fuente del micrófono (pruebas)" / "Mic source (testing)", absent from release UI.

- [ ] **Step 1: Write failing tests:** Rust host `events_sent_before_next_frame_and_repeated_twice`, `no_events_to_minor_0_pc` (loopback `Server` with minor 0); JVM `SensorsTest`: `still_on_table_is_lying_still`, `shaking_starts_and_ends_handling`, `hand_tremor_is_handheld`.
- [ ] **Step 2: Run** `cargo nextest run -p pcphonic-mobile` and `./gradlew testDebugUnitTest` (from `apps/mobile/android`) — expected: failures.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same plus `./gradlew assembleDebug assembleRelease` — expected: pass; the release APK's strings do not show the selector.
- [ ] **Step 5: `/review-permissions` (no new permission), `/review-copy`, `/review-realtime` (send thread), `/tests`, commit** `feat(mobile): sensor events and a debug mic-source switch`.

### Task 13: Listening-test tooling (`apps/desktop`) — 3b, unattended code

**Files:**
- Create: `apps/desktop/src/listen.rs`
- Modify: `apps/desktop/Cargo.toml` (`ebur128 = "0.1.11"`), `apps/desktop/src/{cli.rs,main.rs}`

**Interfaces:**
- Produces: hidden `listen record --seconds <s> --label <text>` (records "CABLE Output" into `target/measurements/listening/<label>.wav`; refuses any other directory); hidden `listen prepare` (normalises every recording in that folder to −18 LUFS integrated, writes shuffled copies `A.wav…` and `key.json` mapping letters to labels, in the same git-ignored folder). `pub fn normalise(x: &mut [f32], target_lufs: f64) -> f64` (gain applied, never above −1 dBFS: peak-limited by scaling down); `pub fn shuffle(labels: &[String], seed: u64) -> Vec<(char, String)>`.

- [ ] **Step 1: Write failing tests:** `normalise_hits_minus_18`, `normalise_never_exceeds_ceiling`, `shuffle_is_a_permutation`, `record_refuses_paths_outside_listening_folder`.
- [ ] **Step 2–4:** run `cargo nextest run -p pcphonic-desktop` (fail), implement, run (pass).
- [ ] **Step 5: `/tests`, commit** `feat(desktop): listening-test recording and blind preparation`.

### Task 14: On-device run and listening test (user present / phone)

**Precondition:** the user is present and says go; tasks 1–13 done. Nothing here runs unattended. No physical speakers: the user listens to the shuffled WAVs on their own device, when and where they choose.

**Files:**
- Modify: `docs/measurements/2026-12-phase3.md` (3b section), `apps/mobile/rust/src/api.rs` and `MicService.kt` (default source, if changed), `docs/DESIGN.md` §5 (the 14T Pro source decision), `.claude/skills/measure-latency/SKILL.md`

- [ ] **Step 1: Sensors on the phone:** stream with `--voice auto`; ear, hand, table, far and picking the phone up → the console shows the matching profile changes, never mid-word; record pass/fail per case.
- [ ] **Step 1b: Re-run after the D1–D3 fixes (review I1, M3, M4).** With `--voice auto`. First add the 1 s speech level (`VoiceStats::speech_rms_dbfs_1s`, today read only by the quiet-voice check) as a per-second CSV column, e.g. `voice_speech_rms_dbfs`, so it can be read back:
  - Read that speech level at the ear and in a pocket (front and back, walking), talking normally and softly, with **both** sources (`VOICE_COMMUNICATION`, and `UNPROCESSED` or `VOICE_RECOGNITION`).
  - Set `CLOSE_VOICE_DBFS` / `CLOSE_VOICE_EXIT_DBFS` from those figures (one bar per source if they differ by more than a few dB). The current −32 / −36 dBFS assume −25 at the ear and −40 in a pocket, which were never measured.
  - Re-check every posture case of Step 1, plus: a slide on a rough surface, typing on the phone while it lies on the table, and a steady hand held while reclined for 60 s (log the per-window spread).
  - Record the figures and the pass/fail per case in measurements §6.
- [ ] **Step 2: Listening test (§8 3b.5):** the user reads the same 30 s text in two rooms (quiet; fan/TV on); four conditions: source {UNPROCESSED (or VOICE_RECOGNITION), VOICE_COMMUNICATION} × chain {`--voice hand`, `--voice off`}, each recorded with `listen record`; then `listen prepare`. The user ranks A–D; only the ranking and the chosen defaults go in the measurements file. Recordings stay in `target/measurements/listening/`.
- [ ] **Step 3: Decide the default source:** UNPROCESSED unless the ranking prefers VOICE_COMMUNICATION (§8 3b.4); change the default in `EngineConfig`/`MicService` only then, rebuild, `./gradlew testDebugUnitTest assembleDebug`.
- [ ] **Step 4: `/measure-latency` device run** (method A, chain on vs `--voice off`, 10 min each, same room and wifi) → confirm §6 on the real path: on − off within p50 ≤ 12 ms, p99 ≤ 14 ms; `voice_late` ≈ 0 (else the 1-frame reorder window decision of §2.b); `voice_concealed` and loss reported.
- [ ] **Step 5: Docs and commit:** measurements 3b section, DESIGN §5 source decision, `measure-latency`. `/review-copy` (if strings changed), `/tests`, commit `docs: phase 3b device run, listening test and mic source`.
