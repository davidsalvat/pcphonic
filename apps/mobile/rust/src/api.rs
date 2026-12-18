//! The API Kotlin sees (through UniFFI): `start`, `stop`, `stats`.
//!
//! One global engine lives in a `Mutex<Option<Engine>>` that only these three functions touch,
//! each for a moment; `start`/`stop` additionally serialise on a separate lifecycle lock so the
//! slow parts (opening the microphone, joining threads) never block `stats`. The audio callback
//! touches neither. Counters are relaxed atomics.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};

use pcphonic_engine::sender;
use pcphonic_proto::Packet;
use pcphonic_proto::wire::{
    DEFAULT_PORT, MAX_DATAGRAM, MAX_DEVICE_NAME, MAX_FRAME_SAMPLES, encode,
};
use pcphonic_transport::legacy::UdpLink;
use tracing::{info, warn};

use crate::capture::{self, CallbackState, CaptureCounters, CaptureInfo};
use crate::session::{self, SessionConfig, Shared};

/// Capture ring size in frames (80 ms of 10 ms frames) between the callback and the send thread.
const RING_FRAMES: usize = 8;

/// Microphone processing requested from Android.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum InputPreset {
    /// Echo cancellation, noise suppression and gain control by the phone (the default).
    VoiceCommunication,
    /// Raw microphone, no processing (developer menu).
    Unprocessed,
}

/// What Kotlin passes to [`start`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EngineConfig {
    pub input_preset: InputPreset,
    /// Frame length in milliseconds. Only 10 in phase 1.
    pub frame_ms: u8,
    /// Shown on the computer's console. Truncated to 32 bytes (on a character boundary).
    pub device_name: String,
}

/// Coarse state for the status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum EngineState {
    Stopped,
    Searching,
    Streaming,
    /// The microphone stopped working (e.g. its device disappeared); call `stop` then `start`.
    Failed,
}

/// Snapshot returned by [`stats`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EngineStats {
    pub state: EngineState,
    pub frames_sent: u64,
    /// Frames lost because the send thread fell behind the microphone.
    pub overruns: u64,
    /// Whether Android granted exclusive access to the microphone (lower latency).
    pub exclusive_granted: bool,
    /// Samples per microphone burst chosen by Android (0 when unknown).
    pub burst_frames: u32,
    /// Bursts timed by the fallback (callback time) instead of an AAudio timestamp.
    pub timestamp_fallbacks: u64,
}

/// Errors returned to Kotlin.
#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum EngineError {
    #[error("the engine is already running")]
    AlreadyRunning,
    /// `frame_ms` is not 10. Phase 1 sends 10 ms frames only; 20 ms frames are deferred to
    /// phase 3, together with Opus.
    #[error("invalid configuration: only 10 ms frames are supported")]
    InvalidConfig,
    #[error("microphone error: {0}")]
    Audio(String),
    #[error("network error: {0}")]
    Network(String),
}

struct Engine {
    shared: Arc<Shared>,
    counters: Arc<CaptureCounters>,
    info: CaptureInfo,
    capture: capture::CaptureHandle,
    send_thread: JoinHandle<()>,
    recv_thread: JoinHandle<()>,
    /// Kept to send the final `Stop`.
    link: UdpLink,
    session_id: u64,
}

impl Engine {
    fn state(&self) -> EngineState {
        if self.counters.failed.load(Ordering::Relaxed) {
            EngineState::Failed
        } else if self.shared.peer.get().is_some() {
            EngineState::Streaming
        } else {
            EngineState::Searching
        }
    }

    fn stats(&self) -> EngineStats {
        EngineStats {
            state: self.state(),
            frames_sent: self.shared.frames_sent.load(Ordering::Relaxed),
            overruns: self.shared.overruns.load(Ordering::Relaxed),
            exclusive_granted: self.info.exclusive_granted,
            burst_frames: self.info.burst_frames,
            timestamp_fallbacks: self.counters.timestamp_fallbacks.load(Ordering::Relaxed),
        }
    }

    /// Stops the microphone, then the threads, then tells the computer (best effort).
    fn shutdown(self) {
        let stats = self.stats();
        // First the microphone, so the callback stops queueing frames and waking the sender.
        self.capture.stop();
        self.shared.stop.store(true, Ordering::Relaxed);
        self.send_thread.thread().unpark();
        if self.send_thread.join().is_err() {
            warn!("the send thread panicked");
        }
        if self.recv_thread.join().is_err() {
            warn!("the receive thread panicked");
        }
        if let Some(pc) = self.shared.peer.get() {
            let mut out = [0u8; MAX_DATAGRAM];
            if let Ok(n) = encode(
                &Packet::Stop {
                    session_id: self.session_id,
                },
                &mut out,
            ) && let Err(e) = self.link.send_to(&out[..n], pc)
            {
                warn!("cannot tell the computer that the phone stopped: {e}");
            }
        }
        info!(
            frames_sent = stats.frames_sent,
            overruns = stats.overruns,
            encode_failures = self.shared.encode_failures.load(Ordering::Relaxed),
            send_errors = self.shared.send_errors.load(Ordering::Relaxed),
            timestamp_fallbacks = stats.timestamp_fallbacks,
            "engine stopped"
        );
    }
}

/// The running engine. Held only for a moment (to read stats, store or take the engine), never
/// while the microphone opens or the threads shut down, so `stats()` never waits on those.
static ENGINE: Mutex<Option<Engine>> = Mutex::new(None);
/// Serialises `start` and `stop` (which may take up to half a second to join the threads) so a
/// quick stop-then-start never runs two microphones at once. `stats` never takes it.
static LIFECYCLE: Mutex<()> = Mutex::new(());

fn engine() -> MutexGuard<'static, Option<Engine>> {
    // A panic while holding the lock leaves a consistent `Option`; keep going.
    ENGINE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn lifecycle() -> MutexGuard<'static, ()> {
    LIFECYCLE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Samples per frame for `frame_ms` (only 10 ms in phase 1).
fn frame_len(frame_ms: u8) -> Result<usize, EngineError> {
    match frame_ms {
        10 => Ok(MAX_FRAME_SAMPLES),
        _ => Err(EngineError::InvalidConfig),
    }
}

/// Longest prefix of `name` of at most `max` bytes that ends on a character boundary.
fn truncate_name(name: &str, max: usize) -> &str {
    if name.len() <= max {
        return name;
    }
    let mut end = max;
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

fn random_session_id() -> u64 {
    // `RandomState` is seeded from the OS random source; good enough to tell sessions apart.
    RandomState::new().hash_one(crate::clock::now_us())
}

#[cfg(target_os = "android")]
fn init_logging() {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("pcphonic"),
    );
}

#[cfg(not(target_os = "android"))]
fn init_logging() {}

/// Starts capturing and streaming: opens the microphone, then searches the computer on the
/// local network and sends it the audio. Fails with `AlreadyRunning` if it is running.
#[uniffi::export]
pub fn start(config: EngineConfig) -> Result<(), EngineError> {
    start_with(
        config,
        SocketAddr::from((Ipv4Addr::BROADCAST, DEFAULT_PORT)),
    )
}

/// [`start`] with an explicit discovery target (tests use loopback).
fn start_with(config: EngineConfig, discovery_target: SocketAddr) -> Result<(), EngineError> {
    init_logging();
    let frame_len = frame_len(config.frame_ms)?;
    let _lifecycle = lifecycle();
    let failed = {
        let mut slot = engine();
        match slot.as_ref() {
            Some(running) if running.state() != EngineState::Failed => {
                return Err(EngineError::AlreadyRunning);
            }
            _ => slot.take(),
        }
    };
    // A failed engine is torn down (outside the engine lock) so the user can simply try again.
    if let Some(failed) = failed {
        failed.shutdown();
    }

    let net = |e: &dyn std::fmt::Display| EngineError::Network(e.to_string());
    let link = UdpLink::bind(0).map_err(|e| net(&e))?;
    let send_link = link.try_clone().map_err(|e| net(&e))?;
    let recv_link = link.try_clone().map_err(|e| net(&e))?;

    let (capture_side, mut send_side) = sender(frame_len, RING_FRAMES);
    let shared = Arc::new(Shared::default());
    let send_shared = Arc::clone(&shared);
    let send_thread = thread::Builder::new()
        .name("pcphonic-send".into())
        .spawn(move || session::run_sender(&send_link, &mut send_side, &send_shared))
        .map_err(|e| net(&e))?;
    let stop_sender = |shared: &Shared, send_thread: JoinHandle<()>| {
        shared.stop.store(true, Ordering::Relaxed);
        send_thread.thread().unpark();
        let _ = send_thread.join();
    };

    let counters = Arc::new(CaptureCounters::default());
    let state = CallbackState::new(
        capture_side,
        frame_len,
        send_thread.thread().clone(),
        Arc::clone(&counters),
    );
    let capture = match capture::open(config.input_preset, state, Arc::clone(&counters)) {
        Ok(c) => c,
        Err(e) => {
            stop_sender(&shared, send_thread);
            return Err(e);
        }
    };
    let info = capture.info;

    let session_id = random_session_id();
    let cfg = SessionConfig {
        session_id,
        device_name: truncate_name(&config.device_name, MAX_DEVICE_NAME).to_owned(),
        discovery_target,
        peer_timeout: session::PEER_TIMEOUT,
    };
    let recv_shared = Arc::clone(&shared);
    let recv_thread = match thread::Builder::new()
        .name("pcphonic-recv".into())
        .spawn(move || session::run_receiver(&recv_link, &cfg, &recv_shared))
    {
        Ok(h) => h,
        Err(e) => {
            capture.stop();
            stop_sender(&shared, send_thread);
            return Err(net(&e));
        }
    };

    info!(
        exclusive = info.exclusive_granted,
        burst_frames = info.burst_frames,
        preset = ?config.input_preset,
        "engine started"
    );
    *engine() = Some(Engine {
        shared,
        counters,
        info,
        capture,
        send_thread,
        recv_thread,
        link,
        session_id,
    });
    Ok(())
}

/// Stops streaming, tells the computer (best effort) and closes the microphone.
/// Does nothing when not running. May take up to half a second (one discovery round), during
/// which `stats()` already reports `Stopped` without waiting.
#[uniffi::export]
pub fn stop() {
    let _lifecycle = lifecycle();
    // Take the engine out and release the engine lock before the slow part.
    let running = engine().take();
    if let Some(e) = running {
        e.shutdown();
    }
}

/// Current state and counters. Cheap; Kotlin polls it a few times per second.
#[uniffi::export]
pub fn stats() -> EngineStats {
    match engine().as_ref() {
        Some(e) => e.stats(),
        None => EngineStats {
            state: EngineState::Stopped,
            frames_sent: 0,
            overruns: 0,
            exclusive_granted: false,
            burst_frames: 0,
            timestamp_fallbacks: 0,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(frame_ms: u8) -> EngineConfig {
        EngineConfig {
            input_preset: InputPreset::VoiceCommunication,
            frame_ms,
            device_name: "Test phone".into(),
        }
    }

    /// A loopback port nobody listens on, so discovery never succeeds.
    fn nowhere() -> SocketAddr {
        let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        s.local_addr().unwrap()
    }

    #[test]
    fn rejects_frame_ms_other_than_10() {
        assert_eq!(frame_len(10).unwrap(), 480);
        for ms in [0u8, 5, 20, 40, 255] {
            assert!(
                matches!(frame_len(ms), Err(EngineError::InvalidConfig)),
                "{ms}"
            );
            assert!(matches!(
                start_with(config(ms), nowhere()),
                Err(EngineError::InvalidConfig)
            ));
        }
    }

    #[test]
    fn long_name_is_truncated_to_32_bytes_on_char_boundary() {
        assert_eq!(truncate_name("Xiaomi 14T Pro", 32), "Xiaomi 14T Pro");
        // 31 ASCII bytes, then a 2-byte 'ñ' straddling the 32-byte limit.
        let name = format!("{}ñabc", "a".repeat(31));
        let cut = truncate_name(&name, 32);
        assert_eq!(cut, "a".repeat(31));
        let exact = "b".repeat(32);
        assert_eq!(truncate_name(&format!("{exact}xyz"), 32), exact);
        assert_eq!(truncate_name("", 32), "");
    }

    #[test]
    fn start_twice_is_already_running() {
        // A computer that never answers: discovery rounds run their full 500 ms.
        let silent = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let target = silent.local_addr().unwrap();
        start_with(config(10), target).unwrap();
        assert!(matches!(
            start_with(config(10), target),
            Err(EngineError::AlreadyRunning)
        ));
        assert_eq!(stats().state, EngineState::Searching);
        stop();
        assert_eq!(stats().state, EngineState::Stopped);
        // Stopping twice is harmless, and the engine can start again.
        stop();
        start_with(config(10), target).unwrap();
        // stats() never waits for a stop in progress (which can take a discovery round).
        let stopper = std::thread::spawn(stop);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let t = std::time::Instant::now();
        let _ = stats();
        assert!(
            t.elapsed() < std::time::Duration::from_millis(50),
            "{:?}",
            t.elapsed()
        );
        stopper.join().unwrap();
        assert_eq!(stats().state, EngineState::Stopped);
        drop(silent);
    }
}
