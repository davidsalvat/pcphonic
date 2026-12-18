//! The send thread (spec §4.6): capture ring → Mic datagrams → `Connection::send_datagram`.
//!
//! A dedicated thread, parked and unparked by the capture callback exactly as in phase 1: the
//! callback only pushes into the ring and calls `Thread::unpark`; it never sees this module,
//! tokio, quinn or a lock. Here, on each wake, every queued frame is encoded into a stack
//! buffer, copied into a [`DatagramPool`] buffer (no allocation per frame) and handed to
//! quinn's synchronous `send_datagram` (which takes quinn's internal lock: allowed, this is not
//! a callback). Frames that find no connection are drained and counted, so the ring never
//! fills up while the PC is away.
//!
//! The current connection sits in a `Mutex<Option<Connection>>` touched only by this thread
//! and the net thread (which swaps it on connect, reconnect and loss).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use pcphonic_engine::SendSide;
use pcphonic_proto::MIC_HEADER_LEN;
use pcphonic_proto::wire::MAX_FRAME_SAMPLES;
use quinn::Connection;

use crate::clock;
use crate::mic::SideSlot;
use crate::pool::{DatagramPool, POOL_CAPACITY};

/// Longest the send thread sleeps without being woken by the microphone callback.
pub const SEND_PARK: Duration = Duration::from_millis(20);
/// The largest Mic datagram (a full PCM frame).
const MAX_MIC_DATAGRAM: usize = MIC_HEADER_LEN + 2 * MAX_FRAME_SAMPLES;

/// State shared by the send thread, the net thread and `stats`. Counters are relaxed atomics.
#[derive(Default)]
pub struct SendShared {
    pub stop: AtomicBool,
    conn: Mutex<Option<Connection>>,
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
}

impl SendShared {
    /// The connection Mic frames go to from now on (`None`: drain and discard).
    pub fn set_connection(&self, conn: Option<Connection>) {
        *self.conn.lock().unwrap_or_else(PoisonError::into_inner) = conn;
    }

    fn connection(&self) -> Option<Connection> {
        self.conn
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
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
    while !shared.stop.load(Ordering::Relaxed) {
        if let Some(new) = shared.slot.take() {
            if let Some(old) = side.as_ref() {
                report(shared, old, &mut reported);
            }
            side = Some(new);
            reported = Reported::default();
        }
        if let Some(s) = side.as_mut() {
            drain(shared, s, &mut pool, &mut scratch);
            report(shared, s, &mut reported);
        }
        // Woken by the microphone callback as soon as a whole frame is queued (an unpark that
        // happened while draining makes this return at once, so no wake-up is lost).
        thread::park_timeout(SEND_PARK);
    }
}

/// Sends (or discards) every frame queued in `side`.
fn drain(shared: &SendShared, side: &mut SendSide, pool: &mut DatagramPool, scratch: &mut [u8]) {
    let mut conn: Option<Option<Connection>> = None;
    while let Some(n) = side.next_mic_datagram(clock::now_us(), scratch) {
        // Read the connection once per wake, and only when there is something to send.
        let Some(c) = conn.get_or_insert_with(|| shared.connection()) else {
            shared.frames_discarded.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        let mut buf = pool.take(n);
        buf.copy_from_slice(&scratch[..n]);
        match c.send_datagram(buf.freeze()) {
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
