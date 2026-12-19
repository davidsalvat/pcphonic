//! Congestion floor over Cubic (spec §2.a, mitigation 1).
//!
//! Voice is ~0.8 Mbit/s, application-limited, on a LAN. Phase-1 measurements showed wifi
//! delivering frames in ~100 ms clumps; RTT samples taken in a clump make Cubic shrink its
//! window. Reporting `max(cubic, 64 KiB)` keeps ~5 Mbit/s available even at a 100 ms RTT, so a
//! shrinking window can never throttle voice, while bulk modules still get Cubic above the
//! floor.
//!
//! **Video floor** (transport video readiness design §2): while video is open, the datagram
//! scheduler raises the floor through a [`FloorHandle`] to what video needs in flight at a clumped
//! RTT, so neither the window nor quinn's pacer (which runs at `1.25 × window / srtt`) throttles
//! video below its own pace or makes a Mic frame wait for ACKs. The handle also publishes bytes in
//! flight and the smallest headroom left after a send (diagnostics and tests).
//!
//! Real-time note: quinn calls these methods under its connection lock, on the network task;
//! they never allocate (except `clone_box`/`into_any`, which quinn only calls on request), never
//! block and never log. They are never called from an audio callback.

use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use quinn::Connection;
use quinn::congestion::{Controller, ControllerFactory, ControllerMetrics, Cubic, CubicConfig};

/// The smallest window the floor controller reports, in bytes.
pub const FLOOR_WINDOW: u64 = 64 * 1024;

/// What one controller shares with its [`FloorHandle`]s: written and read with relaxed atomics.
#[derive(Debug)]
struct Shared {
    /// The video floor in bytes (0: none).
    video_floor: AtomicU64,
    /// Bytes in flight: quinn's figure at the last `on_end_acks`, plus what was sent since.
    in_flight: AtomicU64,
    /// The smallest `window − in_flight` seen right after a send (`u64::MAX` before the first).
    min_headroom: AtomicU64,
}

/// The scheduler's and the tests' view of one connection's [`FloorController`]. Every clone of a
/// controller (quinn clones it for `Connection::congestion_state`) shares it; a new controller (a
/// migration, including a port change on a dual-stack socket) has its own.
#[derive(Clone, Debug)]
pub struct FloorHandle(Arc<Shared>);

impl FloorHandle {
    /// Sets the video floor in bytes; 0 removes it. The window never drops below [`FLOOR_WINDOW`]
    /// (or the controller's own floor) whatever this says.
    pub fn set_video_floor(&self, bytes: u64) {
        self.0.video_floor.store(bytes, Ordering::Relaxed);
    }

    /// The video floor in force (0: none).
    pub fn video_floor(&self) -> u64 {
        self.0.video_floor.load(Ordering::Relaxed)
    }

    /// Bytes in flight, as of the last packet sent or ACK processed. After a loss found by a
    /// timer it stays high until the next ACK.
    pub fn in_flight(&self) -> u64 {
        self.0.in_flight.load(Ordering::Relaxed)
    }

    /// The smallest headroom (`window − in_flight`) seen right after a send since the connection
    /// started; `u64::MAX` before the first send. Below one datagram, the window may have held a
    /// packet back.
    pub fn min_headroom(&self) -> u64 {
        self.0.min_headroom.load(Ordering::Relaxed)
    }

    /// Whether both handles belong to the same controller.
    pub fn same(&self, other: &FloorHandle) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// The [`FloorHandle`] of `conn`'s controller now, or `None` when it is not a
/// [`FloorController`] ([`crate::Congestion::Default`]). Allocates (quinn clones the controller):
/// never call it from an audio callback.
pub fn floor_handle(conn: &Connection) -> Option<FloorHandle> {
    conn.congestion_state()
        .into_any()
        .downcast::<FloorController>()
        .ok()
        .map(|c| c.handle())
}

/// Builds [`FloorController`]s: Cubic with a window floor.
#[derive(Debug, Clone)]
pub struct FloorFactory {
    inner: Arc<CubicConfig>,
    floor: u64,
}

impl FloorFactory {
    /// Cubic configured by `inner`, never reporting a window below `floor` bytes.
    pub fn new(inner: CubicConfig, floor: u64) -> Self {
        Self {
            inner: Arc::new(inner),
            floor,
        }
    }
}

impl Default for FloorFactory {
    /// Default Cubic with the [`FLOOR_WINDOW`] floor.
    fn default() -> Self {
        Self::new(CubicConfig::default(), FLOOR_WINDOW)
    }
}

impl ControllerFactory for FloorFactory {
    fn build(self: Arc<Self>, now: Instant, current_mtu: u16) -> Box<dyn Controller> {
        Box::new(FloorController {
            inner: Cubic::new(Arc::clone(&self.inner), now, current_mtu),
            floor: self.floor,
            in_flight: 0,
            batch: None,
            shared: Arc::new(Shared {
                video_floor: AtomicU64::new(0),
                in_flight: AtomicU64::new(0),
                min_headroom: AtomicU64::new(u64::MAX),
            }),
        })
    }
}

/// Cubic whose reported window never drops below a floor (and, while video is open, the video
/// floor of its [`FloorHandle`]). Every [`Controller`] method is forwarded to the inner Cubic;
/// only [`Controller::window`] (and the window in [`Controller::metrics`]) apply the floors.
/// `Clone` shares the handle.
#[derive(Debug, Clone)]
pub struct FloorController {
    inner: Cubic,
    floor: u64,
    /// Bytes in flight (see [`FloorHandle::in_flight`]).
    in_flight: u64,
    /// The `now` and `bytes` of the last [`Controller::on_sent`]: quinn passes the length of the
    /// whole transmit buffer so far, which grows across the segments and coalesced packets of one
    /// `poll_transmit` call (one `now`), so only the growth is new bytes.
    batch: Option<(Instant, u64)>,
    shared: Arc<Shared>,
}

impl FloorController {
    /// The inner Cubic window, without the floor (diagnostics and tests).
    pub fn inner_window(&self) -> u64 {
        self.inner.window()
    }

    /// The floor, in bytes.
    pub fn floor(&self) -> u64 {
        self.floor
    }

    /// This controller's handle (shared by its clones).
    pub fn handle(&self) -> FloorHandle {
        FloorHandle(Arc::clone(&self.shared))
    }

    fn publish_in_flight(&self) {
        self.shared
            .in_flight
            .store(self.in_flight, Ordering::Relaxed);
    }
}

impl Controller for FloorController {
    fn on_sent(&mut self, now: Instant, bytes: u64, last_packet_number: u64) {
        self.inner.on_sent(now, bytes, last_packet_number);
        let new = match self.batch {
            Some((at, len)) if at == now && bytes >= len => bytes - len,
            _ => bytes,
        };
        self.batch = Some((now, bytes));
        self.in_flight = self.in_flight.saturating_add(new);
        self.publish_in_flight();
        let headroom = self.window().saturating_sub(self.in_flight);
        self.shared
            .min_headroom
            .fetch_min(headroom, Ordering::Relaxed);
    }

    fn on_ack(
        &mut self,
        now: Instant,
        sent: Instant,
        bytes: u64,
        app_limited: bool,
        rtt: &quinn_proto::RttEstimator,
    ) {
        self.inner.on_ack(now, sent, bytes, app_limited, rtt);
    }

    fn on_end_acks(
        &mut self,
        now: Instant,
        in_flight: u64,
        app_limited: bool,
        largest_packet_num_acked: Option<u64>,
    ) {
        self.inner
            .on_end_acks(now, in_flight, app_limited, largest_packet_num_acked);
        self.in_flight = in_flight;
        self.batch = None;
        self.publish_in_flight();
    }

    fn on_congestion_event(
        &mut self,
        now: Instant,
        sent: Instant,
        is_persistent_congestion: bool,
        lost_bytes: u64,
    ) {
        self.inner
            .on_congestion_event(now, sent, is_persistent_congestion, lost_bytes);
    }

    fn on_mtu_update(&mut self, new_mtu: u16) {
        self.inner.on_mtu_update(new_mtu);
    }

    fn window(&self) -> u64 {
        self.inner
            .window()
            .max(self.floor)
            .max(self.shared.video_floor.load(Ordering::Relaxed))
    }

    fn metrics(&self) -> ControllerMetrics {
        // Cubic's metrics (ssthresh included), with the window quinn actually uses.
        let mut m = self.inner.metrics();
        m.congestion_window = self.window();
        m
    }

    fn clone_box(&self) -> Box<dyn Controller> {
        // Not forwarded as-is: cloning only the inner Cubic would drop the floor.
        Box::new(self.clone())
    }

    fn initial_window(&self) -> u64 {
        self.inner.initial_window()
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        // Downcasts to `FloorController`; `inner_window()` exposes the Cubic state.
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const MTU: u16 = 1200;

    fn build(f: FloorFactory, now: Instant) -> Box<dyn Controller> {
        Arc::new(f).build(now, MTU)
    }

    /// Drives `c` with `n` congestion events, each for a packet sent after the previous event
    /// (so Cubic does not treat it as part of the same recovery period).
    fn congest(c: &mut dyn Controller, start: Instant, n: u32, persistent: bool) {
        for i in 0..n {
            let sent = start + Duration::from_millis(u64::from(i) * 10 + 1);
            let now = sent + Duration::from_millis(5);
            c.on_congestion_event(now, sent, persistent, 1200);
        }
    }

    #[test]
    fn floor_window_never_below_64k() {
        let t0 = Instant::now();
        let mut c = build(FloorFactory::default(), t0);
        congest(c.as_mut(), t0, 20, false);
        assert_eq!(c.window(), 64 * 1024);
        congest(c.as_mut(), t0 + Duration::from_secs(1), 5, true);
        assert_eq!(c.window(), 64 * 1024);
        assert_eq!(c.metrics().congestion_window, 64 * 1024);

        // Plain Cubic under the same events really does go below the floor.
        let mut plain = Arc::new(CubicConfig::default()).build(t0, MTU);
        congest(plain.as_mut(), t0, 20, false);
        assert!(plain.window() < FLOOR_WINDOW, "{}", plain.window());
    }

    #[test]
    fn floor_forwards_growth_above_floor() {
        // Without an `RttEstimator` (quinn has no public constructor) unit tests cannot feed
        // acks; `tests/handshake.rs::floor_forwards_growth_above_floor_under_real_acks` does,
        // on a real connection. Here the inner window starts above the floor and shrinks.
        let t0 = Instant::now();
        let mut cfg = CubicConfig::default();
        cfg.initial_window(512 * 1024);
        let mut c = build(FloorFactory::new(cfg, FLOOR_WINDOW), t0);
        assert_eq!(c.window(), 512 * 1024);
        assert_eq!(c.initial_window(), 512 * 1024);

        congest(c.as_mut(), t0, 1, false);
        let fc = c
            .clone_box()
            .into_any()
            .downcast::<FloorController>()
            .unwrap();
        assert!(fc.inner_window() > FLOOR_WINDOW && fc.inner_window() < 512 * 1024);
        assert_eq!(c.window(), fc.inner_window());

        congest(c.as_mut(), t0 + Duration::from_secs(1), 20, false);
        assert_eq!(c.window(), FLOOR_WINDOW);
    }

    #[test]
    fn mtu_growth_is_forwarded() {
        // Cubic's minimum window is 2 × MTU: a jumbo MTU lifts it above a small floor.
        let t0 = Instant::now();
        let mut c = build(FloorFactory::new(CubicConfig::default(), 4 * 1024), t0);
        congest(c.as_mut(), t0, 5, true);
        // Cubic is at its minimum (2 × 1200), below the 4 KiB floor.
        assert_eq!(c.window(), 4 * 1024);
        c.on_mtu_update(9000);
        assert_eq!(c.window(), 18_000);
    }

    #[test]
    fn clone_keeps_the_floor_and_state() {
        let t0 = Instant::now();
        let mut c = build(FloorFactory::default(), t0);
        congest(c.as_mut(), t0, 20, false);
        let copy = c.clone_box();
        assert_eq!(copy.window(), FLOOR_WINDOW);
        let fc = copy.into_any().downcast::<FloorController>().unwrap();
        assert_eq!(fc.floor(), FLOOR_WINDOW);
        assert!(fc.inner_window() < FLOOR_WINDOW);
    }

    #[test]
    fn metrics_keep_cubic_ssthresh() {
        let t0 = Instant::now();
        let mut c = build(FloorFactory::default(), t0);
        congest(c.as_mut(), t0, 3, false);
        assert!(c.metrics().ssthresh.is_some());
    }
}

#[cfg(test)]
mod shared_tests {
    use super::*;
    use std::time::Duration;

    const MTU: u16 = 1200;

    fn floor_controller(c: Box<dyn Controller>) -> Box<FloorController> {
        c.into_any().downcast::<FloorController>().unwrap()
    }

    fn congested(t0: Instant) -> Box<dyn Controller> {
        let mut c = Arc::new(FloorFactory::default()).build(t0, MTU);
        for i in 0..20u64 {
            let sent = t0 + Duration::from_millis(i * 10 + 1);
            c.on_congestion_event(sent + Duration::from_millis(5), sent, false, 1200);
        }
        c
    }

    #[test]
    fn video_floor_raises_the_window_and_zero_restores_it() {
        let t0 = Instant::now();
        let c = congested(t0);
        let h = floor_controller(c.clone_box()).handle();
        assert_eq!(c.window(), FLOOR_WINDOW);
        assert_eq!(h.video_floor(), 0);
        h.set_video_floor(300_000);
        assert_eq!(h.video_floor(), 300_000);
        assert_eq!(c.window(), 300_000);
        assert_eq!(c.metrics().congestion_window, 300_000);
        // Never below the voice floor, whatever the video floor says.
        h.set_video_floor(1_000);
        assert_eq!(c.window(), FLOOR_WINDOW);
        h.set_video_floor(0);
        assert_eq!(c.window(), FLOOR_WINDOW);
    }

    #[test]
    fn every_clone_shares_one_handle_and_builds_do_not() {
        let t0 = Instant::now();
        let f = Arc::new(FloorFactory::default());
        let a = Arc::clone(&f).build(t0, MTU);
        let b = f.build(t0, MTU);
        let ha = floor_controller(a.clone_box()).handle();
        assert!(ha.same(&floor_controller(a.clone_box()).handle()));
        assert!(!ha.same(&floor_controller(b.clone_box()).handle()));
        ha.set_video_floor(500_000);
        assert_eq!(a.window(), 500_000);
        assert_eq!(b.window(), FLOOR_WINDOW);
    }

    #[test]
    fn bytes_in_flight_and_smallest_headroom_are_published() {
        let t0 = Instant::now();
        let mut c = congested(t0);
        let h = floor_controller(c.clone_box()).handle();
        assert_eq!(h.in_flight(), 0);
        assert_eq!(h.min_headroom(), u64::MAX);
        let t1 = t0 + Duration::from_millis(1);
        c.on_sent(t0, 1_000, 1);
        c.on_sent(t1, 1_200, 2);
        assert_eq!(h.in_flight(), 2_200);
        assert_eq!(h.min_headroom(), FLOOR_WINDOW - 2_200);
        // quinn's own figure after the acks wins.
        c.on_end_acks(t0, 1_200, false, Some(1));
        assert_eq!(h.in_flight(), 1_200);
        c.on_sent(t1, 100, 3);
        assert_eq!(h.in_flight(), 1_300);
        assert_eq!(h.min_headroom(), FLOOR_WINDOW - 2_200);
        // Filling the window shows as no headroom, never as a wrap.
        c.on_sent(t0, 2 * FLOOR_WINDOW, 4);
        assert_eq!(h.min_headroom(), 0);
    }

    #[test]
    fn one_transmit_batch_counts_each_segment_once() {
        // quinn passes the transmit buffer length so far: three 1 200-byte segments of one
        // poll_transmit call arrive as 1 200, 2 400 and 3 600 at the same instant.
        let t0 = Instant::now();
        let mut c = congested(t0);
        let h = floor_controller(c.clone_box()).handle();
        for (n, len) in [1_200, 2_400, 3_600].into_iter().enumerate() {
            c.on_sent(t0, len, n as u64);
        }
        assert_eq!(h.in_flight(), 3_600);
        // The next call starts a new buffer.
        let t1 = t0 + Duration::from_millis(1);
        c.on_sent(t1, 1_200, 3);
        assert_eq!(h.in_flight(), 4_800);
        // After acks, a new buffer at the same instant counts whole.
        c.on_end_acks(t1, 0, false, Some(3));
        c.on_sent(t1, 1_200, 4);
        assert_eq!(h.in_flight(), 1_200);
    }
}
