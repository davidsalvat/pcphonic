---
name: review-realtime
description: Checks that code running on audio, video or gamepad threads cannot cause dropouts or delay spikes (allocations, locks, logs, I/O). Use it when touching audio callbacks, the jitter buffer, DSP, datagram sending or the gamepad module.
---

On a real-time thread (AAudio/WASAPI callback, frame-sending loop, per-block processing) the following is **forbidden**:

- Allocating or freeing memory (`Vec::push` that grows, `Box::new`, `String`, `format!`, `clone` of collections). Preallocate everything.
- Blocking: `Mutex`, `RwLock`, waiting channels, `.await`, `sleep`. Use lock-free queues (`rtrb`, `ringbuf`) or atomics.
- I/O: `tracing` logs (except atomic counters that another thread flushes), files, synchronous networking.
- System calls that may take a while, or libraries that do any of the above internally.
- Unbounded variable-duration work (loops over growing collections).

Also check:
- Block size and number of queued blocks: every extra block is delay. Justify any increase.
- That the real-time error path degrades (silence, concealment) instead of blocking or retrying.
- Thread priority (MMCSS "Audio" on Windows via `audio_thread_priority`, the same class cpal gives its callback; `AAUDIO_PERFORMANCE_MODE_LOW_LATENCY` on Android).
- Measured per-block cost: DSP must not exceed ~30 % of the block period.

Return each finding with file:line, why it can cause a dropout and the non-blocking alternative.
If the change alters the path, recommend `/measure-latency`.
