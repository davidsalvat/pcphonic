# Test fixtures

The synthetic voice and the noises (pink, fan, hum, clicks) used by the dsp tests are generated
in code (`crates/dsp/tests/support/mod.rs`); they need no file and no licence note.

## Recorded speech clips

None yet: downloading a recorded clip has not been approved. The tests that need one
(`recorded_clips` in `tests/denoise.rs`) are `#[ignore]`d, and fail with a clear message when this folder
holds no `.wav` file.

A clip added here must be:

- public domain or CC0 (for example a LibriVox recording);
- at most 10 s, 48 kHz, mono, 16-bit PCM WAV;
- listed below with its source URL, licence and the exact conversion command, for example
  `ffmpeg -i <source> -t 10 -ac 1 -ar 48000 -sample_fmt s16 <name>.wav`.

| File | Source URL | Licence | Conversion command |
|---|---|---|---|
