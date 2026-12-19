---
name: dev-desktop
description: Starts the desktop (Windows) app in development mode: the PCphonic window and tray icon (Tauri, `apps/pc`) running the receiver that pairs phones by QR and plays the phone's microphone, cleaned by the PC voice chain, into VB-CABLE over an encrypted QUIC connection. The headless `pcphonic-desktop` console tool stays for measurements. Use it when the user wants to try or see the PC app.
---

## The app (daily use): `apps/pc`

The app (`PCphonic.exe`, crate `pcphonic-pc`) runs the same receiver as `pcphonic-desktop run`,
in-process, with a window (`ui/`, Svelte) and a tray icon (green connected, amber searching or
unstable, red problem).

1. Prerequisites: VB-CABLE (step 1 below), `bun install` once in `ui/` (Bun: `winget install Oven-sh.Bun`), and the Tauri CLI
   (`cargo install tauri-cli --version 2.13.1 --locked`; `/setup-env`).
2. Start it from `apps/pc` with a scratch data folder, never the real `%APPDATA%\PCphonic`, unless
   the user asks:
   `cargo tauri dev -- -- --data-dir ../../target/scratch-app`
   This starts the `ui` dev server (`bun run dev`, port 5173) and the app, with hot reload of the
   frontend. The receiver starts before the window; with no paired phone the window shows the
   pairing QR. The audio goes to "CABLE Input" only, never to the speakers. `--null-output` (hidden)
   opens no audio device at all (no VB-CABLE needed).
3. Closing the window hides it to the tray (the receiver keeps running). The tray menu has "Abrir"
   and "Salir"; "Salir" stops everything. Launching the app again focuses the open window. While it
   runs, `pcphonic-desktop run` on the same data folder
   fails with "PCphonic is already running" (and the other way round).
4. A debug build without the dev server: `cargo tauri build --debug --no-bundle` from `apps/pc`
   (embeds `ui/dist`), then `target/debug/PCphonic.exe --data-dir target/scratch-app`.
   `--no-bundle`: the installer (phase 5) would download NSIS.
5. The window text is Spanish unless Windows' language is English; it comes from
   `ui/src/i18n/*.json` (the tray's words too).

## The console tool (measurements): `apps/desktop`

`pcphonic-desktop` is a headless binary, no window. Use it for `/measure-latency`, the session
CSV/JSON, the `c` compare key and the other developer commands below; the app does not print or
write any of that. Console text is English (developer tool); numbers are fine here.

1. Prerequisite: VB-CABLE installed and both ends at 48000 Hz ("CABLE Input" for playback, called
   "Altavoces (VB-Audio Virtual Cable)" on Spanish Windows, and "CABLE Output" for recording).
   The binary checks this itself: exit code 2 plus a one-paragraph fix means a setup problem; show
   the user the fix text as is. Never change Windows sound settings for the user. Nothing plays on
   the physical speakers: `run`/`pair` only open "CABLE Input".
2. Build once: `cargo build -p pcphonic-desktop --release`, then run `target/release/pcphonic-desktop.exe`
   (or `cargo run -p pcphonic-desktop --release -- <command>`).
3. Commands (phase 2, voice options from phase 3):
   - `pair`: like `run`, plus a pairing window. Clears the console and draws a QR (also written as
     `pair.png` in the data folder); the code rotates every 2 minutes and closes after a phone
     pairs ("Paired: <name>") or after 5 wrong codes ("Too many wrong codes — run `pair` again").
     The per-second line is hidden while the code is on screen (the CSV is still written).
   - `run`: QUIC server, mDNS, discovery responder, audio into VB-CABLE. With no paired phone it
     opens a pairing window by itself. Prints "Phone connected: <name>" when a phone connects.
   - `phones list [--show-ids]`, `phones forget <n> | --all`: a running `run` drops a forgotten
     phone within about a second.
   - `reset`: asks to type yes, deletes the PC identity and every phone (refused while running).
   - `cable protect`: raises the metric of the phone's USB tethering interface so Windows does not
     spend the phone's mobile data. It shows a UAC prompt: run it only with the user present and
     never approve the prompt for them. `run` prints a warning when this is needed, with the exact
     command (`cable protect --interface N`); without `--interface` only an RNDIS adapter is picked,
     since an NCM one may be a USB-C dock's port.
   Only one `run`/`pair` at a time (`run.lock`): a second one exits with "PCphonic is already
   running".
   Options of `run`/`pair`: `--target-frames 2` (jitter-buffer depth, frames of 10 ms),
   `--frame-ms 10` (the only value accepted), `--out-dir target/measurements`,
   `--voice auto|ear|hand|table|far|off` (phase 3 voice processing on the PC, default `auto`: the
   profile follows the phone's sensor events, starting as `hand`; `off` =
   the phone's audio as it arrives, for delay comparisons) and `--less-delay` (the noise removal
   only listens: +1 ms instead of +11 ms; changing it needs a restart).
   While `run`/`pair` runs in a terminal, type `c` then Enter to switch between the original and
   the clean voice (prints `Original` / `Clean voice`; `busy, try again` if pressed faster than
   the voice thread reads it). Both sides go through the limiter, so neither can clip.
   - `voice-file <in.wav> <out.wav> [--voice ear|hand|table|far] [--less-delay] [--no-denoise]`:
     runs the same voice chain on a file and writes 16-bit mono 48 kHz. Input: 48 kHz, mono or
     stereo (mixed down), 16/24/32-bit integer or 32-bit float; any other rate is refused
     ("convert it to 48 000 Hz first"). The output is 528 samples (48 with `--less-delay`)
     longer than the input: it starts with the processing delay and keeps the tail. Prints frames,
     mean gain, slowest frame and saturated samples (0 expected). It never plays audio: the user
     listens to the file when and where they choose. Recordings of the user's voice stay under
     `target/measurements/` (git-ignored) and are never committed.
   Hidden (development and measurement only, removed in task 8b): `--transport udp-legacy` (the
   unencrypted phase-1 path, prints a warning; pairs with the phone's `UdpLegacy` dev setting),
   `--cc floor|default` (congestion control of what the PC sends), `--print-uri` (prints the
   pairing link as text for the `pair_with` example), `--port` (discovery port, tests only),
   and the global `--data-dir <folder>` (instead of `%APPDATA%\PCphonic`; use a scratch folder in
   tests so the real identity and phones are untouched).
4. Data folder `%APPDATA%\PCphonic`: `identity.key` (DPAPI-protected), `identity.crt`,
   `phones.json`, `pair.png` (only while a code is shown; deleted on pairing, on Ctrl+C and at the
   next start), `run.lock`, `phones.lock`. Never print or log the paths (they contain the Windows
   user name) or `phones.json` contents.
5. Smoke test without a phone (loopback): start `pair --print-uri --data-dir <scratch>`, then
   `cargo run -p pcphonic-transport --example pair_with -- "<link>" --addr 127.0.0.1 --stay`.
   It prints `Paired`, `Connected`; `phones forget 1 --data-dir <scratch>` makes it print
   `Bye(Forgotten)` within about a second.
6. Expect, once per second, `waiting for phone` until the phone streams; then one line per second
   with total p50/p95/p99, per-stage p50, loss, silence, drift and clock-sync round trip, and
   (unless `--voice off`) `voice gain <x> dB`. Method A's total includes the voice chain's fixed
   delay (`voice_delay_us`), so chain on/off totals are comparable.
   The first run may show the Windows firewall prompt: the user must allow private networks.
   Windows 11 marks a newly joined wifi as Public, where that rule does not apply: check the
   profile is Private (Settings → Network & internet → Wi-Fi → the network's properties →
   Private network), or allow pcphonic-desktop on Public networks too on the development PC.
   If no phone gets through for 30 s while one is expected, the binary prints "Windows may be
   blocking the connection". Guest networks and routers with client isolation block phones
   whatever the firewall says; the USB cable (tethering) avoids them.
7. Discord (or any app) uses "CABLE Output (VB-Audio Virtual Cable)" as its microphone.
8. Stop with Ctrl+C: the phone is told the PC is stopping (it keeps searching quietly), the
   session summary is printed and `<out-dir>/<UTC timestamp>.csv` (one row per second, with a
   `quic_rtt_us` column and, at the end, the `voice_*` columns: input peak/RMS/clips, VAD, gain,
   de-esser/compressor/limiter reduction, short-term output loudness, processing p99/max, wake-up
   p99, and per-second counts of bypassed, short, late, concealed, gap resets, restarts, ring
   full, saturated, plus `voice_delay_us`, the active profile `voice_profile`, and per-second counts of
   phone sensor events `voice_events`, non-finite input samples `voice_non_finite`, and the speech level of
   the last second `voice_speech_rms_dbfs` (also on the console line); empty cells with
   `--voice off`) and `.json` (config +
   transport + summary + `voice`: starting profile, less delay, delay, worst timings and counters,
   and under `--voice auto` the last 16 automatic switches with time, from, to and reason; `null`
   with `--voice off`) are written. While it runs, each automatic switch prints one line
   (`[  12.3s] voice profile: table -> far (quiet_on_table)`). A process started
   in the background from Git Bash does not receive Ctrl+C (`kill -INT` does not reach native
   programs): the summary is lost but the CSV is complete, and `pair.png` is removed at the next
   start.
9. If the build fails, show the first full `rustc` error, not the end of the log.
