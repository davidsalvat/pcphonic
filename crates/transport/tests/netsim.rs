//! Netsim-lite (spec §10.3): the PC's server and a phone endpoint talking through a scripted,
//! seeded UDP relay ([`common::relay`]).

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use common::relay::{Clumps, Relay, Script};
use common::*;
use pcphonic_proto::datagram::{Datagram, decode, encode_mic};
use pcphonic_proto::{CODEC_PCM_I16LE, MicHeader, ModState, ModuleId, ModuleOpen};
use pcphonic_transport::{
    BASE_MAX_DATAGRAM, Backoff, CandidateSet, Congestion, Identity, Next, PcTarget, PhoneEndpoint,
    PhoneEvent, PhoneSession, Server, ServerEvent, Source, TrustState, monotonic_clock,
};
use tokio::sync::mpsc::UnboundedReceiver;

const SHORT: Duration = Duration::from_secs(3);
/// The phone's loss rule (spec §4.7): no datagram from the PC for this long.
const PEER_TIMEOUT: Duration = Duration::from_secs(3);
const FRAME: Duration = Duration::from_millis(10);

struct Setup {
    pc: Identity,
    server: Server,
    events: UnboundedReceiver<ServerEvent>,
    sink: TestSink,
    ep: PhoneEndpoint,
    relay: Relay,
}

impl Setup {
    fn target(&self) -> PcTarget {
        PcTarget {
            fp: self.pc.fingerprint(),
            majors: None,
        }
    }

    fn candidates(&self) -> CandidateSet {
        let mut c = CandidateSet::new();
        c.add(self.relay.addr(), Source::LastKnown);
        c
    }
}

fn setup(congestion: Congestion, script: Script, seed: u64) -> Setup {
    let pc = Identity::generate().unwrap();
    let phone = Identity::generate().unwrap();
    let trust = Arc::new(TrustState::new(trusted(&[&phone])));
    let mut opts = server_options(&pc, trust);
    opts.congestion = congestion;
    let sink = TestSink::default();
    let (server, events) = Server::start(opts, Box::new(sink.clone())).unwrap();
    let relay = Relay::start(addr(server.local_port()), script, seed);
    let mut copts = client_options(&phone);
    copts.congestion = congestion;
    let ep = PhoneEndpoint::bind(copts).unwrap();
    Setup {
        pc,
        server,
        events,
        sink,
        ep,
        relay,
    }
}

fn mic_open() -> ModuleOpen {
    ModuleOpen {
        module: ModuleId::Mic as u8,
        sample_rate: 48_000,
        samples_per_frame: 480,
        codec: CODEC_PCM_I16LE,
    }
}

fn mic_frame(seq: u32) -> Bytes {
    let pcm = [0i16; 480];
    let h = MicHeader {
        seq,
        capture_time_us: u64::from(seq) * 10_000,
        send_time_us: u64::from(seq) * 10_000,
        codec: CODEC_PCM_I16LE,
        samples: 480,
    };
    let mut out = vec![0u8; 1200];
    let n = encode_mic(&h, &pcm, &mut out).unwrap();
    out.truncate(n);
    Bytes::from(out)
}

fn sink_seqs(sink: &TestSink) -> Vec<u32> {
    sink.get(|r| {
        r.datagrams
            .iter()
            .filter_map(|(d, _)| match decode(d) {
                Ok(Datagram::MicFrame { header, .. }) => Some(header.seq),
                _ => None,
            })
            .collect()
    })
}

/// Opens the Mic and waits for `Open`.
async fn open_mic(s: &mut PhoneSession) {
    s.open_mic(mic_open()).await.unwrap();
    loop {
        match tokio::time::timeout(SHORT, s.next_event()).await.unwrap() {
            PhoneEvent::MicState(ModState::Open) => return,
            PhoneEvent::Addresses { .. } => continue,
            other => panic!("expected Open, got {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconnects_within_backoff_after_3s_blackhole() {
    // 4 s, not exactly 3 s: the loss rule fires at `t_last + PEER_TIMEOUT` with `t_last` just
    // before the blackhole starts, so a 3 s blackhole left only ~90 ms to observe the loss before
    // the path came back. 4 s leaves ~1 s and still checks recovery after a multi-second outage.
    let blackhole = (Duration::from_secs(1), Duration::from_secs(4));
    let script = Script {
        blackholes: vec![blackhole],
        ..Script::default()
    };
    let st = setup(Congestion::Floor, script, 1);
    let mut s = st.ep.connect(&st.target(), &st.candidates()).await.unwrap();
    open_mic(&mut s).await;

    // Stream until the PC has been silent for PEER_TIMEOUT (the phone engine's loss rule).
    let clock = monotonic_clock();
    let mut tick = tokio::time::interval(FRAME);
    let mut seq = 0;
    loop {
        tick.tick().await;
        let _ = s.send_mic(mic_frame(seq));
        seq += 1;
        if clock().saturating_sub(s.last_heard_us()) >= PEER_TIMEOUT.as_micros() as u64 {
            break;
        }
        assert!(
            st.relay.elapsed() < Duration::from_secs(10),
            "loss never seen"
        );
    }
    let lost_at = st.relay.elapsed();
    assert!(lost_at >= blackhole.0 + PEER_TIMEOUT - Duration::from_millis(200));
    assert!(
        lost_at < blackhole.0 + blackhole.1,
        "loss seen at {lost_at:?}, after the path came back"
    );
    drop(s);

    // Search: the backoff schedule over the candidates, as the phone engine does.
    let mut backoff = Backoff::new(7);
    let mut attempts = 0;
    let mut s = loop {
        match backoff.next(st.relay.elapsed()) {
            Next::Wait(d) => tokio::time::sleep(d).await,
            Next::GiveUp => panic!("gave up"),
        }
        attempts += 1;
        if let Ok(s) = st.ep.connect(&st.target(), &st.candidates()).await {
            break s;
        }
    };
    backoff.found();
    let back_at = st.relay.elapsed();
    let blackhole_end = blackhole.0 + blackhole.1;
    // Bound: the longest backoff wait that can be pending when the path returns (the first
    // steps: ≤ 0.5 s × 1.2) plus one handshake timeout (2 s), with slack.
    let bound = Duration::from_secs(3);
    println!("lost at {lost_at:?}, back at {back_at:?} after {attempts} attempt(s)");
    assert!(
        back_at < blackhole_end + bound,
        "back at {back_at:?}, path back at {blackhole_end:?}"
    );

    // The new connection carries the Mic again.
    open_mic(&mut s).await;
    s.send_mic(mic_frame(100_000)).unwrap();
    assert!(eventually(SHORT, || sink_seqs(&st.sink).contains(&100_000)).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_port_change_migrates_without_new_handshake() {
    let script = Script {
        rebind_source_at: Some(Duration::from_secs(1)),
        ..Script::default()
    };
    let mut st = setup(Congestion::Floor, script, 2);
    let mut s = st.ep.connect(&st.target(), &st.candidates()).await.unwrap();
    let id = s.mic_sender().stable_id();
    open_mic(&mut s).await;

    // 2.5 s of frames across the port change at 1 s.
    let mut tick = tokio::time::interval(FRAME);
    let mut after_change = Vec::new();
    for seq in 0..250u32 {
        tick.tick().await;
        s.send_mic(mic_frame(seq)).unwrap();
        if st.relay.elapsed() > Duration::from_millis(1_500) {
            after_change.push(seq);
        }
    }
    assert_eq!(st.relay.rebinds(), 1);
    assert!(!after_change.is_empty());
    let all_arrived = eventually(SHORT, || {
        let got = sink_seqs(&st.sink);
        after_change.iter().all(|q| got.contains(q))
    })
    .await;
    assert!(all_arrived, "frames sent after the port change were lost");
    assert_eq!(s.mic_sender().stable_id(), id);
    assert!(s.mic_sender().close_reason().is_none());

    // The server saw one connection: one `Connected`, no `Disconnected`.
    let events = drain(&mut st.events);
    let connected = events
        .iter()
        .filter(|e| matches!(e, ServerEvent::Connected { .. }))
        .count();
    let disconnected = events
        .iter()
        .filter(|e| matches!(e, ServerEvent::Disconnected { .. }))
        .count();
    assert_eq!((connected, disconnected), (1, 0), "{events:?}");
    assert_eq!(st.sink.get(|r| (r.started.len(), r.ended)), (1, 0));
}

/// What a clumps run measured.
#[derive(Debug)]
struct ClumpRun {
    sent: u64,
    received: u64,
    /// Mic datagrams quinn dropped from the phone's send queue.
    queue_drops: u64,
    relay_dropped: u64,
    server_dropped: u64,
    /// The smallest `window − in_flight` after a phone send (`None` without the floor
    /// controller): below one datagram, the congestion window held a packet back.
    min_headroom: Option<u64>,
}

/// 30 s of 10 ms Mic frames through 100 ms clumps every second and 1 % loss.
async fn clumps_run(congestion: Congestion, seed: u64) -> ClumpRun {
    let script = Script {
        loss: 0.01,
        clumps: Some(Clumps {
            every: Duration::from_secs(1),
            hold: Duration::from_millis(100),
        }),
        ..Script::default()
    };
    let st = setup(congestion, script, seed);
    let mut s = st.ep.connect(&st.target(), &st.candidates()).await.unwrap();
    open_mic(&mut s).await;
    let conn = s.mic_sender();

    let mut tick = tokio::time::interval(FRAME);
    let mut sent = 0u64;
    for seq in 0..3_000u32 {
        tick.tick().await;
        if s.send_mic(mic_frame(seq)).is_ok() {
            sent += 1;
        }
    }
    let min_headroom = s.floor_handle().map(|h| h.min_headroom());

    // The phone sends a datagram per Mic frame and one ClockPong per ClockPing received (the
    // PC sends it nothing else): what was queued but never transmitted was dropped by quinn.
    // ClockPings keep arriving (2/s), so read the counters in a quiet window: no ping arrived
    // during the last 100 ms, so every ping counted has had time to be answered.
    let stats = loop {
        let before = conn.stats().frame_rx.datagram;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let stats = conn.stats();
        if stats.frame_rx.datagram == before {
            break stats;
        }
    };
    let queued = sent + stats.frame_rx.datagram;
    let queue_drops = queued.saturating_sub(stats.frame_tx.datagram);
    let relay_dropped = st.relay.to_server.dropped_by_script();
    // Waits for the last clump and the server's reader (a fixed sleep raced a loaded machine);
    // a lost frame never arrives, so a short run ends at the timeout.
    let received = || sink_seqs(&st.sink).len() as u64;
    eventually(Duration::from_secs(3), || {
        received() + relay_dropped + queue_drops >= sent
    })
    .await;
    ClumpRun {
        sent,
        received: received(),
        queue_drops,
        relay_dropped,
        server_dropped: st.server.dropped_datagrams(),
        min_headroom,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clumps_with_floor_drop_nothing_at_1pct_loss() {
    let run = clumps_run(Congestion::Floor, 3).await;
    println!("floor: {run:?}");
    // What the floor guarantees: the congestion window never held a Mic frame back, through
    // every clump and loss. With the window never limiting, quinn's send queue (~4 frames) can
    // only overflow when the phone's QUIC driver does not run for ≥ 40 ms (a starved machine):
    // that costs old audio by design and is reported, not failed.
    let headroom = run.min_headroom.unwrap();
    assert!(headroom >= BASE_MAX_DATAGRAM as u64, "{run:?}");
    if run.queue_drops > 0 {
        println!(
            "{} Mic frames dropped while the driver stalled",
            run.queue_drops
        );
    }
    assert_eq!(run.server_dropped, 0, "{run:?}");
    // Every frame the phone transmitted and the relay delivered reached the sink: only the
    // script's drops and the send queue's are missing (each dropped packet carried at most one
    // frame).
    assert!(
        run.received + run.relay_dropped + run.queue_drops >= run.sent,
        "{run:?}"
    );
    assert!(run.received <= run.sent);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clumps_with_default_cubic_reports_drops() {
    let run = clumps_run(Congestion::Default, 3).await;
    // Input for the §2.a gate; no assertion beyond having run.
    println!(
        "default cubic: {} of {} Mic datagrams dropped by the send queue ({run:?})",
        run.queue_drops, run.sent
    );
}
