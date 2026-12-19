---
name: debug-audio
description: Investigates audio quality problems (dropouts, clicks, metallic voice, echo, growing delay, robotic voice) by recording the signal at each stage and measuring where the defect appears. Use it when the user says the audio sounds bad, cuts out or has an ever-increasing delay.
---

Method: don't guess. Find the **first stage** where the defect appears.

1. Ask for (or reproduce) the exact symptom: when it starts, whether it is constant or gets worse, wifi or cable, active profile, speaker module on or off.
2. Enable the diagnostic recordings (`PCPHONIC_TAPS=1`): each stage writes a WAV to `target/taps/<date>/`:
   `mobile-capture`, `mobile-after-aec`, `pc-received`, `pc-after-jitter`, `pc-after-dsp`, `pc-virtual-mic`.
3. Analyze each WAV in order (script in `tools/` or Python with `-I`): silence gaps, sample jumps (clicks),
   clipping, RMS level, and cross-correlation between stages to measure the delay between them.
4. Check the metrics in the developer panel: jitter buffer level over time, losses, PLC activations, clock drift (ppm).
   Until the panel exists (phase 5), they are in the per-second CSV that `pcphonic-desktop run` writes to
   `target/measurements/<UTC timestamp>.csv` (and the session `.json`).

**The voice chain (phase 3).** Spec `docs/superpowers/specs/2026-12-19-phase3-voice-quality-design.md` §3/§5.
- **Is it the chain at all?** Reproduce with `run --voice off` (no voice stage) and with the `c` key ("Original":
  the same delay and level, only the shaping stages skipped). If the defect stays with `--voice off`, look at the
  phone, the network or the playout, not the chain.
- **The CSV's `voice_*` columns** (empty with `--voice off`), one row per second:
  - At the phone (before the chain): `voice_in_peak_dbfs`, `voice_in_rms_dbfs`, `voice_in_clips` (samples at
    |s| ≥ 32 700). Clipping or a level far below −45 dBFS is already in what the phone sent: the "voice clipping" /
    "voice very quiet" checks fire on these.
  - Inside the chain: `voice_vad` (RNNoise's voice probability), `voice_gain_db` (leveler gain; it should hold in
    silence, never climb: climbing in silence = "breathing"), `voice_deess_gr_db`, `voice_comp_gr_db`,
    `voice_lim_gr_db` (gain reductions; a limiter that works all the time means too much gain upstream),
    `voice_out_lufs_s` (short-term output loudness, aim −18).
  - Real time: `voice_proc_p99_us` / `voice_proc_max_us` (chain compute per 10 ms frame; > 1 000 / 3 000 µs →
    `/review-realtime`), `voice_wake_p99_us` (voice-thread wake-up), `voice_ring_full` (ring A overflowed: the voice
    thread stalled), `voice_saturated` (must stay 0: the limiter should make `i16` saturation impossible).
  - Stream order: `voice_late` (late or duplicate frames dropped), `voice_concealed` (lost frames filled by the
    stage, gaps of 1–5; they also count in `lost`), `voice_gap_resets` (gaps > 5 frames), `voice_restarts`,
    `voice_short`, `voice_bypassed`; `voice_delay_us` (the fixed chain delay added to method A's total).
- **Listen to one stage offline, without the phone:** `pcphonic-desktop voice-file <in.wav> <out.wav>
  [--voice ear|hand|table|far] [--less-delay] [--no-denoise]` runs the identical chain on a 48 kHz WAV (mono or
  stereo, 8/16/24/32-bit or float; other rates are refused) into a 16-bit mono WAV. It never plays anything. The
  output starts with the chain's delay (11 ms, 1 ms with `--less-delay`). Compare `--no-denoise` against the default
  to tell the denoiser's artefacts ("watery", flipping on hiss) from the dynamics'. Recordings of the user's voice are
  personal data: keep them under `target/measurements/` (git-ignored), never commit or attach them.

Hints by symptom:
| Symptom | Typical cause |
|---|---|
| Dropouts every few minutes, worse over time | Uncompensated clock drift (the buffer drains or fills up) |
| Random clicks | Blocked audio thread → `/review-realtime`; or buffer underrun |
| Metallic voice | Double noise suppression (ours and Discord's) or chained PLC due to heavy loss |
| Echo from the call | AEC without the correct reference or with a misaligned reference |
| High but stable delay | Jitter buffer too large or wifi power saving (missing `WifiLock`) |
| Room noise rises in pauses ("breathing") | Leveler gain climbing without speech: watch `voice_gain_db` against `voice_vad` |
| Voice too quiet or distorted before any processing | The phone's capture: `voice_in_rms_dbfs`, `voice_in_clips` |
| "Watery" voice or hiss that comes and goes | RNNoise on strong or high-pitched steady noise: compare `voice-file` with and without `--no-denoise` |

5. Propose the fix, and after applying it repeat the recordings and `/measure-latency` to confirm.
