//! Host tests of the phase-2 phone engine against a real PC `Server` on loopback, with a fake
//! microphone that feeds the capture ring like the AAudio callback (push + unpark).

#![allow(clippy::unwrap_used)]

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use pcphonic_proto::datagram::{Datagram, MicEvent, decode, encode_clock_ping, event_kind};
use pcphonic_proto::{
    ControlMsg, Hello, Majors, ModState, ModuleId, ModuleOpen, PROTO_MINOR, SUPPORTED_MAJORS,
};
use pcphonic_transport::{
    ClientOptions, Congestion, Identity, MIC_RESERVE_TIMEOUT, MicSink, PcTarget, PhoneEndpoint,
    PhoneEvent, PhoneSession, Server, ServerEvent, ServerOptions, TrustList, TrustState,
    TrustedPhone, WindowTiming, monotonic_clock,
};
use tokio::runtime::Runtime;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::api::{Diagnostic, EngineError, EngineState, InterfaceKind, PairResult};
use crate::clock;
use crate::mic::{MicControl, MicWiring};
use crate::net::{Cmd, Iface, MIC_OPEN, PcInfo, QuicEngine, QuicParams, Timing};
use crate::pairing;

const LAN: [u8; 4] = [192, 168, 1, 20];
const PC_NAME: &str = "Test PC";

// ---------- the PC ----------

#[derive(Default)]
struct Record {
    started: Vec<ModuleOpen>,
    ended: usize,
    /// `(module, kind)` of every Mic frame and MicEvent received, in order.
    kinds: Vec<[u8; 2]>,
    /// The MicEvents received.
    events: Vec<MicEvent>,
    /// Lengths of the Mic frames received.
    frames: Vec<usize>,
    pings: u32,
}

#[derive(Clone, Default)]
struct TestSink(Arc<Mutex<Record>>);

impl TestSink {
    fn get<R>(&self, f: impl FnOnce(&Record) -> R) -> R {
        f(&self.0.lock().unwrap())
    }

    fn frames(&self) -> usize {
        self.get(|r| r.frames.len())
    }
}

impl MicSink for TestSink {
    fn stream_started(&mut self, open: &ModuleOpen) {
        self.0.lock().unwrap().started.push(*open);
    }

    fn on_datagram(&mut self, dg: &[u8], _arrival_us: u64) {
        if let Ok(Datagram::MicEvent(e)) = decode(dg) {
            let mut r = self.0.lock().unwrap();
            r.kinds.push([dg[0], dg[1]]);
            r.events.push(e);
        }
        if let Ok(Datagram::MicFrame { .. }) = decode(dg) {
            self.0.lock().unwrap().kinds.push([dg[0], dg[1]]);
            self.0.lock().unwrap().frames.push(dg.len());
        }
    }

    fn make_clock_ping(&mut self, now_us: u64, out: &mut [u8]) -> usize {
        let mut r = self.0.lock().unwrap();
        r.pings += 1;
        encode_clock_ping(r.pings, now_us, out).unwrap()
    }

    fn stream_ended(&mut self) {
        self.0.lock().unwrap().ended += 1;
    }
}

fn trusted(phones: &[&Identity]) -> TrustList {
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

/// A PC server on loopback, on its own multi-thread runtime.
struct Pc {
    rt: Runtime,
    id: Identity,
    trust: Arc<TrustState>,
    server: Option<Server>,
    events: UnboundedReceiver<ServerEvent>,
    sink: TestSink,
}

impl Pc {
    fn start(list: TrustList) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let id = Identity::generate().unwrap();
        let trust = Arc::new(TrustState::new(list));
        let sink = TestSink::default();
        let (server, events) = Self::serve(&rt, &id, &trust, &sink);
        Self {
            rt,
            id,
            trust,
            server: Some(server),
            events,
            sink,
        }
    }

    fn serve(
        rt: &Runtime,
        id: &Identity,
        trust: &Arc<TrustState>,
        sink: &TestSink,
    ) -> (Server, UnboundedReceiver<ServerEvent>) {
        let opts = ServerOptions {
            identity: id.clone(),
            trust: Arc::clone(trust),
            port: 0,
            pc_name: PC_NAME.into(),
            app_version: "0.2.0".into(),
            congestion: Congestion::Floor,
            clock: monotonic_clock(),
            majors: Majors::new(SUPPORTED_MAJORS).unwrap(),
            window_timing: WindowTiming::DEFAULT,
            mic_reserve_timeout: MIC_RESERVE_TIMEOUT,
        };
        let _guard = rt.enter();
        let (server, events) = Server::start(opts, Box::new(sink.clone())).unwrap();
        server.set_addresses(vec![IpAddr::from(LAN)]);
        (server, events)
    }

    fn server(&self) -> &Server {
        self.server.as_ref().unwrap()
    }

    fn addr(&self) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], self.server().local_port()))
    }

    fn info(&self) -> PcInfo {
        PcInfo {
            fp: self.id.fingerprint(),
            port: self.server().local_port(),
            addrs: vec![IpAddr::from([127, 0, 0, 1])],
            majors: None,
        }
    }

    /// Ctrl+C on the PC: `Bye{PcStopping}` to every phone, then gone.
    fn stop(&mut self) {
        if let Some(s) = self.server.take() {
            self.rt.block_on(s.shutdown());
        }
    }

    /// The PC app starts again (same identity and trusted phones, a new port and sink).
    fn restart(&mut self) {
        self.stop();
        self.sink = TestSink::default();
        let (server, events) = Self::serve(&self.rt, &self.id, &self.trust, &self.sink);
        self.server = Some(server);
        self.events = events;
    }

    /// Server events so far.
    fn events(&mut self) -> Vec<ServerEvent> {
        let mut v = Vec::new();
        while let Ok(e) = self.events.try_recv() {
            v.push(e);
        }
        v
    }
}

impl Drop for Pc {
    fn drop(&mut self) {
        self.stop();
    }
}

// ---------- the fake microphone ----------

/// What the test sees of the fake microphone.
#[derive(Clone, Default)]
struct MicProbe {
    opens: Arc<AtomicUsize>,
    open: Arc<AtomicBool>,
    /// Frames pushed into the capture ring (one 10 ms frame each), over every open.
    pushed: Arc<AtomicUsize>,
}

impl MicProbe {
    fn opens(&self) -> usize {
        self.opens.load(Ordering::SeqCst)
    }

    fn is_open(&self) -> bool {
        self.open.load(Ordering::SeqCst)
    }

    fn pushed(&self) -> usize {
        self.pushed.load(Ordering::SeqCst)
    }
}

/// Feeds 10 ms frames of silence into a fresh capture ring and wakes the send thread, like the
/// AAudio callback, while open.
struct FakeMic {
    wiring: MicWiring,
    probe: MicProbe,
    feeder: Option<(Arc<AtomicBool>, JoinHandle<()>)>,
}

impl MicControl for FakeMic {
    fn open(&mut self) -> Result<(), EngineError> {
        if self.feeder.is_some() {
            return Ok(());
        }
        let mut capture = self.wiring.new_ring();
        let send_thread = self.wiring.send_thread.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let s = Arc::clone(&stop);
        let pushed = Arc::clone(&self.probe.pushed);
        let feeder = thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                capture.push_samples(&[100; 480], clock::now_us());
                pushed.fetch_add(1, Ordering::SeqCst);
                send_thread.unpark();
                thread::sleep(Duration::from_millis(10));
            }
        });
        self.feeder = Some((stop, feeder));
        self.probe.opens.fetch_add(1, Ordering::SeqCst);
        self.probe.open.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn close(&mut self) {
        if let Some((stop, h)) = self.feeder.take() {
            stop.store(true, Ordering::Relaxed);
            h.join().unwrap();
        }
        self.probe.open.store(false, Ordering::SeqCst);
    }

    fn is_open(&self) -> bool {
        self.feeder.is_some()
    }
}

impl Drop for FakeMic {
    fn drop(&mut self) {
        self.close();
    }
}

// ---------- helpers ----------

fn start_engine(phone: &Identity, pc: PcInfo, timing: Timing) -> (QuicEngine, MicProbe) {
    start_engine_on(phone, pc, timing, vec![])
}

/// [`start_engine`] with the phone's network interfaces.
fn start_engine_on(
    phone: &Identity,
    pc: PcInfo,
    timing: Timing,
    interfaces: Vec<Iface>,
) -> (QuicEngine, MicProbe) {
    let probe = MicProbe::default();
    let p = probe.clone();
    let engine = QuicEngine::start(
        QuicParams {
            identity: phone.clone(),
            device_name: "Pixel Test".into(),
            pc,
            interfaces,
            congestion: Congestion::Floor,
            timing,
            frame_len: 480,
        },
        move |wiring| {
            Box::new(FakeMic {
                wiring,
                probe: p,
                feeder: None,
            })
        },
    )
    .unwrap();
    (engine, probe)
}

/// Polls `cond` every 10 ms until it holds or `within` passes.
fn eventually(within: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + within;
    loop {
        if cond() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_state(engine: &QuicEngine, state: EngineState, within: Duration) {
    assert!(
        eventually(within, || engine.state() == state),
        "wanted {state:?}, still {:?}",
        engine.state()
    );
}

/// Frames the PC may miss of what entered the capture ring across a path change (in flight on
/// the old path): 100 ms.
const GAP_SLACK: usize = 10;
/// How long the PC gets to catch up with what the microphone captured.
const CATCH_UP: Duration = Duration::from_secs(2);

/// The start of an [`assert_no_gap`] span: the PC's frame count, the microphone's pushed count
/// and the engine's capture ring overruns, taken together.
#[derive(Debug, Clone, Copy)]
struct GapMark {
    received: usize,
    pushed: usize,
    overruns: u64,
}

fn gap_mark(pc: &Pc, mic: &MicProbe, engine: &QuicEngine) -> GapMark {
    GapMark {
        received: pc.sink.frames(),
        pushed: mic.pushed(),
        overruns: engine.stats().overruns,
    }
}

/// No gap since `mark`: within [`CATCH_UP`], the PC received every frame that entered the
/// capture ring since then (pushed minus ring overruns), but [`GAP_SLACK`]. Measured against
/// the fake microphone's actual pace (which slows down on a busy machine), not a frame rate,
/// and without the frames a late send thread lost to a full ring (an 8-frame ring overruns
/// when a two-core runner stalls it), so load does not matter but a pause in sending (say, the
/// old path kept until a timer) fails. Overruns are read on each poll: the send thread reports
/// them after its next wake.
fn assert_no_gap(pc: &Pc, mic: &MicProbe, engine: &QuicEngine, mark: GapMark) {
    let pushed = mic.pushed() - mark.pushed;
    let entered = || {
        let overruns = engine.stats().overruns - mark.overruns;
        pushed.saturating_sub(usize::try_from(overruns).unwrap())
    };
    let received = || pc.sink.frames() - mark.received;
    assert!(
        eventually(CATCH_UP, || received() + GAP_SLACK >= entered()),
        "{pushed} pushed, {} entered the ring, the PC received {}",
        entered(),
        received()
    );
}

/// The engine streams to `pc` and the sink receives frames.
fn streaming(phone: &Identity, pc: &Pc, timing: Timing) -> (QuicEngine, MicProbe) {
    let (engine, mic) = start_engine(phone, pc.info(), timing);
    wait_state(&engine, EngineState::Streaming, Duration::from_secs(5));
    assert!(eventually(Duration::from_secs(3), || pc.sink.frames() >= 10));
    (engine, mic)
}

// ---------- tests ----------

#[test]
fn streams_after_connect_and_opens_capture() {
    let phone = Identity::generate().unwrap();
    let pc = Pc::start(trusted(&[&phone]));
    let (engine, mic) = start_engine(&phone, pc.info(), Timing::PRODUCTION);
    wait_state(&engine, EngineState::Streaming, Duration::from_secs(5));
    assert!(mic.is_open());
    assert_eq!(mic.opens(), 1);
    assert!(eventually(Duration::from_secs(3), || pc.sink.frames() >= 20));
    assert_eq!(pc.sink.get(|r| r.started.clone()), vec![MIC_OPEN]);
    assert!(pc.sink.get(|r| r.frames.iter().all(|&n| n == 985)));
    let st = engine.stats();
    assert!(st.frames_sent >= 20, "{}", st.frames_sent);
    assert_eq!(st.pc_port, pc.server().local_port());
    // The PC's `Addresses` replaced the stored ones.
    assert_eq!(st.pc_addresses, vec!["192.168.1.20".to_owned()]);
    assert!(!st.cable);
    assert_eq!(st.diagnostic, None);
    engine.shutdown();
    assert!(!mic.is_open());
}

#[test]
fn pc_stop_goes_pc_away_and_closes_capture_after_5s() {
    let phone = Identity::generate().unwrap();
    let mut pc = Pc::start(trusted(&[&phone]));
    assert_eq!(Timing::PRODUCTION.capture_off, Duration::from_secs(5));
    let (engine, mic) = streaming(&phone, &pc, Timing::PRODUCTION);
    let t0 = Instant::now();
    pc.stop();
    // `Bye{PcStopping}`: away at once, still capturing.
    wait_state(&engine, EngineState::PcAway, Duration::from_secs(1));
    assert!(mic.is_open());
    thread::sleep(Duration::from_secs(4).saturating_sub(t0.elapsed()));
    assert!(mic.is_open(), "capture closed too early");
    assert!(eventually(Duration::from_secs(3), || !mic.is_open()));
    let closed_after = t0.elapsed();
    assert!(
        closed_after >= Duration::from_millis(4_900) && closed_after < Duration::from_secs(7),
        "{closed_after:?}"
    );
    assert_eq!(engine.state(), EngineState::PcAway);
    engine.shutdown();
}

/// A PC that was connected and then stopped is simply away: the phone never blames the router
/// for its silence, even though the PC's last addresses are in the phone's wifi subnet.
#[test]
fn pc_away_never_reports_router_isolation() {
    let phone = Identity::generate().unwrap();
    let mut pc = Pc::start(trusted(&[&phone]));
    let timing = Timing {
        diagnose_after: Duration::from_millis(200),
        ..Timing::PRODUCTION
    };
    // The PC advertises 192.168.1.20 (`Addresses`); the phone's wifi is 192.168.1.30/24.
    let wifi = Iface {
        ip: IpAddr::from([192, 168, 1, 30]),
        prefix_len: 24,
        kind: InterfaceKind::Wifi,
    };
    let (engine, _mic) = start_engine_on(&phone, pc.info(), timing, vec![wifi]);
    wait_state(&engine, EngineState::Streaming, Duration::from_secs(5));
    assert!(eventually(Duration::from_secs(3), || {
        engine.stats().pc_addresses == vec!["192.168.1.20".to_owned()]
    }));
    pc.stop();
    wait_state(&engine, EngineState::PcAway, Duration::from_secs(1));
    // Well past `diagnose_after`, watched on every tick.
    let end = Instant::now() + Duration::from_millis(1_500);
    while Instant::now() < end {
        let st = engine.stats();
        assert_eq!(st.state, EngineState::PcAway);
        assert_ne!(st.diagnostic, Some(Diagnostic::RouterIsolation));
        thread::sleep(Duration::from_millis(20));
    }
    engine.shutdown();
}

#[test]
fn pc_back_reconnects_and_reopens_capture() {
    let phone = Identity::generate().unwrap();
    let mut pc = Pc::start(trusted(&[&phone]));
    let timing = Timing {
        capture_off: Duration::from_millis(300),
        ..Timing::PRODUCTION
    };
    let (engine, mic) = streaming(&phone, &pc, timing);
    pc.stop();
    wait_state(&engine, EngineState::PcAway, Duration::from_secs(1));
    assert!(eventually(Duration::from_secs(2), || !mic.is_open()));
    // The PC app starts again on another port; mDNS (Kotlin) finds it.
    pc.restart();
    engine.command(Cmd::AddCandidates(vec![pc.addr()]));
    wait_state(&engine, EngineState::Streaming, Duration::from_secs(5));
    assert!(mic.is_open());
    assert_eq!(mic.opens(), 2);
    assert!(eventually(Duration::from_secs(3), || pc.sink.frames() >= 10));
    engine.shutdown();
}

/// A second phone (not the engine) connected straight through the transport.
fn other_phone(pc: &Pc, phone: &Identity) -> (PhoneEndpoint, PhoneSession) {
    let opts = ClientOptions {
        identity: phone.clone(),
        device_name: "Other".into(),
        app_version: "0.2.0".into(),
        congestion: Congestion::Floor,
        clock: monotonic_clock(),
        majors: Majors::new(SUPPORTED_MAJORS).unwrap(),
    };
    let target = PcTarget {
        fp: pc.id.fingerprint(),
        majors: None,
    };
    let addr = pc.addr();
    pc.rt.block_on(async move {
        let ep = PhoneEndpoint::bind(opts).unwrap();
        let mut s = ep.connect_addr(&target, addr).await.unwrap();
        s.open_mic(MIC_OPEN).await.unwrap();
        loop {
            match s.next_event().await {
                PhoneEvent::MicState(ModState::Open) => break,
                PhoneEvent::Addresses { .. } => {}
                other => panic!("unexpected {other:?}"),
            }
        }
        (ep, s)
    })
}

#[test]
fn busy_keeps_connection_and_capture_closed_then_streams_on_open() {
    let phone = Identity::generate().unwrap();
    let other = Identity::generate().unwrap();
    let mut pc = Pc::start(trusted(&[&phone, &other]));
    let (_ep, mut first) = other_phone(&pc, &other);
    let (engine, mic) = start_engine(&phone, pc.info(), Timing::PRODUCTION);
    wait_state(&engine, EngineState::Busy, Duration::from_secs(5));
    // Waiting connected, microphone off, past the 3 s loss rule (the PC's idle pings).
    thread::sleep(Duration::from_millis(3_500));
    assert_eq!(engine.state(), EngineState::Busy);
    assert_eq!(mic.opens(), 0);
    let connected = |evs: &[ServerEvent]| {
        evs.iter()
            .filter(|e| matches!(e, ServerEvent::Connected { .. }))
            .count()
    };
    assert_eq!(connected(&pc.events()), 2);
    // The other phone stops: the PC offers the Mic to the engine, which takes it.
    let frames_before = pc.sink.frames();
    pc.rt.block_on(first.close_mic());
    wait_state(&engine, EngineState::Streaming, Duration::from_secs(3));
    assert!(mic.is_open());
    assert!(eventually(Duration::from_secs(3), || {
        pc.sink.frames() >= frames_before + 10
    }));
    // No reconnection happened.
    assert_eq!(connected(&pc.events()), 0);
    engine.shutdown();
    drop(first);
}

#[test]
fn bye_forgotten_sets_forgotten_and_stops_searching() {
    let phone = Identity::generate().unwrap();
    let mut pc = Pc::start(trusted(&[&phone]));
    let (engine, mic) = streaming(&phone, &pc, Timing::PRODUCTION);
    pc.events();
    pc.server().reload_trust(TrustList::default());
    wait_state(&engine, EngineState::Forgotten, Duration::from_secs(3));
    assert!(eventually(Duration::from_secs(1), || !mic.is_open()));
    // Even trusted again, the engine no longer searches.
    pc.server().reload_trust(trusted(&[&phone]));
    engine.command(Cmd::ScreenOn);
    thread::sleep(Duration::from_secs(2));
    assert_eq!(engine.state(), EngineState::Forgotten);
    assert!(
        !pc.events()
            .iter()
            .any(|e| matches!(e, ServerEvent::Connected { .. }))
    );
    engine.shutdown();
}

#[test]
fn three_forgotten_handshakes_set_forgotten() {
    let phone = Identity::generate().unwrap();
    // The PC does not trust this phone: every handshake is refused by the genuine PC.
    let pc = Pc::start(TrustList::default());
    let t0 = Instant::now();
    let (engine, mic) = start_engine(&phone, pc.info(), Timing::PRODUCTION);
    // Attempts at 0, ~0.5 and ~1.5 s (backoff).
    wait_state(&engine, EngineState::Forgotten, Duration::from_secs(5));
    assert!(
        t0.elapsed() >= Duration::from_millis(1_000),
        "{:?}",
        t0.elapsed()
    );
    assert_eq!(mic.opens(), 0);
    engine.shutdown();
}

/// A network change rebinds the socket and the same stream carries on without a gap. The PC
/// must receive what the fake microphone captured (see [`assert_no_gap`]), not a fixed frame
/// rate: the microphone paces itself with 10 ms sleeps, so on a busy machine (a CI runner) it
/// captures far fewer than 100 frames a second whether or not the network changed.
#[test]
fn network_changed_rebinds_and_keeps_streaming() {
    let phone = Identity::generate().unwrap();
    let mut pc = Pc::start(trusted(&[&phone]));
    let (engine, mic) = streaming(&phone, &pc, Timing::PRODUCTION);
    pc.events();
    let rebinds = engine.rebinds();
    let mark = gap_mark(&pc, &mic, &engine);
    engine.command(Cmd::NetworkChanged(vec![]));
    // Through the rebind and past its 1 s check (a fresh connection if the PC went unheard):
    // never away, never searching.
    let end = Instant::now() + Duration::from_millis(1_500);
    while Instant::now() < end {
        let st = engine.state();
        assert!(
            matches!(st, EngineState::Streaming | EngineState::Connecting),
            "{st:?}"
        );
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(engine.rebinds(), rebinds + 1, "moved to a fresh socket");
    assert_no_gap(&pc, &mic, &engine, mark);
    assert_eq!(engine.state(), EngineState::Streaming);
    // Same stream throughout: no stop/start on the PC, the microphone never closed.
    assert_eq!(pc.sink.get(|r| (r.started.len(), r.ended)), (1, 0));
    assert!(
        !pc.events()
            .iter()
            .any(|e| matches!(e, ServerEvent::MicStopped { .. }))
    );
    assert_eq!(mic.opens(), 1);
    engine.shutdown();
}

#[test]
fn pair_once_returns_trusted_pc_with_majors() {
    let phone = Identity::generate().unwrap();
    let pc = Pc::start(TrustList::default());
    let mut info = {
        let _guard = pc.rt.enter();
        pc.server().open_pairing(vec![IpAddr::from(LAN)])
    };
    // The QR's LAN address is not reachable from a test: point it at loopback.
    info.addrs = vec![IpAddr::from([127, 0, 0, 1])];
    let r = pairing::pair_blocking(phone, &info, "Pixel Test", &[], Duration::from_secs(5));
    let PairResult::Paired { pc: trusted_pc } = r else {
        panic!("not paired: {r:?}");
    };
    assert_eq!(trusted_pc.fp, pc.id.fingerprint().to_vec());
    assert_eq!(trusted_pc.pc_id, info.pc_id().to_text());
    assert_eq!(trusted_pc.name, PC_NAME);
    assert_eq!(trusted_pc.port, pc.server().local_port());
    assert_eq!(trusted_pc.addrs, vec!["192.168.1.20".to_owned()]);
    assert_eq!(trusted_pc.majors, SUPPORTED_MAJORS.to_vec());
    assert!(pc.trust.with_list(|l| l.phones().len()) == 1);
}

/// A fresh connection replaces the live one (the §4.7 rebind path, the §6 move to the cable):
/// the PC sends `Bye{Replaced}` on the old connection before the new one is ready, yet the
/// phone never shows "away", the PC's stream carries on and the microphone stays open.
#[test]
fn replacement_connection_takes_over_without_a_gap() {
    let phone = Identity::generate().unwrap();
    let mut pc = Pc::start(trusted(&[&phone]));
    let (engine, mic) = streaming(&phone, &pc, Timing::PRODUCTION);
    pc.events();
    for _ in 0..3 {
        let mark = gap_mark(&pc, &mic, &engine);
        engine.command(Cmd::ReplaceConnection);
        // Watch every state for a while: never away, never searching.
        let end = Instant::now() + Duration::from_millis(1_500);
        while Instant::now() < end {
            let st = engine.state();
            assert!(
                matches!(st, EngineState::Streaming | EngineState::Connecting),
                "{st:?}"
            );
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(engine.state(), EngineState::Streaming);
        // Every frame the microphone captured meanwhile reached the PC (whatever the load).
        assert_no_gap(&pc, &mic, &engine, mark);
    }
    // One stream throughout, the microphone never closed, no new "phone connected".
    assert_eq!(pc.sink.get(|r| (r.started.len(), r.ended)), (1, 0));
    assert_eq!(mic.opens(), 1);
    assert!(mic.is_open());
    assert!(!pc.events().iter().any(|e| matches!(
        e,
        ServerEvent::Connected { .. } | ServerEvent::MicStopped { .. }
    )));
    engine.shutdown();
}

#[test]
fn pair_once_with_a_damaged_identity_says_so() {
    let pc = Pc::start(TrustList::default());
    let info = {
        let _guard = pc.rt.enter();
        pc.server().open_pairing(vec![IpAddr::from(LAN)])
    };
    let link = crate::api::parse_pairing_link(info.to_uri().unwrap()).unwrap();
    let damaged = crate::api::Identity {
        key_pkcs8: vec![1, 2, 3],
        cert_der: vec![4, 5, 6],
    };
    let r = crate::api::pair_once(damaged, link, "Pixel".into(), vec![]);
    assert_eq!(r, PairResult::IdentityDamaged);
}

// ---------- sensor events (MicEvent, minor 1) ----------

const EV: [u8; 2] = [ModuleId::Mic as u8, 1];
const FR: [u8; 2] = [ModuleId::Mic as u8, 0];

/// Through the real send thread to a minor-1 PC: each event goes out three times with one
/// `event_seq`, each copy right before a Mic frame.
#[test]
fn sensor_event_goes_out_three_times_before_the_next_frames() {
    assert_eq!(PROTO_MINOR, 1);
    let phone = Identity::generate().unwrap();
    let pc = Pc::start(trusted(&[&phone]));
    let (engine, _mic) = streaming(&phone, &pc, Timing::PRODUCTION);
    assert!(engine.sensor_event(event_kind::PROXIMITY, 1, clock::now_us()));
    assert!(eventually(Duration::from_secs(2), || pc
        .sink
        .get(|r| r.events.len())
        == 3));
    assert!(engine.sensor_event(event_kind::POSTURE, 2, clock::now_us()));
    assert!(eventually(Duration::from_secs(2), || pc
        .sink
        .get(|r| r.events.len())
        == 6));
    // Let a few more frames through.
    let frames = pc.sink.frames();
    assert!(eventually(Duration::from_secs(2), || pc.sink.frames() >= frames + 5));
    pc.sink.get(|r| {
        let (a, b) = (r.events[0], r.events[3]);
        assert!(r.events[..3].iter().all(|e| *e == a));
        assert!(r.events[3..].iter().all(|e| *e == b));
        assert_eq!((a.kind, a.value), (event_kind::PROXIMITY, 1));
        assert_eq!((b.kind, b.value), (event_kind::POSTURE, 2));
        assert_eq!(b.event_seq, a.event_seq.wrapping_add(1));
        // Every event copy is followed by a frame (E F E F E F), never two copies in a row.
        for (i, k) in r.kinds.iter().enumerate() {
            if *k == EV {
                assert_eq!(r.kinds.get(i + 1), Some(&FR), "kinds {:?}", r.kinds);
            }
        }
    });
    assert_eq!(engine.event_counters(), (6, 0));
    engine.shutdown();
}

/// Review M3 (Task 11): the span "end" Kotlin sends right before `stop` must reach the PC. The
/// engine stops at once, before the next Mic frame would carry the event, so `shutdown` sends
/// what is queued (all three copies) before it says goodbye.
#[test]
fn queued_sensor_events_go_out_before_the_engine_stops() {
    let phone = Identity::generate().unwrap();
    let pc = Pc::start(trusted(&[&phone]));
    let (engine, _mic) = streaming(&phone, &pc, Timing::PRODUCTION);
    assert!(engine.sensor_event(event_kind::HANDLING, 0, clock::now_us()));
    engine.shutdown();
    assert!(
        eventually(Duration::from_secs(2), || pc.sink.get(|r| r.events.len())
            == 3),
        "events {:?}",
        pc.sink.get(|r| r.events.clone())
    );
    pc.sink.get(|r| {
        assert!(
            r.events
                .iter()
                .all(|e| (e.kind, e.value) == (event_kind::HANDLING, 0))
        );
    });
}

/// The UniFFI `sensor_event` reaches the running QUIC engine, and its counters show in `stats`.
#[test]
fn uniffi_sensor_event_reaches_the_pc_and_stats_count_it() {
    let phone = Identity::generate().unwrap();
    let pc = Pc::start(trusted(&[&phone]));
    let (engine, _mic) = streaming(&phone, &pc, Timing::PRODUCTION);
    crate::api::install_for_test(engine);
    crate::api::sensor_event(event_kind::PROXIMITY, 1, clock::now_us());
    assert!(eventually(Duration::from_secs(2), || pc
        .sink
        .get(|r| r.events.len())
        == 3));
    let s = crate::api::stats();
    assert_eq!((s.event_datagrams, s.events_unsent), (3, 0));
    crate::api::stop();
    // No engine: ignored, never a panic.
    crate::api::sensor_event(event_kind::PROXIMITY, 0, clock::now_us());
    assert_eq!(crate::api::stats().event_datagrams, 0);
}

/// A PC that speaks the phase-2 protocol at minor 0, on its own runtime: answers `Hello` with
/// minor 0 and `ModuleOpen` with `Open`, pings every 200 ms, and records the `(module, kind)`
/// of every datagram it receives.
struct OldPc {
    rt: Runtime,
    id: Identity,
    port: u16,
    kinds: Arc<Mutex<Vec<[u8; 2]>>>,
}

impl OldPc {
    fn start(phone: &Identity) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let id = Identity::generate().unwrap();
        let trust = Arc::new(TrustState::new(trusted(&[phone])));
        let kinds = Arc::new(Mutex::new(Vec::new()));
        let cfg = pcphonic_transport::server_config(&id, trust, Congestion::Floor).unwrap();
        let ep = {
            let _guard = rt.enter();
            pcphonic_transport::make_endpoint(
                std::net::UdpSocket::bind("127.0.0.1:0").unwrap(),
                Some(cfg),
            )
            .unwrap()
        };
        let port = ep.local_addr().unwrap().port();
        let k = Arc::clone(&kinds);
        rt.spawn(async move {
            while let Some(incoming) = ep.accept().await {
                let Ok(conn) = incoming.await else { continue };
                let k = Arc::clone(&k);
                tokio::spawn(async move {
                    let Ok((send, recv)) = conn.accept_bi().await else {
                        return;
                    };
                    let mut ctl = pcphonic_transport::ControlStream::new(send, recv);
                    let reader = conn.clone();
                    tokio::spawn(async move {
                        while let Ok(dg) = reader.read_datagram().await {
                            if dg.len() >= 2 {
                                k.lock().unwrap().push([dg[0], dg[1]]);
                            }
                        }
                    });
                    let pinger = conn.clone();
                    tokio::spawn(async move {
                        let mut buf = [0u8; 64];
                        for id in 1.. {
                            let n = encode_clock_ping(id, clock::now_us(), &mut buf).unwrap();
                            if pinger
                                .send_datagram(bytes::Bytes::copy_from_slice(&buf[..n]))
                                .is_err()
                            {
                                return;
                            }
                            tokio::time::sleep(Duration::from_millis(200)).await;
                        }
                    });
                    while let Ok(Some(msg)) = ctl.recv().await {
                        let answer = match msg {
                            ControlMsg::Hello(_) => ControlMsg::Hello(Hello {
                                minor: 0,
                                app_version: "0.2.0".into(),
                                name: PC_NAME.into(),
                                modules: 0b11,
                            }),
                            ControlMsg::ModuleOpen(_) => ControlMsg::ModuleState {
                                module: ModuleId::Mic as u8,
                                state: ModState::Open,
                            },
                            _ => continue,
                        };
                        if ctl.send(&answer).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        Self {
            rt,
            id,
            port,
            kinds,
        }
    }

    fn info(&self) -> PcInfo {
        PcInfo {
            fp: self.id.fingerprint(),
            port: self.port,
            addrs: vec![IpAddr::from([127, 0, 0, 1])],
            majors: None,
        }
    }

    fn count(&self, kind: [u8; 2]) -> usize {
        self.kinds
            .lock()
            .unwrap()
            .iter()
            .filter(|k| **k == kind)
            .count()
    }
}

/// Through the real send thread to a minor-0 PC: sensor events are never sent (only Mic
/// frames arrive) and are counted as unsent; the audio is unaffected.
#[test]
fn minor_0_pc_never_receives_sensor_events_from_the_send_thread() {
    let phone = Identity::generate().unwrap();
    let old = OldPc::start(&phone);
    let (engine, mic) = start_engine(&phone, old.info(), Timing::PRODUCTION);
    wait_state(&engine, EngineState::Streaming, Duration::from_secs(5));
    assert!(eventually(Duration::from_secs(3), || old.count(FR) >= 10));
    for kind in [event_kind::PROXIMITY, event_kind::HANDLING] {
        assert!(engine.sensor_event(kind, 1, clock::now_us()));
    }
    let frames = old.count(FR);
    assert!(eventually(Duration::from_secs(2), || old.count(FR) >= frames + 20));
    assert_eq!(old.count(EV), 0);
    assert!(
        old.kinds
            .lock()
            .unwrap()
            .iter()
            .all(|k| *k == FR || k[0] == 0)
    );
    assert_eq!(engine.event_counters(), (0, 2));
    assert!(mic.is_open());
    engine.shutdown();
    drop(old.rt);
}
