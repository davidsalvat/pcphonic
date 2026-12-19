---
name: measure-latency
description: Measures the end-to-end PC ↔ phone delay and compares it with the project budget. Use it after changing anything in the audio path, the transport or the buffer.
---

Phone microphone → PC → VB-CABLE. Spec: `docs/superpowers/specs/2026-12-18-phase1-latency-prototype-design.md` §6
(methods) and `docs/superpowers/specs/2026-12-18-phase2-secure-connection-design.md` §10.5 (phase-2 gates).

**Phase 2, step 0: automated transport comparison (8a, no phone, no sound, unattended).** After any
change to the transport, quinn settings, congestion control or the datagram path, run
`cargo nextest run -p pcphonic-transport --test compare --run-ignored only --no-capture`
(~8 min; ignored in normal test runs). It streams 30 s of 10 ms frames per scenario (clean, 1 % loss,
5 ± 3 ms jitter, 100 ms clumps every 1 s, 2 s blackhole) through the loopback relay over phase-1
UDP, QUIC + floor and QUIC default Cubic, prints a table and the §10.5 8a verdict, writes
`target/measurements/phase2-8a.json` and fails if a criterion fails. Run it twice; both must pass.
Keep the PC otherwise idle while it runs (it measures real time). Record results like
`docs/measurements/2026-12-phase2.md` §8a.

**Phase 3, voice chain (no phone, no sound, unattended).** Spec
`docs/superpowers/specs/2026-12-19-phase3-voice-quality-design.md` §6/§7. After any change to `crates/dsp::voice`,
the voice stage, its rings or the voice thread, run both (release builds; keep the PC otherwise idle):
- `voice_timing`: `cargo nextest run -p pcphonic-dsp --release --test voice_timing --run-ignored only --no-capture`.
  Chain compute per 10 ms frame over 60 s of voice + noise, clean and "less delay": p99 ≤ 1 ms, max ≤ 3 ms.
- `voice_e2e`: `cargo nextest run -p pcphonic-transport --release --test voice_e2e --run-ignored only --no-capture`
  (~4.5 min). The real QUIC server, a fake phone and the receiver, chain off (`voice: None`) vs on, as a clean
  pair and a lossy pair (67 frames dropped in gaps of 1–5). Asserts method A total on − off p50 ≤ 12 ms and
  p99 ≤ 14 ms, a chirp moving by `voice_delay_us` ± 0.25 ms, lost/shed/late unchanged ±1/min, silence on ≤ off
  +1/min, wake-up p99 ≤ 1 ms. Writes `target/measurements/phase3-e2e.json`.
Record the results like `docs/measurements/2026-12-phase3.md`.

The device measurements below are all from `pcphonic-desktop` (see `/dev-desktop` for setup).
Since phase 2, `run` uses the encrypted QUIC connection by default; the hidden
`--transport udp-legacy` (phase-1 baseline) and `--cc floor|default` exist for 8b comparisons
until task 8b removes them.

1. **Method A, per-stage timestamps (always on).** Run `cargo run -p pcphonic-desktop --release -- run`
   with the phone streaming (over QUIC). Each second it prints capture→send, network, jitter wait, output and
   total (p50/p95/p99/max), loss, late, silence frames, drift corrections, three drift estimates
   (system clocks, phone audio vs PC, phone audio vs VB-CABLE) and the clock-sync round trip.
   Ctrl+C writes `target/measurements/<UTC timestamp>.csv` (per second) and `.json` (summary,
   including total p95 in the first and last minute). VB-CABLE's own delay is not included here.
   **Since phase 3 the voice chain is on by default** (`--voice auto`: the profile follows the phone's
   sensors; pin `--voice hand` for the on/off pair so profile switches add no noise to the comparison). Its fixed delay (`voice_delay_us`: 11 000
   µs clean, 1 000 µs with `--less-delay`) is in the audio content, not in the timestamps, so method A **adds it to
   the total**; the CSV's `voice_delay_us` column shows the value used. For an A/B of the chain on the device, run
   the same session twice, same room and wifi: default, then `--voice off` (no voice stage at all, `voice_delay_us`
   0). The on − off total must stay within p50 ≤ 12 ms and p99 ≤ 14 ms; also compare `voice_late` (≈ 0, else the
   reorder-window decision of spec §2.b), `voice_concealed`, `lost` and `silence_frames`.

   Desktop app, window open vs hidden: run method A twice with `--voice hand`, once with the hidden
   `--pose-wanted` (the phone streams its pose as with the window open) and once without; p50
   difference ≤ 1 ms. The JSON's `config.pose_wanted` says which run had it.
2. **Method B, acoustic (on demand, only with the user present and their go-ahead in that
   session; never unattended or in automated runs).** Keep `run` going in one terminal, put the phone next to the
   PC speaker, then in another terminal:
   `cargo run -p pcphonic-desktop --release -- measure acoustic --runs 20`
   It plays a 1–8 kHz, 50 ms chirp on the default speakers every 1.5 s and finds it in
   "CABLE Output". Reports raw delay and delay minus the speaker's reported output latency
   (an estimate), median and p95. This plays sound through the speakers: tell the user first.
   The default output must be the real speakers: if it is VB-CABLE the command refuses with
   "Set your speakers as the default output in Sound settings, then run again."
3. **Cable test.** Stop `run` first (Ctrl+C): the phone's audio would be mixed into the cable and
   spoil the measurement. Then `cargo run -p pcphonic-desktop --release -- measure cable --runs 20`:
   chirp into "CABLE Input", recorded from "CABLE Output" = VB-CABLE's own delay (silent for the
   user). Method B is the only measurement that needs `run` (and the phone) going.
   Both `measure` commands write `target/measurements/<UTC timestamp>-measure-<kind>.json`.
   The raw median moves by up to ~20 ms from one stream start to the next (fixed for the session, tiny spread
   inside it), so compare several sessions, alternating the order, never one run against one run.
3b. **Output-buffer experiment E1 (phase 3, PC only, silent).** Stop `run`/`pair` first; nothing else may play
   into VB-CABLE. Both commands open only "CABLE Input" and "CABLE Output" (by name, 48 kHz, or exit code 2) and
   never touch the VB-CABLE driver's own settings:
   - `measure cable --runs 20 [--output-frames N]` (hidden flag): the cable test with N frames requested for the
     output stream instead of the default.
   - `soak --minutes 30 [--output-frames N]` (hidden command): the real renderer, jitter buffer and playout play a
     440 Hz tone from an in-process fake phone (PC clock, offset 0, no voice chain: it would remove a steady tone)
     into "CABLE Input" while "CABLE Output" is recorded and scanned. Prints and writes
     `<UTC timestamp>-soak.json` with `output_frames`, `ring_frames`, `output_latency_p50_us`/`p99_us`,
     `health_errors`, `silence_frames` and `discontinuities` (a step > 1.5× the tone's largest step, or 0.5 ms of
     silence, merged within 10 ms), plus the playout's drift corrections and the fake phone's punctuality.
     Also written: each break's offset and kind (`gap`, `step`, `level_jump`), level shifts without a break (fades,
     as communications ducking does), the output-callback intervals (`output_callbacks`: p50/p99/max and the count
     over 1.5× the period), the time from the latest long output callback to each break, and jumps in the capture
     timestamps. It plays a steady tone into "CABLE Input": leave any voice call that uses "CABLE Output" first, and
     it refuses to start next to `run`/`pair` on the same data folder.
     Run it in the background with a time cap. A single-sample drift correction on the tone can itself count as a
     discontinuity, so read `discontinuities` next to `samples_dropped`. Breaks with every playout counter and
     `health_errors` at 0 are not explained by any counter we have: read their kind and the callback intervals.
     A `gap` right after a long output callback points at our render side; a `level_jump` or a level shift with
     callbacks on time points at a change in the mix (another client, ducking). The 2026-12-19 soaks saw 7–21 breaks
     per 30 min of undetermined cause, with Discord and a second CABLE Input client present; one instrumented 12-min
     run saw 1 `level_jump` with every callback on time. Close other clients of VB-CABLE when you can, and compare
     runs back to back and more than once.
   Adopt a smaller request only if it saves ≥ 5 ms (cable test, several sessions) with zero extra discontinuities,
   health errors and silence frames in the soak. Results and the decision: `docs/measurements/2026-12-phase3.md`.
   With cpal 0.18 on WASAPI shared mode the request only sets the ring duration (the callback stays the device
   period), so check `ring_frames` first: if it did not change, nothing was tried.
4. Compare with the budget in `CLAUDE.md` (~55 ms over wifi). The headline number is method B's
   median minus the reported output latency; also report method B raw, method A p50/p95/p99 and
   the cable delay. Compare with the last saved measurement in `docs/measurements/`; if it is more
   than 5 ms worse, say so clearly.
5. Save the result to `docs/measurements/<date>-<branch>.json` (copy the relevant JSON files and add
   the conditions: room, 5 GHz or not, frame size, input preset, target frames).
6. A 30-minute run passes if method A total p95 at minute 30 is within 5 ms of minute 1, loss is
   below 1 % and there is at most one silence frame per minute on average. Loss and silence count
   only while the phone is connected, and the per-minute rate uses `connected_seconds` from the
   JSON summary (`process_seconds` is the whole run, including waiting for the phone).
