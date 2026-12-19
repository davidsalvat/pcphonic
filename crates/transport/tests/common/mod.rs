//! Helpers shared by the loopback tests: identities, a recording [`MicSink`], clocks, polling.

#![allow(dead_code, clippy::unwrap_used)]

pub mod relay;

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pcphonic_proto::datagram::encode_clock_ping;
use pcphonic_proto::{Majors, ModuleOpen, SUPPORTED_MAJORS};
use pcphonic_transport::{
    ClientOptions, Clock, Congestion, Identity, MIC_RESERVE_TIMEOUT, MicSink, ServerEvent,
    ServerOptions, TrustList, TrustState, TrustedPhone, WindowTiming, monotonic_clock,
};

/// What a [`TestSink`] has seen.
#[derive(Default)]
pub struct Record {
    pub started: Vec<ModuleOpen>,
    pub ended: usize,
    pub datagrams: Vec<(Vec<u8>, u64)>,
    /// Ids of the ClockPings the sink produced.
    pub pings: Vec<u32>,
}

/// A [`MicSink`] that records every call.
#[derive(Clone, Default)]
pub struct TestSink(pub Arc<Mutex<Record>>);

impl TestSink {
    pub fn get<R>(&self, f: impl FnOnce(&Record) -> R) -> R {
        f(&self.0.lock().unwrap())
    }
}

impl MicSink for TestSink {
    fn stream_started(&mut self, open: &ModuleOpen) {
        self.0.lock().unwrap().started.push(*open);
    }

    fn on_datagram(&mut self, dg: &[u8], arrival_us: u64) {
        self.0
            .lock()
            .unwrap()
            .datagrams
            .push((dg.to_vec(), arrival_us));
    }

    fn make_clock_ping(&mut self, now_us: u64, out: &mut [u8]) -> usize {
        let mut r = self.0.lock().unwrap();
        let id = u32::try_from(r.pings.len()).unwrap() + 1;
        r.pings.push(id);
        encode_clock_ping(id, now_us, out).unwrap()
    }

    fn stream_ended(&mut self) {
        self.0.lock().unwrap().ended += 1;
    }
}

/// A clock that starts at `start` µs and advances by 1 µs on every read (strictly increasing,
/// and recognisable in the values it produces).
pub fn counting_clock(start: u64) -> Clock {
    let t = Arc::new(AtomicU64::new(start));
    Arc::new(move || t.fetch_add(1, Ordering::SeqCst))
}

pub const PC_NAME: &str = "Test PC";
pub const LAN: [u8; 4] = [192, 168, 1, 20];

pub fn lan() -> IpAddr {
    IpAddr::from(LAN)
}

pub fn trusted(phones: &[&Identity]) -> TrustList {
    let mut list = TrustList::default();
    for p in phones {
        list.add(TrustedPhone {
            fp: p.fingerprint(),
            name: "phone".into(),
            paired_at: 1,
            last_seen: 1,
        });
    }
    list
}

pub fn server_options(pc: &Identity, trust: Arc<TrustState>) -> ServerOptions {
    ServerOptions {
        identity: pc.clone(),
        trust,
        port: 0,
        pc_name: PC_NAME.into(),
        app_version: "0.2.0".into(),
        congestion: Congestion::Floor,
        clock: monotonic_clock(),
        majors: Majors::new(SUPPORTED_MAJORS).unwrap(),
        window_timing: WindowTiming::DEFAULT,
        mic_reserve_timeout: MIC_RESERVE_TIMEOUT,
    }
}

pub fn client_options(phone: &Identity) -> ClientOptions {
    ClientOptions {
        identity: phone.clone(),
        device_name: "Pixel Test".into(),
        app_version: "0.2.0".into(),
        congestion: Congestion::Floor,
        clock: monotonic_clock(),
        majors: Majors::new(SUPPORTED_MAJORS).unwrap(),
    }
}

/// The server's loopback address.
pub fn addr(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

/// Polls `cond` every 10 ms until it holds or `within` passes; returns whether it held.
pub async fn eventually(within: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + within;
    loop {
        if cond() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Drains every event already queued.
pub fn drain(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ServerEvent>) -> Vec<ServerEvent> {
    let mut out = Vec::new();
    while let Ok(e) = rx.try_recv() {
        out.push(e);
    }
    out
}

/// The next event within `within`, if any.
pub async fn next_event(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<ServerEvent>,
    within: Duration,
) -> Option<ServerEvent> {
    tokio::time::timeout(within, rx.recv()).await.ok().flatten()
}
