//! The send thread (spec §4.6): capture ring → Mic datagrams → [`MicSender`].
//!
//! A dedicated thread, parked and unparked by the capture callback exactly as in phase 1: the
//! callback only pushes into the ring and calls `Thread::unpark`; it never sees this module,
//! tokio, quinn or a lock. Here, on each wake, every queued frame is encoded into a stack
//! buffer, copied into a [`DatagramPool`] buffer (no allocation per frame) and handed to
//! quinn's synchronous `send_datagram` (which takes quinn's internal lock: allowed, this is not
//! a callback). Frames that find no connection are drained and counted, so the ring never
//! fills up while the PC is away.
//!
//! Phone sensor events (spec §3b.1) are queued with [`SendShared::push_event`] from any thread
//! (low rate). This thread sends each one before the next Mic frame and again before the two
//! after it (same `event_seq`, to survive loss), from pool buffers, through the
//! [`MicSender`], which drops them for a PC older than minor 1.
//!
//! The current [`MicSender`] sits in a `Mutex<Option<MicSender>>` touched only by this thread
//! and the net thread (which swaps it on connect, reconnect and loss); it carries the PC's
//! minor, so a move to another PC moves the gate with it.
//!
//! The pose thread (`pcphonic-pose`, [`run_pose`]) is the other sender: the phone's orientation
//! (Pose module, minor 2) at 30 Hz through the session's [`PoseSender`], with its own pool. It
//! shares nothing with this thread or the capture callback, so Pose can never delay a frame.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use pcphonic_engine::SendSide;
use pcphonic_proto::wire::MAX_FRAME_SAMPLES;
use pcphonic_proto::{MIC_EVENT_LEN, MIC_HEADER_LEN, MicEvent, POSE_SAMPLE_LEN};
use pcphonic_transport::{MicSender, PoseSender};
use tracing::debug;

use crate::clock;
use crate::mic::SideSlot;
use crate::pool::{DatagramPool, POOL_CAPACITY};
use crate::pose::{PoseTracker, SensorFactory, SensorSource};

/// Longest the send thread sleeps without being woken by the microphone callback.
pub const SEND_PARK: Duration = Duration::from_millis(20);
/// The largest Mic datagram (a full PCM frame).
const MAX_MIC_DATAGRAM: usize = MIC_HEADER_LEN + 2 * MAX_FRAME_SAMPLES;
/// Sensor events waiting for the send thread, and events it is still repeating.
pub const EVENT_SLOTS: usize = 16;
/// Times each sensor event is sent: before the next Mic frame and the two after it.
pub const EVENT_SENDS: u8 = 3;
/// Longest `stop` waits for the queued sensor events to go out (a wake and three sends each).
pub const EVENT_FLUSH_WAIT: Duration = Duration::from_millis(100);

/// An all-zero event, to fill the fixed arrays.
const NO_EVENT: MicEvent = MicEvent {
    event_seq: 0,
    capture_time_us: 0,
    kind: 0,
    value: 0,
};

/// Sensor events queued for the send thread (fixed size, no allocation). `next_seq` numbers
/// them for the life of the engine: it never restarts, so a PC whose stream carries on across
/// a connection move never mistakes a new event for a repeat.
struct EventQueue {
    items: [MicEvent; EVENT_SLOTS],
    len: usize,
    next_seq: u16,
}

impl Default for EventQueue {
    fn default() -> Self {
        Self {
            items: [NO_EVENT; EVENT_SLOTS],
            len: 0,
            next_seq: 0,
        }
    }
}

/// State shared by the send thread, the net thread and `stats`. Counters are relaxed atomics.
#[derive(Default)]
pub struct SendShared {
    pub stop: AtomicBool,
    /// Set by [`SendShared::flush_events`]; the send thread clears it once the queue is out.
    flush: AtomicBool,
    sender: Mutex<Option<MicSender>>,
    events: Mutex<EventQueue>,
    /// New capture rings, from the microphone's `open`.
    pub slot: Arc<SideSlot>,
    pub frames_sent: AtomicU64,
    /// Frames drained while no connection was there to carry them.
    pub frames_discarded: AtomicU64,
    /// Datagrams quinn refused (connection lost, datagrams disabled or too large).
    pub send_errors: AtomicU64,
    /// Frames the microphone finished while the ring was full (summed over capture rings).
    pub overruns: AtomicU64,
    /// Frames that could not be encoded (summed over capture rings).
    pub encode_failures: AtomicU64,
    /// MicEvent datagrams sent (each event counts up to [`EVENT_SENDS`] times).
    pub event_datagrams: AtomicU64,
    /// Sensor events dropped unsent: the queue was full, no connection, or the PC is older than
    /// minor 1.
    pub events_unsent: AtomicU64,
}

impl SendShared {
    /// Where Mic datagrams go from now on (`None`: drain and discard). The sender carries the
    /// PC's minor, which decides whether sensor events go out.
    pub fn set_connection(&self, sender: Option<MicSender>) {
        *self.sender.lock().unwrap_or_else(PoisonError::into_inner) = sender;
    }

    fn sender(&self) -> Option<MicSender> {
        self.sender
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Queues a sensor event (`kind` an `event_kind` value, phone clock in µs) for the send
    /// thread, which sends it before the next Mic frame. `false` (counted in `events_unsent`)
    /// if [`EVENT_SLOTS`] events are already waiting. Never allocates; a short lock.
    pub fn push_event(&self, kind: u8, value: i16, capture_time_us: u64) -> bool {
        let mut q = self.events.lock().unwrap_or_else(PoisonError::into_inner);
        if q.len == EVENT_SLOTS {
            drop(q);
            self.events_unsent.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        let event_seq = q.next_seq;
        q.next_seq = q.next_seq.wrapping_add(1);
        let len = q.len;
        q.items[len] = MicEvent {
            event_seq,
            capture_time_us,
            kind,
            value,
        };
        q.len += 1;
        true
    }

    /// Before the engine stops (not real time): asks the send thread (`send_thread`) to send
    /// every queued and pending event now, all [`EVENT_SENDS`] copies, without waiting for a Mic
    /// frame, and waits at most `within` for it. So a span "end" queued right before `stop`
    /// still reaches the PC (review M3). Best effort: `false` if the time ran out.
    pub fn flush_events(&self, send_thread: &thread::Thread, within: Duration) -> bool {
        self.flush.store(true, Ordering::Release);
        send_thread.unpark();
        let end = std::time::Instant::now() + within;
        while self.flush.load(Ordering::Acquire) {
            if std::time::Instant::now() >= end {
                return false;
            }
            thread::sleep(Duration::from_millis(1));
        }
        true
    }

    /// The send thread's side of [`SendShared::flush_events`].
    fn flush_now(&self, pending: &mut Pending, pool: &mut DatagramPool) {
        self.take_events(pending);
        match self.sender() {
            Some(c) => {
                while pending.len > 0 {
                    pending.send_once(self, &c, pool);
                }
            }
            None => {
                let unsent = pending.clear();
                self.events_unsent.fetch_add(unsent, Ordering::Relaxed);
            }
        }
        self.flush.store(false, Ordering::Release);
    }

    /// Moves the queued events into `pending` (each to be sent [`EVENT_SENDS`] times).
    fn take_events(&self, pending: &mut Pending) {
        let mut q = self.events.lock().unwrap_or_else(PoisonError::into_inner);
        for e in &q.items[..q.len] {
            if !pending.add(*e) {
                self.events_unsent.fetch_add(1, Ordering::Relaxed);
            }
        }
        q.len = 0;
    }
}

/// Events the send thread is sending, with the sends left for each (fixed size).
struct Pending {
    items: [(MicEvent, u8); EVENT_SLOTS],
    len: usize,
}

impl Default for Pending {
    fn default() -> Self {
        Self {
            items: [(NO_EVENT, 0); EVENT_SLOTS],
            len: 0,
        }
    }
}

impl Pending {
    fn add(&mut self, e: MicEvent) -> bool {
        if self.len == EVENT_SLOTS {
            return false;
        }
        self.items[self.len] = (e, EVENT_SENDS);
        self.len += 1;
        true
    }

    /// Forgets every event; returns how many had never been sent.
    fn clear(&mut self) -> u64 {
        let unsent = self.items[..self.len]
            .iter()
            .filter(|(_, left)| *left == EVENT_SENDS)
            .count() as u64;
        self.len = 0;
        unsent
    }

    /// Sends every pending event once (in order) and drops those sent [`EVENT_SENDS`] times.
    /// A PC that does not take events gets none: they are dropped and counted.
    fn send_once(&mut self, shared: &SendShared, sender: &MicSender, pool: &mut DatagramPool) {
        if self.len == 0 {
            return;
        }
        if !sender.takes_events() {
            let unsent = self.clear();
            shared.events_unsent.fetch_add(unsent, Ordering::Relaxed);
            return;
        }
        for (e, left) in &mut self.items[..self.len] {
            match sender.send_event(e, pool.take(MIC_EVENT_LEN)) {
                Ok(true) => shared.event_datagrams.fetch_add(1, Ordering::Relaxed),
                Ok(false) | Err(_) => shared.send_errors.fetch_add(1, Ordering::Relaxed),
            };
            *left -= 1;
        }
        let mut kept = 0;
        for i in 0..self.len {
            if self.items[i].1 > 0 {
                self.items[kept] = self.items[i];
                kept += 1;
            }
        }
        self.len = kept;
    }
}

/// Counters of the current capture ring already added to the shared totals.
#[derive(Default)]
struct Reported {
    overruns: u64,
    encode_failures: u64,
}

/// Send thread body. Returns when `shared.stop` is set (unpark the thread after setting it).
pub fn run(shared: &SendShared) {
    let mut pool = DatagramPool::new(POOL_CAPACITY);
    let mut scratch = [0u8; MAX_MIC_DATAGRAM];
    let mut side: Option<SendSide> = None;
    let mut reported = Reported::default();
    let mut pending = Pending::default();
    while !shared.stop.load(Ordering::Relaxed) {
        if let Some(new) = shared.slot.take() {
            if let Some(old) = side.as_ref() {
                report(shared, old, &mut reported);
            }
            side = Some(new);
            reported = Reported::default();
        }
        if let Some(s) = side.as_mut() {
            shared.take_events(&mut pending);
            drain(shared, s, &mut pool, &mut scratch, &mut pending);
            report(shared, s, &mut reported);
        }
        if shared.flush.load(Ordering::Acquire) {
            shared.flush_now(&mut pending, &mut pool);
        }
        // Woken by the microphone callback as soon as a whole frame is queued (an unpark that
        // happened while draining makes this return at once, so no wake-up is lost).
        thread::park_timeout(SEND_PARK);
    }
}

/// Sends (or discards) every frame queued in `side`, each preceded by the pending sensor
/// events.
fn drain(
    shared: &SendShared,
    side: &mut SendSide,
    pool: &mut DatagramPool,
    scratch: &mut [u8],
    pending: &mut Pending,
) {
    let mut sender: Option<Option<MicSender>> = None;
    while let Some(n) = side.next_mic_datagram(clock::now_us(), scratch) {
        // Read the sender once per wake, and only when there is something to send.
        let Some(c) = sender.get_or_insert_with(|| shared.sender()) else {
            shared.frames_discarded.fetch_add(1, Ordering::Relaxed);
            let unsent = pending.clear();
            shared.events_unsent.fetch_add(unsent, Ordering::Relaxed);
            continue;
        };
        // Events first: the PC's voice stage gets them before the audio they refer to.
        pending.send_once(shared, c, pool);
        let mut buf = pool.take(n);
        buf.copy_from_slice(&scratch[..n]);
        match c.send_frame(buf.freeze()) {
            Ok(()) => shared.frames_sent.fetch_add(1, Ordering::Relaxed),
            Err(_) => shared.send_errors.fetch_add(1, Ordering::Relaxed),
        };
    }
}

/// Adds what `side` counted since the last report to the shared totals.
fn report(shared: &SendShared, side: &SendSide, reported: &mut Reported) {
    let (o, e) = (side.overruns(), side.encode_failures());
    shared
        .overruns
        .fetch_add(o.saturating_sub(reported.overruns), Ordering::Relaxed);
    shared.encode_failures.fetch_add(
        e.saturating_sub(reported.encode_failures),
        Ordering::Relaxed,
    );
    reported.overruns = o;
    reported.encode_failures = e;
}

/// Starts the send thread.
pub fn spawn(shared: Arc<SendShared>) -> std::io::Result<thread::JoinHandle<()>> {
    thread::Builder::new()
        .name("pcphonic-send".into())
        .spawn(move || run(&shared))
}

// ---------- the pose thread (Pose module, spec §5.2) ----------

/// How long the pose thread sleeps between checks while its sensors are off.
pub const POSE_IDLE: Duration = Duration::from_millis(100);
/// Longest the pose thread waits for sensor readings before it checks the flags again.
pub const POSE_POLL: Duration = Duration::from_millis(20);
/// The pose thread's buffer region: 30 samples a second of 22 bytes are reclaimed long before
/// it is used up.
const POSE_POOL: usize = 4 * 1024;

/// `PoseShared::caps` bits.
const CAPS_KNOWN: u8 = 1;
const CAPS_SUPPORTED: u8 = 2;

/// State shared by the pose thread, the net thread and the API. Everything but the sender is a
/// relaxed atomic; the sender's lock is taken by the net thread on a connection change and by
/// the pose thread only when `generation` says it changed, never per sample.
#[derive(Default)]
pub struct PoseShared {
    pub stop: AtomicBool,
    /// The microphone is capturing (Pose goes out only then).
    mic_on: AtomicBool,
    /// The proximity sensor's latest answer (Kotlin's `sensor_event`).
    near: AtomicBool,
    /// [`CAPS_KNOWN`] once the sensor source exists, plus [`CAPS_SUPPORTED`] if it can measure.
    caps: AtomicU8,
    sender: Mutex<Option<PoseSender>>,
    /// Bumped on each [`PoseShared::set_connection`].
    generation: AtomicU64,
    /// Pose samples handed to quinn.
    pub samples_sent: AtomicU64,
    /// Samples dropped: quinn's datagram buffer was full or the PC stopped wanting them.
    pub samples_unsent: AtomicU64,
}

impl PoseShared {
    /// Where Pose samples go from now on (`None`: no connection). The sender knows whether the
    /// PC negotiated and wants Pose.
    pub fn set_connection(&self, sender: Option<PoseSender>) {
        *self.sender.lock().unwrap_or_else(PoisonError::into_inner) = sender;
        self.generation.fetch_add(1, Ordering::Release);
    }

    pub fn set_mic_on(&self, on: bool) {
        self.mic_on.store(on, Ordering::Relaxed);
    }

    pub fn set_near(&self, near: bool) {
        self.near.store(near, Ordering::Relaxed);
    }

    /// The sensor source exists and this phone has no usable motion sensor: the PC is told so
    /// (once per connection) when it asks for Pose.
    pub fn unsupported(&self) -> bool {
        self.caps.load(Ordering::Relaxed) == CAPS_KNOWN
    }

    fn sender(&self) -> Option<PoseSender> {
        self.sender
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// Pose thread body: registers the sensors only while the PC wants Pose and the microphone
/// runs, and sends a [`pcphonic_proto::PoseSample`] at 30 Hz through the session's
/// [`PoseSender`] (never retried; a full queue drops it). Returns when `shared.stop` is set
/// (unpark the thread after setting it), with the sensors unregistered. Never touches the audio
/// callback or the send thread.
pub fn run_pose(shared: &PoseShared, source: &mut dyn SensorSource) {
    let caps = source.caps();
    let bits = CAPS_KNOWN | if caps.supported() { CAPS_SUPPORTED } else { 0 };
    shared.caps.store(bits, Ordering::Relaxed);
    let mut tracker = PoseTracker::new(caps);
    let mut pool = DatagramPool::new(POSE_POOL);
    let mut generation = u64::MAX;
    let mut sender: Option<PoseSender> = None;
    let mut on = false;
    // `enable` failed for this stretch of "wanted": not retried until it ends.
    let mut refused = false;
    while !shared.stop.load(Ordering::Relaxed) {
        let g = shared.generation.load(Ordering::Acquire);
        if g != generation {
            generation = g;
            sender = shared.sender();
        }
        let want = caps.supported()
            && shared.mic_on.load(Ordering::Relaxed)
            && sender.as_ref().is_some_and(PoseSender::wanted);
        if want && !on && !refused {
            tracker.reset();
            on = source.enable();
            if on {
                debug!("motion sensors on");
            } else {
                refused = true;
                debug!("the motion sensors could not be turned on");
            }
        } else if !want {
            refused = false;
            if on {
                source.disable();
                on = false;
                debug!("motion sensors off");
            }
        }
        let Some(s) = sender.as_ref().filter(|_| on) else {
            thread::park_timeout(POSE_IDLE);
            continue;
        };
        source.wait(POSE_POLL, &mut |r, t_us| {
            let near = shared.near.load(Ordering::Relaxed);
            if let Some(p) = tracker.on_reading(r, t_us, near) {
                let counter = match s.send(&p, pool.take(POSE_SAMPLE_LEN)) {
                    Ok(true) => &shared.samples_sent,
                    Ok(false) | Err(_) => &shared.samples_unsent,
                };
                counter.fetch_add(1, Ordering::Relaxed);
            }
        });
    }
    if on {
        source.disable();
    }
}

/// Starts the pose thread (`pcphonic-pose`); it makes its sensor source with `make_source`.
pub fn spawn_pose(
    shared: Arc<PoseShared>,
    make_source: SensorFactory,
) -> std::io::Result<thread::JoinHandle<()>> {
    thread::Builder::new()
        .name("pcphonic-pose".into())
        .spawn(move || {
            let mut source = make_source();
            run_pose(&shared, source.as_mut());
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcphonic_engine::sender;
    use std::time::Instant;

    fn wait_until(within: Duration, mut cond: impl FnMut() -> bool) -> bool {
        let end = Instant::now() + within;
        while Instant::now() < end {
            if cond() {
                return true;
            }
            thread::sleep(Duration::from_millis(5));
        }
        cond()
    }

    #[test]
    fn frames_without_connection_are_discarded_and_counted() {
        let shared = Arc::new(SendShared::default());
        let h = spawn(Arc::clone(&shared)).unwrap();
        let (mut cap, send) = sender(480, 2);
        shared.slot.put(send);
        // Far more frames than the ring holds: the thread keeps draining.
        for _ in 0..20 {
            cap.push_samples(&[0; 480], 0);
            h.thread().unpark();
            thread::sleep(Duration::from_millis(3));
        }
        assert!(wait_until(Duration::from_secs(2), || {
            shared.frames_discarded.load(Ordering::Relaxed)
                + shared.overruns.load(Ordering::Relaxed)
                == 20
        }));
        assert_eq!(shared.frames_sent.load(Ordering::Relaxed), 0);
        assert!(shared.overruns.load(Ordering::Relaxed) < 5);
        shared.stop.store(true, Ordering::Relaxed);
        h.thread().unpark();
        h.join().unwrap();
    }

    #[test]
    fn event_queue_is_bounded_and_numbers_events_in_order() {
        let shared = SendShared::default();
        for i in 0..EVENT_SLOTS {
            assert!(shared.push_event(0, i as i16, 0));
        }
        assert!(!shared.push_event(0, 0, 0), "full");
        assert_eq!(shared.events_unsent.load(Ordering::Relaxed), 1);
        let mut pending = Pending::default();
        shared.take_events(&mut pending);
        assert_eq!(pending.len, EVENT_SLOTS);
        for (i, (e, left)) in pending.items.iter().enumerate() {
            assert_eq!(
                (e.event_seq, e.value, *left),
                (i as u16, i as i16, EVENT_SENDS)
            );
        }
        // The queue is free again and the numbering goes on.
        assert!(shared.push_event(0, 0, 0));
        let q = shared.events.lock().unwrap();
        assert_eq!(q.items[0].event_seq, EVENT_SLOTS as u16);
    }

    #[test]
    fn events_without_connection_are_counted_unsent() {
        let shared = Arc::new(SendShared::default());
        let h = spawn(Arc::clone(&shared)).unwrap();
        let (mut cap, send) = sender(480, 4);
        shared.slot.put(send);
        assert!(shared.push_event(0, 1, 0));
        assert!(shared.push_event(2, 1, 0));
        cap.push_samples(&[0; 480], 0);
        h.thread().unpark();
        assert!(wait_until(Duration::from_secs(2), || {
            shared.events_unsent.load(Ordering::Relaxed) == 2
        }));
        assert_eq!(shared.event_datagrams.load(Ordering::Relaxed), 0);
        shared.stop.store(true, Ordering::Relaxed);
        h.thread().unpark();
        h.join().unwrap();
    }

    #[test]
    fn flush_without_connection_counts_events_unsent_and_returns() {
        let shared = Arc::new(SendShared::default());
        let h = spawn(Arc::clone(&shared)).unwrap();
        assert!(shared.push_event(2, 0, 0));
        // No capture ring and no connection: the flush still answers, at once.
        assert!(shared.flush_events(h.thread(), Duration::from_secs(2)));
        assert_eq!(shared.events_unsent.load(Ordering::Relaxed), 1);
        assert_eq!(shared.event_datagrams.load(Ordering::Relaxed), 0);
        let gone = h.thread().clone();
        shared.stop.store(true, Ordering::Relaxed);
        h.thread().unpark();
        h.join().unwrap();
        // A stopped send thread never answers: the wait is bounded.
        let t = Instant::now();
        assert!(!shared.flush_events(&gone, Duration::from_millis(30)));
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_new_ring_replaces_the_old_one_and_counters_add_up() {
        let shared = Arc::new(SendShared::default());
        let (mut cap1, send1) = sender(480, 2);
        cap1.push_samples(&[0; 480 * 4], 0); // 2 overruns
        shared.slot.put(send1);
        let h = spawn(Arc::clone(&shared)).unwrap();
        assert!(wait_until(Duration::from_secs(2), || {
            shared.frames_discarded.load(Ordering::Relaxed) == 2
        }));
        let (mut cap2, send2) = sender(480, 2);
        cap2.push_samples(&[0; 480 * 3], 0); // 1 overrun
        shared.slot.put(send2);
        h.thread().unpark();
        assert!(wait_until(Duration::from_secs(2), || {
            shared.frames_discarded.load(Ordering::Relaxed) == 4
                && shared.overruns.load(Ordering::Relaxed) == 3
        }));
        shared.stop.store(true, Ordering::Relaxed);
        h.thread().unpark();
        h.join().unwrap();
    }
}
