//! Microphone capture.
//!
//! [`CallbackState`] is the platform-free body of the AAudio data callback (tested on the host).
//! On Android, [`open`] runs AAudio through the `ndk` crate; on other targets it is a stub that
//! produces no audio, so the rest of the engine can be built and tested on a PC.
//!
//! Real-time rules for everything reachable from the data callback: no allocation, no lock, no
//! logging, no I/O. The callback copies samples into the preallocated SPSC ring, bumps relaxed
//! atomics and wakes the send thread with `Thread::unpark` (a non-blocking futex wake that
//! allocates nothing and takes no lock; it only enters the kernel when the send thread is
//! actually parked).

// On the host the stub never drives `CallbackState` (only tests do); the android build, which
// does, still checks for dead code in full.
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::Thread;

use pcphonic_engine::CaptureSide;
use pcphonic_proto::wire::SAMPLE_RATE;

use crate::mute::MicGate;

#[cfg(target_os = "android")]
pub use android::{CaptureHandle, open};
#[cfg(not(target_os = "android"))]
pub use host::{CaptureHandle, open};

/// A mapped capture time later than this before "now" is treated as bogus and replaced by the
/// fallback (real input latency is a few tens of milliseconds).
const MAX_PLAUSIBLE_AGE_US: u64 = 500_000;
/// A mapped capture time up to this far after "now" is clamped to now instead of rejected.
const MAX_FUTURE_US: u64 = 2_000;

/// What the audio system granted when the stream was opened.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CaptureInfo {
    pub exclusive_granted: bool,
    pub burst_frames: u32,
}

/// Counters written by the audio callbacks (relaxed atomics only).
#[derive(Debug, Default)]
pub struct CaptureCounters {
    /// Bursts whose capture time came from the fallback instead of an AAudio timestamp.
    pub timestamp_fallbacks: AtomicU64,
    /// Set by the error callback when the stream died (e.g. the mic device disconnected).
    pub failed: AtomicBool,
}

/// Body of the data callback, owned by it.
pub struct CallbackState {
    capture: CaptureSide,
    frame_len: usize,
    /// Samples of the frame currently being filled.
    pending: usize,
    /// Index of the next sample frame delivered to the callback (same domain as AAudio's
    /// `framesRead` and the timestamp's frame position).
    next_frame: i64,
    send_thread: Thread,
    counters: Arc<CaptureCounters>,
    /// Phone-side mute and voice level, applied before the samples reach the ring.
    gate: MicGate<'static>,
}

impl CallbackState {
    pub fn new(
        capture: CaptureSide,
        frame_len: usize,
        send_thread: Thread,
        counters: Arc<CaptureCounters>,
    ) -> Self {
        Self {
            capture,
            frame_len: frame_len.max(1),
            pending: 0,
            next_frame: 0,
            send_thread,
            counters,
            gate: MicGate::global(),
        }
    }

    /// Handles one burst of mono samples.
    ///
    /// `frames_read` is AAudio's `framesRead` read inside the callback: it already includes this
    /// burst, so the burst starts at `frames_read - samples.len()` in the timestamp's position
    /// domain (frames AAudio discarded without delivering, after an overflow or the MMAP
    /// start-up catch-up, are counted there). When it is unavailable or smaller than the burst,
    /// our own count of delivered frames is used instead.
    /// `timestamp` is AAudio's `(frame_position, time_ns)` on `CLOCK_MONOTONIC` when available;
    /// `now_us` is the phone monotonic clock at callback time. Returns `true` when at least one
    /// whole frame was queued (and the send thread was woken).
    pub fn on_burst(
        &mut self,
        samples: &[i16],
        frames_read: Option<i64>,
        timestamp: Option<(i64, i64)>,
        now_us: u64,
    ) -> bool {
        let burst = i64::try_from(samples.len()).unwrap_or(i64::MAX);
        let first_frame = frames_read
            .filter(|&r| r >= burst)
            .map_or(self.next_frame, |r| r - burst);
        let first_us = timestamp
            .and_then(|(pos, ns)| first_sample_time_us(pos, ns, first_frame))
            // A mapped time slightly in the future is rounding/jitter between the two clocks
            // reads: clamp it to now.
            .filter(|&t| {
                t <= now_us + MAX_FUTURE_US && now_us.saturating_sub(t) <= MAX_PLAUSIBLE_AGE_US
            })
            .map(|t| t.min(now_us));
        let first_us = match first_us {
            Some(t) => t,
            None => {
                self.counters
                    .timestamp_fallbacks
                    .fetch_add(1, Ordering::Relaxed);
                // The last sample was captured just before the callback: go back one burst.
                now_us.saturating_sub(samples_to_us(samples.len()))
            }
        };
        let capture = &mut self.capture;
        self.gate.process(samples, |chunk, offset| {
            capture.push_samples(chunk, first_us + samples_to_us(offset));
        });
        // Stay in AAudio's position domain for the fallback path.
        self.next_frame = first_frame.saturating_add(burst);
        let total = self.pending + samples.len();
        self.pending = total % self.frame_len;
        let whole_frame = total >= self.frame_len;
        if whole_frame {
            self.send_thread.unpark();
        }
        whole_frame
    }
}

fn samples_to_us(samples: usize) -> u64 {
    (samples as u64).saturating_mul(1_000_000) / u64::from(SAMPLE_RATE)
}

/// Capture time of sample frame `first_frame`, given that frame `position` was captured at
/// `time_ns`. `None` on overflow or a negative result.
fn first_sample_time_us(position: i64, time_ns: i64, first_frame: i64) -> Option<u64> {
    let delta_frames = first_frame.checked_sub(position)?;
    let delta_ns = delta_frames.checked_mul(1_000_000_000)? / i64::from(SAMPLE_RATE);
    let ns = time_ns.checked_add(delta_ns)?;
    u64::try_from(ns).ok().map(|ns| ns / 1_000)
}

#[cfg(not(target_os = "android"))]
mod host {
    use std::sync::Arc;

    use super::{CallbackState, CaptureCounters, CaptureInfo};
    use crate::api::{EngineError, InputPreset};

    /// Host stand-in for the microphone: keeps the callback state alive, produces no audio.
    pub struct CaptureHandle {
        _state: CallbackState,
        pub info: CaptureInfo,
    }

    impl CaptureHandle {
        pub fn stop(self) {}
    }

    pub fn open(
        _preset: InputPreset,
        state: CallbackState,
        _counters: Arc<CaptureCounters>,
    ) -> Result<CaptureHandle, EngineError> {
        Ok(CaptureHandle {
            _state: state,
            info: CaptureInfo::default(),
        })
    }
}

#[cfg(target_os = "android")]
mod android {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::sync::mpsc;
    use std::thread::{self, JoinHandle};

    use ndk::audio::{
        AudioCallbackResult, AudioDirection, AudioFormat, AudioInputPreset, AudioPerformanceMode,
        AudioSharingMode, AudioStream, AudioStreamBuilder, Clockid,
    };
    use tracing::warn;

    use super::{CallbackState, CaptureCounters, CaptureInfo};
    use crate::api::{EngineError, InputPreset};
    use crate::clock;

    /// AAudio takes the rate as `i32`; 48 000 fits.
    const RATE: i32 = pcphonic_proto::wire::SAMPLE_RATE as i32;

    /// A running AAudio input stream.
    ///
    /// `AudioStream` is not `Send`, so it lives on its own small owner thread: that thread opens
    /// and starts it, then waits for [`CaptureHandle::stop`] to stop and close it. The handle
    /// itself is `Send` and can sit in the global engine.
    pub struct CaptureHandle {
        stop_tx: mpsc::Sender<()>,
        owner: JoinHandle<()>,
        pub info: CaptureInfo,
    }

    impl CaptureHandle {
        /// Stops and closes the stream; the data callback is not called after this returns.
        pub fn stop(self) {
            let _ = self.stop_tx.send(());
            if self.owner.join().is_err() {
                warn!("the microphone owner thread panicked");
            }
        }
    }

    fn audio_err(what: &str, e: impl std::fmt::Display) -> EngineError {
        EngineError::Audio(format!("{what}: {e}"))
    }

    fn build(
        preset: InputPreset,
        mut state: CallbackState,
        counters: Arc<CaptureCounters>,
    ) -> Result<AudioStream, EngineError> {
        let preset = match preset {
            InputPreset::VoiceCommunication => AudioInputPreset::VoiceCommunication,
            InputPreset::Unprocessed => AudioInputPreset::Unprocessed,
            InputPreset::VoiceRecognition => AudioInputPreset::VoiceRecognition,
        };
        let stream = AudioStreamBuilder::new()
            .map_err(|e| audio_err("cannot create the stream builder", e))?
            .direction(AudioDirection::Input)
            .sample_rate(RATE)
            .channel_count(1)
            .format(AudioFormat::PCM_I16)
            .performance_mode(AudioPerformanceMode::LowLatency)
            .sharing_mode(AudioSharingMode::Exclusive)
            .input_preset(preset)
            .data_callback(Box::new(move |stream, data, num_frames| {
                // REAL-TIME: no allocation, lock, logging or I/O below.
                let n = usize::try_from(num_frames).unwrap_or(0);
                if data.is_null() || n == 0 {
                    return AudioCallbackResult::Continue;
                }
                // SAFETY: the stream was opened as mono PCM_I16 and `build` verifies that
                // before it is started (otherwise it is never started and this never runs),
                // so AAudio hands us `num_frames` valid, aligned `i16` samples at `data` that
                // stay alive for this call only.
                // The slice does not escape the callback and is only read.
                #[allow(unsafe_code)]
                let samples = unsafe { std::slice::from_raw_parts(data.cast::<i16>(), n) };
                let ts = stream
                    .timestamp(Clockid::Monotonic)
                    .ok()
                    .map(|t| (t.frame_position, t.time_nanoseconds));
                // framesRead already includes this burst on both the MMAP and legacy paths.
                let frames_read = Some(stream.frames_read());
                state.on_burst(samples, frames_read, ts, clock::now_us());
                AudioCallbackResult::Continue
            }))
            .error_callback(Box::new(move |_stream, _error| {
                // Not real-time, but kept to an atomic: the API reports it as `Failed`.
                counters.failed.store(true, Ordering::Relaxed);
            }))
            .open_stream()
            .map_err(|e| audio_err("cannot open the microphone", e))?;

        let rate = stream.sample_rate();
        let channels = stream.channel_count();
        let format = stream.format();
        if rate != RATE || channels != 1 || format != AudioFormat::PCM_I16 {
            return Err(EngineError::Audio(format!(
                "unexpected microphone format: {rate} Hz, {channels} channels, {format:?}"
            )));
        }
        Ok(stream)
    }

    /// Opens and starts the microphone. The data callback runs until [`CaptureHandle::stop`].
    pub fn open(
        preset: InputPreset,
        state: CallbackState,
        counters: Arc<CaptureCounters>,
    ) -> Result<CaptureHandle, EngineError> {
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<CaptureInfo, EngineError>>(1);
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let owner = thread::Builder::new()
            .name("pcphonic-mic".into())
            .spawn(move || {
                let stream = match build(preset, state, counters) {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                if let Err(e) = stream.request_start() {
                    let _ = ready_tx.send(Err(audio_err("cannot start the microphone", e)));
                    return;
                }
                let info = CaptureInfo {
                    exclusive_granted: stream.sharing_mode() == AudioSharingMode::Exclusive,
                    burst_frames: u32::try_from(stream.frames_per_burst()).unwrap_or(0),
                };
                let _ = ready_tx.send(Ok(info));
                // Until stop() (or the handle is dropped, which closes the channel).
                let _ = stop_rx.recv();
                if let Err(e) = stream.request_stop() {
                    warn!("cannot stop the microphone cleanly: {e}");
                }
                // Dropping the stream closes it.
                drop(stream);
            })
            .map_err(|e| audio_err("cannot start the microphone thread", e))?;

        match ready_rx.recv() {
            Ok(Ok(info)) => Ok(CaptureHandle {
                stop_tx,
                owner,
                info,
            }),
            Ok(Err(e)) => {
                let _ = owner.join();
                Err(e)
            }
            Err(_) => {
                let _ = owner.join();
                Err(EngineError::Audio(
                    "the microphone thread ended early".into(),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcphonic_engine::sender;
    use pcphonic_proto::wire::{Packet, decode};
    use std::thread;

    fn state(
        frame_len: usize,
    ) -> (
        CallbackState,
        pcphonic_engine::SendSide,
        Arc<CaptureCounters>,
    ) {
        let (cap, send) = sender(frame_len, 16);
        let counters = Arc::new(CaptureCounters::default());
        let s = CallbackState::new(cap, frame_len, thread::current(), Arc::clone(&counters));
        (s, send, counters)
    }

    fn capture_times(send: &mut pcphonic_engine::SendSide) -> Vec<u64> {
        let mut out = [0u8; 1500];
        let mut v = Vec::new();
        while let Some(n) = send.next_datagram(0, &mut out) {
            if let Ok(Packet::Audio { header, .. }) = decode(&out[..n]) {
                v.push(header.capture_time_us);
            }
        }
        v
    }

    #[test]
    fn timestamp_is_mapped_to_the_first_sample_of_the_burst() {
        let (mut s, mut send, counters) = state(480);
        // Frame 0 was captured at 10.000 s; bursts of 240 samples (5 ms).
        let ts = Some((0i64, 10_000_000_000i64));
        assert!(!s.on_burst(&[0; 240], None, ts, 10_020_000));
        assert!(s.on_burst(&[0; 240], None, ts, 10_025_000));
        // Later timestamp reported for a later frame position: same mapping.
        let ts2 = Some((480i64, 10_010_000_000i64));
        assert!(!s.on_burst(&[0; 240], None, ts2, 10_030_000));
        assert!(s.on_burst(&[0; 240], None, ts2, 10_035_000));
        assert_eq!(capture_times(&mut send), vec![10_000_000, 10_010_000]);
        assert_eq!(counters.timestamp_fallbacks.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn missing_timestamp_falls_back_to_callback_time_minus_burst() {
        let (mut s, mut send, counters) = state(480);
        assert!(s.on_burst(&[0; 480], None, None, 5_000_000));
        assert_eq!(capture_times(&mut send), vec![5_000_000 - 10_000]);
        assert_eq!(counters.timestamp_fallbacks.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn implausible_timestamp_falls_back() {
        let (mut s, mut send, counters) = state(480);
        // In the future relative to the callback.
        assert!(s.on_burst(&[0; 480], None, Some((0, 9_000_000_000)), 5_000_000));
        // Far in the past (2 s before the callback).
        assert!(s.on_burst(&[0; 480], None, Some((480, 3_000_000_000)), 5_010_000));
        assert_eq!(
            capture_times(&mut send),
            vec![5_000_000 - 10_000, 5_010_000 - 10_000]
        );
        assert_eq!(counters.timestamp_fallbacks.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn whole_frame_wakes_the_send_thread() {
        let (cap, _send) = sender(480, 16);
        let counters = Arc::new(CaptureCounters::default());
        let waiter = thread::spawn(|| {
            // Returns once unparked (generous timeout so a failure does not hang).
            let start = std::time::Instant::now();
            thread::park_timeout(std::time::Duration::from_secs(5));
            start.elapsed()
        });
        let mut s = CallbackState::new(cap, 480, waiter.thread().clone(), counters);
        assert!(!s.on_burst(&[0; 100], None, None, 1_000_000));
        assert!(s.on_burst(&[0; 380], None, None, 1_010_000));
        let waited = waiter.join().unwrap();
        assert!(waited < std::time::Duration::from_secs(4), "{waited:?}");
    }

    /// AAudio discarded 960 frames before the first delivered burst (MMAP catch-up): the
    /// position domain starts at 960, not 0. `frames_read` (which includes the burst) is used.
    #[test]
    fn frames_read_places_the_burst_in_aaudio_position_domain() {
        let (mut s, mut send, counters) = state(480);
        // Frame 960 was captured at 10.000 s.
        let ts = Some((960i64, 10_000_000_000i64));
        assert!(s.on_burst(&[0; 480], Some(960 + 480), ts, 10_030_000));
        // Another overflow skipped 480 frames: next burst starts at 1920.
        assert!(s.on_burst(&[0; 480], Some(1920 + 480), ts, 10_050_000));
        // No usable frames_read: our counter continues from the last AAudio position (2400).
        assert!(s.on_burst(&[0; 480], Some(10), ts, 10_060_000));
        assert_eq!(
            capture_times(&mut send),
            vec![10_000_000, 10_020_000, 10_030_000]
        );
        assert_eq!(counters.timestamp_fallbacks.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn slightly_future_time_is_clamped_to_now() {
        let (mut s, mut send, counters) = state(480);
        // Maps to 5.001 s while the callback reads 5.000 s: clamped, not a fallback.
        assert!(s.on_burst(&[0; 480], Some(480), Some((0, 5_001_000_000)), 5_000_000));
        // 3 ms in the future: rejected.
        assert!(s.on_burst(&[0; 480], Some(960), Some((480, 5_013_000_000)), 5_010_000));
        assert_eq!(capture_times(&mut send), vec![5_000_000, 5_000_000]);
        assert_eq!(counters.timestamp_fallbacks.load(Ordering::Relaxed), 1);
    }

    /// Muted, the stream keeps flowing: same frames and capture times, silent after the ramp.
    #[test]
    fn muted_capture_keeps_sending_silence() {
        use crate::mute::{LevelMeter, LocalMute};
        let mute: &'static LocalMute = Box::leak(Box::new(LocalMute::new()));
        let level: &'static LevelMeter = Box::leak(Box::new(LevelMeter::new()));
        let (mut s, mut send, _) = state(480);
        s.gate = MicGate::new(mute, level);
        mute.set(true);
        assert!(s.on_burst(&[9_000; 480], None, None, 1_000_000));
        assert!(s.on_burst(&[9_000; 480], None, None, 1_010_000));
        let mut out = [0u8; 1500];
        let mut frames = Vec::new();
        while let Some(n) = send.next_datagram(0, &mut out) {
            if let Ok(Packet::Audio { header, pcm_le }) = decode(&out[..n]) {
                let pcm: Vec<i16> = pcm_le
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| i16::from_le_bytes(*b))
                    .collect();
                frames.push((header.capture_time_us, pcm));
            }
        }
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].0, 1_000_000 - 10_000);
        assert_eq!(frames[1].0, 1_010_000 - 10_000);
        assert!(frames[0].1[0] > 8_000, "the ramp starts near full gain");
        assert!(frames[1].1.iter().all(|&x| x == 0));
        // The level is what was sent: only the start of the ramp shows.
        let peak = level.take();
        assert!(peak > 0.0 && peak < 9_000.0 / 32_768.0, "{peak}");
    }

    #[test]
    fn first_sample_time_handles_overflow() {
        assert_eq!(first_sample_time_us(0, 48_000, 0), Some(48));
        assert_eq!(first_sample_time_us(i64::MIN, 0, i64::MAX), None);
        assert_eq!(first_sample_time_us(48_000, 0, 0), None);
    }
}
