# Phase 3 — voice quality: design

Date: 2026-12-19. Status: approved by the controller (the user pre-approved the designs of this phase).
Amended in Task 9 (end of 3a) with the controller's rulings from Tasks 1–8, each marked *Amended in Task n* where it
applies: biquad state (§2.c), concealment joins, playout and late stand-ins, sequence bound, denoiser reset (§2.b),
leveler energy gate, deadband and guard hold, de-esser band and gate, compressor (§5), de-esser, concealment and
end-to-end rows (§7), and two risks (§10). Measurements: `docs/measurements/2026-12-phase3.md`.
Scope: phase 3 of `docs/DESIGN.md` §11: the voice chain on the PC, profiles, sensors and vibrations.
Builds on phase 2 (`2026-12-18-phase2-secure-connection-design.md`): transport, pairing, jitter buffer, playout and
clock sync stay as they are. What changes is what happens to the voice between "frame received" and "frame queued
for playout", plus (in 3b) a little metadata from the phone.
**Ruling (no physical speakers):** no test in this phase plays sound through the PC's physical speakers. Tests run
in-process or into VB-CABLE. The listening test (3b) writes WAV files; the user plays them when and where they choose.
**Ruling (personal data):** recordings of the user's voice are personal data. They stay in the git-ignored
measurement folder and are never committed, attached to reports or logged. Committed fixtures are synthetic or
public-domain/CC0.

Decisions are written as **Decision: … — why — cost if wrong.** Library facts were checked on 2026-12-19 with
`cargo info`, the crate sources in the cargo registry and context7. The builder re-checks them before writing code.

---

## 1. Intent, goals, non-goals, anti-goals

**Intent.** Phase 1 ended with a voice that the user described as "superflojo" (much too quiet) and distorted. The
measurements agree: the phone captured at about −30 to −45 dBFS, and the phone's `VOICE_COMMUNICATION` processing
removed a steady tone after ~3 s. After phase 3, what reaches Discord is loud enough, steady in level, free of
background noise and never clipped. All of that happens on the PC, and it costs a small, stated and bounded delay.

**Goals**
- A voice chain on the PC (`crates/dsp::voice`) that runs on every Mic frame before the jitter buffer: high-pass,
  noise removal, level control, EQ, de-esser, compressor and limiter.
- Output level: speech at about −18 LUFS whether the phone captures at −45 or −20 dBFS. Output peaks never above −1 dBFS.
- Profiles as plain data (ear, hand, table, far). Profile changes and the "original / clean" comparison switch
  without clicks.
- Every stage measured: added delay, processing time, gain, gain reduction, clipping at the input. The numbers go to
  the stats/CSV (Advanced and diagnostics only).
- Objective "golden" tests with numeric pass criteria, run in CI without a phone or a person (3a).
- Phone sensors (proximity and movement) pick the profile and flag handling noise; the mic source is chosen with a
  listening test (3b).

**Non-goals (later phases or never in phase 3)**
- Opus, FEC, packet duplication, 20 ms frames (§2.d).
- DeepFilterNet as the default denoiser (§2.a). It stays a measured candidate for a later "strong" mode.
- Dereverberation as its own stage, voice calibration ("read this sentence") and a GPU "Studio" mode (phase 6).
- Echo cancellation and speaker mode (phase 4).
- The Tauri UI, the compare button in a window, settings sync (phase 5). Phase 3 uses CLI flags and a console key.
  The Spanish strings the phase-5 UI will need are listed in §9.
- Fixing the bursty-wifi delay (phase-1 network finding). It stays open and is not mixed with this work.

**Anti-goals** (failure even if it works)
- Any allocation, lock, log or I/O on the cpal audio thread, or in the voice stage's per-frame code after warm-up.
- Gain that rises during silence and brings up the room noise ("breathing").
- Any output sample above the limiter ceiling, or any NaN or infinity leaving the chain.
- Heavy processing on the phone (principle 6). The phone only reads sensors at a low rate and sends events.
- Numbers, "dB", "LUFS" or "noise suppression" in normal user-facing text.
- More delay than §6 states, without a recorded and accepted reason.

## 2. Approaches considered

### 2.a Noise removal

| Option | Delay | CPU (one core) | Licence, packaging | Quality |
|---|---|---|---|---|
| **A. `nnnoiseless` 0.5.2 (Rust port of RNNoise)** | 10 ms (480-sample frame, 960-sample window: STFT overlap-add, no lookahead) | Small (RNNoise is about 1–2 % of a core in C; the Rust port may be a few times slower, still < 10 %) | BSD-3-Clause, on crates.io. Deps: `easyfft` → `rustfft`/`realfft`/`generic_singleton`, all MIT OR Apache-2.0 | Good on steady noise (fan, hum, street), weaker on keyboard clicks and babble. Can sound "watery" on heavy noise |
| B. DeepFilterNet3 (`deep_filter`, tract) | DF3: STFT 10 ms + 2 lookahead hops of 10 ms = **30 ms**. DF3 "ll" (low latency): 10 ms | Real-time factor roughly 0.1–0.2 on a laptop core (DF3 paper claim, not measured here); tract plans and tensors per call | Code and weights MIT OR Apache-2.0. But `deep_filter` 0.2.5 on crates.io has **no** `tract` module (checked in the crate source): real-time inference needs the GitHub `libDF` as a git dependency, which `deny.toml` rejects (`unknown-git = "deny"`), or vendoring the model and code | Clearly better on non-steady noise and some reverberation |
| C. Classic spectral subtraction / Wiener filter, written by us | 10 ms (same STFT) | Tiny | Ours | Musical noise, poor on anything not steady |

**Decision: default = A (`nnnoiseless`, `default-features = false`) behind a `Denoiser` trait — why: it fits the
latency budget, comes from crates.io with allowed licences and allocates only when it is built (state `Box`ed in
`DenoiseState::new()`, fixed arrays inside `process_frame`). DF3 costs 20 ms more delay, or needs a git dependency for
the low-latency model — cost if wrong: with real phone noise, RNNoise sounds watery and we add the DF3-ll backend
behind the same trait (a later "Quitar más ruido" option), after vendoring it and passing the same allocation and
delay tests.**

One catch was found in the source: `easyfft` keeps its FFT scratch buffers in a **thread-local map that is filled on
the first call on each thread**, and looks it up (`RefCell` borrow plus a hash lookup, no lock) on every call. So the
denoiser must always run on one thread and be warmed up there before audio flows. That is one of the reasons for §2.b.

### 2.b Where the chain runs

| Option | For | Against |
|---|---|---|
| A. Inside the cpal callback, after playout | Sees the final continuous stream (losses already concealed, drift already corrected) | Adds CPU to the thread that must never miss a deadline. The first denoiser call allocates (thread-local scratch). WASAPI callback sizes are not always 480, so the denoiser would need a re-blocking FIFO that adds up to 10 ms |
| B. Inline in `EngineSink::on_datagram` (tokio worker, Mic lock held) | No extra thread, no hand-off | Two tokio workers → the denoiser state would move between threads (scratch warm-up twice, allocation on a worker at a random moment). A burst of 10 frames holds the Mic lock for ~5 ms and delays clock pongs |
| **C. A dedicated voice thread between the network and audio sides** | One fixed thread: warm-up once, no lock, no shared CPU with the callback. Frames arrive in 480-sample blocks, exactly the denoiser frame, so no re-blocking | One extra hand-off (wake-up latency) and one more ring |

**Decision: C — a `pcphonic-voice` thread: `NetSide` → ring → `VoiceStage` → ring → `AudioSide` — why: it keeps the
audio callback exactly as it is today, gives the denoiser one thread, and needs no re-blocking. The voice thread is
raised with `audio_thread_priority` (already in the tree through cpal's `realtime` feature, MPL-2.0, allowed),
`NetSide` calls `Thread::unpark()` after each push, and the thread waits with `park_timeout(5 ms)` — cost if wrong:
if the wake-up p99 is above 1 ms (§7), we move the stage into the tokio receive task with a dedicated single-thread
runtime, which keeps the same `VoiceStage` code.**

What C means for the DSP: the chain delays content by 528 samples (§6), so the chain's time has to stay continuous.
If the stage only processed the frames that arrive, a lost frame N would become two artefacts: the playout's
concealment in slot N, and a hard splice in(N−1)→in(N+1) landing inside processed frame N+1.

**Sequence rule (one function, shared with `receiver.rs`).** Let `d = seq.wrapping_sub(expected) as i32`, where
`expected` = last accepted seq + 1. The constants `RESTART_BEHIND_FRAMES` (100) and `RESTART_AHEAD_FRAMES` (300) move
from `receiver.rs` into one shared `engine::seq` module, used by both:

| `d` | Meaning | Stage action | Counter |
|---|---|---|---|
| 0 | in order | process | — |
| 1 ..= 5 | small gap (k = d frames lost) | feed k **concealment frames** into the chain, then process the real frame | `voice_concealed += k` |
| 6 ..< 300 | long gap | reset the chain (§5 session-reset rules), process the frame, push it as is; the playout handles the gap as today | `voice_gap_resets += 1` |
| ≥ 300, or ≤ −100 | phone restarted its counter | reset the chain, re-anchor `expected`, process the frame (`receiver.rs` re-anchors on the same frame) | `voice_restarts += 1` |
| −99 ..= −1 | late or duplicate | drop it, never processed | `voice_late += 1` |

No frame is ever held, so a stream can never be silenced for good: at worst one frame is dropped, and a restart
re-anchors at once.

**Decision: concealment inside the stage, for gaps of up to 5 frames (50 ms) — why: the chain's content stays
aligned with its timestamps, so a loss is one artefact instead of two. Beyond 50 ms the gap is silence anyway, and
resetting is cleaner than synthesizing — cost if wrong: if 50 ms is too short for the bursty-wifi pattern (clumps
every ~100 ms are late, not lost, so they do not count as gaps), raise the bound; it is one constant.**
Concealment frame j of k (j = 1..k): the last real *input* frame (kept raw before the chain) times a linear fade from
1 − (j−1)/2 to 1 − j/2, so it fades out over the first two frames, and zeros after that. Each one is pushed to ring
B with seq N+j−1 (seq, capture and send times interpolated at 10 ms steps, arrival = the revealing frame's arrival) and a
new `Frame::concealed` flag. The playout plays it like a received frame and so inserts no silence of its own for
that slot. `AudioSide` adds concealed frames to `Stats::lost`, so the loss figures keep today's meaning. A real
frame N that arrives after its slot was concealed is dropped as late.

Amendments from the build (Tasks 5 and 8):
- **Joins.** Every join between real and concealment audio gets a 120-sample (2.5 ms) equal-power crossfade. The
  continuation is clamped to the peak of the last real frame's tail. The peak at a join is at most 1.0× that of the
  surrounding real frames, on voiced, unvoiced and mixed content.
- **Playout.** Concealment frames go through `Playout::push_concealed`. They are stored in their slot and play,
  but they are not arrivals, so they never enter the arrival-spread / target estimator. Their timestamps are made
  up: fed to the estimator, a frame concealed for a k-frame gap looked k × 10 ms late and raised the target from 2
  to 4 frames (p99 +20.9 ms in the Task 8 loss run).
- **Late stand-ins.** A concealment frame that reaches the playout after its slot already played (the slot was
  counted as missing, so in `lost`) is dropped and **not** counted in `late`. One lost frame is counted once.
  A late *real* frame still counts in `late`.
- **Sequence bound.** `d ≤ −100` (the table) is 99 or more frames behind the highest frame seen.
  `receiver.rs`'s stream tracking adopted the same shared rule (`engine::seq::classify`); it used to restart at
  100 behind the highest, so its bound moved by one frame.
- **Denoiser reset.** The session-reset rules reset RNNoise by running 8 silent frames through it (~0.3 ms).
  `DenoiseState::default()` is crate-private in `nnnoiseless` 0.5.2, and `new()`/`clone()` allocate. The input,
  pitch and overlap-add history are cleared (residue −109 dBFS); the GRU state is not identical to a fresh one.

**Decision: late or duplicate frames are dropped, not reordered — why: QUIC datagrams on a LAN almost never
reorder, and holding frames would add delay — cost if wrong: if `voice_late` is not ~0 on device runs, add a 1-frame
reorder window (+10 ms).** Frames shorter than 480 samples (possible on the wire, never sent by phase-1/2 phones) skip the
denoiser and are counted (`voice_short`). The session marker (`len == 0`) resets every stateful stage. It also clears the leveler's
loudness window but keeps its gain (§5), and it clears `expected`.

### 2.c Building blocks: ours or crates

| Block | Pick | Why |
|---|---|---|
| Biquads (HPF, peaking, shelves, de-esser detector, K-weighting) | **Ours** (RBJ cookbook, transposed direct form II, `f32` samples, state and coefficients in `f64`. Amended in Task 1: an `f32` state left low-frequency noise at about −50 dB) | ~60 lines. `biquad` 0.6 exists (MIT OR Apache-2.0) but we need coefficient ramps and K-weighting anyway |
| Leveler (loudness AGC), de-esser, compressor, limiter | **Ours** | Each is 50–150 lines, must be allocation-free and fit our frame model; crates in this space are either plugin frameworks or allocate |
| Loudness meter | **Ours** for the real-time leveler (K-weighting = 2 biquads, mean square over 400 ms blocks), **`ebur128` 0.1.11 (MIT) as a dev-dependency oracle** | Real-time needs one tiny fixed-size meter. `ebur128` is the reference for tests: our meter must agree within 0.5 LU |
| Allocation check in tests | **`allocation-counter` 0.8.1 (MIT/Apache-2.0)**, dev-dependency | `assert_no_alloc` is BSD-1-Clause (not on our allow list), and a hand-written counting allocator needs `unsafe`, forbidden in `crates/` |
| WAV in/out for the offline command and fixtures | **`hound` 3.5.1 (Apache-2.0)** in `apps/desktop` and as a dev-dependency of `crates/dsp` | Standard, small |

**Decision: everything on the audio path is ours except the denoiser — why: allocation-free, testable and owned
code, with crates only as test oracles — cost if wrong: a subtle DSP bug (for example a filter that goes unstable on a
coefficient ramp). The golden tests (§7) and property tests are there to catch it.**

### 2.d Opus

Phase 1/2 send raw PCM (768 kbit/s), which is trivial for a LAN or a cable. Opus would add encode work on the phone,
2.5–5 ms of codec delay, and loss that the PC chain then has to live with. None of the phase-3 problems come from the
link format: the low level and the processing come from the phone's capture, and the chopping came from bursty
wifi. **Decision: Opus is out of phase 3 — why: it adds delay and phone work and does not solve this phase's
problem — cost if wrong: if a 3b device run shows that PCM itself suffers (for example loss when the wifi is busy), Opus
with in-band FEC becomes a separate network-robustness task, with its own spec and latency measurement.**

## 3. Architecture and data flow

```
phone ── QUIC datagram (Mic frame, PCM i16, 480 samples) ──▶ NetSide (tokio worker)
                                                              │  rtrb ring A (Frame, Copy) + unpark
                                                              ▼
                                         VoiceStage on the "pcphonic-voice" thread
                                         i16→f32 ▸ input meter/clip count ▸ chain (§5) ▸ f32→i16
                                                              │  rtrb ring B (Frame)
                                                              ▼
                       AudioSide (cpal callback): jitter buffer ▸ playout (drift, concealment) ▸ VB-CABLE
control: CLI/console ──▶ rtrb command queue ──▶ VoiceStage (profile, bypass, denoise on/off)
stats:   VoiceStage ──▶ atomics in Stats ──▶ per-second CSV/JSON (numbers only)
```

- **`crates/dsp::voice`** (no I/O, no platform): `Biquad`, `Leveler`, `DeEsser`, `Compressor`, `Limiter`,
  `Denoiser` trait + `RnnDenoiser`, `VoiceChain`, `VoiceProfile`, `ChainReport`. `VoiceChain::process(&mut [f32; 480],
  &mut ChainReport)` has bounded work and never allocates after `VoiceChain::new()` + `warm_up()`.
- **`crates/engine::voice`**: `VoiceStage` owns ring A's consumer, ring B's producer, the chain and the command queue.
  `run_once()` drains ring A, processes and pushes. It is a plain function that tests call directly, with no thread.
  `receiver()` gains a `voice: Option<VoiceConfig>`. With `None` the rings join directly as today (bypass for A/B
  latency measurements).
- **`apps/desktop`**: spawns the voice thread, warms the chain on it, promotes its priority, wires `unpark`, adds the
  flags in §8 and the offline `voice-file` command.
- **Commands** (`VoiceCommand`, `Copy`): `SetProfile(ProfileId)`, `SetBypass(bool)`, `SetDenoise(bool)`. The stage
  applies them at a frame boundary. Coefficients are computed on the voice thread (no allocation, just arithmetic)
  and ramped over 20 ms. The compare switch uses a 10 ms equal-gain crossfade between the chain and a **delay-matched**
  dry path, both ahead of the limiter (§5 steps 9–10), so toggling never jumps in time and is never unprotected.
- **Samples stay `i16` in both rings** (the `Frame` type is unchanged). The chain works in `f32` on [−1, 1]. The
  denoiser is fed ×32768, as `nnnoiseless` expects. The final conversion rounds and saturates.
- **Stats** (new atomics in `engine::Stats`, `f32` as bits): input peak/RMS dBFS, input clip count (|s| ≥ 32 700),
  VAD probability, leveler gain, compressor/de-esser/limiter gain reduction, short-term output loudness, processing
  time per frame (max and a p99 over the last second from a fixed 128-bucket histogram), wake-up delay, frames
  bypassed, `voice_short`, `voice_late`, `voice_concealed`, `voice_gap_resets`, `voice_restarts` (§2.b), and `voice_delay_us` (the fixed algorithmic delay, added to method A's total so that
  the measured end-to-end figure stays honest).

## 4. Profiles as data

`VoiceProfile` is a plain `Copy` struct of numbers (`serde`-derivable for later, no file in phase 3). The built-in
profiles are `const` values in `crates/dsp::voice::profiles`. `ProfileId` is `Ear | Hand | Table | Far`. On the wire
(3b) it is a `u8` whose values are never reused, under the same rule as `ModuleId`.

| Field | Ear (pegado a la oreja) | **Hand (default)** | Table (sobre la mesa) | Far (lejos) |
|---|---|---|---|---|
| HPF corner | 100 Hz | 80 Hz | 80 Hz | 90 Hz |
| Low shelf 200 Hz | −4 dB (proximity bass) | 0 | 0 | +1 dB |
| Mud cut, peaking Q 1.0 | 300 Hz −2 dB | 300 Hz −3 dB | 250 Hz −4 dB (table resonance) | 300 Hz −3 dB |
| Presence, peaking Q 0.8 | 4 kHz +2 dB | 4 kHz +3 dB | 3.5 kHz +4 dB | 3.5 kHz +5 dB |
| Air, high shelf 10 kHz | 0 | +1.5 dB | +2 dB | +2 dB |
| Denoise max attenuation | 20 dB | 25 dB | 30 dB | 30 dB |
| Leveler max gain | +24 dB | +30 dB | +36 dB | +36 dB |
| De-esser max reduction | 6 dB | 8 dB | 6 dB | 4 dB |

## 5. The chain: exact order and default parameters (profile Hand)

Order, per 480-sample frame:

1. **Input meter** (pre-chain): peak, RMS, clip count. No change to the signal.
2. **High-pass**: 4th-order Butterworth, 80 Hz (two biquads, Q 0.5412 and 1.3066). Removes handling rumble, table
   knocks and mains hum (50 Hz ≥ 15 dB down). Group delay at voice frequencies < 1 ms.
3. **Leveler gain** (the fix for "superflojo"): the leveler's current gain `g` is applied here, *before* the
   denoiser, with a per-sample ramp toward the new value at each frame. The measurement is in step 5.
4. **RNNoise**, which **always runs** in every mode, because the leveler and the auto profile need its VAD. Input ×32768,
   output ÷32768. It returns the VAD probability (0–1) for the current input frame. What happens to its audio:
   - *Clean mode (denoiser on):* out = wet + a·dry, with the dry path (after `g`) delayed by exactly 480 samples and
     a = 10^(−25/20) (0.056). This attenuation limit keeps a natural room floor instead of dead silence and softens the
     watery sound. Algorithmic delay 480 samples (10 ms).
   - *Denoiser toggled off in clean mode:* the wet output is discarded and the 480-sample delay line stands in, so the
     total delay does not change. **Decision: constant delay when the denoiser is toggled — why: toggling must not
     shift the audio or reset the jitter buffer — cost if wrong: none for delay. The "less delay" mode below changes the
     delay and restarts the session.**
   - *"Menos retraso" mode:* the wet output is discarded and there is **no** delay line. Audio goes on undelayed, and
     only the VAD is used.
   **Decision: RNNoise always runs for its VAD, and the gain is applied before it — why: one detector for every
   mode. The VAD belongs to the current input frame, so it is never late relative to the undelayed path, and at most
   10 ms late relative to the delayed one, which a 3 s leveler cannot notice. With `g` in front, RNNoise sees speech
   at −45 dBFS as about −33 dBFS at the +12 dB starting gain, and near −18 LUFS once converged, which is the range its
   VAD was trained on — cost if wrong: if the VAD still fails on real quiet input, add an energy gate as a fallback (a
   block counts when it is 12 dB above the tracked noise floor). CPU is the same in every mode (§6).**
   Loop stability: `g` acts on the signal the leveler measures (step 5), so the leveler is a feedback loop. Its loop
   delay is ≤ 20 ms (one frame plus the denoiser), against a slew of 3 dB/s (12 dB/s at start), which means at most
   0.24 dB per loop delay. That is far from oscillation, and the clamp bounds it. **Peak guard:** if the post-gain
   peak going into RNNoise exceeds 0 dBFS in a frame, `g` drops 1 dB on the next frame, with no hold. RNNoise works
   in `f32`, so there is no clipping before it, and the limiter guards the output.
   *Amended after device run 2 (choppy voice in a noisy room):* in a blind test with fan/TV noise the take processed by
   the chain ranked last ("choppy voice") and the unprocessed one first; in a quiet room the chain ranked first. At a
   low signal-to-noise ratio RNNoise gates parts of words. Fix: **a speech level**. While the speaker is heard, the
   output moves toward the dry path: `out = wet + a·dry + k·(dry − wet)`, with `k = s − a` and `s = 10^(−12/20)`
   (`SPEECH_ATTEN_DB` = 12 dB, plus the same extra attenuation as `a`: handling spans and a lowered maximum). What
   RNNoise removed comes back at −12 dB (the gated syllables, and the noise under the voice, which the voice masks);
   speech that RNNoise kept stays at its level, so the leveler and the loudness do not change (an additive
   `wet + s·dry` made speech up to 1.9 dB louder and moved the leveler). `k` opens in 5 ms and closes in 20 ms.
   **The speaker is heard** (`SpeechGate`, on the input frame, one frame ahead of the delayed output) when the frame
   is *loud*, its 300 Hz–4 kHz energy (2nd-order Butterworth high- and low-pass) at least **4 dB** above that band's
   noise floor (the tracker of step 5: lowest 10 ms frame of the last 2 s, referred to the input before `g`), and
   RNNoise's VAD is **≥ 0.3** (or a VAD dip of up to 100 ms after such a frame, ended by any quiet frame), **inside a
   phrase**: a phrase starts at a loud frame with VAD **≥ 0.95** and ends after **150 ms** without speech. The energy
   gate keeps stationary noise out (RNNoise reads pink noise as speech); the phrase rule keeps out noise that is not
   stationary and that RNNoise half takes for speech (the energy gate with a VAD of 0.3 opened the level on 25 % of the pause
   frames of the device-run noise, 7 dB up there). Measured on a mix of the run-2 clean take and a looped segment of
   its real room noise (`--voice hand`; speech frames > 10 dB below the clean take's output): **1.0 % in 9 bursts
   before, 0.1 % in 2 after**; noise in the pauses −48.0 → −47.8 dB at the same speech level (SNR 29.8 → 29.6 dB).
   Spec gates unchanged (§7: pink noise-only reduction median 20.82 dB, fan 24.03 dB, both ≥ 20; regression floors met).
   Constants and the sweep: `target/measurements/device-run2/denoise-fix-report.md` (no audio in the repository).
   Click checks: the profile-switch test probes the floor with a tone its fake denoiser now calls non-speech (VAD 0),
   since a tone taken for speech sits at the speech level and the leveler's climb shows as a larger step that is no
   click; a separate test switches every profile pair with the speech level open and bounds each frame's largest
   step relative to its peak at 1.05× the tone's own (measured 1.011×; an unramped EQ gives 1.064×). Open items:
   +0.2 dB of pause noise on non-stationary noise, constants tuned on one 1-minute mix (Hand only), and a quiet talker
   whose VAD never reaches 0.95 gets no fill — to be checked by ear on the device.
5. **Leveler measurement**: K-weighted (BS.1770 pre-filter, 2 biquads) mean square of the post-RNNoise signal, over
   a 3 s sliding window of 100 ms blocks. A block counts only when its mean VAD is ≥ 0.6 and it is above −70 LUFS
   absolute. Target −18 LUFS. `g` is clamped to [−10, +30] dB (profile max, §4) and slews at +3 dB/s up and −10 dB/s
   down. The first 2 s of speech in a session go faster (+12 dB/s). With no counted block the gain **holds** (it never
   rises in silence). Starting gain +12 dB. A session marker clears the window but keeps `g`, since it is usually the
   same phone (my call, minor 11).
   *Amended in Task 4:*
   - **Energy gate (the step-4 fallback, adopted).** RNNoise's VAD reads 0.98–0.99 on steady pink noise, which broke
     the no-breathing row (+12.6 dB in 10 s). The leveler gets a frame's VAD only when the frame is ≥ 12 dB above
     the lowest 10 ms frame energy of the last 2 s (referred to the leveler's input). Digital silence neither sets
     the floor nor counts.
   - **Deadband.** Once settled, `g` does not move while the measured loudness is within ±0.5 dB of the target.
     Without it the gain reversed 12–14 times in 5 s by hundredths of a dB.
   - **Guard hold.** After a peak-guard drop, `g` does not rise for 1 s, so the guard and the slow rise do not take
     turns.
   - **Lowering the maximum is not ramped (deferred, Task 11).** When a profile change lowers the leveler maximum
     (for example Far +36 → Ear +24 dB), a gain above the new maximum is clamped at once and only the frame's 10 ms
     apply ramp smooths it. Manual profile changes are rare and moving the phone to the ear makes the input louder
     anyway. The automatic profile (Task 11) switches on its own, so Task 11 must ramp the drop (at the −10 dB/s
     slew or a 20 ms coefficient ramp) and its `auto_switch_is_click_free` test must include a switch from a
     profile at its maximum gain to Ear.
     *Amended in Task 11:* done. The gain falls to a lowered maximum at the −10 dB/s slew, and while it is above
     it the denoiser attenuation adds the excess, so the dry floor goes straight to the new profile's level instead
     of swelling for the 1.2 s the gain takes (Far → Ear: +10 dB of floor otherwise). Measured by
     `auto_switch_is_click_free` (2 kHz: RNNoise reads a steady 440 Hz tone as speech, so the VAD gate holds the switch).
6. **EQ** (profile): low shelf, mud cut, presence, air (§4). Peaking/shelf biquads, coefficient ramps of 20 ms.
7. **De-esser** (redesigned so it can trigger). Detector: the **ratio of sibilance-band energy to full-band energy**.
   - The band is 5–10 kHz (2nd-order high-pass at 5 kHz followed by a 2nd-order low-pass at 10 kHz).
   - Both envelopes are mean square, attack 1 ms, release 60 ms, so R = E_band / E_full ∈ [0, 1].
   - Voiced speech has R ≈ −20 to −35 dB, ordinary "s" about −8 to −4 dB, harsh "s" above −3 dB.
   - Threshold T = −6 dB, plus an absolute gate: E_band ≥ −45 dBFS, so quiet sibilants are left alone.
   - Gain reduction GR = clamp(2 × (R_dB − T), 0, max) with max = 8 dB (profile Hand). So R = −4 dB gives 4 dB of
     reduction, and R ≥ −2 dB gives the full 8 dB. The gain is smoothed with attack 1 ms and release 60 ms.
   - Applied as a dynamic high band: y = x + (g − 1)·HP₅ₖ(x), with g = 10^(−GR/20). No lookahead.
   The band edges and T are fixed. §4 tunes only the max.
   *Amended in Tasks 2 and 4:* HP₅ₖ is the **complement band** x − LP₅ₖ(x), an exact identity at g = 1. The absolute
   gate reads a **fast 1 ms band mean square** instead of the 60 ms envelope: with both 60 ms envelopes decaying
   together, the reduction stayed at ~7 dB after a sibilant that ended in silence.
8. **Compressor**: feed-forward, log-domain peak detector, attack 5 ms, release 80 ms, threshold **−14 dBFS**, ratio
   2.5:1, soft knee 6 dB, make-up **+4.5 dB**. No lookahead. *(Amended in Task 4: with −22 dBFS and +2 dB the output
   was −25.5 LUFS; +8.5 dB make-up hit −19 LUFS but lifted the noise floor by ~7 dB. −14 dBFS / +4.5 dB gives the
   same −19 LUFS with the speech-to-floor ratio 4 dB better: 17.7 vs 13.7 dB on the dry path with pink noise.)*
9. **Compare crossfade**: chooses between the chain (step 8) and "Original" (below). It is a 10 ms linear
   **equal-gain** crossfade, because the two paths are highly correlated and an equal-power law would bump the level
   by ~3 dB mid-fade (my call, minor 9).
10. **Limiter**: lookahead 1 ms (48 samples, fixed ring plus a sliding maximum over a fixed array), ceiling **−1.0 dBFS**
   sample peak, attack = the lookahead (linear ramp), release 50 ms. This is the only stage that guarantees the ceiling,
   and every mode goes through it. It replaces today's hard `i16` saturation as the defence against distortion.
11. **Output**: `f32` → `i16` (round, saturate; saturation must never trigger after the limiter, and a test checks it).

**Decision: gain early, shaping in the middle, the limiter last — why: DESIGN §5 puts "loudness normalization" after
the limiter, which can push peaks past the ceiling. Gain first (where it also helps the VAD), then shaping, then a
hard ceiling, is the safe order — cost if wrong: the measured loudness misses −18 LUFS by the compressor's reduction.
The make-up gain is the knob (set to +4.5 dB with a −14 dBFS threshold in Task 4, step 8), and §7 checks the result.** The builder updates DESIGN §5 (chain order and the
denoiser row) in the same PR.

Every stage carries a "bypass" flag for tests and Advanced. **"Original"** (the compare switch) = the delay-matched
dry signal after `g` (step 3), skipping steps 4–8, **then the limiter and the output stage** like everything else.
**Decision: Original is loudness-matched and limiter-protected — why: otherwise the louder side always "wins", and
dry × up to +36 dB without the limiter would clip and break the ceiling anti-goal — cost if wrong: a user who wants
truly raw audio uses `--voice off` (developer/Advanced, `voice: None`).**

## 6. Latency budget

Phase-1 calm-wifi figures (method A, `2026-12-phase1.md`) with phase 3 added:

| Stage | Phase 1 (calm) | Phase 3 added | Bound (3a pass criterion) |
|---|---|---|---|
| Phone capture → send | 5.3 ms | 0 | — |
| Network | 4.7 ms | 0 | — |
| Ring A + voice-thread wake-up | — | ~0.1 ms | p99 ≤ 1 ms |
| HPF, EQ, de-esser, compressor (minimum-phase IIR, no lookahead) | — | < 1 ms group delay | not counted as delay |
| Denoiser (STFT overlap-add) | — | **10.0 ms** algorithmic | exactly 480 samples |
| Limiter lookahead | — | **1.0 ms** | exactly 48 samples |
| Chain compute | — | ~0.2–0.5 ms per frame (estimate) | p99 ≤ 1 ms, max ≤ 3 ms per 10 ms frame (release build, dev PC) |
| Jitter buffer wait | 20.8 ms | 0 | — |
| VB-CABLE output stage | 45.3 ms | 0 (see E1) | — |
| **Total to CABLE Input** | **~82 ms** | **+~11.5 ms** | chain on − chain off: p50 ≤ 12 ms, p99 ≤ 14 ms |

The 11 ms is a real cost against principle 4. It is accepted because noise removal is the point of the phase, and
it is paid back as follows:
- **"Menos retraso" (less delay) option:** RNNoise runs for its VAD only, its audio is discarded, and
  there is no delay line (needs a session restart, since the delay changes). It adds 1 ms (the limiter); the CPU cost is
  the same as clean mode. This is the profile for gamers who
  value timing over noise.
- **Experiment E1 (3a, PC-only):** the cpal render buffer and output ring were sized in phase 1 for safety (480-frame
  callback, 1056-frame ring). Try a 240-frame request and a smaller ring. Measure with the VB-CABLE cable test and a
  30-minute in-process run. Adopt it only if it saves ≥ 5 ms with zero extra underruns. Our own buffer only: the
  VB-CABLE driver's "Max Latency" setting is the user's driver setting and is not touched.
- The fixed delay is reported in `voice_delay_us` and added to method A's total, so measurements never hide it.

**Decision: accept +11 ms for the default "clean" mode, offer a +1 ms mode, and try to give the time back on the output
side — why: RNNoise's 10 ms is the lowest delay of any useful learned denoiser (DF3-ll is the same, DF3 is 30 ms) —
cost if wrong: if the user feels the extra delay in Discord, "Menos retraso" becomes the default and the denoiser an
option.**

## 7. Test strategy (3a, no phone, no person, no speakers)

Fixtures (`crates/dsp/tests/fixtures/`, with their licence notes): a deterministic **synthetic voice** generator in
code (a glottal pulse train with a jittered pitch of 90–220 Hz, through 3 formant resonators, with syllable-like
envelopes and pauses); **noises** generated in code (pink, brown/"fan", 50 Hz hum + harmonics, keyboard-like clicks);
and **one or two recorded speech clips ≤ 10 s that are public domain or CC0** (for example LibriVox, which is public
domain), resampled to 48 kHz. Mixing is done in the test at a stated SNR and level.

| Test | Pass criterion |
|---|---|
| VAD on the fixtures | RNNoise (with the leveler gain in front) on speech at −45 dBFS: mean VAD ≥ 0.6 on ≥ 80 % of voiced 100 ms blocks, and ≤ 0.3 on ≥ 90 % of pause blocks. **The recorded clip must pass.** If the synthetic voice fails, the VAD-dependent rows (level, no breathing, auto profile) are normative on the recorded clip only, and the synthetic voice stays for the rest (ruling 3) |
| Level, quiet phone | Speech at −45, −35, −25 dBFS RMS in → output integrated loudness (`ebur128`, speech only, after 3 s) **−18 ± 2 LUFS**, in clean **and** "less delay" modes, with the recorded clip (and the synthetic voice if it passes the VAD row) |
| Leveler loop | Step from −45 to −20 dBFS speech and back: no overshoot above −15 LUFS short-term, and no oscillation (gain changes sign at most twice in 5 s) |
| Ceiling | Property test (proptest): random, full-scale square, impulse trains, DC steps, NaN-free extremes → **every output sample ≤ −1.0 dBFS + 0.05 dB**; no NaN/inf; `i16` saturation counter = 0 |
| No breathing | 10 s of noise only (pink, −50 dBFS) after speech → leveler gain rises **≤ 1 dB** |
| Silence | Digital silence in → output ≤ −90 dBFS |
| Noise removal | Denoiser only, synthetic and recorded speech + pink/fan noise at 5 dB SNR: **SI-SDR improvement ≥ 5 dB** against the clean signal delayed by 480. Noise-only stretches reduced **≥ 20 dB** (capped by the 25 dB limit). The builder records the measured values and sets the regression floor at measured − 1 dB |
| Speech preserved | Clean speech through the denoiser: band energy 300 Hz–4 kHz within **±2 dB** of the input (after delay alignment) |
| Hum and rumble | 50 Hz hum attenuated **≥ 15 dB**, 20 Hz **≥ 35 dB**; 1 kHz within ±0.5 dB (EQ flat profile) |
| Distortion | Dynamics only (denoiser off; RNNoise removes steady tones by design): 1 kHz at −20 dBFS → THD+N **≤ 1 %**; at −3 dBFS (compressor and limiter working) → **≤ 3 %** |
| Loudness meter | Our K-weighted meter vs `ebur128` momentary/short-term on the fixtures: **within 0.5 LU** |
| Delay | Chirp 500 Hz–8 kHz, cross-correlation. With HPF and EQ bypassed: **528 ± 1 samples** (480 + 48) in clean mode, **48 ± 1** in "less delay"; the same with the denoiser toggled at run time (stays 528). With the flat profile (HPF on, EQ 0 dB): **528 +0/+8** (HPF group delay) (my call, minor 10) |
| De-esser | A synthetic sibilant burst (band-limited noise 5–10 kHz, −12 dBFS, 120 ms) mixed into the synthetic voice: GR **≥ 6 dB** within 3 ms and within 10 ms of its onset after a pause, **≥ 5.0 dB** within 3 ms for a burst inside speech (amended in Task 4: the voiced energy already in the full-band envelope delays the ratio's rise; the 1 ms attack is kept), back to ≤ 0.5 dB within **300 ms** after it ends (amended in Task 2: a 60 ms release from 8 dB needs ≥ 166 ms). Voiced synthetic speech with no burst: GR ≤ 0.5 dB on ≥ 99 % of frames. Recorded clip: mean GR ≤ 1.5 dB over the whole clip |
| Compare | Toggling Original on full-scale input: every sample ≤ −1.0 dBFS + 0.05 dB; Original's short-term loudness within ±1.5 LU of the clean output on the noise-free recorded clip |
| Clicks | Profile switch, bypass toggle and denoiser toggle during a 440 Hz sine: the largest sample-to-sample step ≤ **1.5×** the sine's own maximum step |
| Real time | `allocation-counter`: **0 allocations** in 1 000 `process` calls after `warm_up()`, including commands. Release timing over 60 s of audio: p99 ≤ 1 ms, max ≤ 3 ms per frame (timed test, `#[ignore]` in debug CI, run by `/measure-latency`) |
| Stage in the engine | `VoiceStage::run_once`, one case per row of the §2.b table: in order; gaps of 1, 3 and 5 frames (k concealment frames pushed with consecutive seqs and the `concealed` flag, `voice_concealed` = k, `Stats::lost` += k, the playout inserts no silence for them); a gap of 6 (chain reset, pushed as is); late and duplicate frames (dropped, `voice_late`); a restart ≥ 100 behind `expected` (99 behind the highest) and ≥ 300 ahead, including across u32 wrap (re-anchored, **the stream keeps playing**); session markers (reset, `expected` cleared). Real frames keep their seq and timestamps untouched |
| Concealment content | Speech with 1 frame removed vs the same speech uninterrupted, both through the chain: the output differs only within the 2 frames after the gap (sample-aligned), with no step larger than the speech's own largest step. *Amended in Task 5:* "differs only" = the difference outside the window is ≤ **−40 dB**, where the window is the lost frame, the 2 frames after it (delay-aligned) and 1 frame before it, judged on losses after the leveler settles (> 3 s). Asserted on voiced content in every mode; unvoiced and mixed content are printed only (see §10, RNNoise on steady hiss). Join peak ≤ 1.0× the surrounding real frames on all content |
| End to end | The phase-2 in-process QUIC loopback with a fake phone, "chain off" = `voice: None`: total p50/p99 **chain on − chain off within the §6 bounds**. Loss, shed and late counters **unchanged** (±1 per minute; concealed frames count as lost). *Amended in Task 8:* silence **silence_on ≤ silence_off + 1 per minute**: concealed frames are not silence (measured: silence_on = silence_off − concealed), and bursts can underrun with the chain on or off. A concealment frame that reaches the playout after its slot played is not counted in `late` (§2.b amendments). The test runs a clean pair and a lossy pair (67 frames dropped in gaps of 1–5). Because method A is timestamp-based, a **content check** is also required: a chirp from the fake phone, cross-correlated at the playout output, shows the chain-on/off difference = `voice_delay_us` ± 1 ms (my call, minor 8). `measure cable` is not needed, since it does not pass through the stage |

Reviews to run: `/review-realtime` (voice stage, chain, rings, commands), `/review-protocol` (3b messages),
`/review-permissions` (3b sensors: none are needed, see §8), `/review-copy` (§9 strings), `/tests` before each commit.

## 8. Split into 3a and 3b

### 3a — PC only, verifiable by the builder alone

1. `crates/dsp::voice` blocks + unit tests: biquad (stability under ramps), K-meter (vs `ebur128`), leveler,
   de-esser, compressor, limiter (ceiling proptest).
2. `Denoiser` trait, `RnnDenoiser` (`nnnoiseless`, no default features), delay line, attenuation limit; `cargo deny` passes.
3. `VoiceChain` + profiles + commands with ramps/crossfade; golden tests (§7) and the allocation test.
4. `crates/engine::voice::VoiceStage`, ring A/B wiring, stats atomics, CSV/JSON columns.
5. Desktop: the `pcphonic-voice` thread (warm-up, priority, unpark), flags `--voice <ear|hand|table|far|off>`
   (default `hand`), `--less-delay`, and the console key `c` to toggle original/clean. Offline command
   `pcphonic-desktop voice-file <in.wav> <out.wav> [--voice …]`, which runs the identical chain (used for listening and
   debugging, never plays audio).
6. Delay and real-time measurement (§6, §7), experiment E1, results in `docs/measurements/2026-12-phase3.md`.
7. Diagnostics checks (`/new-diagnostic`): "voice very quiet at the source" (speech below −45 dBFS for 10 s) and
   "voice clipping at the phone" (input clips > 0.1 % of speech samples for 5 s). Messages in §9. *Amended (final
   review I1):* a second spent in the Far profile, chosen automatically or by the user, is never a quiet second (it
   ends the run): Far is the profile for quiet speech on a table, so the check must not ask the user to undo the
   placement the app just adapted to. Both features read one shared threshold, `pcphonic_dsp::voice::QUIET_SPEECH_DBFS`.
8. DESIGN §5/§6 updates (chain order, denoiser choice, sensor events).

### 3b — needs the phone or the person

1. **Sensor events (protocol, `/review-protocol`).** They belong to the Mic module, the only consumer, so they use no new
   `ModuleId`. New datagram **Mic kind 1 `MicEvent`**: `event_seq u16, capture_time_us u64, kind u8, value i16`.
   Kinds: 0 proximity (0 far / 1 near), 1 posture (0 handheld, 1 lying still, 2 moving), 2 handling (start/end), 3 own
   vibration (start/end). Kind values are never reused. Unknown kinds are ignored (forward compatible). Each event is
   repeated in the next two `MicEvent` datagrams (same `event_seq`) to survive loss. It is sent before the next
   Mic frame, so it reaches the voice stage before the audio it refers to (±1 frame). A PC that does not know kind 1
   already ignores it (the phase-2 decoder returns `Unknown`). *Amended:* `PROTO_MINOR` goes 0 → 1, and the phone
   sends `MicEvent` only when the PC's `Hello.minor ≥ 1` (§12.13), so an old PC's counters stay clean.
   `/review-protocol` confirms it.
2. **Phone side (Kotlin, low rate, no heavy work):** proximity "on change", accelerometer at `SENSOR_DELAY_GAME`,
   batched, reduced in Kotlin to the posture/handling classes, plus the app's own vibrations when it triggers them.
   Events cross into Rust through a new UniFFI `sensor_event(kind, value, time)` (low-rate state, within the
   boundary rule). Sensors need no runtime permission. `HIGH_SAMPLING_RATE_SENSORS` is **not** requested.
   Detecting a motor at 150–200 Hz from the accelerometer is not reliable at normal rates. **Decision: phase 3
   flags handling/vibration as time spans, it does not cancel the vibration waveform — why: no permission and low
   battery, and the denoiser plus a short duck handle a span — cost if wrong: motor buzz still leaks through, and we
   revisit with a reference-signal approach in phase 4 (with echo cancellation).**
3. **Automatic profile (PC side, `crates/dsp::voice::auto`):** near + still → Ear; handheld → Hand; lying still +
   far → Table; table + low speech level for 5 s → Far. Hysteresis of 2 s, and a switch only during non-speech (VAD < 0.3)
   so a word is never cut. A user choice always overrides the automatic one until the session ends. Handling spans → extra
   denoiser attenuation (−10 dB) during the span plus 100 ms.
   *Amended in Task 11 (controller ruling):* Ear = near + handheld (held, tilted); near + lying flat and still is a
   phone face down on a table → Table (and Far after 5 s of quiet speech, as face up); to be checked on the device in
   Task 14. Moving, or no posture yet, keeps the
   profile. Far's own wait is the 5 s of quiet speech (no extra 2 s); a second without speech neither starts nor ends
   it. The switch uses the previous frame's VAD (in clean mode that frame's audio is what the switch's ramps touch).
   Own-vibration spans duck like handling spans, and the duck works whether the profile is automatic or chosen.
   `--voice auto` (starts as Hand) is the desktop default; a `SetProfile` is the user's choice until the session marker.
   The active profile is the per-second CSV column `voice_profile` (empty without the stage); the session JSON keeps
   the starting profile, the last 16 automatic switches (a ring; review M6: seconds from the start, from, to, reason)
   and their total.
   *Amended after the Task 11 review (I1):* Far is entered below −45 dBFS for 5 s and left only after 2 s of speech
   above −42 dBFS (3 dB of level hysteresis plus the 2 s hold), so a brief loud blip never flaps Far ↔ Table. A Moving
   frame pauses the quiet and loud timers instead of clearing them; Handheld (or no posture) clears them. Only a Far
   chosen from quiet speech is held this way: a Far set from outside (configuration, a user choice carried over a
   session end) or carried over a session marker follows the table rule (Table after 2 s without quiet speech).
   *Amended after the Task 14 device run (controller rulings D1–D3):*
   - **D1, Ear needs a close voice.** In a pocket the proximity sensor reads near and the phone moves, so "near +
     held" picked Ear for minutes. Ear = near + handheld + a close voice. The close voice is read on the same
     speech-level meter as Far (input RMS over the last second's speech frames), only on speech frames (VAD ≥ 0.6,
     the meter's own gate: between words the 1 s window ends on the quiet tails of the last word), and only while
     near and held. It turns on after 0.3 s of speech frames at **−32 dBFS** or more (`CLOSE_VOICE_DBFS`, 13 dB above
     the quiet bar) and off after **1 s** of speech frames below **−36 dBFS** (`CLOSE_VOICE_EXIT_DBFS`, 4 dB of
     hysteresis; leaving is slower than entering so a speaker swinging across the band does not flip Ear and Hand,
     review M1). **The bar is provisional: it assumes the voice arrives at about −25 dBFS at the ear and about −40
     dBFS in a pocket, and neither figure was measured.** The meter reads the phone's input before any PC gain, so
     the level depends on the mic source (AGC or not) and on the phone. The Task 14 re-run measures the speech level
     at the ear and in a pocket with both sources and sets the bar from those figures (one bar per source if they
     differ); the current values stay until then. Non-speech frames and Moving
     frames keep it; any other state (far, unknown, lying, no posture) or a session marker forgets it. Near + held
     without a close voice → Hand (on a table, quiet speech still leads to Far by the table rule). Cost: someone
     whispering at the ear, or silent at the ear, gets Hand, not Ear. Ear is also never entered at Far's leveler
     maximum any more (a close voice drives the gain far below it first), so the click test's "maximum to a lower
     maximum" case is Far (+36 dB) → Hand (+30 dB); it also picks the phone up from the table to the ear with a
     close voice (Table → Ear, review M5).
   - **D2, sliding on the table.** Phone side: gravity within 10° of the screen's axis and less than 0.3 m/s² of
     spread along gravity is lying still whatever moves it across the table (slide, turn). Hand needs a tilt
     beyond 10° or a lift. Cost: a phone held perfectly flat in the hand and not moved up or down reads as a table.
   - **D3, a steady hand while reclined.** The any-orientation resting rule (spread ≤ 0.03 m/s², not flat) needs
     8 s, not 3 s; the flat rule keeps its 1 s. Cost: a pocket, bag or stand is recognised 5 s later.
4. **Mic source:** test `UNPROCESSED` (falling back to `VOICE_RECOGNITION` when
   `PROPERTY_SUPPORT_AUDIO_SOURCE_UNPROCESSED` is false) against `VOICE_COMMUNICATION`, each with the chain on. **Decision
   (provisional): `UNPROCESSED` becomes the default unless the listening test prefers the other — why: phase 1 showed that
   `VOICE_COMMUNICATION` removes signal and adds level swings that our leveler would fight; the PC now does that
   job — cost if wrong: worse noise on the 14T Pro, then we keep `VOICE_COMMUNICATION` (it is needed anyway for phase-4 echo
   cancellation).**
5. **Listening test (user present):** the user reads the same 30 s text in 2 rooms (quiet, fan/TV on). Four
   conditions: source {UNP, VC} × chain {on, off}. The PC records from CABLE Output into WAV (git-ignored), with levels
   matched to −18 LUFS and file names shuffled. The user listens on their own device and ranks them. The result and the
   chosen defaults go in the measurements file, with no audio attached. Plus a `/measure-latency` device run with the
   chain on (method A) to confirm §6 on the real path.

## 9. User-facing copy (Spanish first, for phase 5; reviewed with `/review-copy`)

Keys in English, values in Spanish: `voice.clean` "Voz limpia"; `voice.original` "Original"; `voice.compare`
"Comparar"; `voice.profile.ear` "Pegado a la oreja"; `voice.profile.hand` "En la mano"; `voice.profile.table`
"Sobre la mesa"; `voice.profile.far` "Lejos"; `voice.profile.auto` "Automático"; `voice.denoise` "Quitar ruido de
fondo"; `voice.less_delay` "Menos retraso (quita menos ruido)"; `diag.voice_quiet` "Tu voz llega muy baja. Acerca el
móvil a la boca o quítale la funda si tapa el micrófono."; `diag.voice_clipping` "Tu voz llega saturada. Aleja un
poco el móvil o habla un poco más bajo." Numbers (dB, LUFS, ms) only in Advanced.

## 10. Risks

- **RNNoise sounds "watery"** with strong or changing noise → attenuation limit (25 dB), and the DF3-ll backend behind the trait later.
- **The added 11 ms** goes against principle 4 → "Menos retraso" mode, experiment E1, and the delay is always reported.
- **The distortion's root cause is unknown.** It may be clipping on the phone, `VOICE_COMMUNICATION` artifacts, drift
  correction or bursty wifi. 3a adds input clip and level stats. `/debug-audio` with per-stage taps finds it on the
  device run. The limiter only prevents *new* clipping on the PC.
- **Double processing** (phone's VC + our denoiser) can produce artifacts → the 3b source test.
- **`easyfft` thread-local scratch:** allocation on the first call per thread → warm-up on the voice thread, and the
  allocation test runs after warm-up on the same thread.
- **The jitter buffer's quiet-frame skip** now sees processed (louder, cleaner) audio. Its thresholds may skip more
  or fewer frames → the end-to-end test checks that the counters do not change.
- **Upkeep of `nnnoiseless`** (0.5.2; release history not checked) → it sits behind the trait and is small enough to vendor.
- **Leveler on a far or whispering speaker** stops at +30/+36 dB and raises the room too → speech-gated, and the denoiser
  runs before it.
- **RNNoise is unstable on steady high-frequency hiss** (found in Task 5): after any one-frame disturbance (a
  concealed loss, but also a control run with no loss) it can flip its suppression of steady > 3 kHz hiss, so the
  output changes well outside the concealment window. The −40 dB concealment-locality criterion is therefore asserted
  on voiced content only → judged by ear in the listening test (Task 14); the DF3 backend is the fallback.
- **Pink-noise removal margin is thin:** the noise-only reduction is 20.82 dB median over 8 seeds against the 20 dB
  minimum (19.40 dB on the worst seed) → the regression floor is the measured minimum − 1 dB; re-check on the
  recorded clip.

## 11. Left to the builder

- Exact API checks with context7/docs.rs for `nnnoiseless` 0.5.2, `allocation-counter` 0.8.1 (how it hooks the global
  allocator in a test binary), `ebur128` 0.1.11, `audio_thread_priority` 0.35 (the version cpal pulls in), `hound` 3.5.1.
- Choosing the CC0/public-domain speech clips and writing their licence note.
- Fine-tuning the profile numbers in §4 within ±3 dB after listening to `voice-file` output (the golden criteria in §7 stay fixed).
- The histogram for the processing-time p99, the CSV column names, and how the console key is read.
- E1 values, and whether E1 is adopted. *(Done in Task 9: see `docs/measurements/2026-12-phase3.md`.)*
- The task-by-task plan (`superpowers:writing-plans`), committed before code.

## 12. Builder-check rulings

The builder check (`.superpowers/phase3-builder-check.md`) raised six blocking and eight minor questions. Blocking
1–3, 5 and 6 are ruled by the controller and written into §2.b (lost frames, ordering) and §5 (VAD in every mode and
gain before RNNoise, de-esser redesign, Original through the limiter). Blocking 4 (VAD on the fixtures) is settled by
§5 step 4 and the §7 "VAD on the fixtures" row. The minor ones are my calls:

- **7. API shape.** `receiver(cfg)` keeps its signature for `voice: None`. With `Some`, a new `receiver_with_voice(cfg,
  voice_cfg)` returns a `ReceiverParts { net, voice: VoiceStage, audio, stats, commands: Producer<VoiceCommand> }`.
  `NetSide::set_waker(Thread)` fills an `Option<Thread>` slot. The desktop calls it from the voice thread's spawn
  closure before the first `run_once`, and `NetSide` does not unpark while the slot is empty (`park_timeout` covers
  that start-up window). The phase-1 UDP path (`run_legacy`) does **not** get the stage: it is a measurement path,
  deleted in phase-2 task 8b. — why: no change for existing callers. — cost if wrong: one more constructor.
- **8. "Chain off"** = `voice: None`. A content-based chirp check is added (§7 End to end).
- **9. Crossfade** = equal-gain, linear, 10 ms (§5 step 9).
- **10. Delay tolerance** = exact with HPF/EQ bypassed, +0/+8 with the flat profile, chirp 500 Hz–8 kHz (§7).
- **11. Session marker** clears the leveler's 3 s window and keeps its gain (§5 step 5).
- **12. Rings.** Ring A and ring B each get `CAPACITY_FRAMES`, like today's single ring. Ring B overflow is counted
  in the existing `ring_full`, and ring A overflow in a new `voice_ring_full`. — why: the stage normally holds
  ≤ 1 frame, so B mirrors today's sizing. — cost if wrong: a few KB of memory.
- **13. MicEvent path (3b).** Ring A carries `enum VoiceItem { Frame(Frame), Event(MicEvent) }`. `MicEvent` is small and
  `Copy`, and the enum's size is dominated by `Frame`, as today. Events are de-duplicated by `event_seq` in
  `NetSide` before the ring. **`PROTO_MINOR` goes 0 → 1, and the phone sends `MicEvent` only to a PC whose
  `Hello.minor ≥ 1`** (`pc_takes_mic_events`; `/review-protocol` confirms the field). An older PC never receives them, so its
  dropped/ignored counters are not skewed. — why: old PCs count unknown datagrams. — cost if wrong: a version check on the phone.
- **14. Mic-source switch for the listening test (3b).** A **debug-build-only** selector on the phone's main screen
  (`BuildConfig.DEBUG`). Its label goes in `strings.xml` in both locales ("Fuente del micrófono (pruebas)" / "Mic source
  (testing)") and is never shown in release builds. The engine takes the source as a `start()` parameter, which UniFFI already
  carries. — why: no PC command or protocol change for a temporary experiment. — cost if wrong: a rebuild per test
  session, which is fine on the dev phone.