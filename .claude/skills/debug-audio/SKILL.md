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

Hints by symptom:
| Symptom | Typical cause |
|---|---|
| Dropouts every few minutes, worse over time | Uncompensated clock drift (the buffer drains or fills up) |
| Random clicks | Blocked audio thread → `/review-realtime`; or buffer underrun |
| Metallic voice | Double noise suppression (ours and Discord's) or chained PLC due to heavy loss |
| Echo from the call | AEC without the correct reference or with a misaligned reference |
| High but stable delay | Jitter buffer too large or wifi power saving (missing `WifiLock`) |

5. Propose the fix, and after applying it repeat the recordings and `/measure-latency` to confirm.
