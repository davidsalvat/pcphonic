//! Audio-stream health shared between a cpal stream's callbacks and the main thread.
//!
//! Callbacks only touch atomics here (real-time safe); the main thread reads and reports.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use cpal::ErrorKind;
use pcphonic_engine::stats::Histogram;

use crate::devices::REQUIRED_RATE;

/// Every kind we can store; index + 1 is the stored code (0 = none).
const KINDS: [ErrorKind; 14] = [
    ErrorKind::DeviceBusy,
    ErrorKind::DeviceChanged,
    ErrorKind::DeviceNotAvailable,
    ErrorKind::HostUnavailable,
    ErrorKind::InvalidInput,
    ErrorKind::PermissionDenied,
    ErrorKind::RealtimeDenied,
    ErrorKind::ResourceExhausted,
    ErrorKind::StreamInvalidated,
    ErrorKind::UnsupportedConfig,
    ErrorKind::UnsupportedOperation,
    ErrorKind::Xrun,
    ErrorKind::BackendError,
    ErrorKind::Other,
];

fn code(kind: ErrorKind) -> u8 {
    KINDS
        .iter()
        .position(|k| *k == kind)
        .map_or(14, |i| i as u8 + 1)
}

/// Errors after which the WASAPI stream keeps running: a refused priority boost and
/// input discontinuities. Anything else ends cpal's stream loop for a specific device.
fn is_fatal(kind: ErrorKind) -> bool {
    !matches!(kind, ErrorKind::RealtimeDenied | ErrorKind::Xrun)
}

/// Long output-callback intervals whose time is kept; the count goes on past it.
pub const LONG_LOG: usize = 256;

/// Fixed slots for the times of long intervals (allocated once, written from the callback).
#[derive(Debug)]
struct LongLog(Box<[AtomicU64]>);

impl Default for LongLog {
    fn default() -> Self {
        Self((0..LONG_LOG).map(|_| AtomicU64::new(0)).collect())
    }
}

/// Output-callback intervals over a stretch (see [`StreamHealth::take_intervals`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Intervals {
    pub count: u64,
    pub p50_us: u64,
    pub p99_us: u64,
    pub max_us: u64,
    /// Intervals longer than 1.5 x the previous callback's own length.
    pub long: u64,
    /// When the first [`LONG_LOG`] long intervals ended (callback time, PC clock).
    pub long_at_us: Vec<u64>,
}

#[derive(Debug, Default)]
pub struct StreamHealth {
    errors: AtomicU64,
    realtime_denied: AtomicBool,
    fatal: AtomicU8,
    callbacks: AtomicU64,
    first_frames: AtomicU64,
    last_frames: AtomicU64,
    /// Time of the latest timed callback + 1 (0 = none yet).
    last_at_us: AtomicU64,
    intervals: Histogram,
    long_intervals: AtomicU64,
    long_log: LongLog,
    /// RMS of the last output callback's samples (linear, full scale 1.0) as `f32` bits: what
    /// goes to VB-CABLE, after the voice chain (the window's voice meter).
    out_level: AtomicU32,
}

impl StreamHealth {
    /// From the error callback. Real-time safe: atomics only.
    pub fn on_error(&self, kind: ErrorKind) {
        self.errors.fetch_add(1, Ordering::Relaxed);
        if kind == ErrorKind::RealtimeDenied {
            self.realtime_denied.store(true, Ordering::Relaxed);
        }
        if is_fatal(kind) {
            // Keep the first fatal kind.
            let _ =
                self.fatal
                    .compare_exchange(0, code(kind), Ordering::Relaxed, Ordering::Relaxed);
        }
    }

    /// From the output data callback: the RMS of what it wrote (linear, full scale 1.0). Keeps
    /// the largest since the last [`take_out_level`](Self::take_out_level), so peaks between
    /// stats ticks are not missed. Real-time safe: one atomic `fetch_max` (the bits of a
    /// non-negative `f32` order like its values).
    pub fn raise_out_level(&self, rms: f32) {
        self.out_level
            .fetch_max(rms.max(0.0).to_bits(), Ordering::Relaxed);
    }

    /// The largest callback RMS since the last call (linear, full scale 1.0), and starts over;
    /// 0 when no callback ran.
    pub fn take_out_level(&self) -> f32 {
        f32::from_bits(self.out_level.swap(0, Ordering::Relaxed))
    }

    /// From the data callback with its size in frames. Real-time safe: atomics only.
    pub fn on_callback(&self, frames: usize) {
        let frames = frames as u64;
        if self.callbacks.fetch_add(1, Ordering::Relaxed) == 0 {
            self.first_frames.store(frames, Ordering::Relaxed);
        }
        self.last_frames.store(frames, Ordering::Relaxed);
    }

    /// From an output data callback that knows its own time (`now_us`, PC clock): as
    /// [`on_callback`](Self::on_callback), plus the interval since the previous callback.
    /// Real-time safe: atomics only.
    pub fn on_callback_at(&self, frames: usize, now_us: u64) {
        let prev_frames = self.last_frames.load(Ordering::Relaxed);
        let prev_at = self
            .last_at_us
            .swap(now_us.saturating_add(1), Ordering::Relaxed);
        self.on_callback(frames);
        if prev_at == 0 {
            return;
        }
        let interval = now_us.saturating_sub(prev_at - 1);
        self.intervals.record(interval);
        // The gap after a callback is nominally that callback's own length.
        let nominal = prev_frames * 1_000_000 / u64::from(REQUIRED_RATE);
        if interval * 2 > nominal * 3 {
            let i = self.long_intervals.fetch_add(1, Ordering::Relaxed);
            if let Some(slot) = usize::try_from(i).ok().and_then(|i| self.long_log.0.get(i)) {
                slot.store(now_us, Ordering::Relaxed);
            }
        }
    }

    /// Callback intervals since the last take (100 us resolution, exact maximum), and starts over.
    pub fn take_intervals(&self) -> Intervals {
        let p = self.intervals.take();
        let long = self.long_intervals.swap(0, Ordering::Relaxed);
        Intervals {
            count: p.count,
            p50_us: p.p50_us,
            p99_us: p.p99_us,
            max_us: p.max_us,
            long,
            long_at_us: self.long_log.0[..usize::try_from(long).unwrap_or(LONG_LOG).min(LONG_LOG)]
                .iter()
                .map(|a| a.load(Ordering::Relaxed))
                .collect(),
        }
    }

    /// The error that stopped the stream, if any.
    pub fn fatal(&self) -> Option<ErrorKind> {
        match self.fatal.load(Ordering::Relaxed) {
            0 => None,
            c => KINDS.get(usize::from(c) - 1).copied(),
        }
    }

    /// Output callbacks so far.
    pub fn callbacks(&self) -> u64 {
        self.callbacks.load(Ordering::Relaxed)
    }

    pub fn errors(&self) -> u64 {
        self.errors.load(Ordering::Relaxed)
    }

    pub fn realtime_denied(&self) -> bool {
        self.realtime_denied.load(Ordering::Relaxed)
    }

    /// Frames in the first callback: WASAPI fills its whole ring then, so this is the ring size.
    pub fn ring_frames(&self) -> Option<u64> {
        (self.callbacks.load(Ordering::Relaxed) > 0)
            .then(|| self.first_frames.load(Ordering::Relaxed))
    }

    /// Frames in the latest callback (the steady period once running).
    pub fn callback_frames(&self) -> Option<u64> {
        (self.callbacks.load(Ordering::Relaxed) > 1)
            .then(|| self.last_frames.load(Ordering::Relaxed))
    }

    /// Waits (up to `timeout`) until a few callbacks have run, so the sizes are known.
    pub fn wait_for_callbacks(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while self.callbacks.load(Ordering::Relaxed) < 4 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// "ring N frames, callback M frames" for the console.
    pub fn sizes_text(&self) -> String {
        let f = |v: Option<u64>| v.map_or_else(|| "?".to_owned(), |v| v.to_string());
        format!(
            "ring {} frames, callback {} frames",
            f(self.ring_frames()),
            f(self.callback_frames())
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn realtime_denied_is_not_fatal_device_loss_is() {
        let h = StreamHealth::default();
        h.on_error(ErrorKind::RealtimeDenied);
        assert!(h.realtime_denied());
        assert_eq!(h.fatal(), None);
        h.on_error(ErrorKind::Xrun);
        assert_eq!(h.fatal(), None);
        h.on_error(ErrorKind::DeviceNotAvailable);
        h.on_error(ErrorKind::BackendError);
        assert_eq!(h.fatal(), Some(ErrorKind::DeviceNotAvailable), "first kept");
        assert_eq!(h.errors(), 4);
    }

    #[test]
    fn every_kind_round_trips() {
        for k in KINDS {
            let h = StreamHealth::default();
            h.on_error(k);
            if is_fatal(k) {
                assert_eq!(h.fatal(), Some(k));
            }
        }
    }

    #[test]
    fn callback_intervals_are_measured() {
        let h = StreamHealth::default();
        // 480-frame callbacks every 10 ms, one 21 ms late, one 14 ms (not over 1.5x).
        for t in [0, 10_000, 20_000, 41_000, 51_000, 65_000, 75_000] {
            h.on_callback_at(480, 1_000_000 + t);
        }
        let i = h.take_intervals();
        assert_eq!(i.count, 6, "intervals between 7 callbacks");
        assert_eq!(i.max_us, 21_000);
        assert_eq!(i.p50_us, 10_000);
        assert_eq!(i.long, 1, "only 21 ms is over 1.5 x 10 ms");
        assert_eq!(i.long_at_us, vec![1_041_000], "when the late callback ran");
        assert_eq!(h.ring_frames(), Some(480));
        assert_eq!(h.take_intervals().count, 0, "take starts over");
    }

    #[test]
    fn out_level_keeps_the_peak_until_taken() {
        let h = StreamHealth::default();
        assert_eq!(h.take_out_level(), 0.0);
        h.raise_out_level(0.25);
        h.raise_out_level(0.5);
        h.raise_out_level(0.1);
        assert_eq!(h.take_out_level(), 0.5);
        assert_eq!(h.take_out_level(), 0.0, "take starts over");
    }

    #[test]
    fn ring_and_callback_frames() {
        let h = StreamHealth::default();
        assert_eq!(h.ring_frames(), None);
        h.on_callback(4_800);
        assert_eq!(h.ring_frames(), Some(4_800));
        assert_eq!(h.callback_frames(), None);
        h.on_callback(480);
        h.on_callback(480);
        assert_eq!(h.ring_frames(), Some(4_800));
        assert_eq!(h.callback_frames(), Some(480));
        assert_eq!(h.sizes_text(), "ring 4800 frames, callback 480 frames");
    }
}
