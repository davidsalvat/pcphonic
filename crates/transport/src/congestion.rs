//! Congestion floor over Cubic (spec §2.a, mitigation 1).
//!
//! Voice is ~0.8 Mbit/s, application-limited, on a LAN. Phase-1 measurements showed wifi
//! delivering frames in ~100 ms clumps; RTT samples taken in a clump make Cubic shrink its
//! window. Reporting `max(cubic, 64 KiB)` keeps ~5 Mbit/s available even at a 100 ms RTT, so a
//! shrinking window can never throttle voice, while bulk modules still get Cubic above the
//! floor.
//!
//! Real-time note: quinn calls these methods under its connection lock, on the network task;
//! they never allocate (except `clone_box`/`into_any`, which quinn only calls on request), never
//! block and never log. They are never called from an audio callback.

use std::any::Any;
use std::sync::Arc;
use std::time::Instant;

use quinn::congestion::{Controller, ControllerFactory, ControllerMetrics, Cubic, CubicConfig};

/// The smallest window the floor controller reports, in bytes.
pub const FLOOR_WINDOW: u64 = 64 * 1024;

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
        })
    }
}

/// Cubic whose reported window never drops below a floor. Every [`Controller`] method is
/// forwarded to the inner Cubic; only [`Controller::window`] (and the window in
/// [`Controller::metrics`]) apply the floor.
#[derive(Debug, Clone)]
pub struct FloorController {
    inner: Cubic,
    floor: u64,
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
}

impl Controller for FloorController {
    fn on_sent(&mut self, now: Instant, bytes: u64, last_packet_number: u64) {
        self.inner.on_sent(now, bytes, last_packet_number);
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
        self.inner.window().max(self.floor)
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
