//! Audio-stream health shared between a cpal stream's callbacks and the main thread.
//!
//! Callbacks only touch atomics here (real-time safe); the main thread reads and reports.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use cpal::ErrorKind;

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

#[derive(Debug, Default)]
pub struct StreamHealth {
    errors: AtomicU64,
    realtime_denied: AtomicBool,
    fatal: AtomicU8,
    callbacks: AtomicU64,
    first_frames: AtomicU64,
    last_frames: AtomicU64,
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

    /// From the data callback with its size in frames. Real-time safe: atomics only.
    pub fn on_callback(&self, frames: usize) {
        let frames = frames as u64;
        if self.callbacks.fetch_add(1, Ordering::Relaxed) == 0 {
            self.first_frames.store(frames, Ordering::Relaxed);
        }
        self.last_frames.store(frames, Ordering::Relaxed);
    }

    /// The error that stopped the stream, if any.
    pub fn fatal(&self) -> Option<ErrorKind> {
        match self.fatal.load(Ordering::Relaxed) {
            0 => None,
            c => KINDS.get(usize::from(c) - 1).copied(),
        }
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
