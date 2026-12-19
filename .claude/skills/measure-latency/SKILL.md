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
