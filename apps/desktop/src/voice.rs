//! The `pcphonic-voice` thread and the console key that compares the original and the clean
//! voice (spec §2.b, §3, §8 3a.5).
//!
//! The voice thread owns the engine's [`VoiceStage`]: it registers itself with the
//! [`VoiceWaker`] (the network side unparks it after each frame), warms the chain up on itself
//! (the denoiser's scratch is per thread), asks Windows for real-time priority, then loops
//! `run_once` → `park_timeout(5 ms)` until `stop`. Nothing in the loop allocates, locks, logs or
//! does I/O; the only prints happen before it starts.
//!
//! The console key is line based (`c` then Enter, no new dependency): a detached thread reads
//! stdin and pushes [`VoiceCommand::SetBypass`] into the stage's command queue. A full queue
//! drops the command and says so; the reader never blocks on it.

use std::io::BufRead as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::Context as _;
use pcphonic_dsp::voice::VoiceCommand;
use pcphonic_engine::{VoiceStage, VoiceWaker};
use rtrb::Producer;
use tracing::warn;

use crate::clock::PcClock;

/// Longest sleep of the voice thread without a frame: bounds a lost wake-up and how late a
/// console command or `stop` is seen.
const PARK: Duration = Duration::from_millis(5);
/// The chain's frame and rate, for the real-time priority request.
const FRAME_SAMPLES: u32 = 480;
const RATE_HZ: u32 = 48_000;
/// How long `spawn_voice_thread` waits for the warm-up before giving up.
const WARM_UP_TIMEOUT: Duration = Duration::from_secs(10);

/// Starts the `pcphonic-voice` thread and returns once its chain is warmed up, so the first
/// frame never pays for the warm-up. The thread runs until `stop` is set.
pub fn spawn_voice_thread(
    stage: VoiceStage,
    waker: Arc<VoiceWaker>,
    clock: PcClock,
    stop: Arc<AtomicBool>,
) -> anyhow::Result<JoinHandle<()>> {
    let (ready_tx, ready_rx) = mpsc::sync_channel::<()>(1);
    let handle = thread::Builder::new()
        .name("pcphonic-voice".into())
        .spawn(move || {
            let mut stage = stage;
            // Registered first: an unpark that lands while the thread is busy makes the next
            // park return at once, so no frame waits for the timeout.
            waker.set(thread::current());
            stage.warm_up();
            let priority = match audio_thread_priority::promote_current_thread_to_real_time(
                FRAME_SAMPLES,
                RATE_HZ,
            ) {
                Ok(h) => Some(h),
                Err(e) => {
                    // Once, before audio flows; the voice still works at normal priority.
                    warn!("Windows refused real-time priority for the voice thread ({e})");
                    None
                }
            };
            // The receiver may be gone (spawn gave up waiting): run anyway until `stop`.
            let _ = ready_tx.send(());
            while !stop.load(Ordering::Relaxed) {
                stage.run_once(clock.now_us());
                thread::park_timeout(PARK);
            }
            if let Some(h) = priority {
                let _ = audio_thread_priority::demote_current_thread_from_real_time(h);
            }
        })
        .context("cannot start the voice thread")?;
    match ready_rx.recv_timeout(WARM_UP_TIMEOUT) {
        Ok(()) => Ok(handle),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            warn!("the voice processing took long to start; audio may be cut at first");
            Ok(handle)
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            // The thread ended before it was ready: it panicked.
            let _ = handle.join();
            anyhow::bail!("the voice processing could not start")
        }
    }
}

/// Owns the running voice thread: dropping it (normal end or any early `?`) sets `stop` and
/// joins the thread, so it never outlives the session that started it.
pub struct VoiceThread {
    handle: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
}

impl VoiceThread {
    /// Takes over `handle`, a thread that ends when `stop` is set.
    pub fn new(handle: JoinHandle<()>, stop: Arc<AtomicBool>) -> Self {
        Self {
            handle: Some(handle),
            stop,
        }
    }
}

impl Drop for VoiceThread {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            // Unparked within one `park_timeout` (5 ms) plus one bounded `run_once`.
            if h.join().is_err() {
                warn!("the voice thread panicked");
            }
        }
    }
}

/// A console key.
#[derive(Debug, PartialEq, Eq)]
pub enum KeyAction {
    /// Switch between the original and the clean voice.
    ToggleOriginal,
}

/// The action of one console line: `c` (any case, surrounding spaces ignored), or nothing.
pub fn parse_key(line: &str) -> Option<KeyAction> {
    line.trim()
        .eq_ignore_ascii_case("c")
        .then_some(KeyAction::ToggleOriginal)
}

/// Queues `c` for the voice stage without waiting: `false` (and nothing queued) when the queue
/// is full.
fn send(commands: &mut Producer<VoiceCommand>, c: VoiceCommand) -> bool {
    commands.push(c).is_ok()
}

/// What the console says after a `c` line, and the new state: `original` is whether Original
/// is now selected.
fn toggle(commands: &mut Producer<VoiceCommand>, original: &mut bool) -> &'static str {
    if send(commands, VoiceCommand::SetBypass(!*original)) {
        *original = !*original;
        if *original { "Original" } else { "Clean voice" }
    } else {
        "busy, try again"
    }
}

/// The voice stage's command queue, shared by the console key and the receiver handle. The lock
/// is only ever taken by those non-real-time threads; the voice thread pops without it.
pub type Commands = Arc<Mutex<Producer<VoiceCommand>>>;

/// Queues `c` on the shared queue without waiting on the stage: `false` (and nothing queued) when
/// the queue is full or its lock was poisoned.
pub fn push(commands: &Commands, c: VoiceCommand) -> bool {
    commands.lock().is_ok_and(|mut p| send(&mut p, c))
}

/// Starts the detached console reader: `c` then Enter switches between the original and the
/// clean voice. It ends with stdin (or with the process).
pub fn spawn_console_keys(commands: Commands) -> anyhow::Result<()> {
    thread::Builder::new()
        .name("pcphonic-keys".into())
        .spawn(move || {
            let mut original = false;
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else {
                    break;
                };
                if parse_key(&line) == Some(KeyAction::ToggleOriginal) {
                    let said = match commands.lock() {
                        Ok(mut p) => toggle(&mut p, &mut original),
                        Err(_) => "busy, try again",
                    };
                    println!("{said}");
                }
            }
        })
        .context("cannot start the console key reader")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use cpal::StreamInstant;
    use pcphonic_engine::{ReceiverConfig, receiver_with_voice};
    use pcphonic_proto::datagram::{MicHeader, encode_mic};
    use pcphonic_proto::{CODEC_PCM_I16LE, ModuleId, ModuleOpen};
    use rtrb::RingBuffer;

    use super::*;
    use pcphonic_dsp::voice::{ProfileId, VoiceConfig};

    #[test]
    fn parse_key_accepts_c_only() {
        for ok in ["c", "C", " c ", "c\r", "\tC\n"] {
            assert_eq!(parse_key(ok), Some(KeyAction::ToggleOriginal), "{ok:?}");
        }
        for no in ["", " ", "cc", "x", "c c", "compare", "ç"] {
            assert_eq!(parse_key(no), None, "{no:?}");
        }
    }

    /// Review Focus 5: the developer hammers `c` faster than the stage reads commands.
    #[test]
    fn full_queue_drops_without_blocking() {
        // The engine's command queue holds 16.
        let (mut tx, mut rx) = RingBuffer::<VoiceCommand>::new(16);
        for k in 0..16 {
            assert!(send(&mut tx, VoiceCommand::SetBypass(k % 2 == 0)), "{k}");
        }
        let t0 = Instant::now();
        assert!(
            !send(&mut tx, VoiceCommand::SetBypass(true)),
            "17th dropped"
        );
        assert!(
            t0.elapsed() < Duration::from_millis(5),
            "{:?}",
            t0.elapsed()
        );
        // The console says so and the state does not flip.
        let mut original = false;
        assert_eq!(toggle(&mut tx, &mut original), "busy, try again");
        assert!(!original);
        // Once the stage reads one, the next press goes through.
        assert_eq!(rx.pop(), Ok(VoiceCommand::SetBypass(true)));
        assert_eq!(toggle(&mut tx, &mut original), "Original");
        assert!(original);
        let _ = rx.pop();
        assert_eq!(toggle(&mut tx, &mut original), "Clean voice");
        assert!(!original);
        // Nothing beyond the queue's 16 was ever queued.
        assert_eq!(rx.slots(), 16);
    }

    /// Review M1: an error after the voice thread started must not leave it running.
    #[test]
    fn guard_stops_and_joins_the_thread_on_an_early_error() {
        let parts = receiver_with_voice(
            ReceiverConfig {
                frame_len: 480,
                target_frames: 2,
                capacity_frames: 32,
                correction_interval: 1_000,
            },
            VoiceConfig {
                profile: ProfileId::Hand,
                less_delay: true,
                denoise: true,
            },
        );
        let stop = Arc::new(AtomicBool::new(false));
        let clock = PcClock::anchored(StreamInstant::new(1, 0));
        let handle =
            spawn_voice_thread(parts.voice, parts.waker, clock, Arc::clone(&stop)).unwrap();
        // The thread holds the stage (and so the ring producer) until it ends.
        let alive = Arc::clone(&parts.stats);
        let before = Arc::strong_count(&alive);
        // What `run_quic` does: the guard, then a `?` that fails before the stats loop.
        let session = |guard: VoiceThread| -> anyhow::Result<()> {
            let _guard = guard;
            anyhow::bail!("the secure connection could not start")
        };
        let t0 = Instant::now();
        assert!(session(VoiceThread::new(handle, Arc::clone(&stop))).is_err());
        assert!(
            t0.elapsed() < Duration::from_millis(500),
            "{:?}",
            t0.elapsed()
        );
        assert!(stop.load(Ordering::Relaxed), "stop set by the guard");
        // Joined: the thread dropped its stage, which held one reference to the stats.
        assert_eq!(Arc::strong_count(&alive), before - 1);
    }

    #[test]
    fn voice_thread_processes_frames_and_stops() {
        let parts = receiver_with_voice(
            ReceiverConfig {
                frame_len: 480,
                target_frames: 2,
                capacity_frames: 32,
                correction_interval: 1_000,
            },
            VoiceConfig {
                profile: ProfileId::Hand,
                less_delay: false,
                denoise: true,
            },
        );
        let mut net = parts.net;
        let stats = parts.stats;
        let stop = Arc::new(AtomicBool::new(false));
        let clock = PcClock::anchored(StreamInstant::new(1, 0));
        let handle = spawn_voice_thread(
            parts.voice,
            Arc::clone(&parts.waker),
            clock,
            Arc::clone(&stop),
        )
        .unwrap();

        assert!(net.start_stream(&ModuleOpen {
            module: ModuleId::Mic as u8,
            sample_rate: 48_000,
            samples_per_frame: 480,
            codec: CODEC_PCM_I16LE,
        }));
        for seq in 0..3u32 {
            let h = MicHeader {
                seq,
                capture_time_us: 0,
                send_time_us: 0,
                codec: CODEC_PCM_I16LE,
                samples: 480,
            };
            let mut dg = vec![0u8; 1100];
            let n = encode_mic(&h, &[100; 480], &mut dg).unwrap();
            net.on_quic_datagram(&dg[..n], clock.now_us());
        }
        let t0 = Instant::now();
        while stats.voice.wake.snapshot().count < 3 {
            assert!(
                t0.elapsed() < Duration::from_secs(2),
                "frames not processed"
            );
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(stats.voice.ring_full.load(Ordering::Relaxed), 0);

        stop.store(true, Ordering::Relaxed);
        let t0 = Instant::now();
        handle.join().unwrap();
        assert!(
            t0.elapsed() < Duration::from_millis(500),
            "{:?}",
            t0.elapsed()
        );
    }
}
