//! Turning the microphone on and off while the engine runs.
//!
//! In phase 2 the capture follows the PC (spec §4.2, §4.7): it opens when the PC gives this
//! phone the Mic, closes when another phone has it (`Busy`) and 5 s after the PC went away,
//! and reopens when the PC is back. The engine's net thread drives a [`MicControl`]; Android
//! uses [`CaptureMic`] (AAudio through `capture.rs`), host tests a fake.
//!
//! Each open builds a fresh capture ring: the new [`SendSide`] is handed to the send thread
//! through [`SideSlot`] (never touched by the audio callback), and the new `CaptureSide` goes
//! into the callback state exactly as in phase 1. The callback itself is unchanged.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::Thread;

use pcphonic_engine::{SendSide, sender};

use crate::api::{EngineError, InputPreset};
use crate::capture::{self, CallbackState, CaptureCounters};

/// Capture ring size in frames (80 ms of 10 ms frames) between the callback and the send thread.
pub const RING_FRAMES: usize = 8;

/// Opens and closes the microphone. Called only from the engine's net thread (through
/// `spawn_blocking`: opening AAudio can take tens of milliseconds).
pub trait MicControl: Send {
    /// Starts capturing (does nothing if already open).
    fn open(&mut self) -> Result<(), EngineError>;
    /// Stops capturing (does nothing if closed). The callback is not called after this returns.
    fn close(&mut self);
    fn is_open(&self) -> bool;
}

/// Where a newly opened capture ring's sending half waits for the send thread. Touched by the
/// net thread (on open) and the send thread (on its next wake), never by the audio callback.
#[derive(Default)]
pub struct SideSlot {
    pending: AtomicBool,
    side: Mutex<Option<SendSide>>,
}

impl SideSlot {
    /// Hands `side` to the send thread (replacing any not yet picked up).
    pub fn put(&self, side: SendSide) {
        *self.side.lock().unwrap_or_else(PoisonError::into_inner) = Some(side);
        self.pending.store(true, Ordering::Release);
    }

    /// The side handed over since the last call, if any. Cheap when there is none (one atomic).
    pub fn take(&self) -> Option<SendSide> {
        if !self.pending.swap(false, Ordering::Acquire) {
            return None;
        }
        self.side
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

/// What the audio system granted on the last open (relaxed atomics, read by `stats`).
#[derive(Debug, Default)]
pub struct MicInfo {
    pub exclusive_granted: AtomicBool,
    pub burst_frames: AtomicU32,
}

/// What a [`MicControl`] needs from the engine.
#[derive(Clone)]
pub struct MicWiring {
    /// The send thread, which the capture callback wakes with `unpark`.
    pub send_thread: Thread,
    pub slot: Arc<SideSlot>,
    pub counters: Arc<CaptureCounters>,
    pub info: Arc<MicInfo>,
    /// Samples per frame.
    pub frame_len: usize,
}

impl MicWiring {
    /// A fresh capture ring: the sending half goes to the send thread, the capture half is
    /// returned for the callback.
    pub fn new_ring(&self) -> pcphonic_engine::CaptureSide {
        let (capture, send) = sender(self.frame_len, RING_FRAMES);
        self.slot.put(send);
        capture
    }
}

/// The real microphone (AAudio on Android, a silent stub on the host).
pub struct CaptureMic {
    preset: InputPreset,
    wiring: MicWiring,
    handle: Option<capture::CaptureHandle>,
}

impl CaptureMic {
    pub fn new(preset: InputPreset, wiring: MicWiring) -> Self {
        Self {
            preset,
            wiring,
            handle: None,
        }
    }
}

impl MicControl for CaptureMic {
    fn open(&mut self) -> Result<(), EngineError> {
        if self.handle.is_some() {
            return Ok(());
        }
        let w = &self.wiring;
        w.counters.failed.store(false, Ordering::Relaxed);
        let state = CallbackState::new(
            w.new_ring(),
            w.frame_len,
            w.send_thread.clone(),
            Arc::clone(&w.counters),
        );
        let handle = capture::open(self.preset, state, Arc::clone(&w.counters))?;
        w.info
            .exclusive_granted
            .store(handle.info.exclusive_granted, Ordering::Relaxed);
        w.info
            .burst_frames
            .store(handle.info.burst_frames, Ordering::Relaxed);
        self.handle = Some(handle);
        Ok(())
    }

    fn close(&mut self) {
        if let Some(h) = self.handle.take() {
            h.stop();
        }
    }

    fn is_open(&self) -> bool {
        self.handle.is_some()
    }
}

impl Drop for CaptureMic {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_hands_over_the_latest_side_once() {
        let slot = SideSlot::default();
        assert!(slot.take().is_none());
        let (_c1, s1) = sender(480, 2);
        let (_c2, s2) = sender(480, 2);
        slot.put(s1);
        slot.put(s2);
        assert!(slot.take().is_some());
        assert!(slot.take().is_none());
    }

    #[test]
    fn capture_mic_opens_once_and_closes() {
        let wiring = MicWiring {
            send_thread: std::thread::current(),
            slot: Arc::new(SideSlot::default()),
            counters: Arc::new(CaptureCounters::default()),
            info: Arc::new(MicInfo::default()),
            frame_len: 480,
        };
        let mut mic = CaptureMic::new(InputPreset::VoiceCommunication, wiring.clone());
        assert!(!mic.is_open());
        mic.open().unwrap();
        assert!(mic.is_open());
        assert!(wiring.slot.take().is_some());
        // Opening again keeps the same ring.
        mic.open().unwrap();
        assert!(wiring.slot.take().is_none());
        mic.close();
        assert!(!mic.is_open());
        mic.open().unwrap();
        assert!(wiring.slot.take().is_some());
    }
}
