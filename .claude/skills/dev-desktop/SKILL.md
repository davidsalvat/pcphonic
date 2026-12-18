---
name: dev-desktop
description: Starts the desktop (Windows) app in development mode. In phase 1 it is a headless console binary that plays the phone's microphone into VB-CABLE. Use it when the user wants to try or see the PC app.
---

Phase 1: `apps/desktop` is a headless binary (`pcphonic-desktop`), no window and no UI yet.
The Tauri app (`cargo tauri dev`, `ui/`) arrives in a later phase; until then ignore those steps.

1. Prerequisite: VB-CABLE installed and both ends at 48000 Hz ("CABLE Input" for playback, called
   "Altavoces (VB-Audio Virtual Cable)" on Spanish Windows, and "CABLE Output" for recording).
   The binary checks this itself: exit code 2 plus a one-paragraph fix means a setup problem; show
   the user the fix text as is. Never change Windows sound settings for the user.
2. Build and run in the background:
   `cargo run -p pcphonic-desktop --release -- run`
   Options: `--target-frames 2` (jitter-buffer depth, frames of 10 ms), `--frame-ms 10` (the only
   value accepted in phase 1), `--out-dir target/measurements`. (`--port` exists, hidden, for
   tests only: the phone only finds the default port.)
   Logs go to stderr (`RUST_LOG=info` by default; `RUST_LOG=debug` for more), the per-second
   report to stdout.
3. Expect, once per second, `waiting for phone` until the phone app streams; then one line per
   second with total p50/p95/p99, per-stage p50, loss, silence, drift and clock-sync round trip.
   The first run may show the Windows firewall prompt: the user must allow private networks.
   Windows 11 marks a newly joined wifi as Public, where that rule does not apply: check the
   profile is Private (Settings → Network & internet → Wi-Fi → the network's properties →
   Private network), or allow pcphonic-desktop on Public networks too on the development PC.
   Guest networks and routers with client isolation block discovery whatever the firewall says.
   If nothing is heard from a phone for 15 s the binary prints a one-off hint saying this.
4. Discord (or any app) uses "CABLE Output (VB-Audio Virtual Cable)" as its microphone.
5. Stop with Ctrl+C: it tells the phone to stop, prints the session summary and writes
   `<out-dir>/<UTC timestamp>.csv` (one row per second) and `.json` (config + summary). If the
   process cannot receive Ctrl+C
   (e.g. started from Git Bash in the background), the summary is lost but the CSV is complete.
6. If the build fails, show the first full `rustc` error, not the end of the log.
