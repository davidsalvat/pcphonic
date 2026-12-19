//! Turning the microphone off after a long mute, without ending the session (spec §6.6).
//!
//! The net thread opens and closes the capture as the PC asks (`mic`); the user can also turn
//! the capture off while the session stays connected. [`SwitchedMic`] wraps the real
//! [`MicControl`] the net thread drives and only lets the stream run when both agree: the PC
//! gave this phone the Mic, and the capture is not switched off. [`set_capture`] reaches the
//! current engine's microphone through [`CAPTURE`], a process-wide switch.
//!
//! Nothing here runs on the audio thread: opening and closing the AAudio stream happens on the
//! caller's thread (the net thread's blocking pool, or the Kotlin engine thread), exactly as when
//! the PC opens or closes the Mic. The stream itself and its callback are unchanged.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use crate::api::EngineError;
use crate::mic::MicControl;

/// The capture switch of the running engine (process-wide, like the mute).
pub static CAPTURE: CaptureSwitch = CaptureSwitch::new();

/// Turns the microphone off (`false`: the stream stops, the green dot goes away, no frames are
/// sent; the session stays connected) or back on (`true`: returns once the stream has started).
/// Opening the microphone can take tens of milliseconds: call it off the main thread. Kotlin
/// keeps the phone muted until the first frame after a restart has gone out. Ignored when the
/// QUIC engine is not running; a new `start` starts with the capture on.
#[uniffi::export]
pub fn set_capture(on: bool) -> Result<(), EngineError> {
    CAPTURE.set(on)
}

/// What both sides want of one engine's microphone.
struct Shared {
    mic: Box<dyn MicControl>,
    /// The PC gave this phone the Mic (the net thread called `open`).
    pc_wants: bool,
    /// The user's side switched the capture off.
    off: bool,
}

impl Shared {
    /// Opens or closes the real microphone to match both wishes.
    fn apply(&mut self) -> Result<(), EngineError> {
        if self.pc_wants && !self.off {
            if !self.mic.is_open() {
                self.mic.open()?;
            }
        } else {
            self.mic.close();
        }
        Ok(())
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where [`set_capture`] finds the running engine's microphone. Holds it weakly: the engine
/// owns it and closes it when it stops.
pub struct CaptureSwitch {
    current: Mutex<Weak<Mutex<Shared>>>,
}

impl CaptureSwitch {
    pub const fn new() -> Self {
        Self {
            current: Mutex::new(Weak::new()),
        }
    }

    /// Switches the capture on or off. On: returns once the stream has started (if the PC has
    /// the Mic), or the error that kept it from starting. Off: returns once the stream is
    /// stopped; the session stays. Nothing happens without a running engine.
    pub fn set(&self, on: bool) -> Result<(), EngineError> {
        // Upgrade, then release the switch's lock before touching the microphone.
        let shared = lock(&self.current).upgrade();
        let Some(shared) = shared else {
            return Ok(());
        };
        let mut s = lock(&shared);
        s.off = !on;
        s.apply()
    }
}

impl Default for CaptureSwitch {
    fn default() -> Self {
        Self::new()
    }
}

/// The microphone the net thread drives, switched off by [`CaptureSwitch::set`] while the
/// session goes on. A new one (a new engine) starts switched on.
pub struct SwitchedMic {
    shared: Arc<Mutex<Shared>>,
}

impl SwitchedMic {
    pub fn new(mic: Box<dyn MicControl>, switch: &CaptureSwitch) -> Self {
        let shared = Arc::new(Mutex::new(Shared {
            mic,
            pc_wants: false,
            off: false,
        }));
        *lock(&switch.current) = Arc::downgrade(&shared);
        Self { shared }
    }
}

impl MicControl for SwitchedMic {
    fn open(&mut self) -> Result<(), EngineError> {
        let mut s = lock(&self.shared);
        s.pc_wants = true;
        s.apply()
    }

    fn close(&mut self) {
        let mut s = lock(&self.shared);
        s.pc_wants = false;
        s.mic.close();
    }

    /// Whether the PC's Mic is taken by this phone: true while switched off too, so the net
    /// thread does not try to open it again.
    fn is_open(&self) -> bool {
        lock(&self.shared).pc_wants
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[derive(Clone, Default)]
    struct Probe {
        opens: Arc<AtomicUsize>,
        open: Arc<AtomicBool>,
        refuse: Arc<AtomicBool>,
    }

    struct Fake(Probe);

    impl MicControl for Fake {
        fn open(&mut self) -> Result<(), EngineError> {
            if self.0.refuse.load(Ordering::SeqCst) {
                return Err(EngineError::Audio("refused".into()));
            }
            self.0.opens.fetch_add(1, Ordering::SeqCst);
            self.0.open.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn close(&mut self) {
            self.0.open.store(false, Ordering::SeqCst);
        }
        fn is_open(&self) -> bool {
            self.0.open.load(Ordering::SeqCst)
        }
    }

    fn setup() -> (&'static CaptureSwitch, SwitchedMic, Probe) {
        let switch: &'static CaptureSwitch = Box::leak(Box::new(CaptureSwitch::new()));
        let probe = Probe::default();
        let mic = SwitchedMic::new(Box::new(Fake(probe.clone())), switch);
        (switch, mic, probe)
    }

    #[test]
    fn capture_off_stops_the_stream_and_keeps_the_session() {
        let (switch, mut mic, probe) = setup();
        mic.open().unwrap();
        assert!(probe.open.load(Ordering::SeqCst));
        switch.set(false).unwrap();
        assert!(!probe.open.load(Ordering::SeqCst), "the stream is stopped");
        assert!(mic.is_open(), "the PC's Mic is still this phone's");
    }

    #[test]
    fn capture_restart_before_unmute_ack() {
        // `set(true)` returns only once the stream runs again, so the unmute that follows it
        // never fades in onto a closed microphone.
        let (switch, mut mic, probe) = setup();
        mic.open().unwrap();
        switch.set(false).unwrap();
        switch.set(true).unwrap();
        assert!(probe.open.load(Ordering::SeqCst));
        assert_eq!(probe.opens.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn pc_reopening_while_off_does_not_capture() {
        let (switch, mut mic, probe) = setup();
        switch.set(false).unwrap();
        // The PC went away and came back: the net thread closes, then opens again.
        mic.close();
        mic.open().unwrap();
        assert!(!probe.open.load(Ordering::SeqCst));
        assert!(mic.is_open());
        switch.set(true).unwrap();
        assert!(probe.open.load(Ordering::SeqCst));
    }

    #[test]
    fn capture_on_without_the_pc_waits_for_it() {
        let (switch, mut mic, probe) = setup();
        switch.set(true).unwrap();
        assert!(!probe.open.load(Ordering::SeqCst), "no Mic from the PC yet");
        mic.open().unwrap();
        assert!(probe.open.load(Ordering::SeqCst));
    }

    #[test]
    fn a_refused_restart_is_reported() {
        let (switch, mut mic, probe) = setup();
        mic.open().unwrap();
        switch.set(false).unwrap();
        probe.refuse.store(true, Ordering::SeqCst);
        assert!(switch.set(true).is_err());
        assert!(!probe.open.load(Ordering::SeqCst));
    }

    #[test]
    fn no_engine_means_nothing_to_switch() {
        let switch = CaptureSwitch::new();
        assert!(switch.set(false).is_ok());
        let (switch2, mic, _probe) = setup();
        drop(mic);
        assert!(switch2.set(true).is_ok(), "a stopped engine is ignored");
    }

    #[test]
    fn a_new_engine_starts_switched_on() {
        let (switch, mic, _) = setup();
        switch.set(false).unwrap();
        drop(mic);
        let probe = Probe::default();
        let mut mic = SwitchedMic::new(Box::new(Fake(probe.clone())), switch);
        mic.open().unwrap();
        assert!(probe.open.load(Ordering::SeqCst));
    }
}
