# Own-driver plan, stage 1: user-mode measurements (no driver)

Plan: `docs/superpowers/plans/2026-12-19-own-driver-prototype.md`, stage 1. Spec:
`docs/superpowers/specs/2026-12-19-own-driver-research.md` (cited as §n). Raw files:
`docs/measurements/2026-12-19-own-driver-stage1/`. Numbers only: no audio was recorded, kept or committed.

**Verdict (gate 1): GO to stage 2.** The best path without a driver, WASAPI exclusive mode into "CABLE Input", still
leaves **31.7 ms p50** (2 ms period) or **34.6 ms p50** (5 ms period) between our write and the capture timestamp on
"CABLE Output", above the gate's 25 ms. A driver at ~15–20 ms (§4) would save about 15–20 ms more. The margin is
smaller than §4 expected: exclusive mode alone takes **~62 ms** off today's path (write → a reader has the audio:
**102 ms with cpal, ~40 ms with exclusive mode**), because VB-CABLE's internal buffer is not fixed: it roughly halves
when the writer uses a short period.

Stage 2 needs things only the user can do (§12: the Hyper-V VM with test signing inside it), and releasing a driver
stays blocked by the zero-budget rule until stage 4's Task 4.0 finds a free signing path. **Meanwhile the best stage-1
mode is worth adopting** (exclusive mode at a 5 ms period, falling back to cpal), after one check with the phone (§5).

## Conditions

- Windows 11 development PC (x86-64), VB-CABLE at 48 kHz on both ends, release build, 2026-12-19 (UTC stamps in
  the file names).
- Nothing else wrote into "CABLE Input" or read "CABLE Output" during any counted session: every result JSON records
  the other apps' active sessions on both ends (`cable_input_writers`, `cable_output_readers`, counts only), and all
  are 0. Sessions waited until no other copy of the app was running. Nothing played through the speakers.
- **The PC was heavily loaded** by other development sessions (builds, tests) throughout. This matters for the soaks
  (§4), not for the cable sessions (§1–§3), whose 200/200 chirps per mode were all detected.
- `measure cable-info` (`cable-info.json`) was taken during a soak, so it shows that soak as one writer.

## 1. What VB-CABLE offers (Task 1.2, first step)

`pcphonic-desktop measure cable-info` (hidden), `IAudioClient3::GetSharedModeEnginePeriod` and
`IAudioClient::GetDevicePeriod`:

| Endpoint | Mix format | Shared engine period default / fundamental / min / max (frames) | Device period default / min | Exclusive formats at 48 kHz |
|---|---|---|---|---|
| "CABLE Input" (we write) | 2 ch f32 | 480 / 1 / **128** / 480 | 10 ms / **2 ms** | 16-bit PCM only (2 and 1 ch) |
| "CABLE Output" (apps read) | 2 ch f32 | 480 / 480 / 480 / 480 | 10 ms / 3 ms | not probed |

So VB-CABLE allows a 2.7 ms shared period through `IAudioClient3` and a 2 ms exclusive period on our side. The
reading side offers nothing below 10 ms to a shared-mode reader such as Discord.

## 2. The split (Task 1.1)

Each chirp now gives four PC times (QPC clock): written into the render stream, the render stream's own reported
latency (`playback − callback`), the capture timestamp on "CABLE Output" (`GetBuffer`'s QPC position) and the time
our reading callback ran. `pcphonic_engine::cable_split` turns them into:

- **render**: our stream, as it reports itself;
- **VB-CABLE**: from the render stream's estimated play time to the capture timestamp;
- **reader**: from the capture timestamp to the reading callback (a default shared-mode reader, like Discord's);
- **to capture** = render + VB-CABLE (the "raw" figure of every earlier report); **to reader** = to capture + reader.

**Correction to §2/§4 and the plan.** The earlier "raw" figure already stopped at the capture *timestamp*, so the
42–60 ms that remained after subtracting the render latency did **not** include the reader's buffering: it was
VB-CABLE alone. The plan's formula `raw − render − capture_reported` would have subtracted the reader twice. The
reader's own buffer comes on top (median 3–7 ms here, up to ~16 ms).

**Caveat.** VB-CABLE's capture timestamps are not exact: the reader part is sometimes slightly negative (down to
−4.5 ms in a session median), and the VB-CABLE part moves between sessions (the bimodal 88/105 ms of phase 1 and 3 is
still there). **The total "to reader" is the steadiest figure** and the one that matters for Discord.

## 3. Low-latency render into VB-CABLE (Task 1.2)

`measure cable --render-mode {cpal,iac3,exclusive}` (hidden), 10 sessions per mode alternating
cpal → iac3 → exclusive, 20 chirps each (`cable/`), plus 10 sessions of exclusive mode at a 5 ms period
(`--render-period-frames 240`, `cable-exclusive-240/`). Values in ms: pooled over all chirps for "to capture";
median of the session medians, with the range across sessions, for the parts.

| Mode | Period / buffer (frames) | Chirps | To capture p50 / p95 | Render | VB-CABLE | Reader | **To reader** (session p95 median / max) |
|---|---|---|---|---|---|---|---|
| cpal (today) | 480 / 1 056 ring | 200/200 | 93.2 / 105.2 | 41.9 [34.0–42.6] | 51.6 [43.6–64.0] | 6.9 [−1.3–16.4] | **102.4** [93.4–118.8] (104.3 / 119.8) |
| iac3 (shared) | 128 / 280 | 200/200 | 62.8 / 71.4 | 9.4 [3.2–12.8] | 51.7 [44.9–68.2] | 2.5 [−2.5–7.7] | **63.1** [59.1–78.9] (64.7 / 88.8) |
| exclusive 2 ms | 96 / 96 | 200/200 | **31.7** / 56.6 | 4.3 [3.9–4.5] | 26.8 [21.7–52.0] | 6.3 [−2.2–14.9] | **40.6** [33.5–54.3] (41.5 / 55.5) |
| exclusive 5 ms | 240 / 240 | 200/200 | **34.6** / 39.7 | 10.0 [9.9–10.4] | 24.6 [16.8–28.8] | 3.3 [−4.5–15.6] | **39.6** [30.3–54.7] (40.4 / 55.7) |

What this shows:

- `iac3` removes ~32 ms of our own stream, but VB-CABLE's part stays at ~52 ms: in shared mode the audio engine still
  feeds VB-CABLE in 10 ms periods.
- Exclusive mode bypasses the engine. VB-CABLE then receives 2–5 ms writes and its own part halves (~25 ms). That is
  where most of the saving comes from: **−62 ms "to reader"** against cpal.
- At 5 ms instead of 2 ms the delay is the same (VB-CABLE's part shrinks by what our stream adds) and the spread is
  smaller (p95 39.7 against 56.6 ms), with 2.5 times the safety margin per buffer.
- VB-CABLE accepts only 16-bit PCM in exclusive mode; our f32 playout is converted on the render thread.
- Exclusive mode locks every other writer out of "CABLE Input" while we run (nobody else should write there), and it
  fails if the user has turned off "Allow applications to take exclusive control" for that device: a fallback to the
  shared path is needed.

### Gate arithmetic

`render + VB-CABLE` with the best mode = **31.7 ms p50** (2 ms) / **34.6 ms p50** (5 ms) ≥ 25 ms → **go**. The
driver's estimate (§4: ~10 ms engine period + 5–10 ms in our ring, "playout → the engine hands the samples to the
reader") compares with our "to reader" (~40 ms): a driver would save roughly 20 ms more, not the 70–90 ms §4 allowed
for, because user-mode tuning already took ~25 ms of VB-CABLE's buffer away.

## 4. Soaks (Tasks 1.2 and 1.3)

`soak --render-mode … --minutes 30`, the real renderer fed by the in-process fake phone, "CABLE Output" recorded
(`soak/`). No other app on either end (counted at the end of each run). 1-minute runs of each mode first
(`soak-1min/`).

| Run | Breaks | Silence frames | Stream errors | Playout samples dropped / duplicated | Fake phone late > 1 ms (max) | Longest output gap |
|---|---|---|---|---|---|---|
| 1 min exclusive 2 ms | 0 | 0 | 0 | — | — | — |
| 1 min exclusive 5 ms | 0 | 0 | 0 | — | — | — |
| 1 min exclusive 10 ms | 123 | 2 | 0 | — | — | — |
| 1 min iac3 | 0 | 0 | 0 | — | — | — |
| 1 min cpal | 0 | 0 | 0 | — | — | — |
| 30 min exclusive 2 ms | 670 | 20 | 6 | 10 359 / 501 | 1 816 (165.9 ms) | 175.9 ms |
| 30 min iac3 | 1 019 | 6 | 0 | 3 439 / 127 | 593 (26.5 ms) | 23.6 ms |
| 30 min cpal | 1 157 | 12 | 0 | 7 687 / 1 773 | 12 670 (65.4 ms) | 25.8 ms |

**Reading.** The 30-minute runs cannot separate the modes: **all three, cpal included, broke hundreds of times**, in
bursts of a few minutes (exclusive: 595 of 670 in minutes 8–11; cpal: 812 of 1 157 in minutes 24–29), almost all "steps"
rather than gaps. In the same minutes the fake phone, an ordinary thread, was late by up to 26–166 ms, and the
playout dropped or duplicated thousands of samples to follow the arrival timing. Phase 3's quieter runs had 21 and 7
breaks in 30 min with cpal. So **these breaks are explained by the loaded PC** (the test's own source arriving late
and the playout correcting), not by VB-CABLE, and the gate's second clause ("breaks we cannot explain with no other
clients") does not apply. They do say two things:

- Exclusive mode at 2 ms has no cushion: one stall of the whole PC (176 ms here) is a break. 5 ms is the safer
  period (clean in the 1-minute run; its 30-minute soak is still to do on a quiet PC).
- The playout corrects more often with short output periods under load than it should; its correction logic was
  designed around 10 ms callbacks (`crates/dsp/src/playout.rs`). Follow-up, outside this stage (it belongs with the
  jitter-buffer work).

**Task 1.3, "is anyone listening".** `listeners` counts the audio sessions on both VB-CABLE endpoints
(`IAudioSessionManager2`; counts only, never names or process ids). `run` logs when other apps start or stop reading
"CABLE Output"; `measure cable` warns when someone else writes or reads, and every result records the counts. It
already did its job here: it showed when another session's copy of the app was writing into "CABLE Input", and the
measurements waited.

## 5. Open items

1. **Adopt exclusive mode at 5 ms for `run`**, with a fallback to cpal when exclusive mode is refused, after one
   `/measure-latency` run with the phone (needs the user) and a 30-minute soak on a quiet PC.
2. **Playout corrections with short output periods** (§4): tune or verify `Playout` for 2–5 ms callbacks.
3. **Stage 2** (VM with test signing): only when the user creates or approves the Hyper-V VM (§12). Expected gain
   now ~20 ms rather than the 70–90 ms of §4, so its priority is lower than D7 (~110 ms) and item 1.

## 6. Follow-ups (2026-12-20)

Raw JSON: `2026-12-19-own-driver-stage1/followups-2026-12-20/`.

**Phone check (open item 1).** The paired phone over wifi (QUIC), `run --voice hand`, the user talking, back to back
in the same room. Two other apps were reading "CABLE Output" (the user's own monitoring and probably a voice app).

| `run` | Connected | Output p50 | Total p50 / p95 | Network p50 / worst p95 | Jitter wait p50 | Lost | Silence / min | Stream errors | Drift corrections dropped / duplicated |
|---|---|---|---|---|---|---|---|---|---|
| cpal (today) | 175 s | 42.5 ms | 190.7 / 213.0 ms | 55.7 / 121.5 ms | 75.5 ms | 2.06 % | 52 | 0 | 8 668 / 988 |
| exclusive 5 ms | 128 s | **10.1 ms** | 160.3 / 184.5 ms | 56.1 / 120.3 ms | 71.6 ms | 1.28 % | 45 | 0 | 19 240 / 1 765 |

Exclusive mode at 5 ms works with the real phone: the output stage drops from 42.5 to 10.1 ms and the total p50 by
~30 ms, with no stream errors. The totals are dominated by the wifi (network and jitter wait, D7), which is why loss
and silence are far above the 30-minute pass line in both runs. The drift corrections roughly double with the 5 ms
period, as the stage-1 soaks hinted (open item 2).

**Quiet-PC soak.** `soak --render-mode exclusive --render-period-frames 240 --minutes 5` with no other client of
VB-CABLE (the user's monitoring turned off first): 0 breaks, 0 silence frames, 0 stream errors, output latency p50
10.1 ms / p99 11.3 ms, output callbacks p50 5.0 ms / max 7.1 ms, none late. The user chose 5 minutes instead of 30,
so the 30-minute quiet soak is still open.

**Stage 2 VM.** Created on the dev PC with `drivers/dev-vm/New-DriverVm.ps1` and set up by the user following
`drivers/dev-vm/README.md`: Windows 11 Pro from the official x64 ISO (SHA-256 matched Microsoft's table), BitLocker
device encryption turned off, Secure Boot off and test signing on, inside the VM only.
