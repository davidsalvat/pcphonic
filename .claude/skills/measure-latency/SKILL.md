---
name: measure-latency
description: Measures the end-to-end PC ↔ phone delay and compares it with the project budget. Use it after changing anything in the audio path, the transport or the buffer.
---

1. Verify that the desktop app and the mobile app are running and connected.
2. Run `cargo run -p latency-rig --release -- --runs 50 --json target/latency.json`.
   The tool plays a chirp through the phone's speaker, picks it up with the microphone and measures the round trip,
   as well as clock drift and jitter.
3. Compare with the budget in `CLAUDE.md` (wifi ~55 ms, cable ~40 ms one way) and with the last saved measurement in `docs/measurements/`.
4. Report: median, p95, jitter, loss, transport used. If it is more than 5 ms worse than the previous one, say so clearly.
5. Save the result to `docs/measurements/<date>-<branch>.json`.
